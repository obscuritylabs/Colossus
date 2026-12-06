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

pub(super) fn help() -> Value {
    json!({
        "command": {"op":"workspace","argv":["git","--version"],"justification":"Check the installed Git version."},
        "javascript": {"op":"workspace","code":"const r = await workspace.exec({argv:['git','--version'], justification:'Check the installed Git version.'}); return r.stdout;"},
        "exec": "Use exactly one of command (shell syntax) or argv (executable and arguments) plus justification. Commands finish in the foreground. Result: stdout, stderr, exit_code and truncated, with bounded previews. Save a long report in a workspace file.",
        "files": "workspace.readText(path) reads text. workspace.writeText(path, content, mode) creates, overwrites or appends with mode create (default), overwrite or append. These helpers require eligible filesystem.read or filesystem.write; files persist across workspace cells in this run. Ordinary tools.call can read authorized project inputs or publish selected results.",
        "target": "The default target is isolated. Set target:'host' on the outer workspace call only when the runtime permits host execution. Each workspace operation uses the run's ordinary policy."
    })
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
                let result = self.call("shell.run".into(), arguments, target).await?;
                process_preview(&result)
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
