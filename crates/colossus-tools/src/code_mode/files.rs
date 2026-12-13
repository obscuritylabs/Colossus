//! Single-operation workspace envelopes use the same payloads as the JS driver.
use super::*;

const PATH_LIMIT: usize = 4096;

/// Advertise only actions backed by the current run's file grants.
pub fn add_workspace_files(
    cell: &mut ModelToolDefinition,
    eligible: &[ModelToolDefinition],
    target: CodeWorkspaceTarget,
) {
    let has = |name| eligible.iter().any(|tool| tool.name == name);
    let read = has("filesystem.read");
    let write = has("filesystem.write");
    if !read && !write {
        return;
    }
    let mut actions = Vec::new();
    let path = json!({"type":"string","minLength":1,"maxLength":PATH_LIMIT});
    let mut properties = json!({"path":path});
    if read {
        actions.push("readText");
    }
    if write {
        actions.push("writeText");
        properties["content"] = json!({"type":"string","maxLength":WORKSPACE_INPUT_BYTES});
        properties["mode"] = json!({"type":"string","enum":["create","overwrite","append"]});
    }
    if read && write && target == CodeWorkspaceTarget::Isolated {
        actions.extend(["importFile", "exportFile"]);
        properties["from"] = path.clone();
        properties["to"] = path;
    }
    properties["action"] = json!({"type":"string","enum":actions});
    cell.input_schema["properties"]["file"] = json!({
        "type":"object","additionalProperties":false,"required":["action"],
        "properties":properties,
        "description":"Single op:workspace action without JS or command. readText takes path and returns {text}. writeText takes path and literal content. Transfers take from and to. Writes default to create. Append is only for writeText. Project overwrite requires an unchanged imported or previously published destination."
    });
}

pub(super) fn valid(file: &Value, target: CodeWorkspaceTarget) -> bool {
    let Some(fields) = file.as_object() else {
        return false;
    };
    let only = |names: &[&str]| fields.keys().all(|key| names.contains(&key.as_str()));
    let path = |key: &str| {
        file[key]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty() && s.len() <= PATH_LIMIT && !s.contains('\0'))
    };
    let mode = fields.get("mode").map_or(Some("create"), Value::as_str);
    match file["action"].as_str() {
        Some("readText") => only(&["action", "path"]) && path("path"),
        Some("writeText") => {
            only(&["action", "path", "content", "mode"])
                && path("path")
                && file["content"]
                    .as_str()
                    .is_some_and(|s| s.len() <= WORKSPACE_INPUT_BYTES)
                && matches!(mode, Some("create" | "overwrite" | "append"))
        }
        Some("importFile" | "exportFile") => {
            target == CodeWorkspaceTarget::Isolated
                && only(&["action", "from", "to", "mode"])
                && path("from")
                && path("to")
                && matches!(mode, Some("create" | "overwrite"))
        }
        _ => false,
    }
}
