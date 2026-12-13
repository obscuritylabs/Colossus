//! Trusted workspace scope for human approval. Never derive it from agent intent.

use crate::{EffectPhase, EffectRequest, Value, command_approval};
use colossus_contracts::{CodeWorkspaceTarget, WORKSPACE_TRANSFER_LIMIT};
use std::path::Path;

/// The ordinary local approval views can include prepared arguments. A transfer
/// instead contains policy-only file bytes, private paths and version bindings.
/// Use the separately projected summary for its review on every transport.
pub fn approval_display_fields(request: &EffectRequest) -> (&str, &Value) {
    if request.context.code_workspace_transfer {
        ("workspace file transfer", &Value::Null)
    } else {
        (&request.resource, &request.content)
    }
}

/// A fixed, bounded approval reason for a host-issued workspace operation.
/// The private request, network choice, exact paths and bytes are still bound
/// to the one-use approval and permit. This text is never an authorization.
pub fn workspace_approval_summary(request: &EffectRequest) -> Option<String> {
    let context = &request.context;
    if request.phase != EffectPhase::PreEffect
        || context.code_cell.as_ref()?.child_tool != request.action
    {
        return None;
    }
    if request.action == "shell.run" {
        return Some(match context.code_workspace? {
            CodeWorkspaceTarget::Host => {
                "Run on the host with the host's network access.".into()
            }
            CodeWorkspaceTarget::Isolated if context.code_workspace_network => {
                "Run in the isolated workspace. Access to configured network destinations requested."
                    .into()
            }
            CodeWorkspaceTarget::Isolated => "Run offline in the isolated workspace.".into(),
        });
    }
    if !context.code_workspace_transfer || request.content["operation"] != "workspace_transfer" {
        return None;
    }
    let location = match context.code_workspace {
        None => "project",
        Some(CodeWorkspaceTarget::Isolated) => "isolated workspace",
        Some(CodeWorkspaceTarget::Host) => "host workspace",
    };
    match request.action.as_str() {
        "filesystem.read" => Some(format!("Read a {location} file for transfer.")),
        "filesystem.write" => {
            let operation = match request.content["mode"].as_str()? {
                "create" => "Create",
                "overwrite" => "Replace",
                _ => return None,
            };
            let bytes = request.content["bytes"].as_u64()?;
            if bytes > WORKSPACE_TRANSFER_LIMIT as u64 {
                return None;
            }
            let name = relative_destination(request)
                .map_or_else(|| "[name withheld]".into(), |name| format!("\"{name}\""));
            Some(format!(
                "{operation} {location} file {name} ({bytes} bytes)."
            ))
        }
        _ => None,
    }
}

// Keep only unambiguous relative names that match the actual effect. In
// particular, native dialogs normalize whitespace and some clients render
// Markdown. Do not emit an absolute path, hidden control or partial name.
fn relative_destination(request: &EffectRequest) -> Option<&str> {
    let name = request.content["display_path"].as_str()?;
    let resource = Path::new(&request.resource);
    if name.len() > 512
        || !resource.is_absolute()
        || !resource.ends_with(name)
        || name.contains("  ")
        || !name.chars().all(|c| {
            c.is_alphanumeric()
                || matches!(c, '.' | '_' | '-' | '/' | ' ' | '(' | ')')
                || (cfg!(windows) && c == '\\')
        })
        || name
            .split(['/', '\\'])
            .any(|component| matches!(component, "" | "." | "..") || component.trim() != component)
        || !command_approval::safe_workspace_name(name)
    {
        return None;
    }
    Some(name)
}

#[cfg(test)]
mod tests;
