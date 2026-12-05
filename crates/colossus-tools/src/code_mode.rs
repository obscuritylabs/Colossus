use super::*;

/// Model-visible invocation of a bounded JavaScript cell.
pub const CODE_EXEC: &str = "code.exec";

fn source_schema() -> Value {
    json!({
        "type": "string", "minLength": 1, "maxLength": 65536,
        "description": "Async JavaScript function body. Use an explicit return to see its value. Example: return await tools.search('read')"
    })
}

/// Provider-neutral outer tool. Its declaration carries no child-tool authority.
pub fn code_mode_definition() -> ModelToolDefinition {
    ModelToolDefinition {
        name: CODE_EXEC.into(),
        description: concat!(
            "Run standard JavaScript in a fresh async function. Access workspace files and other external data only through the tools object. ",
            "Return a string or JSON value to see it on the next model turn. ",
            "Discover tools with {\"code\":\"return await tools.search('read')\"}. Each match has a name and description. ",
            "Copy the exact name from a match. To inspect it in the same cell, use ",
            "`const [match] = await tools.search('read'); return await tools.describe(match.name)`. ",
            "The description includes input_schema. Once you have the name and arguments, use ",
            "`const result = await tools.call(name, args); return result.output`. ",
            "For JSON text, use JSON.parse(result.output). Calls are sequential and retain ordinary authorization. ",
            "The result also has exit_code and images (cell-local handles). To select a released image, ",
            "return {colossus_image_handle: result.images[0], output: 'caption'}. ",
            "Use await store(key,value) and await load(key) for small JSON values across successful cells in this run."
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
}

/// Full agent declaration. Single-shot Research selection uses its own narrower schema.
pub fn agent_code_mode_definition() -> ModelToolDefinition {
    let mut tool = code_mode_definition();
    tool.description.push_str(" Send {code} to run to completion. For one background cell per run send {op:'start',code}, then {op:'wait',cell_id,wait_ms} until complete, or {op:'cancel',cell_id}. Wait dispatches pending host requests serially and settles any in-flight effect before yielding. Pure compute can progress between waits.");
    tool.input_schema = json!({"type":"object", "additionalProperties":false, "properties":{
        "op":{"type":"string","enum":["start","wait","cancel"]},
        "code":source_schema(),
        "cell_id":{"type":"string","minLength":36,"maxLength":36},
        "wait_ms":{"type":"integer","minimum":1,"maximum":30000}
    }});
    tool
}

/// Validate the actual argument combination before spawning, polling, or cancelling a worker.
pub fn code_cell_request(call: &ToolCall) -> Result<CodeCellRequest<'_>, ToolError> {
    let invalid = || {
        ToolError::InvalidArguments { tool: CODE_EXEC.into(), message:"expected {code}, {op:'start',code}, {op:'wait',cell_id,wait_ms?} or {op:'cancel',cell_id}".into() }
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
