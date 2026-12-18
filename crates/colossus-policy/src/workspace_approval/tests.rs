use super::*;
use crate::{effect_request, system_actor};
use colossus_contracts::CodeCellLineage;
use serde_json::json;

fn child(action: &str) -> EffectRequest {
    let mut request = effect_request(system_actor("fixture"), action, "test", json!({}));
    request.context.code_cell = Some(CodeCellLineage {
        cell_id: "cell".into(),
        outer_call_id: "parent".into(),
        ordinal: 1,
        child_tool: action.into(),
    });
    request
}

#[test]
fn scope_comes_from_the_host_even_when_the_prepared_command_matches() {
    let mut request = child("shell.run");
    request.content = json!({"args":["test"],"network":true,"target":"host"});
    assert_eq!(workspace_approval_summary(&request), None);

    request.context.code_workspace = Some(CodeWorkspaceTarget::Isolated);
    let offline = workspace_approval_summary(&request).unwrap();
    assert!(offline.contains("offline"));
    assert!(!offline.contains("host"));
    request.context.code_workspace_network = true;
    let online = workspace_approval_summary(&request).unwrap();
    assert!(online.contains("configured network destinations requested"));
    assert_ne!(online, offline);
    request.context.code_workspace = Some(CodeWorkspaceTarget::Host);
    request.context.code_workspace_network = false;
    assert!(
        workspace_approval_summary(&request)
            .unwrap()
            .contains("host's network")
    );
    request.context.code_cell = None;
    assert_eq!(workspace_approval_summary(&request), None);
}

fn transfer(name: &str) -> EffectRequest {
    let mut request = child("filesystem.write");
    request.context.code_workspace_transfer = true;
    request.resource = std::env::temp_dir()
        .join("private-project")
        .join(name)
        .display()
        .to_string();
    request.content = json!({
        "operation":"workspace_transfer", "display_path":name, "mode":"create",
        "bytes":6, "content_base64":"cHJpdmF0ZQ==", "sha256":"private-commitment"
    });
    request
}

#[test]
fn review_names_the_transfer_endpoint_without_exposing_file_data_or_private_roots() {
    let mut request = transfer("src/工具 1.js");
    assert_eq!(
        workspace_approval_summary(&request).as_deref(),
        Some("Create project file \"src/工具 1.js\" (6 bytes).")
    );
    assert_eq!(
        approval_display_fields(&request),
        ("workspace file transfer", &Value::Null)
    );
    request.content["mode"] = json!("overwrite");
    request.context.code_workspace = Some(CodeWorkspaceTarget::Isolated);
    assert_eq!(
        workspace_approval_summary(&request).as_deref(),
        Some("Replace isolated workspace file \"src/工具 1.js\" (6 bytes).")
    );
    let replayed = serde_json::from_value(serde_json::to_value(&request).unwrap()).unwrap();
    assert_eq!(workspace_approval_summary(&replayed), None);
    request.context.code_workspace_transfer = false;
    assert_eq!(workspace_approval_summary(&request), None);
}

#[test]
fn ambiguous_sensitive_or_mismatched_names_are_withheld_as_a_whole() {
    for name in [
        "token.txt",
        "folder/../foo",
        "bad\nname",
        "foo\u{202e}txt",
        "file  name",
        "/root/private",
        "C:\\Users\\private",
        "x.txt?auth=yes",
        &"x".repeat(513),
    ] {
        let request = transfer(name);
        assert_eq!(
            workspace_approval_summary(&request).as_deref(),
            Some("Create project file [name withheld] (6 bytes).")
        );
    }
    let mut request = transfer("public.txt");
    request.content["display_path"] = json!("misleading.txt");
    assert!(
        workspace_approval_summary(&request)
            .unwrap()
            .contains("[name withheld]")
    );
    request.content["mode"] = json!("upload");
    assert_eq!(workspace_approval_summary(&request), None);
}
