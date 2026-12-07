use super::*;

impl GatewayToolExecutor {
    pub(super) async fn execute_filesystem(
        &self,
        call: ToolCall,
        context: ExecutionContext,
    ) -> Result<ToolResult, ToolError> {
        let workspace = self.workspace_action(&call, &context)?;
        let run_root = workspace.as_ref().and_then(|action| action.root());
        let exit_code = 0;
        let output = match call.name.as_str() {
            "echo" => bounded_tool_text(required_tool_string(&call, "text")?, 32_768),
            "filesystem.list" => {
                let input = optional_tool_string(&call, "path")?.unwrap_or(".");
                let ambient = self.danger_full_access(&context);
                let path = self.model_read_path(input, &context, ambient)?;
                let mut request = effect_request(
                    model_actor(&call, &context),
                    "filesystem.list",
                    path.display().to_string(),
                    json!({}),
                );
                request.capabilities = vec!["filesystem.list".into()];
                request.context = context.clone();
                let result = self
                    .gateway
                    .execute(request, self.filesystem.as_ref())
                    .await
                    .map_err(tool_gateway_error)?;
                let value: Value = serde_json::from_slice(&result.bytes)
                    .map_err(|error| ToolError::Failed(error.to_string()))?;
                let entries = value
                    .get("entries")
                    .and_then(Value::as_array)
                    .ok_or_else(|| {
                        ToolError::Failed("filesystem.list returned invalid JSON".into())
                    })?;
                let entries = entries
                    .iter()
                    .filter(|entry| {
                        ambient
                            || !entry
                                .get("name")
                                .and_then(Value::as_str)
                                .is_some_and(|name| matches!(name, ".colossus" | ".git"))
                    })
                    .map(|entry| {
                        let mut entry = entry.clone();
                        let name = entry.get("name").and_then(Value::as_str).ok_or_else(|| {
                            ToolError::Failed("filesystem.list entry name is absent".into())
                        })?;
                        entry["path"] = Value::String(display_resource_path(
                            &self.workspace,
                            &path.join(name),
                            ambient,
                        )?);
                        Ok(entry)
                    })
                    .collect::<Result<Vec<_>, ToolError>>()?;
                serde_json::to_string(&json!({
                        "root": self.display_read_path(&path, &context, ambient)?,
                    "entries": entries,
                }))
                .map_err(|error| ToolError::Failed(error.to_string()))?
            }
            "filesystem.read" => {
                let ambient = self.danger_full_access(&context);
                let input = required_tool_string(&call, "path")?;
                let path = if let Some(root) = run_root {
                    run_file_path(root, input)?
                } else {
                    self.model_read_path(input, &context, ambient)?
                };
                let mut request = effect_request(
                    model_actor(&call, &context),
                    "filesystem.read",
                    path.display().to_string(),
                    json!({"path": path}),
                );
                request.capabilities = vec!["filesystem.read".into()];
                request.context = context.clone();
                let result = self
                    .execute_workspace_effect(request, self.filesystem.as_ref(), workspace.as_ref())
                    .await?;
                let text = String::from_utf8(result.bytes)
                    .map_err(|_| ToolError::Failed("filesystem.read returned non-UTF-8".into()))?;
                if context.code_cell.is_some() {
                    // The cell broker marks oversized results as omitted. A truncated
                    // prefix would otherwise look like the complete contents.
                    text
                } else {
                    bounded_tool_text(&text, 1024 * 1024)
                }
            }
            "filesystem.search" => {
                let input = optional_tool_string(&call, "path")?.unwrap_or(".");
                let ambient = self.danger_full_access(&context);
                let path = self.model_read_path(input, &context, ambient)?;
                let workspace_scoped = fs::canonicalize(&path)
                    .is_ok_and(|resolved| resolved.starts_with(&self.workspace));
                let content = json!({
                    "pattern": required_tool_string(&call, "pattern")?,
                    "glob": optional_tool_string(&call, "glob")?,
                    "regex": optional_tool_bool(&call, "regex")?.unwrap_or(true),
                    "case_sensitive": optional_tool_bool(&call, "case_sensitive")?.unwrap_or(true),
                    "max_matches": optional_tool_u64(&call, "max_matches")?.unwrap_or(100),
                    "workspace_scoped": workspace_scoped,
                });
                let mut request = effect_request(
                    model_actor(&call, &context),
                    "filesystem.search",
                    path.display().to_string(),
                    content,
                );
                request.capabilities = vec!["filesystem.search".into()];
                request.context = context.clone();
                let result = self
                    .gateway
                    .execute(request, self.filesystem.as_ref())
                    .await
                    .map_err(tool_gateway_error)?;
                let mut value: Value = serde_json::from_slice(&result.bytes)
                    .map_err(|error| ToolError::Failed(error.to_string()))?;
                let matches = value
                    .get_mut("matches")
                    .and_then(Value::as_array_mut)
                    .ok_or_else(|| {
                        ToolError::Failed("filesystem.search returned invalid JSON".into())
                    })?;
                for matched in matches {
                    let relative = matched
                        .get("path")
                        .and_then(Value::as_str)
                        .ok_or_else(|| ToolError::Failed("search match path is absent".into()))?;
                    matched["path"] = Value::String(display_resource_path(
                        &self.workspace,
                        &path.join(relative),
                        ambient,
                    )?);
                }
                serde_json::to_string(&value)
                    .map_err(|error| ToolError::Failed(error.to_string()))?
            }
            "filesystem.write" => {
                let ambient = self.danger_full_access(&context);
                let input = required_tool_string(&call, "path")?;
                let path = if let Some(root) = run_root {
                    run_file_path(root, input)?
                } else {
                    model_resource_path(&self.workspace, input, ambient)?
                };
                let display_path =
                    display_resource_path(run_root.unwrap_or(&self.workspace), &path, ambient)?;
                self.execute_filesystem_mutation(
                    &call,
                    context,
                    path,
                    json!({
                        "operation": "write",
                        "display_path": display_path,
                        "text": required_tool_string(&call, "content")?,
                        "mode": required_tool_string(&call, "mode")?,
                    }),
                    workspace.as_ref(),
                )
                .await?
            }
            "filesystem.replace" => {
                let ambient = self.danger_full_access(&context);
                let path = model_resource_path(
                    &self.workspace,
                    required_tool_string(&call, "path")?,
                    ambient,
                )?;
                let display_path = display_resource_path(&self.workspace, &path, ambient)?;
                self.execute_filesystem_mutation(
                    &call,
                    context,
                    path,
                    json!({
                        "operation": "replace",
                        "display_path": display_path,
                        "old": required_tool_string(&call, "old")?,
                        "new": required_tool_string(&call, "new")?,
                        "replace_all": optional_tool_bool(&call, "replace_all")?.unwrap_or(false),
                    }),
                    None,
                )
                .await?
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

/// Preserve the lexical child path for no-follow opens at permit consumption.
pub(super) fn run_file_path(root: &Path, input: &str) -> Result<PathBuf, ToolError> {
    let relative = Path::new(input);
    if relative.as_os_str().is_empty()
        || relative.file_name().is_none()
        || input.contains('\0')
        || relative
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
    {
        return Err(ToolError::Denied(
            "Code Mode files require a relative path within the run workspace".into(),
        ));
    }
    #[cfg(windows)]
    for part in relative.iter() {
        let text = part.to_string_lossy();
        if text.contains(':')
            || text.ends_with(['.', ' '])
            || colossus_windows_native::is_dos_device_name(part)
        {
            return Err(ToolError::Denied("invalid Code Mode file name".into()));
        }
    }
    Ok(root.join(relative))
}
