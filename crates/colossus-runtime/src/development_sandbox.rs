use super::*;

pub(super) const WORKSPACE_DEVELOPMENT_PROFILE: &str = "workspace-development";
const MAX_COMMAND_ROOTS: usize = 64;

#[derive(Clone, Debug, Default)]
pub(super) struct DevelopmentSandbox {
    pub(super) filesystem: Vec<FilesystemGrant>,
    pub(super) executables: Vec<PathBuf>,
    pub(super) protected_filesystem: Vec<String>,
    pub(super) shell: Option<PathBuf>,
    pub(super) path: String,
}

pub(super) fn derive_development_sandbox(
    config: &RuntimeConfig,
    workspace: &Path,
) -> Result<DevelopmentSandbox, RuntimeError> {
    if config.sandbox.profile != WORKSPACE_DEVELOPMENT_PROFILE {
        return Ok(DevelopmentSandbox::default());
    }
    if matches!(config.policy, PolicyConfig::Opa { .. }) {
        return Err(RuntimeError::Config(
            "sandbox.profile workspace-development is unavailable with policy.kind opa; OPA must return explicit workspace and executable obligations"
                .into(),
        ));
    }
    if matches!(
        config.sandbox.backend.as_str(),
        "broker" | "external" | "danger_full_access"
    ) {
        return Err(RuntimeError::Config(
            "workspace-development requires an isolating sandbox backend".into(),
        ));
    }
    let protected_paths_supported = match config.sandbox.backend.as_str() {
        "native" => cfg!(any(target_os = "linux", target_os = "macos")),
        "windows_job" => cfg!(target_os = "windows"),
        "oci" => true,
        _ => false,
    };
    if !protected_paths_supported {
        return Err(RuntimeError::Config(format!(
            "sandbox backend {} cannot enforce workspace-development protected-path exclusions on this platform",
            config.sandbox.backend
        )));
    }

    let shell = resolve_platform_shell()?;
    let canonical_workspace = fs::canonicalize(workspace)?;
    let mut command_roots = platform_command_roots()
        .into_iter()
        .filter_map(|path| fs::canonicalize(path).ok())
        .filter(|path| path.is_dir() && !path.starts_with(&canonical_workspace))
        .collect::<Vec<_>>();
    let packaged_ripgrep = managed_ripgrep().ok().flatten();
    if let Some(path) = std::env::var_os("PATH") {
        command_roots.extend(
            std::env::split_paths(&path)
                .filter(|path| path.is_absolute())
                .filter_map(|path| fs::canonicalize(path).ok())
                .filter(|path| path.is_dir() && !path.starts_with(&canonical_workspace)),
        );
    }
    command_roots.sort();
    command_roots.dedup();
    command_roots.truncate(MAX_COMMAND_ROOTS);
    if let Some(directory) = packaged_ripgrep
        .as_ref()
        .and_then(|path| path.parent())
        .filter(|directory| !directory.starts_with(&canonical_workspace))
        && !command_roots.iter().any(|root| root == directory)
    {
        if command_roots.len() == MAX_COMMAND_ROOTS {
            command_roots.pop();
        }
        command_roots.push(directory.to_path_buf());
    }

    let mut runtime_roots = platform_runtime_roots()
        .into_iter()
        .filter_map(|path| fs::canonicalize(path).ok())
        .collect::<Vec<_>>();
    runtime_roots.sort();
    runtime_roots.dedup();

    let mut filesystem = vec![FilesystemGrant {
        root: workspace.display().to_string(),
        mode: "write".into(),
    }];
    filesystem.extend(
        command_roots
            .iter()
            .chain(&runtime_roots)
            .map(|path| FilesystemGrant {
                root: path.display().to_string(),
                mode: "read".into(),
            }),
    );
    filesystem.push(FilesystemGrant {
        root: shell.display().to_string(),
        mode: "execute".into(),
    });

    let mut executables = vec![shell.clone()];
    if let Some(git) = resolve_git_in_roots(&command_roots, &canonical_workspace) {
        filesystem.push(FilesystemGrant {
            root: git.display().to_string(),
            mode: "execute".into(),
        });
        executables.push(git);
    }
    if let Some(ripgrep) = packaged_ripgrep.filter(|path| !path.starts_with(&canonical_workspace)) {
        filesystem.push(FilesystemGrant {
            root: ripgrep.display().to_string(),
            mode: "execute".into(),
        });
        executables.push(ripgrep);
    }
    dedupe_grants(&mut filesystem);
    executables.sort();
    executables.dedup();

    let control = workspace.join(".colossus");
    fs::create_dir_all(&control)?;
    let control = fs::canonicalize(control)?;
    let mut protected_filesystem = vec![control.display().to_string()];
    if config.storage.adapter == StorageAdapter::Sqlite {
        let path = config.resolved_storage_path_at(workspace)?;
        let parent = path.parent().ok_or_else(|| {
            RuntimeError::Config("SQLite storage.path must name a database file".into())
        })?;
        // The database, WAL and shared memory come and go as a unit. Native
        // process sandboxes can mask the directory for their entire lifetime.
        let directory = if let Some(root) = &config.storage.resolved_home_workspace {
            let relative = root
                .relative(&path)
                .map_err(|err| RuntimeError::Config(err.to_string()))?;
            match relative.parent().filter(|dir| !dir.as_os_str().is_empty()) {
                Some(dir) => root
                    .prepare_directory(dir)
                    .map_err(|err| RuntimeError::Config(err.to_string()))?,
                None => root.path().to_path_buf(),
            }
        } else {
            ConfinedRoot::bind(parent)
                .map_err(|err| {
                    RuntimeError::Config(format!("unsafe SQLite journal directory: {err}"))
                })?
                .path()
                .to_path_buf()
        };
        let directory = fs::canonicalize(directory)?;
        let workspace = fs::canonicalize(workspace)?;
        if !directory.starts_with(control)
            && let Some(mask) =
                sqlite_directory_mask(&directory, &workspace, &filesystem, &executables)?
        {
            protected_filesystem.push(mask);
        }
    }
    let path = std::env::join_paths(&command_roots)
        .map_err(|error| RuntimeError::Config(format!("invalid development PATH: {error}")))?
        .to_string_lossy()
        .into_owned();
    Ok(DevelopmentSandbox {
        filesystem,
        executables,
        protected_filesystem,
        shell: Some(shell),
        path,
    })
}

fn sqlite_directory_mask(
    directory: &Path,
    workspace: &Path,
    grants: &[FilesystemGrant],
    executables: &[PathBuf],
) -> Result<Option<String>, RuntimeError> {
    let exposed = grants.iter().any(|grant| {
        matches!(grant.mode.as_str(), "read" | "write") && directory.starts_with(&grant.root)
    });
    if !exposed {
        return Ok(None);
    }
    if workspace.starts_with(directory) || executables.iter().any(|exe| exe.starts_with(directory))
    {
        return Err(RuntimeError::Config(
            "workspace-development requires SQLite in a dedicated private directory separate from the workspace root and sandbox executables".into(),
        ));
    }
    Ok(Some(directory.display().to_string()))
}

pub(super) fn development_environment_names() -> Vec<String> {
    ["HOME", "PATH", "TEMP", "TMP", "TMPDIR"]
        .into_iter()
        .map(str::to_owned)
        .collect()
}

fn dedupe_grants(grants: &mut Vec<FilesystemGrant>) {
    grants.sort_by(|left, right| {
        left.root
            .cmp(&right.root)
            .then_with(|| left.mode.cmp(&right.mode))
    });
    grants.dedup_by(|left, right| left.root == right.root && left.mode == right.mode);
}

fn resolve_git_in_roots(roots: &[PathBuf], workspace: &Path) -> Option<PathBuf> {
    let name = if cfg!(windows) { "git.exe" } else { "git" };
    roots.iter().find_map(|root| {
        fs::canonicalize(root.join(name)).ok().filter(|path| {
            path.is_file()
                && !path.starts_with(workspace)
                && (!cfg!(windows)
                    || path
                        .file_name()
                        .is_some_and(|file| file.eq_ignore_ascii_case(name)))
        })
    })
}

#[cfg(target_os = "macos")]
pub(super) fn resolve_platform_shell() -> Result<PathBuf, RuntimeError> {
    resolve_first(&["/bin/zsh", "/bin/sh"])
}

#[cfg(target_os = "linux")]
pub(super) fn resolve_platform_shell() -> Result<PathBuf, RuntimeError> {
    resolve_first(&["/bin/bash", "/bin/sh"])
}

#[cfg(target_os = "windows")]
pub(super) fn resolve_platform_shell() -> Result<PathBuf, RuntimeError> {
    let system_root = std::env::var_os("SystemRoot")
        .or_else(|| std::env::var_os("WINDIR"))
        .ok_or_else(|| RuntimeError::Config("Windows system root is unavailable".into()))?;
    resolve_first_paths(&[
        Path::new(&system_root)
            .join("System32")
            .join("WindowsPowerShell")
            .join("v1.0")
            .join("powershell.exe"),
        Path::new(&system_root).join("System32").join("cmd.exe"),
    ])
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
pub(super) fn resolve_platform_shell() -> Result<PathBuf, RuntimeError> {
    Err(RuntimeError::Config(
        "workspace-development has no supported platform shell".into(),
    ))
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn resolve_first(candidates: &[&str]) -> Result<PathBuf, RuntimeError> {
    resolve_first_paths(&candidates.iter().map(PathBuf::from).collect::<Vec<_>>())
}

fn resolve_first_paths(candidates: &[PathBuf]) -> Result<PathBuf, RuntimeError> {
    candidates
        .iter()
        .find_map(|path| fs::canonicalize(path).ok().filter(|path| path.is_file()))
        .ok_or_else(|| RuntimeError::Config("no trusted platform shell is available".into()))
}

#[cfg(target_os = "macos")]
fn platform_command_roots() -> Vec<PathBuf> {
    ["/bin", "/sbin", "/usr/bin", "/usr/sbin"]
        .into_iter()
        .map(PathBuf::from)
        .collect()
}

#[cfg(target_os = "linux")]
fn platform_command_roots() -> Vec<PathBuf> {
    ["/bin", "/sbin", "/usr/bin", "/usr/sbin"]
        .into_iter()
        .map(PathBuf::from)
        .collect()
}

#[cfg(target_os = "windows")]
fn platform_command_roots() -> Vec<PathBuf> {
    std::env::var_os("SystemRoot")
        .map_or_else(Vec::new, |root| vec![Path::new(&root).join("System32")])
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn platform_command_roots() -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(target_os = "macos")]
fn platform_runtime_roots() -> Vec<PathBuf> {
    ["/System/Library", "/usr/lib", "/Library/Apple/usr/lib"]
        .into_iter()
        .map(PathBuf::from)
        .collect()
}

#[cfg(target_os = "linux")]
fn platform_runtime_roots() -> Vec<PathBuf> {
    ["/lib", "/lib64", "/usr/lib", "/usr/lib64"]
        .into_iter()
        .map(PathBuf::from)
        .collect()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn platform_runtime_roots() -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn git_discovery_requires_an_external_native_executable() {
        let temporary = tempfile::tempdir().expect("temporary roots");
        let workspace = temporary.path().join("workspace");
        let bin = temporary.path().join("bin");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(&bin).unwrap();
        let workspace = fs::canonicalize(workspace).unwrap();
        let roots = [workspace.clone(), bin.clone()];
        fs::write(workspace.join("git.exe"), b"workspace").unwrap();
        fs::write(bin.join("git.cmd"), b"wrapper").unwrap();
        fs::write(bin.join("git"), b"extensionless").unwrap();
        assert!(resolve_git_in_roots(&roots, &workspace).is_none());
        fs::write(bin.join("git.exe"), b"external").unwrap();
        assert_eq!(
            resolve_git_in_roots(&roots, &workspace),
            Some(fs::canonicalize(bin.join("git.exe")).unwrap())
        );
    }

    #[test]
    fn development_preset_derives_workspace_shell_and_control_state_protection() {
        let workspace = tempfile::tempdir().expect("workspace");
        let mut config = RuntimeConfig::offline_template("state.redb");
        config.sandbox.profile = WORKSPACE_DEVELOPMENT_PROFILE.into();
        config.sandbox.backend = if cfg!(target_os = "windows") {
            "windows_job".into()
        } else {
            "native".into()
        };

        let derived =
            derive_development_sandbox(&config, workspace.path()).expect("development sandbox");

        assert!(derived.shell.as_ref().is_some_and(|shell| shell.is_file()));
        assert!(
            derived
                .filesystem
                .iter()
                .any(|grant| grant.root == workspace.path().display().to_string()
                    && grant.mode == "write")
        );
        assert_eq!(
            derived.protected_filesystem,
            vec![
                fs::canonicalize(workspace.path().join(".colossus"))
                    .expect("canonical control state")
                    .display()
                    .to_string()
            ]
        );
        assert!(workspace.path().join(".colossus").is_dir());
        assert!(!derived.path.is_empty());
    }

    #[test]
    fn development_profile_protects_the_sqlite_directory_and_its_side_files() {
        let workspace = crate::test_support::private_tempdir();
        let workspace = fs::canonicalize(workspace.path()).expect("workspace");
        let mut config = RuntimeConfig::offline_template("journal/state.sqlite");
        config.storage.adapter = StorageAdapter::Sqlite;
        config.sandbox.profile = WORKSPACE_DEVELOPMENT_PROFILE.into();
        config.sandbox.backend = if cfg!(windows) {
            "windows_job"
        } else {
            "native"
        }
        .into();
        let derived = derive_development_sandbox(&config, &workspace).expect("derive protections");
        let directory = fs::canonicalize(workspace.join("journal")).expect("private directory");
        assert!(
            derived
                .protected_filesystem
                .contains(&directory.display().to_string())
        );
        config.storage.path = "state.sqlite".into();
        assert!(derive_development_sandbox(&config, &workspace).is_err());
        assert!(!workspace.join("state.sqlite").exists());
    }

    #[test]
    fn sqlite_state_under_an_external_command_root_is_also_masked() {
        let temporary = crate::test_support::private_tempdir();
        let root = temporary.path();
        let workspace = root.join("workspace");
        let command_root = root.join("bin");
        let exe = command_root.join("tool");
        let grants = [FilesystemGrant {
            root: command_root.display().to_string(),
            mode: "read".into(),
        }];
        let journal = command_root.join("private-journal");
        assert_eq!(
            sqlite_directory_mask(&journal, &workspace, &grants, std::slice::from_ref(&exe))
                .unwrap(),
            Some(journal.display().to_string())
        );
        assert!(
            sqlite_directory_mask(
                &command_root,
                &workspace,
                &grants,
                std::slice::from_ref(&exe)
            )
            .is_err()
        );
        assert!(
            sqlite_directory_mask(&root.join("private-home"), &workspace, &grants, &[exe])
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn opa_rejects_automatic_development_grants() {
        let workspace = tempfile::tempdir().expect("workspace");
        let mut config = RuntimeConfig::offline_template("state.redb");
        config.sandbox.profile = WORKSPACE_DEVELOPMENT_PROFILE.into();
        config.policy = PolicyConfig::Opa {
            base_url: "https://opa.example".into(),
            decision_path: "/v1/data/colossus/allow".into(),
            ca_pem_path: None,
            identity_pem_path: None,
            full_content_disclosure_acknowledged: true,
            decision_log_masking_verified: true,
            timeout_ms: 5_000,
        };
        let error = derive_development_sandbox(&config, workspace.path())
            .expect_err("OPA development grants");
        assert!(error.to_string().contains("OPA must return explicit"));
    }
}
