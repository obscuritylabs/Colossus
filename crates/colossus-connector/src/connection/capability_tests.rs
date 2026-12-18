use super::connection_capabilities;
use colossus_cloud_protocol::{CODE_MODE_CAPABILITY, TRANSCRIPT_CAPABILITY};

#[test]
fn a_legacy_controller_cannot_start_a_non_direct_research_default() {
    use colossus_cloud_protocol::Command;
    use colossus_sdk::{CreateRunRequest, ToolInterface, ToolInterfaceProfile};
    let request: CreateRunRequest = serde_json::from_value(serde_json::json!({
        "plugin_skill_ids": [], "input": [], "role": "primary", "mode": "research",
        "research_sources": [], "max_turns": 4, "idempotency_key": "queue-id",
    }))
    .unwrap();
    let operation = Command::Create {
        request: Box::new(request),
    };
    let mut profile = ToolInterfaceProfile {
        model_override_interfaces: Vec::new(),
        role: "research_worker".into(),
        default_interface: ToolInterface::CodeOnly,
        allowed_interfaces: ToolInterface::ALL.to_vec(),
        unavailable_reason: None,
    };
    assert!(super::legacy_controller_cannot_reconcile(
        false,
        &operation,
        std::slice::from_ref(&profile)
    ));
    assert!(!super::legacy_controller_cannot_reconcile(
        true,
        &operation,
        std::slice::from_ref(&profile)
    ));
    profile.default_interface = ToolInterface::Direct;
    assert!(!super::legacy_controller_cannot_reconcile(
        false,
        &operation,
        &[profile]
    ));
}

#[test]
fn legacy_hello_and_missing_code_support_drop_stale_workspace_metadata() {
    use colossus_cloud_protocol::{ModelInterfaceSupport, bind_workspace_hints};
    let mut caps = vec![
        CODE_MODE_CAPABILITY.into(),
        "tools.workspace.isolated.v1".into(),
    ];
    let mut support = ModelInterfaceSupport::default();
    bind_workspace_hints(&mut caps, &support);
    assert_eq!(caps, [CODE_MODE_CAPABILITY]);
    support.workspace_capabilities = vec![
        "tools.workspace.compute.v1".into(),
        "tools.workspace.node.v1".into(),
    ];
    bind_workspace_hints(&mut caps, &support);
    assert_eq!(caps, [CODE_MODE_CAPABILITY, "tools.workspace.compute.v1"]);
    caps.remove(0);
    bind_workspace_hints(&mut caps, &support);
    assert!(caps.is_empty());
}

#[test]
fn workspace_hints_require_live_code_capability_and_verified_resource_names() {
    let saved = vec![
        "tools.workspace.isolated.v1".into(),
        "tools.workspace.python.v1".into(),
    ];
    assert!(
        !connection_capabilities(&saved, &saved, false)
            .iter()
            .any(|c| c.starts_with("tools.workspace."))
    );
    let live = vec![
        CODE_MODE_CAPABILITY.into(),
        "tools.workspace.compute.v1".into(),
        "tools.workspace.unknown".into(),
    ];
    let caps = connection_capabilities(&saved, &live, false);
    assert!(caps.contains(&live[1]));
    assert!(!caps.contains(&live[2]));
    assert!(!caps.contains(&saved[0]));
    assert!(!caps.contains(&saved[1]));
}

#[test]
fn stale_registration_cannot_advertise_a_code_evaluator() {
    let caps = vec![CODE_MODE_CAPABILITY.into()];
    assert!(!connection_capabilities(&caps, &[], false).contains(&caps[0]));
    assert!(connection_capabilities(&[], &caps, false).contains(&caps[0]));
}

#[test]
fn transcript_advertisement_requires_current_caller_bound_resources() {
    let stale = vec![TRANSCRIPT_CAPABILITY.into(), TRANSCRIPT_CAPABILITY.into()];
    assert!(
        !connection_capabilities(&stale, &[], false)
            .iter()
            .any(|capability| capability == TRANSCRIPT_CAPABILITY)
    );
    let advertised = connection_capabilities(&stale, &stale, false);
    assert_eq!(
        advertised
            .iter()
            .filter(|capability| *capability == TRANSCRIPT_CAPABILITY)
            .count(),
        1
    );
    assert_eq!(connection_capabilities(&[], &stale, false), advertised);
}
