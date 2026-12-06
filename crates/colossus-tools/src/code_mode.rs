use super::*;

/// Model-visible invocation of a bounded JavaScript cell.
pub const CODE_EXEC: &str = "code.exec";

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
