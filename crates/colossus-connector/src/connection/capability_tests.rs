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
