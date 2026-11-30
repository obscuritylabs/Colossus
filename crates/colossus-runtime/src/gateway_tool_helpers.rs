use super::*;

pub(super) fn command_intent(
    call: &ToolCall,
) -> Result<colossus_contracts::CommandIntent, ToolError> {
    let justification = call
        .arguments
        .get("justification")
        .and_then(Value::as_str)
        .ok_or_else(|| ToolError::InvalidArguments {
            tool: call.name.clone(),
            message:
                "justification is required: explain briefly why this command helps the user's task"
                    .into(),
        })?;
    let intent = colossus_contracts::CommandIntent {
        justification: justification.into(),
    };
    intent
        .validate()
        .map_err(|message| ToolError::InvalidArguments {
            tool: call.name.clone(),
            message: message.into(),
        })?;
    Ok(intent)
}

pub(super) struct McpAgentToolResult {
    pub(super) output: String,
    pub(super) exit_code: i32,
}

pub(super) struct ProcessToolOutput {
    pub(super) executable: PathBuf,
    pub(super) cwd: PathBuf,
    pub(super) args: Vec<String>,
    pub(super) stdout: String,
    pub(super) stderr: String,
    pub(super) exit_code: i32,
    pub(super) truncated: bool,
    pub(super) observed_origins: Vec<String>,
}

pub(super) fn mcp_agent_tool_result(
    output: colossus_mcp::McpCallOutput,
) -> Result<McpAgentToolResult, ToolError> {
    let exit_code = i32::from(output.result.is_error == Some(true));
    let output =
        serde_json::to_string(&output).map_err(|error| ToolError::Failed(error.to_string()))?;
    Ok(McpAgentToolResult { output, exit_code })
}

pub(super) struct GatewayBoundEffects {
    pub(super) identity: workspace_lease::WorkspaceIdentity,
    pub(super) integration: Arc<dyn EffectExecutor>,
    pub(super) mcp: Arc<dyn EffectExecutor>,
}

pub(super) struct GatewayToolExecutor {
    pub(super) gateway: Arc<EffectGateway>,
    pub(super) filesystem: Arc<dyn EffectExecutor>,
    pub(super) process: Option<Arc<dyn EffectExecutor>>,
    pub(super) process_sessions: Option<Arc<ProcessSessions>>,
    pub(super) workflows: Option<Arc<std::sync::OnceLock<Weak<WorkflowService>>>>,
    pub(super) http: Arc<HttpExecutor>,
    pub(super) work: Option<Arc<WorkEffectExecutor>>,
    pub(super) memory: Option<Arc<MemoryEffectExecutor>>,
    pub(super) plugins: Option<Arc<dyn EffectExecutor>>,
    pub(super) integrations: Option<Arc<IntegrationExecutor>>,
    pub(super) mcp: Option<Arc<McpExecutor>>,
    pub(super) bound_effects: Option<GatewayBoundEffects>,
    pub(super) search: Option<Arc<dyn SearchProvider>>,
    pub(super) workspace: PathBuf,
    pub(super) repository_id: String,
    pub(super) executables: Vec<PathBuf>,
    pub(super) plugin_skill_roots: BTreeMap<String, PathBuf>,
}

pub(super) fn ambient_executable(requested: &str) -> Option<PathBuf> {
    if requested.is_empty() || requested.contains('\0') {
        return None;
    }
    let requested = Path::new(requested);
    if requested.is_absolute() {
        return canonical_executable(requested);
    }
    if requested.components().count() != 1 {
        return None;
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).find_map(|root| ambient_executable_in(&root, requested))
}

#[cfg(not(target_os = "windows"))]
fn ambient_executable_in(root: &Path, requested: &Path) -> Option<PathBuf> {
    canonical_executable(&root.join(requested))
}

#[cfg(target_os = "windows")]
fn ambient_executable_in(root: &Path, requested: &Path) -> Option<PathBuf> {
    if requested.extension().is_some() {
        return canonical_executable(&root.join(requested));
    }
    let extensions = std::env::var_os("PATHEXT")
        .map(|value| {
            value
                .to_string_lossy()
                .split(';')
                .filter(|extension| !extension.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        })
        .unwrap_or_else(|| vec![".COM".into(), ".EXE".into(), ".BAT".into(), ".CMD".into()]);
    extensions.into_iter().find_map(|extension| {
        canonical_executable(&root.join(format!("{}{extension}", requested.to_string_lossy())))
    })
}

fn granted_executable_name_matches(candidate: &Path, requested: &Path) -> bool {
    let requested = requested.as_os_str();
    candidate.file_name().is_some_and(|name| {
        name == requested
            || (cfg!(windows)
                && name.eq_ignore_ascii_case("git.exe")
                && (requested.eq_ignore_ascii_case("git")
                    || requested.eq_ignore_ascii_case("git.exe")))
    })
}

fn canonical_executable(path: &Path) -> Option<PathBuf> {
    let path = fs::canonicalize(path).ok().filter(|path| path.is_file())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if fs::metadata(&path).ok()?.permissions().mode() & 0o111 == 0 {
            return None;
        }
    }
    Some(path)
}

impl GatewayToolExecutor {
    /// Whether this session may resolve unrestricted host resources for direct execution.
    ///
    /// Unrestricted resolution canonicalizes model-supplied host paths and probes the
    /// ambient `PATH`, so it stays behind the same acknowledgement the kernel requires
    /// before minting a direct-execution permit. Sessions that have not yet accepted the
    /// boundary keep the confined resolution rules, so no host existence or file-type
    /// result is exposed before authorization.
    pub(super) fn danger_full_access(&self, context: &ExecutionContext) -> bool {
        self.gateway
            .acknowledged_sandbox_boundary_mode(context.session_id.as_deref())
            == Some(SandboxBoundaryMode::DangerFullAccess)
    }

    pub(super) fn current_session(context: &ExecutionContext) -> Result<String, ToolError> {
        context
            .session_id
            .clone()
            .ok_or_else(|| ToolError::Denied("durable state tools require a session".into()))
    }

    pub(super) async fn execute_work_tool(
        &self,
        call: &ToolCall,
        context: ExecutionContext,
        operation: WorkOperation,
    ) -> Result<String, ToolError> {
        let action = operation.action().to_owned();
        let resource = operation.resource().to_owned();
        let mut request = effect_request(
            model_actor(call, &context),
            &action,
            resource,
            serde_json::to_value(&operation)
                .map_err(|error| ToolError::Failed(error.to_string()))?,
        );
        request.capabilities = vec![action];
        request.context = context;
        let result = self
            .gateway
            .execute(
                request,
                self.work
                    .as_deref()
                    .ok_or_else(|| ToolError::Failed("work adapter is unavailable".into()))?,
            )
            .await
            .map_err(tool_gateway_error)?;
        let output = String::from_utf8(result.bytes)
            .map_err(|_| ToolError::Failed("work result returned non-UTF-8".into()))?;
        serde_json::from_str::<Value>(&output)
            .map_err(|error| ToolError::Failed(format!("invalid work result: {error}")))?;
        Ok(bounded_tool_text(&output, 1024 * 1024))
    }

    pub(super) async fn execute_memory_tool(
        &self,
        call: &ToolCall,
        context: ExecutionContext,
        operation: MemoryOperation,
    ) -> Result<String, ToolError> {
        let action = operation.action().to_owned();
        let resource = operation.resource();
        let mut request = effect_request(
            model_actor(call, &context),
            &action,
            resource,
            serde_json::to_value(operation)
                .map_err(|error| ToolError::Failed(error.to_string()))?,
        );
        request.capabilities = vec![action];
        request.context = context;
        let result = self
            .gateway
            .execute(
                request,
                self.memory
                    .as_deref()
                    .ok_or_else(|| ToolError::Failed("memory adapter is unavailable".into()))?,
            )
            .await
            .map_err(tool_gateway_error)?;
        let output = String::from_utf8(result.bytes)
            .map_err(|_| ToolError::Failed("memory result returned non-UTF-8".into()))?;
        serde_json::from_str::<Value>(&output)
            .map_err(|error| ToolError::Failed(format!("invalid memory result: {error}")))?;
        Ok(bounded_tool_text(&output, 1024 * 1024))
    }

    pub(super) async fn execute_plugin_tool(
        &self,
        call: &ToolCall,
        context: ExecutionContext,
        operation: PluginOperation,
    ) -> Result<String, ToolError> {
        let action = operation.action().to_owned();
        let mut request = effect_request(
            model_actor(call, &context),
            &action,
            operation.resource(),
            serde_json::to_value(operation)
                .map_err(|error| ToolError::Failed(error.to_string()))?,
        );
        request.capabilities = vec![action];
        request.context = context;
        let result = self
            .gateway
            .execute(
                request,
                self.plugins
                    .as_deref()
                    .ok_or_else(|| ToolError::Failed("plugin adapter is unavailable".into()))?,
            )
            .await
            .map_err(tool_gateway_error)?;
        let output = String::from_utf8(result.bytes)
            .map_err(|_| ToolError::Failed("plugin result returned non-UTF-8".into()))?;
        serde_json::from_str::<Value>(&output)
            .map_err(|error| ToolError::Failed(format!("invalid plugin result: {error}")))?;
        Ok(bounded_tool_text(&output, 256 * 1024))
    }

    pub(super) async fn execute_integration_tool(
        &self,
        call: &ToolCall,
        context: ExecutionContext,
    ) -> Result<Option<String>, ToolError> {
        let executor = self
            .integrations
            .as_deref()
            .ok_or_else(|| ToolError::Failed("integration adapter is unavailable".into()))?;
        let Some((operation, credentials)) = executor
            .invocation(&call.name, call.arguments.clone())
            .map_err(|error| ToolError::Failed(error.to_string()))?
        else {
            return Ok(None);
        };
        let mut request = effect_request(
            model_actor(call, &context),
            operation.action(),
            operation.resource(),
            serde_json::to_value(&operation)
                .map_err(|error| ToolError::Failed(error.to_string()))?,
        );
        request.capabilities = vec!["integration.invoke".into()];
        request.credential_references = credentials;
        request.context = context;
        let effect = self
            .bound_effects
            .as_ref()
            .map_or(executor as &dyn EffectExecutor, |effects| {
                effects.integration.as_ref()
            });
        let result = self
            .gateway
            .execute(request, effect)
            .await
            .map_err(tool_gateway_error)?;
        let output = String::from_utf8(result.bytes)
            .map_err(|_| ToolError::Failed("integration result returned non-UTF-8".into()))?;
        serde_json::from_str::<Value>(&output)
            .map_err(|error| ToolError::Failed(format!("invalid integration result: {error}")))?;
        Ok(Some(bounded_tool_text(&output, 1024 * 1024)))
    }

    pub(super) async fn discover_mcp_tool_output(
        &self,
        call: &ToolCall,
        context: ExecutionContext,
        server: Option<&str>,
        tool: Option<&str>,
    ) -> Result<String, ToolError> {
        let catalog = active_plugin_catalog();
        let executor = self
            .mcp
            .as_deref()
            .ok_or_else(|| ToolError::Failed("MCP adapter is unavailable".into()))?;
        let executor = catalog
            .as_ref()
            .and_then(|catalog| catalog.mcp.as_deref())
            .unwrap_or(executor);
        let bound = self.bound_effects.as_ref().map(|effects| {
            WorkspaceBoundEffectExecutor::new(
                effects.identity.clone(),
                catalog
                    .as_ref()
                    .and_then(|catalog| catalog.mcp.clone())
                    .unwrap_or_else(|| Arc::clone(self.mcp.as_ref().expect("MCP checked"))),
            )
        });
        let effect = self
            .bound_effects
            .as_ref()
            .map_or(executor as &dyn EffectExecutor, |effects| {
                effects.mcp.as_ref()
            });
        let effect = bound
            .as_ref()
            .map_or(effect, |bound| bound as &dyn EffectExecutor);
        let actor = model_actor(call, &context);
        let tools = if let (Some(server), Some(tool)) = (server, tool) {
            vec![
                discover_exact_mcp_tool(
                    self.gateway.as_ref(),
                    executor,
                    effect,
                    &actor,
                    &context,
                    server,
                    tool,
                )
                .await
                .map_err(mcp_runtime_tool_error)?,
            ]
        } else {
            discover_mcp_tools(
                self.gateway.as_ref(),
                executor,
                effect,
                actor,
                context,
                server,
            )
            .await
            .map_err(mcp_runtime_tool_error)?
        };
        let output =
            serde_json::to_string(&tools).map_err(|error| ToolError::Failed(error.to_string()))?;
        if output.len() > MCP_TOOLS_MAX_OUTPUT_BYTES {
            return Err(mcp_runtime_tool_error(mcp_discovery_output_limit_error()));
        }
        Ok(output)
    }

    pub(super) async fn execute_mcp_tool(
        &self,
        call: &ToolCall,
        context: ExecutionContext,
        server: &str,
        tool: &str,
        arguments: Value,
    ) -> Result<McpAgentToolResult, ToolError> {
        let catalog = active_plugin_catalog();
        let executor = self
            .mcp
            .as_deref()
            .ok_or_else(|| ToolError::Failed("MCP adapter is unavailable".into()))?;
        let executor = catalog
            .as_ref()
            .and_then(|catalog| catalog.mcp.as_deref())
            .unwrap_or(executor);
        let bound = self.bound_effects.as_ref().map(|effects| {
            WorkspaceBoundEffectExecutor::new(
                effects.identity.clone(),
                catalog
                    .as_ref()
                    .and_then(|catalog| catalog.mcp.clone())
                    .unwrap_or_else(|| Arc::clone(self.mcp.as_ref().expect("MCP checked"))),
            )
        });
        let effect = self
            .bound_effects
            .as_ref()
            .map_or(executor as &dyn EffectExecutor, |effects| {
                effects.mcp.as_ref()
            });
        let effect = bound
            .as_ref()
            .map_or(effect, |bound| bound as &dyn EffectExecutor);
        let output = invoke_mcp_tool(
            self.gateway.as_ref(),
            executor,
            effect,
            model_actor(call, &context),
            context,
            server,
            tool,
            arguments,
        )
        .await
        .map_err(mcp_runtime_tool_error)?;
        mcp_agent_tool_result(output)
    }

    pub(super) async fn execute_repository_tool(
        &self,
        call: &ToolCall,
        context: ExecutionContext,
        operation: RepositoryOperation,
    ) -> Result<String, ToolError> {
        let action = operation.action().to_owned();
        let ambient = self.danger_full_access(&context);
        let operation_resource = if ambient {
            operation.resource().to_owned()
        } else {
            let relative = model_workspace_relative(&self.workspace, operation.resource())?;
            let relative = relative
                .to_str()
                .ok_or_else(|| ToolError::Denied("repository paths must be valid UTF-8".into()))?;
            if relative.is_empty() {
                ".".into()
            } else {
                relative.into()
            }
        };
        let raw_repository = Arc::new(RepositoryEffectExecutor {
            workspace: self.workspace.clone(),
        });
        let resource = raw_repository
            .resolve(&operation_resource, ambient)
            .map_err(|error| ToolError::Failed(error.to_string()))?
            .display()
            .to_string();
        let operation = operation.with_resource(operation_resource);
        let mut request = effect_request(
            model_actor(call, &context),
            &action,
            resource,
            serde_json::to_value(operation)
                .map_err(|error| ToolError::Failed(error.to_string()))?,
        );
        request.capabilities = vec![action];
        request.context = context;
        let repository: Arc<dyn EffectExecutor> = self.bound_effects.as_ref().map_or_else(
            || Arc::clone(&raw_repository) as Arc<dyn EffectExecutor>,
            |effects| {
                Arc::new(WorkspaceBoundEffectExecutor::new(
                    effects.identity.clone(),
                    Arc::clone(&raw_repository),
                )) as Arc<dyn EffectExecutor>
            },
        );
        let result = self
            .gateway
            .execute(request, repository.as_ref())
            .await
            .map_err(tool_gateway_error)?;
        let output = String::from_utf8(result.bytes)
            .map_err(|_| ToolError::Failed("repository result returned non-UTF-8".into()))?;
        serde_json::from_str::<Value>(&output)
            .map_err(|error| ToolError::Failed(format!("invalid repository result: {error}")))?;
        Ok(bounded_tool_text(&output, 1024 * 1024))
    }

    pub(super) async fn execute_filesystem_mutation(
        &self,
        call: &ToolCall,
        context: ExecutionContext,
        path: PathBuf,
        content: Value,
    ) -> Result<String, ToolError> {
        let mut request = effect_request(
            model_actor(call, &context),
            "filesystem.write",
            path.display().to_string(),
            content,
        );
        request.capabilities = vec!["filesystem.write".into()];
        request.context = context;
        let result = self
            .gateway
            .execute(request, self.filesystem.as_ref())
            .await
            .map_err(tool_gateway_error)?;
        let output = String::from_utf8(result.bytes)
            .map_err(|_| ToolError::Failed("filesystem mutation returned non-UTF-8".into()))?;
        serde_json::from_str::<Value>(&output)
            .map_err(|error| ToolError::Failed(format!("invalid mutation result: {error}")))?;
        Ok(bounded_tool_text(&output, 1024 * 1024))
    }

    pub(super) async fn execute_patch_tool(
        &self,
        call: &ToolCall,
        context: ExecutionContext,
    ) -> Result<String, ToolError> {
        let ambient = self.danger_full_access(&context);
        let path = model_resource_path(
            &self.workspace,
            required_tool_string(call, "path")?,
            ambient,
        )?;
        let display_path = display_resource_path(&self.workspace, &path, ambient)?;
        let (old, new) = if call.name == "patch.reverse" {
            (
                required_tool_string(call, "new")?,
                required_tool_string(call, "old")?,
            )
        } else {
            (
                required_tool_string(call, "old")?,
                required_tool_string(call, "new")?,
            )
        };
        let mut request = effect_request(
            model_actor(call, &context),
            &call.name,
            path.display().to_string(),
            json!({
                "operation": "replace",
                "display_path": display_path,
                "old": old,
                "new": new,
                "replace_all": optional_tool_bool(call, "replace_all")?.unwrap_or(false),
            }),
        );
        request.capabilities = vec![call.name.clone()];
        request.context = context;
        let result = self
            .gateway
            .execute(request, self.filesystem.as_ref())
            .await
            .map_err(tool_gateway_error)?;
        let output = String::from_utf8(result.bytes)
            .map_err(|_| ToolError::Failed("patch result returned non-UTF-8".into()))?;
        serde_json::from_str::<Value>(&output)
            .map_err(|error| ToolError::Failed(format!("invalid patch result: {error}")))?;
        Ok(bounded_tool_text(&output, 1024 * 1024))
    }

    pub(super) fn resolve_executable(
        &self,
        requested: &str,
        danger_full_access: bool,
        context: &ExecutionContext,
    ) -> Result<PathBuf, ToolError> {
        if requested.is_empty() || requested.contains('\0') {
            return Err(ToolError::InvalidArguments {
                tool: "shell.run".into(),
                message: "argv[0] must name an executable".into(),
            });
        }
        let managed = if is_ripgrep_name(requested) {
            managed_ripgrep().map_err(|message| ToolError::Denied(message.into()))?
        } else {
            None
        };
        if let Some(ref executable) = managed
            && (danger_full_access || self.executables.contains(executable))
        {
            return Ok(executable.clone());
        }
        if danger_full_access {
            return ambient_executable(requested).ok_or_else(|| {
                ToolError::Denied(format!(
                    "executable {requested} was not found at an absolute path or on ambient PATH"
                ))
            });
        }
        let requested_path = Path::new(requested);
        if requested_path.is_absolute() {
            let selected_roots = self.selected_plugin_roots(context);
            if selected_roots
                .iter()
                .any(|root| requested_path.starts_with(root))
            {
                let executable = canonical_executable(requested_path).ok_or_else(|| {
                    ToolError::Denied(format!("plugin executable {requested} is not executable"))
                })?;
                if selected_roots
                    .iter()
                    .any(|root| executable.starts_with(root))
                {
                    return Ok(executable);
                }
                return Err(ToolError::Denied(format!(
                    "plugin executable {requested} escapes its selected plugin root"
                )));
            }
        }
        let matches = self
            .executables
            .iter()
            .filter(|candidate| {
                candidate == &requested_path
                    || granted_executable_name_matches(candidate, requested_path)
            })
            .collect::<Vec<_>>();
        match matches.as_slice() {
            [executable] => Ok((*executable).clone()),
            [] => Err(ToolError::Denied(if managed.is_some() {
                "managed ripgrep is installed but this sandbox does not grant its exact executable path"
                    .into()
            } else {
                format!("executable {requested} is not explicitly configured")
            })),
            _ => Err(ToolError::Denied(format!(
                "executable name {requested} is ambiguous; use its configured absolute path"
            ))),
        }
    }

    pub(super) fn selected_plugin_roots(&self, context: &ExecutionContext) -> Vec<PathBuf> {
        let roots = active_plugin_catalog().map(|catalog| catalog.skill_roots());
        let roots = roots.as_ref().unwrap_or(&self.plugin_skill_roots);
        context
            .skill_ids
            .iter()
            .filter_map(|skill_id| roots.get(skill_id).cloned())
            .collect()
    }

    pub(super) fn model_read_path(
        &self,
        input: &str,
        context: &ExecutionContext,
        ambient: bool,
    ) -> Result<PathBuf, ToolError> {
        if ambient || !Path::new(input).is_absolute() {
            return model_resource_path(&self.workspace, input, ambient);
        }
        let path = PathBuf::from(input);
        if self
            .selected_plugin_roots(context)
            .iter()
            .any(|root| path.starts_with(root))
        {
            Ok(path)
        } else {
            Err(ToolError::Denied(
                "absolute path is not within a selected Agent Plugin".into(),
            ))
        }
    }

    pub(super) fn display_read_path(
        &self,
        path: &Path,
        context: &ExecutionContext,
        ambient: bool,
    ) -> Result<String, ToolError> {
        if !ambient
            && self
                .selected_plugin_roots(context)
                .iter()
                .any(|root| path.starts_with(root))
        {
            Ok(path.display().to_string())
        } else {
            display_resource_path(&self.workspace, path, ambient)
        }
    }

    pub(super) fn git_executable(&self, danger_full_access: bool) -> Result<PathBuf, ToolError> {
        if danger_full_access {
            return ambient_executable("git")
                .ok_or_else(|| ToolError::Denied("Git is unavailable on ambient PATH".into()));
        }
        let matches = self
            .executables
            .iter()
            .filter(|candidate| {
                candidate
                    .file_stem()
                    .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case("git"))
            })
            .collect::<Vec<_>>();
        match matches.as_slice() {
            [executable] => Ok((*executable).clone()),
            [] => Err(ToolError::Denied(
                "Git tools require one explicitly configured git executable".into(),
            )),
            _ => Err(ToolError::Denied(
                "multiple git executables are configured; keep one exact identity".into(),
            )),
        }
    }

    pub(super) fn shell_executable(&self, danger_full_access: bool) -> Result<PathBuf, ToolError> {
        if danger_full_access {
            for variable in ["SHELL", "COMSPEC"] {
                if let Some(shell) = std::env::var_os(variable)
                    && let Some(shell) = shell.to_str()
                    && is_shell_wrapper(shell)
                    && let Some(shell) = ambient_executable(shell)
                {
                    return Ok(shell);
                }
            }
            return resolve_platform_shell().map_err(|error| ToolError::Failed(error.to_string()));
        }
        let matches = self
            .executables
            .iter()
            .filter(|candidate| candidate.to_str().is_some_and(is_shell_wrapper))
            .collect::<Vec<_>>();
        match matches.as_slice() {
            [executable] => Ok((*executable).clone()),
            [] => Err(ToolError::Denied(
                "command mode requires workspace-development or one explicit shell executable"
                    .into(),
            )),
            _ => Err(ToolError::Denied(
                "multiple shell executables are configured; keep one exact shell identity".into(),
            )),
        }
    }

    pub(super) fn sanitized_command_path(&self) -> Result<String, ToolError> {
        const MAX_ROOTS: usize = 64;
        let mut roots = std::env::var_os("PATH")
            .map(|path| {
                std::env::split_paths(&path)
                    .filter(|path| path.is_absolute())
                    .filter_map(|path| fs::canonicalize(path).ok())
                    .filter(|path| path.is_dir() && !path.starts_with(&self.workspace))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        roots.extend(
            self.executables
                .iter()
                .filter_map(|path| path.parent())
                .filter_map(|path| fs::canonicalize(path).ok()),
        );
        roots.sort();
        roots.dedup();
        roots.truncate(MAX_ROOTS);
        prioritize_granted_managed_ripgrep(&mut roots, &self.executables, managed_ripgrep())?;
        std::env::join_paths(roots)
            .map(|path| path.to_string_lossy().into_owned())
            .map_err(|error| ToolError::Failed(format!("cannot construct sanitized PATH: {error}")))
    }

    pub(super) async fn execute_process_tool(
        &self,
        call: &ToolCall,
        context: ExecutionContext,
        action: &str,
        executable: PathBuf,
        spec: ProcessSpec,
    ) -> Result<ProcessToolOutput, ToolError> {
        let cwd = spec.cwd.clone();
        let args = spec.args.clone();
        let mut request = effect_request(
            model_actor(call, &context),
            action,
            executable.display().to_string(),
            serde_json::to_value(spec).map_err(|error| ToolError::Failed(error.to_string()))?,
        );
        request.capabilities = vec![action.into()];
        if action == "shell.run" {
            request.command_intent = Some(command_intent(call)?);
        }
        request.context = context;
        let result = self
            .gateway
            .execute(
                request,
                self.process
                    .as_deref()
                    .ok_or_else(|| ToolError::Failed("process adapter is unavailable".into()))?,
            )
            .await
            .map_err(tool_gateway_error)?;
        let value: Value = serde_json::from_slice(&result.bytes)
            .map_err(|error| ToolError::Failed(format!("invalid process result: {error}")))?;
        let decode = |field: &str| -> Result<String, ToolError> {
            let encoded = value.get(field).and_then(Value::as_str).ok_or_else(|| {
                ToolError::Failed(format!("process result field {field} is absent"))
            })?;
            let bytes = BASE64
                .decode(encoded)
                .map_err(|error| ToolError::Failed(format!("invalid process output: {error}")))?;
            Ok(String::from_utf8_lossy(&bytes).into_owned())
        };
        let exit_code = value
            .get("exit_code")
            .and_then(Value::as_i64)
            .and_then(|code| i32::try_from(code).ok())
            .unwrap_or(-1);
        Ok(ProcessToolOutput {
            executable,
            cwd,
            args,
            stdout: decode("stdout_base64")?,
            stderr: decode("stderr_base64")?,
            exit_code,
            truncated: value
                .get("output_truncated")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            observed_origins: value
                .get("observed_origins")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .take(64)
                .map(str::to_owned)
                .collect(),
        })
    }
}

fn prioritize_granted_managed_ripgrep(
    roots: &mut Vec<PathBuf>,
    executables: &[PathBuf],
    managed: Result<Option<PathBuf>, &'static str>,
) -> Result<(), ToolError> {
    let Some(ripgrep) = managed.map_err(|message| ToolError::Denied(message.into()))? else {
        return Ok(());
    };
    if executables.contains(&ripgrep) {
        let directory = ripgrep.parent().ok_or_else(|| {
            ToolError::Denied("managed ripgrep path is invalid; reinstall Colossus".into())
        })?;
        roots.retain(|root| root != directory);
        roots.insert(0, directory.to_path_buf());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn bare_git_argv_names_only_match_the_granted_native_image() {
        let executable = Path::new(r"C:\tools\git.exe");
        for name in ["git", "GIT", "Git.EXE"] {
            assert!(granted_executable_name_matches(executable, Path::new(name)));
            assert!(!granted_executable_name_matches(
                Path::new(r"C:\tools\git.cmd"),
                Path::new(name)
            ));
        }
        assert!(!granted_executable_name_matches(
            executable,
            Path::new(r".\git")
        ));
        assert!(!granted_executable_name_matches(
            executable,
            Path::new(r"C:\other\git.exe")
        ));
    }

    #[test]
    fn damaged_managed_ripgrep_rejects_isolated_command_path() {
        let ambient = tempfile::tempdir().expect("ambient path");
        let mut roots = vec![ambient.path().to_path_buf()];

        let error = prioritize_granted_managed_ripgrep(
            &mut roots,
            &[],
            Err("managed ripgrep is missing; reinstall Colossus"),
        )
        .expect_err("damaged managed tool must stop command execution");
        assert!(
            matches!(error, ToolError::Denied(message) if message.contains("reinstall Colossus"))
        );
        assert_eq!(roots, [ambient.path()]);
    }

    #[test]
    fn granted_managed_ripgrep_precedes_ambient_command_roots() {
        let managed = tempfile::tempdir().expect("managed path");
        let ambient = tempfile::tempdir().expect("ambient path");
        let ripgrep = managed.path().join("rg");
        let granted_executables = vec![ripgrep.clone()];
        let mut roots = vec![ambient.path().to_path_buf(), managed.path().to_path_buf()];

        prioritize_granted_managed_ripgrep(&mut roots, &granted_executables, Ok(Some(ripgrep)))
            .expect("managed PATH");
        assert_eq!(roots, [managed.path(), ambient.path()]);
    }
}
