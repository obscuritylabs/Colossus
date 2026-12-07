//! Foreground OS work through the run owner's existing tool broker.

use super::*;
use colossus_tools::WorkspaceCellRequest;

// The same driver works with both current and earlier hosted evaluators. The
// separately bounded input preserves the evaluator's full 64 KiB source limit.
pub(super) const DRIVER: &str = include_str!("workspace.js");
const PREFIX: &str = "@colossus/workspace.";
const STREAM_PREVIEW_BYTES: usize = 4096;

pub(super) fn available(eligible: &[ModelToolDefinition]) -> bool {
    eligible.iter().any(|tool| tool.name == "shell.run")
}

pub(super) struct WorkspaceState {
    target: CodeWorkspaceTarget,
    input: Option<Value>,
}

impl From<WorkspaceCellRequest> for WorkspaceState {
    fn from(request: WorkspaceCellRequest) -> Self {
        Self {
            target: request.target,
            input: Some(request.input),
        }
    }
}

pub(super) fn help(offered: OfferedWorkspace, eligible: &[ModelToolDefinition]) -> Value {
    let target = offered.target;
    let mut help = json!({
        "command": {"op":"workspace","command":"echo workspace-ready","justification":"Check the workspace shell."},
        "javascript": {"op":"workspace","code":"const r = await workspace.exec({command:'echo workspace-ready', justification:'Check the workspace shell.'}); return r.stdout;"},
        "exec": "Use exactly one of command (shell syntax) or argv (executable and arguments) plus justification. Commands finish in the foreground. Result: stdout, stderr, exit_code and truncated, with bounded previews. Save a long report in a workspace file.",
        "target": target
    });
    let read = eligible.iter().any(|tool| tool.name == "filesystem.read");
    let write = eligible.iter().any(|tool| tool.name == "filesystem.write");
    if read {
        help["readText"] = json!("workspace.readText(path) reads complete small UTF-8 text.");
    }
    if write {
        help["writeText"] = json!(
            "workspace.writeText(path, content, mode) creates, overwrites or appends complete text. Mode defaults to create."
        );
    }
    if offered.transfer_and_network && read && write {
        help["max_transfer_bytes"] = json!(colossus_contracts::WORKSPACE_TRANSFER_LIMIT);
        help["transfer"] = json!(
            "workspace.importFile(projectPath, workspacePath, mode) and workspace.exportFile(workspacePath, projectPath, mode) copy complete binary or text files within policy bounds and return {bytes,sha256}. Mode defaults to create; use overwrite to replace."
        );
    }
    if target == CodeWorkspaceTarget::Host {
        help["command"]["target"] = json!("host");
        help["javascript"]["target"] = json!("host");
        help["placement"] = json!(
            "Set target:'host' explicitly on every workspace call. Relative paths resolve from the selected project."
        );
    } else {
        help["placement"] = json!(
            "Commands run offline in this run's isolated directory. Files persist across cells until the run ends."
        );
        if offered.transfer_and_network {
            help["network"] =
                json!("Pass network:true to workspace.exec to request configured destinations.");
        }
    }
    help
}

pub(super) fn receipt(bytes: &[u8]) -> Value {
    use sha2::{Digest, Sha256};
    json!({"bytes": bytes.len(), "sha256": hex::encode(Sha256::digest(bytes))})
}

impl CellBroker<'_, '_> {
    pub(super) async fn dispatch_cell_call(
        &mut self,
        name: String,
        arguments: Value,
    ) -> Result<Value, ToolError> {
        let Some(operation) = name.strip_prefix(PREFIX) else {
            if self.progress.workspace.is_some() && name.starts_with("shell.") {
                return Err(invalid(
                    "use workspace.exec for foreground workspace processes",
                ));
            }
            return self.call(name, arguments, None).await;
        };
        let Some(workspace) = &mut self.progress.workspace else {
            return Err(ToolError::Unknown("workspace operation unavailable".into()));
        };
        if !available(self.eligible) {
            return Err(ToolError::Denied("workspace execution unavailable".into()));
        }
        let target = Some(workspace.target);
        match operation {
            "input" if arguments.as_object().is_some_and(serde_json::Map::is_empty) => workspace
                .input
                .take()
                .ok_or_else(|| invalid("workspace input already consumed")),
            "exec" => {
                colossus_tools::validate_workspace_exec(&arguments)?;
                let mut arguments = arguments;
                let network = arguments
                    .as_object_mut()
                    .and_then(|args| args.remove("network"));
                if network.is_some()
                    && (target != Some(CodeWorkspaceTarget::Isolated)
                        || !self
                            .run
                            .workspace
                            .is_some_and(|offer| offer.transfer_and_network))
                {
                    return Err(invalid("network selection requires the isolated target"));
                }
                let result = self
                    .call_child(
                        "shell.run".into(),
                        arguments,
                        target,
                        ChildOperation::Process {
                            network: network == Some(Value::Bool(true)),
                        },
                    )
                    .await?;
                process_preview(&result)
            }
            "importFile" | "exportFile" => {
                if !self
                    .run
                    .workspace
                    .is_some_and(|offer| offer.transfer_and_network)
                {
                    return Err(invalid("workspace transfer was not offered on this turn"));
                }
                if !["filesystem.read", "filesystem.write"]
                    .iter()
                    .all(|name| self.eligible.iter().any(|tool| tool.name == *name))
                {
                    return Err(ToolError::Unknown(
                        "workspace transfer requires filesystem.read and filesystem.write".into(),
                    ));
                }
                let (Some(from), Some(to)) = (arguments["from"].as_str(), arguments["to"].as_str())
                else {
                    return Err(invalid(
                        "workspace transfer requires source and destination paths",
                    ));
                };
                let mode = arguments.get("mode").map_or(Some("create"), Value::as_str);
                if !matches!(mode, Some("create" | "overwrite")) || from.is_empty() || to.is_empty()
                {
                    return Err(invalid(
                        "workspace transfer requires paths and create or overwrite mode",
                    ));
                }
                let (source, destination) = if operation == "importFile" {
                    (None, target)
                } else {
                    (target, None)
                };
                let mut buffer = None;
                self.call_child(
                    "filesystem.read".into(),
                    json!({"path": from}),
                    source,
                    ChildOperation::Read(&mut buffer),
                )
                .await?;
                let bytes = buffer.ok_or_else(|| invalid("workspace input was not released"))?;
                let result = self
                    .call_child(
                        "filesystem.write".into(),
                        json!({"path":to, "content":"", "mode":mode}),
                        destination,
                        ChildOperation::Write(bytes),
                    )
                    .await?;
                serde_json::from_str(result["output"].as_str().unwrap_or_default())
                    .map_err(|_| invalid("missing workspace transfer receipt"))
            }
            "readText" => {
                let result = self
                    .call("filesystem.read".into(), arguments, target)
                    .await?;
                if result["exit_code"] != 0 || result["output_omitted"] == true {
                    return Err(ToolError::Failed(
                        "workspace text could not be read in full".into(),
                    ));
                }
                Ok(result["output"].clone())
            }
            "writeText" => {
                let result = self
                    .call("filesystem.write".into(), arguments, target)
                    .await?;
                if result["exit_code"] != 0 {
                    return Err(ToolError::Failed("workspace text write failed".into()));
                }
                Ok(json!({"exit_code":0}))
            }
            _ => Err(invalid("unknown workspace operation")),
        }
    }
}

fn process_preview(result: &Value) -> Result<Value, ToolError> {
    let exit = result["exit_code"]
        .as_i64()
        .ok_or_else(|| invalid("missing process exit code"))?;
    if result["output_omitted"] == true {
        return Ok(json!({"stdout":"","stderr":"","exit_code":exit,"truncated":true}));
    }
    let output: Value = serde_json::from_str(result["output"].as_str().unwrap_or_default())
        .map_err(|_| ToolError::Failed("unavailable workspace process output".into()))?;
    let mut truncated = output["truncated"].as_bool().unwrap_or(false);
    let mut stream = |name: &str| {
        let text = output[name]
            .as_str()
            .ok_or_else(|| ToolError::Failed("incomplete workspace process output".into()))?;
        let end = text.floor_char_boundary(STREAM_PREVIEW_BYTES.min(text.len()));
        truncated |= end < text.len();
        Ok::<_, ToolError>(&text[..end])
    };
    let stdout = stream("stdout")?;
    let stderr = stream("stderr")?;
    Ok(json!({"stdout":stdout,"stderr":stderr,"exit_code":exit,"truncated":truncated}))
}
