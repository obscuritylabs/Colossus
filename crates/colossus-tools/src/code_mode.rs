use super::*;
use colossus_contracts::CodeWorkspaceTarget;

mod files;
pub use files::add_workspace_files;

/// Model-visible invocation of a bounded JavaScript cell.
pub const CODE_EXEC: &str = "code.exec";

const WORKSPACE_INPUT_COUNT: usize = 16;
const WORKSPACE_INPUT_BYTES: usize = 65_536;
const WORKSPACE_INPUT_ENVELOPE_BYTES: usize = 96 * 1024;

fn source_schema() -> Value {
    json!({"type": "string", "minLength": 1, "maxLength": 65536})
}

/// Provider-neutral outer tool. Its declaration carries no child-tool authority.
pub fn code_mode_definition() -> ModelToolDefinition {
    ModelToolDefinition {
        name: CODE_EXEC.into(),
        description: concat!(
            "Run JavaScript to completion with {\"code\":\"const r = await tools.call(name, args); return r.output;\"}. ",
            "Call eligible names with argument objects. Each result has {output: string, exit_code, images}. File text is r.output. Combine calls and return only what you need. ",
            "No console.log, Node.js require, fs, or imports. ",
            "Discover names with `return await tools.search('read')`; inspect input_schema with `return await tools.describe(name)`."
        ).into(),
        input_schema: json!({
            "type": "object", "additionalProperties": false, "required": ["code"],
            "properties": {"code": source_schema()}
        }),
    }
}

/// Validate the exact cell envelope without quoting untrusted source in diagnostics.
pub fn validate_code_mode_call(call: &ToolCall) -> Result<(), ToolError> {
    if call.name != CODE_EXEC {
        return Err(ToolError::Unknown(call.name.clone()));
    }
    if call
        .arguments
        .as_object()
        .is_some_and(|object| object.len() == 1)
        && call
            .arguments
            .get("code")
            .and_then(Value::as_str)
            .is_some_and(|source| !source.trim().is_empty() && source.len() <= 65_536)
    {
        return Ok(());
    }
    Err(ToolError::InvalidArguments {
        tool: CODE_EXEC.into(),
        message: "expected one nonempty code string of at most 65536 UTF-8 bytes".into(),
    })
}

/// Caller-selected cell lifecycle operation accepted by the full agent harness.
pub enum CodeCellRequest<'a> {
    /// Execute a new cell to completion within the current tool call.
    Execute(&'a str),
    /// Start an isolated cell and return its run-owned identifier.
    Start(&'a str),
    /// Pump pending host operations until the worker settles or yields.
    Wait(&'a str, u64),
    /// Dispose of an outstanding cell without dispatching more effects.
    Cancel(&'a str),
    /// Execute in the run workspace through authorized child tools.
    Workspace(WorkspaceCellRequest),
}

/// Validated foreground workspace input. The selected target is supplied by the
/// run owner on each workspace child operation, never by guest JavaScript.
pub struct WorkspaceCellRequest {
    /// Runtime authority for workspace-scoped children.
    pub target: CodeWorkspaceTarget,
    /// JavaScript source (string) or a single foreground command or file operation.
    pub input: Value,
    /// Literal text provided separately from the JavaScript source.
    pub inputs: Option<Value>,
}

/// Full agent declaration. Single-shot Research selection uses its own narrower schema.
pub fn agent_code_mode_definition() -> ModelToolDefinition {
    let mut tool = code_mode_definition();
    tool.description.push_str(" For background cells, scratch or images: `return await tools.describe('code.exec')`. For a running cell send {op:'wait',cell_id} or {op:'cancel',cell_id}.");
    tool.input_schema = json!({"type":"object", "additionalProperties":false, "properties":{
        "op":{"type":"string","enum":["start","wait","cancel"]},
        "code":source_schema(),
        "cell_id":{"type":"string","minLength":36,"maxLength":36},
        "wait_ms":{"type":"integer","minimum":1,"maximum":30000}
    }});
    tool
}

/// Extend the existing evaluator declaration only when shell.run is eligible.
pub fn add_workspace_cell_definition(tool: &mut ModelToolDefinition) {
    tool.description.push_str(" To run OS commands in a persistent run workspace send {op:'workspace',argv:[...],justification:'...'}. Use {op:'workspace',code:'...'} for workspace.exec, readText and writeText. See tools.describe('code.exec') for staging files and host access.");
    workspace_properties(tool);
}

fn workspace_properties(tool: &mut ModelToolDefinition) {
    let properties = &mut tool.input_schema["properties"];
    properties["op"]["enum"] = json!(["start", "wait", "cancel", "workspace"]);
    properties["target"] = json!({"type":"string","enum":["isolated","host"]});
    properties["command"] = json!({"type":"string","minLength":1,"maxLength":65536});
    properties["argv"] = json!({"type":"array","minItems":1,"maxItems":256,"items":{"type":"string","maxLength":65536}});
    properties["justification"] = json!({"type":"string","minLength":1,"maxLength":512});
}

/// Advertise the single OS boundary the run owner can actually service.
pub fn add_scoped_workspace_definition(
    tool: &mut ModelToolDefinition,
    target: CodeWorkspaceTarget,
) {
    add_scoped_workspace_schema(tool, target);
    let example = match target {
        CodeWorkspaceTarget::Isolated => "{op:'workspace',argv:[...],justification:'...'}",
        CodeWorkspaceTarget::Host => {
            "{op:'workspace',target:'host',argv:[...],justification:'...'}"
        }
    };
    tool.description.push_str(&format!(" Run an OS command with {example}. For available workspace operations and limits return await tools.describe('code.exec')."));
}

/// Add the workspace operation with exactly the placement offered by the runtime.
pub fn add_scoped_workspace_schema(tool: &mut ModelToolDefinition, target: CodeWorkspaceTarget) {
    workspace_properties(tool);
    tool.input_schema["properties"]["target"]["enum"] = json!([target]);
    if target == CodeWorkspaceTarget::Host {
        tool.input_schema["properties"]["target"]["description"] =
            json!("Required for host execution. Specify host explicitly.");
    } else {
        tool.input_schema["properties"]["network"] = json!({"type":"boolean","description":"Request the configured network destinations for this isolated command. Defaults to offline."});
    }
}

/// Advertise literal text arguments for scoped workspace JavaScript.
pub fn add_workspace_text_inputs(tool: &mut ModelToolDefinition) {
    tool.input_schema["properties"]["inputs"] = json!({
        "type": "array",
        "minItems": 1,
        "maxItems": WORKSPACE_INPUT_COUNT,
        "items": {"type": "string", "maxLength": WORKSPACE_INPUT_BYTES},
        "description": "Literal text for workspace JavaScript, limited to 65536 UTF-8 bytes across the array and 98304 JSON bytes for the full call. Read values as workspace.inputs[0], workspace.inputs[1], and so on."
    });
}

/// Validate foreground-only execution arguments before planning a workspace
/// child. The ordinary registered shell schema and policy are also checked.
pub fn validate_workspace_exec(arguments: &Value) -> Result<(), ToolError> {
    let invalid = || ToolError::InvalidArguments {
        tool: CODE_EXEC.into(),
        message:
            "workspace.exec requires exactly one of command or argv and a nonempty justification"
                .into(),
    };
    let args = arguments.as_object().ok_or_else(invalid)?;
    if args
        .keys()
        .any(|k| !matches!(k.as_str(), "command" | "argv" | "justification" | "network"))
        || args.get("network").is_some_and(|value| !value.is_boolean())
        || !args
            .get("justification")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty() && s.chars().count() <= 512)
    {
        return Err(invalid());
    }
    match (args.get("command"), args.get("argv")) {
        (Some(Value::String(s)), None) if !s.trim().is_empty() && s.len() <= 65_536 => Ok(()),
        (None, Some(Value::Array(a)))
            if (1..=256).contains(&a.len())
                && a.first()
                    .and_then(Value::as_str)
                    .is_some_and(|s| !s.trim().is_empty())
                && a.iter().all(Value::is_string)
                && a.iter()
                    .filter_map(Value::as_str)
                    .map(str::len)
                    .sum::<usize>()
                    <= 65_536 =>
        {
            Ok(())
        }
        _ => Err(invalid()),
    }
}

fn workspace_request(
    args: &serde_json::Map<String, Value>,
) -> Result<CodeCellRequest<'_>, ToolError> {
    let invalid = || ToolError::InvalidArguments {
        tool: CODE_EXEC.into(),
        message: "workspace requires code, a file operation or a command with justification".into(),
    };
    let target = match args.get("target") {
        None => CodeWorkspaceTarget::Isolated,
        Some(Value::String(t)) if t == "isolated" => CodeWorkspaceTarget::Isolated,
        Some(Value::String(t)) if t == "host" => CodeWorkspaceTarget::Host,
        _ => return Err(invalid()),
    };
    let inputs = args.get("inputs");
    let input = if let Some(file) = args.get("file") {
        if args
            .keys()
            .any(|k| !matches!(k.as_str(), "op" | "file" | "target"))
            || !serde_json::to_vec(args)
                .is_ok_and(|encoded| encoded.len() <= WORKSPACE_INPUT_ENVELOPE_BYTES)
            || !files::valid(file, target)
        {
            return Err(invalid());
        }
        json!({"file": file})
    } else if let Some(source) = args.get("code") {
        if args
            .keys()
            .any(|key| !matches!(key.as_str(), "op" | "code" | "target" | "inputs"))
            || !source
                .as_str()
                .is_some_and(|s| !s.trim().is_empty() && s.len() <= 65_536)
        {
            return Err(invalid());
        }
        if let Some(inputs) = inputs {
            let valid = inputs.as_array().is_some_and(|items| {
                (1..=WORKSPACE_INPUT_COUNT).contains(&items.len())
                    && items.iter().all(Value::is_string)
                    && items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::len)
                        .sum::<usize>()
                        <= WORKSPACE_INPUT_BYTES
            });
            if !valid {
                return Err(ToolError::InvalidArguments {
                    tool: CODE_EXEC.into(),
                    message: "workspace inputs require 1 to 16 strings totaling at most 65536 UTF-8 bytes".into(),
                });
            }
            // Some providers retain multiple copies of a tool call for exact replay.
            if !serde_json::to_vec(args)
                .is_ok_and(|encoded| encoded.len() <= WORKSPACE_INPUT_ENVELOPE_BYTES)
            {
                return Err(ToolError::InvalidArguments {
                    tool: CODE_EXEC.into(),
                    message: "a workspace call with inputs must fit in 98304 JSON bytes".into(),
                });
            }
        }
        source.clone()
    } else {
        if args.keys().any(|key| {
            !matches!(
                key.as_str(),
                "op" | "target" | "command" | "argv" | "justification" | "network"
            )
        }) || (target == CodeWorkspaceTarget::Host && args.contains_key("network"))
        {
            return Err(invalid());
        }
        let input = Value::Object(
            args.iter()
                .filter(|(k, _)| k.as_str() != "op" && k.as_str() != "target")
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        );
        validate_workspace_exec(&input)?;
        input
    };
    Ok(CodeCellRequest::Workspace(WorkspaceCellRequest {
        target,
        input,
        inputs: inputs.cloned(),
    }))
}

/// Validate the actual argument combination before spawning, polling, or cancelling a worker.
pub fn code_cell_request(call: &ToolCall) -> Result<CodeCellRequest<'_>, ToolError> {
    let invalid = || {
        ToolError::InvalidArguments {
        tool: CODE_EXEC.into(),
            message: "invalid code.exec arguments. Use the code.exec declaration for cell and workspace operations available on this turn".into(),
    }
    };
    if call.name != CODE_EXEC {
        return Err(ToolError::Unknown(call.name.clone()));
    }
    let args = call.arguments.as_object().ok_or_else(invalid)?;
    let code = || {
        args.get("code")
            .and_then(Value::as_str)
            .filter(|code| !code.trim().is_empty() && code.len() <= 65_536)
            .ok_or_else(invalid)
    };
    let id = || {
        args.get("cell_id")
            .and_then(Value::as_str)
            .filter(|id| id.len() == 36)
            .ok_or_else(invalid)
    };
    match args.get("op") {
        Some(op) if op == "workspace" => workspace_request(args),
        None if args.len() == 1 => Ok(CodeCellRequest::Execute(code()?)),
        Some(op) if op == "start" && args.len() == 2 => Ok(CodeCellRequest::Start(code()?)),
        Some(op) if op == "cancel" && args.len() == 2 => Ok(CodeCellRequest::Cancel(id()?)),
        Some(op) if op == "wait" && args.len() == 2 => Ok(CodeCellRequest::Wait(id()?, 30_000)),
        Some(op) if op == "wait" && args.len() == 3 => {
            let ms = args
                .get("wait_ms")
                .and_then(Value::as_u64)
                .filter(|ms| (1..=30_000).contains(ms))
                .ok_or_else(invalid)?;
            Ok(CodeCellRequest::Wait(id()?, ms))
        }
        _ => Err(invalid()),
    }
}
