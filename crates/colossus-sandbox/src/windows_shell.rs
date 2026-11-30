//! Prepare the selected Windows interpreter after authorization.

use super::*;

const GIT_VARIABLE: &str = "COLOSSUS_SANDBOX_GIT_EXE";

pub(super) fn bind_command(
    spec: &mut ProcessSpec,
    shell: &Path,
    obligations: &PolicyObligations,
) -> Result<(), ExecutionError> {
    let Some(shell) = shell.file_name().and_then(|name| name.to_str()) else {
        return Ok(());
    };
    let Some((source, flags)) = spec.args.split_last_mut() else {
        return Ok(());
    };
    let powershell = ["powershell.exe", "pwsh.exe"]
        .iter()
        .any(|name| shell.eq_ignore_ascii_case(name))
        && flags == ["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"];
    let cmd = shell.eq_ignore_ascii_case("cmd.exe") && flags == ["/D", "/S", "/C"];
    if !powershell && !cmd {
        return Ok(());
    }
    let trimmed = source.trim_start_matches([' ', '\t']);
    let end = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
    let (word, tail) = trimmed.split_at(end);
    let leading_git = word.eq_ignore_ascii_case("git") || word.eq_ignore_ascii_case("git.exe");
    if !powershell && !leading_git {
        return Ok(());
    }
    if spec
        .environment
        .keys()
        .any(|name| name.eq_ignore_ascii_case(GIT_VARIABLE))
    {
        return Err(adapter_failure(
            "Windows Git executable environment name is reserved",
        ));
    }
    if let Some(target) = granted_git(&obligations.filesystem)? {
        let git = colossus_windows_process::compatible_process_path(&target)
            .to_str()
            .ok_or_else(|| adapter_failure("Git executable path is not valid Unicode"))?;
        if cmd
            && (git.starts_with(r"\\?\")
                || fs::canonicalize(git).map_err(adapter_failure)? != target)
        {
            return Err(adapter_failure(
                "cmd.exe cannot address this Git path; use shell.run argv",
            ));
        }
        spec.environment.insert(GIT_VARIABLE.into(), git.to_owned());
    } else if leading_git {
        return Err(adapter_failure(
            "Windows Git commands require exactly one git.exe execute grant",
        ));
    }
    if powershell {
        // Command form has no caller stdin. Send the approved source as UTF-8
        // data so neither argv quoting nor our setup changes its native grammar.
        if spec.stdin_base64.is_some() {
            return Err(adapter_failure(
                "PowerShell command form requires unused stdin",
            ));
        }
        spec.stdin_base64 = Some(BASE64.encode(source.as_bytes()));
        *source = include_str!("windows_shell.ps1").into();
    } else {
        *source = format!("\"%{GIT_VARIABLE}%\"{tail}");
        // Keep exclamation marks in the granted filename literal even if the
        // machine has enabled cmd's delayed environment expansion by default.
        spec.args.insert(0, "/V:OFF".into());
        spec.environment
            .retain(|name, _| !name.eq_ignore_ascii_case("NoDefaultCurrentDirectoryInExePath"));
        spec.environment
            .insert("NoDefaultCurrentDirectoryInExePath".into(), "1".into());
    }
    Ok(())
}

fn granted_git(grants: &[FilesystemGrant]) -> Result<Option<PathBuf>, ExecutionError> {
    let mut candidates = BTreeSet::new();
    for grant in grants {
        let root = Path::new(&grant.root);
        if grant.mode == "execute" && is_git_exe(root) {
            let target = fs::canonicalize(root).map_err(adapter_failure)?;
            if !target.is_file() || !is_git_exe(&target) {
                return Err(adapter_failure("Git grant must resolve to a git.exe file"));
            }
            candidates.insert(target);
        }
    }
    Ok(if candidates.len() == 1 {
        candidates.pop_first()
    } else {
        None
    })
}

pub(super) fn is_git_exe(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name.eq_ignore_ascii_case("git.exe"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_binding_requires_one_exact_execute_grant_and_owns_its_environment() {
        let root = tempfile::tempdir().unwrap();
        let mut grants = Vec::new();
        for dir in ["first & tools!", "other"] {
            let dir = root.path().join(dir);
            fs::create_dir(&dir).unwrap();
            let exe = dir.join("git.exe");
            fs::write(&exe, b"fixture identity only").unwrap();
            grants.push(FilesystemGrant {
                root: exe.display().to_string(),
                mode: "execute".into(),
            });
        }
        let shell = Path::new("cmd.exe");
        let source = r#"GiT status -- "with spaces.txt""#;
        let mut spec: ProcessSpec = serde_json::from_value(json!({
            "cwd": root.path(), "args": ["/D", "/S", "/C", source],
        }))
        .unwrap();
        let mut permit = PolicyObligations::default();
        permit.filesystem.push(FilesystemGrant {
            mode: "read".into(),
            ..grants[0].clone()
        });
        assert!(bind_command(&mut spec, shell, &permit).is_err());
        permit.filesystem.extend(grants.clone());
        assert!(bind_command(&mut spec, shell, &permit).is_err());
        assert_eq!(spec.args.last().unwrap(), source);
        permit.filesystem.pop();
        spec.environment
            .insert(GIT_VARIABLE.to_lowercase(), "caller".into());
        assert!(bind_command(&mut spec, shell, &permit).is_err());
        spec.environment.clear();
        bind_command(&mut spec, shell, &permit).unwrap();
        assert_eq!(
            fs::canonicalize(&spec.environment[GIT_VARIABLE]).unwrap(),
            fs::canonicalize(&grants[0].root).unwrap()
        );
        assert!(!spec.environment.contains_key("PATH"));
        assert_eq!(
            spec.args.last().unwrap(),
            r#""%COLOSSUS_SANDBOX_GIT_EXE%" status -- "with spaces.txt""#
        );
    }
}
