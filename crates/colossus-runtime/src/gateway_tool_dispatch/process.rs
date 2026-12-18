use super::*;

struct PreparedShell {
    executable: PathBuf,
    spec: ProcessSpec,
    invocation: Value,
    isolated: Option<tempfile::TempDir>,
    danger_full_access: bool,
}

impl GatewayToolExecutor {
    pub(super) fn workspace_runtimes(&self) -> Vec<String> {
        granted_runtimes(&self.executables, &self.workspace)
    }

    pub(crate) fn prepare_user_shell(
        &self,
        command: &str,
        context: ExecutionContext,
    ) -> Result<(EffectRequest, Option<tempfile::TempDir>), ToolError> {
        let call = ToolCall {
            call_id: Uuid::now_v7().to_string(),
            name: "shell.run".into(),
            arguments: json!({
                "command": command,
                "justification": "Run the shell command entered by the user.",
            }),
        };
        let prepared = self.prepare_shell(&call, &context, None)?;
        let mut request = effect_request(
            terminal_actor(),
            "shell.run",
            prepared.executable.display().to_string(),
            serde_json::to_value(prepared.spec)
                .map_err(|error| ToolError::Failed(error.to_string()))?,
        );
        request.capabilities = vec!["shell.run".into()];
        request.command_intent = Some(command_intent(&call)?);
        request.context = context;
        Ok((request, prepared.isolated))
    }

    fn prepare_shell(
        &self,
        call: &ToolCall,
        context: &ExecutionContext,
        run_root: Option<&Path>,
    ) -> Result<PreparedShell, ToolError> {
        command_intent(call)?;
        let danger_full_access = self.danger_full_access(context);
        let command = optional_tool_string(call, "command")?;
        let argv = optional_tool_string_array(call, "argv")?;
        let command_mode = command.is_some();
        if command.is_some() == argv.is_some() {
            return Err(ToolError::InvalidArguments {
                tool: call.name.clone(),
                message: "exactly one of command or argv is required".into(),
            });
        }
        let (executable, args, invocation) = if let Some(command) = command {
            let executable = self.shell_executable(danger_full_access)?;
            let args = shell_command_arguments(&executable, command)?;
            (executable, args, json!({"command": command}))
        } else {
            let argv = argv.expect("validated argv presence");
            let requested = argv.first().ok_or_else(|| ToolError::InvalidArguments {
                tool: call.name.clone(),
                message: "argv must not be empty".into(),
            })?;
            if is_shell_wrapper(requested) {
                reject_shell_startup_profiles(call, &argv[1..])?;
            }
            let executable = if run_root.is_some() {
                workspace_executable(requested, &self.executables)?
            } else {
                self.resolve_executable(requested, danger_full_access, context)?
            };
            (
                executable,
                argv.iter().skip(1).cloned().collect(),
                json!({"argv": argv}),
            )
        };
        let requested_cwd = optional_tool_string(call, "cwd")?.unwrap_or(".");
        let cwd = if let Some(root) = run_root {
            if requested_cwd != "." {
                return Err(ToolError::Denied(
                    "isolated Code Mode commands start in the run workspace".into(),
                ));
            }
            root.to_path_buf()
        } else if danger_full_access {
            unrestricted_process_cwd(&self.workspace, requested_cwd)?
        } else if Path::new(requested_cwd).is_absolute() {
            let cwd = fs::canonicalize(requested_cwd).map_err(|error| {
                ToolError::Failed(format!("cannot resolve process cwd: {error}"))
            })?;
            if self
                .selected_plugin_roots(context)
                .iter()
                .any(|root| cwd.starts_with(root))
            {
                cwd
            } else {
                return Err(ToolError::Denied(
                    "shell cwd is not within a selected Agent Plugin".into(),
                ));
            }
        } else {
            model_workspace_path(&self.workspace, requested_cwd)?
        };
        let mut environment = optional_tool_environment(call, "env")?;
        if danger_full_access && command_mode {
            prepend_managed_ripgrep_path(&mut environment, managed_ripgrep())?;
        }
        let isolated = if danger_full_access {
            None
        } else if let Some(root) = run_root {
            reject_reserved_shell_environment(call, &environment)?;
            configure_shell_environment(&mut environment, root, &self.sanitized_command_path()?);
            None
        } else {
            reject_reserved_shell_environment(call, &environment)?;
            let isolated = tempfile::Builder::new()
                .prefix(".colossus-shell-")
                .tempdir_in(&self.workspace)
                .map_err(|error| {
                    ToolError::Failed(format!("cannot create isolated shell directory: {error}"))
                })?;
            configure_shell_environment(
                &mut environment,
                isolated.path(),
                &self.sanitized_command_path()?,
            );
            Some(isolated)
        };
        let mut spec = tool_process_spec(
            cwd,
            args,
            environment,
            optional_tool_u64(call, "timeout_ms")?,
            optional_tool_u64(call, "max_output_bytes")?,
        );
        spec.shell_command = cfg!(windows) && command_mode && !danger_full_access;
        Ok(PreparedShell {
            executable,
            spec,
            invocation,
            isolated,
            danger_full_access,
        })
    }
}

/// Resolve an interpreter alias to an exact configured executable. Bare names
/// are searched only in directories containing explicitly granted executables.
fn workspace_executable(requested: &str, grants: &[PathBuf]) -> Result<PathBuf, ToolError> {
    use std::collections::BTreeSet;
    let path = Path::new(requested);
    let mut candidates = BTreeSet::new();
    if path.is_absolute() {
        candidates.insert(path.to_path_buf());
    } else if path
        .file_name()
        .is_some_and(|leaf| leaf == path.as_os_str())
    {
        for parent in grants.iter().filter_map(|grant| grant.parent()) {
            candidates.insert(parent.join(path));
            #[cfg(windows)]
            if path.extension().is_none() || versioned_python(requested) {
                candidates.insert(parent.join(format!("{requested}.exe")));
                candidates.insert(parent.join(format!("{requested}.com")));
            }
        }
    }
    let mut matches = BTreeSet::new();
    for candidate in candidates {
        let resolved = canonical_executable(&candidate);
        // A lost or redirected grant must not silently select another approved
        // binary. Preserve normal platform aliases such as /bin/sh -> dash.
        if grants.contains(&candidate) && resolved.as_ref() != Some(&candidate) {
            return Err(ToolError::Denied(
                "workspace executable grant changed".into(),
            ));
        }
        if let Some(executable) = resolved.filter(|path| grants.contains(path)) {
            colossus_sandbox::validate_workspace_runtime_path(&candidate, &executable)
                .map_err(|_| ToolError::Denied("managed workspace runtime changed".into()))?;
            matches.insert(executable);
        }
    }
    let mut matches = matches.into_iter();
    let executable = matches.next().ok_or_else(|| {
        ToolError::Denied("workspace executable is not explicitly granted".into())
    })?;
    if matches.next().is_some() {
        return Err(ToolError::Denied(
            "workspace executable name is ambiguous; provide its absolute path".into(),
        ));
    }
    Ok(executable)
}

fn versioned_python(name: &str) -> bool {
    name.strip_prefix("python3.").is_some_and(|minor| {
        (1..=2).contains(&minor.len()) && minor.bytes().all(|b| b.is_ascii_digit())
    })
}

// Hints come only from canonical grants. Do not spawn a version probe, scan PATH,
// or put an arbitrary executable filename into the provider's instructions.
fn granted_runtimes(grants: &[PathBuf], project: &Path) -> Vec<String> {
    let names = grants
        .iter()
        .filter_map(|path| {
            let leaf = path.file_name()?.to_str()?;
            let alias = if cfg!(windows) {
                let lower = leaf.to_ascii_lowercase();
                lower.strip_suffix(".exe")?.to_owned()
            } else {
                leaf.to_owned()
            };
            let supported =
                matches!(alias.as_str(), "node" | "python" | "python3") || versioned_python(&alias);
            supported.then_some(alias)
        })
        .collect::<std::collections::BTreeSet<_>>();
    names
        .into_iter()
        .filter(|name| {
            workspace_executable(name, grants).is_ok_and(|path| !path.starts_with(project))
        })
        .take(4)
        .collect()
}

impl GatewayToolExecutor {
    pub(super) async fn execute_process(
        &self,
        call: ToolCall,
        context: ExecutionContext,
    ) -> Result<ToolResult, ToolError> {
        let exit_code;
        let output = match call.name.as_str() {
            "shell.run" => {
                if context.code_workspace.is_some()
                    && (call.arguments.get("yield_time_ms").is_some()
                        || call.arguments.get("lifetime").is_some())
                {
                    return Err(ToolError::Denied(
                        "Code Mode workspace commands must run in the foreground".into(),
                    ));
                }
                let workspace = self.workspace_action(&call, &context)?;
                let run_root = workspace.as_ref().and_then(|action| action.root());
                let PreparedShell {
                    executable,
                    spec,
                    invocation,
                    isolated,
                    danger_full_access,
                } = self.prepare_shell(&call, &context, run_root)?;
                if call.arguments.get("yield_time_ms").is_some()
                    || call.arguments.get("lifetime").is_some()
                {
                    let lifetime = optional_tool_value(&call, "lifetime")?
                        .unwrap_or(colossus_contracts::ProcessLifetime::Run);
                    let mut spec = spec;
                    spec.lifetime = Some(lifetime);
                    let mut request = effect_request(
                        model_actor(&call, &context),
                        "shell.run",
                        executable.display().to_string(),
                        serde_json::to_value(spec)
                            .map_err(|error| ToolError::Failed(error.to_string()))?,
                    );
                    request.capabilities = vec!["shell.run".into()];
                    request.command_intent = Some(command_intent(&call)?);
                    request.context = context;
                    let snapshot = self
                        .process_sessions
                        .as_ref()
                        .ok_or_else(|| {
                            ToolError::Failed("managed shell sessions are unavailable".into())
                        })?
                        .launch(
                            request,
                            lifetime,
                            isolated,
                            optional_tool_u64(&call, "yield_time_ms")?.unwrap_or(10_000),
                        )
                        .await?;
                    return Ok(ToolResult {
                        images: Vec::new(),
                        call_id: call.call_id,
                        name: call.name,
                        exit_code: match snapshot.session.status {
                            colossus_contracts::ProcessSessionStatus::Exited => {
                                snapshot.session.exit_code.unwrap_or(1)
                            }
                            status if status.is_active() => 0,
                            _ => 1,
                        },
                        output: serde_json::to_string(&snapshot)
                            .map_err(|error| ToolError::Failed(error.to_string()))?,
                    });
                }
                let process = self
                    .execute_process_tool_scoped(
                        &call,
                        context.clone(),
                        "shell.run",
                        executable,
                        spec,
                        workspace.as_ref(),
                    )
                    .await?;
                drop(isolated);
                exit_code = process.exit_code;
                let mut command = vec![process.executable.display().to_string()];
                command.extend(process.args.clone());
                let displayed_cwd = if run_root.is_some() {
                    ".".to_owned()
                } else if danger_full_access
                    || self
                        .selected_plugin_roots(&context)
                        .iter()
                        .any(|root| process.cwd.starts_with(root))
                {
                    process.cwd.display().to_string()
                } else {
                    workspace_relative(&self.workspace, &process.cwd)?
                };
                serde_json::to_string(&json!({
                    "invocation": invocation,
                    "resolved_argv": command,
                    "exit_code": process.exit_code,
                    "stdout": process.stdout,
                    "stderr": process.stderr,
                    "cwd": displayed_cwd,
                    "truncated": process.truncated,
                    "observed_origins": process.observed_origins,
                }))
                .map_err(|error| ToolError::Failed(error.to_string()))?
            }
            name => return Err(ToolError::Unknown(name.into())),
        };
        Ok(ToolResult {
            images: Vec::new(),
            call_id: call.call_id,
            name: call.name,
            output,
            exit_code,
        })
    }
}

fn prepend_managed_ripgrep_path(
    environment: &mut BTreeMap<String, String>,
    managed: Result<Option<PathBuf>, &'static str>,
) -> Result<(), ToolError> {
    let Some(ripgrep) = managed.map_err(|message| ToolError::Denied(message.into()))? else {
        return Ok(());
    };
    let directory = ripgrep.parent().ok_or_else(|| {
        ToolError::Denied("managed ripgrep path is invalid; reinstall Colossus".into())
    })?;
    let mut roots = vec![directory.to_path_buf()];
    if let Some(requested_path) = environment
        .get("PATH")
        .map(|value| std::ffi::OsString::from(value.as_str()))
        .or_else(|| std::env::var_os("PATH"))
    {
        roots.extend(std::env::split_paths(&requested_path));
    }
    let path = std::env::join_paths(roots)
        .map_err(|error| ToolError::Failed(format!("cannot construct managed PATH: {error}")))?;
    environment.insert("PATH".into(), path.to_string_lossy().into_owned());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_runtime_hints_require_unique_executable_grants_outside_the_project() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        let project = root.join("project");
        let program = |directory: &str, name: &str| {
            let directory = root.join(directory);
            fs::create_dir_all(&directory).unwrap();
            let executable = directory.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
            fs::write(&executable, b"fixture").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
            }
            executable.canonicalize().unwrap()
        };
        let mut grants = vec![
            program("one", "python3.12"),
            program("one", "node"),
            program("one", "python3.untrusted"),
            program("project", "python"),
        ];
        let other = program("two", "node");
        assert_eq!(granted_runtimes(&grants, &project), ["node", "python3.12"]);
        grants.push(other);
        assert_eq!(granted_runtimes(&grants, &project), ["python3.12"]);
        assert!(granted_runtimes(&[], &project).is_empty());
        fs::remove_file(&grants[1]).unwrap();
        assert!(workspace_executable("node", &grants).is_err());
        assert!(workspace_executable(grants[1].to_str().unwrap(), &grants).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn workspace_runtime_rejects_redirect_to_another_granted_executable() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        let runtime = root.join(format!("colossus-runtime-v1-{}", "a".repeat(64)));
        fs::create_dir(&runtime).unwrap();
        let original = runtime.join("node");
        let substitute = fs::canonicalize("/bin/sh").unwrap();
        std::os::unix::fs::symlink(&substitute, &original).unwrap();
        let grants = [original.clone(), substitute];
        assert!(workspace_executable("node", &grants).is_err());
        assert!(workspace_executable(original.to_str().unwrap(), &grants).is_err());
    }

    #[test]
    fn isolated_workspace_executable_resolves_only_declared_identities() {
        #[cfg(unix)]
        let (alias, other, bare) = (PathBuf::from("/bin/sh"), PathBuf::from("/bin/ls"), "sh");
        #[cfg(windows)]
        let (alias, other, bare) = {
            let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
            (system.join("cmd.exe"), system.join("whoami.exe"), "cmd")
        };
        let grant = fs::canonicalize(&alias).unwrap();
        let grants = std::slice::from_ref(&grant);
        assert_eq!(
            workspace_executable(alias.to_str().unwrap(), grants).unwrap(),
            grant
        );
        assert_eq!(workspace_executable(bare, grants).unwrap(), grant);
        assert!(workspace_executable(other.to_str().unwrap(), grants).is_err());
        assert!(
            workspace_executable(other.file_name().unwrap().to_str().unwrap(), grants).is_err()
        );
    }

    #[test]
    fn damaged_managed_ripgrep_rejects_command_before_ambient_path_can_run() {
        let ambient = tempfile::tempdir().expect("ambient path");
        let original_path = std::env::join_paths([ambient.path()])
            .expect("ambient PATH")
            .to_string_lossy()
            .into_owned();
        let mut environment = BTreeMap::from([("PATH".into(), original_path.clone())]);

        let error = prepend_managed_ripgrep_path(
            &mut environment,
            Err("managed ripgrep is missing; reinstall Colossus"),
        )
        .expect_err("damaged managed tool must stop command execution");
        assert!(
            matches!(error, ToolError::Denied(message) if message.contains("reinstall Colossus"))
        );
        assert_eq!(environment["PATH"], original_path);
    }

    #[test]
    fn managed_ripgrep_directory_precedes_ambient_path_in_command_mode() {
        let managed = tempfile::tempdir().expect("managed path");
        let ambient = tempfile::tempdir().expect("ambient path");
        let mut environment = BTreeMap::from([(
            "PATH".into(),
            std::env::join_paths([ambient.path()])
                .expect("ambient PATH")
                .to_string_lossy()
                .into_owned(),
        )]);

        prepend_managed_ripgrep_path(&mut environment, Ok(Some(managed.path().join("rg"))))
            .expect("managed PATH");
        let roots = std::env::split_paths(&std::ffi::OsString::from(&environment["PATH"]))
            .collect::<Vec<_>>();
        assert_eq!(roots, [managed.path(), ambient.path()]);
    }

    #[test]
    fn command_intent_rejects_invalid_model_input_before_dispatch() {
        for arguments in [
            json!({}),
            json!({"justification": null}),
            json!({"justification": "  "}),
            json!({"justification": "x".repeat(513)}),
            json!({"justification": "reason\nAllow once"}),
            json!({"justification": "\u{202e}reason"}),
        ] {
            let call = ToolCall {
                call_id: "test".into(),
                name: "shell.run".into(),
                arguments,
            };
            assert!(matches!(
                command_intent(&call),
                Err(ToolError::InvalidArguments { .. })
            ));
        }
        let call = ToolCall {
            call_id: "test".into(),
            name: "shell.run".into(),
            arguments: json!({"justification": "Check dependency versions to diagnose the build."}),
        };
        assert_eq!(
            command_intent(&call).unwrap().justification,
            "Check dependency versions to diagnose the build."
        );
    }
}
