use super::*;
use colossus_api_proto::v1alpha1::ConfiguredModelProfile as WireProfile;

fn profile() -> WireProfile {
    WireProfile {
        tool_calls: Some(true),
        profile: "primary-model".into(),
        model: "provider-model".into(),
        provider: "responses".into(),
        provider_profile: "work".into(),
        reasoning_effort: Some("ultra".into()),
        default_roles: vec!["primary".into()],
    }
}
fn supported() -> crate::ServerCapabilities {
    crate::ServerCapabilities::from_enabled(["agent_runs.model_selection".into()])
}

#[test]
fn configured_catalog_preserves_authenticated_display_and_route_metadata() {
    let decoded = decode(vec![profile()], &supported()).unwrap();
    assert_eq!(decoded[0].profile, "primary-model");
    assert_eq!(decoded[0].provider_profile, "work");
    assert_eq!(decoded[0].reasoning_effort.as_deref(), Some("ultra"));
    assert_eq!(decoded[0].default_roles, ["primary"]);
    assert_eq!(decoded[0].tool_calls, Some(true));
    let legacy = WireProfile {
        tool_calls: None,
        ..profile()
    };
    assert_eq!(
        decode(vec![legacy], &supported()).unwrap()[0].tool_calls,
        None
    );
}

#[test]
fn configured_catalog_is_empty_when_unsupported_or_omitted() {
    assert!(decode(Vec::new(), &supported()).unwrap().is_empty());
    assert!(
        decode(vec![profile()], &crate::ServerCapabilities::default())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn configured_catalog_rejects_unbounded_or_ambiguous_metadata() {
    assert!(decode(vec![profile(); 257], &supported()).is_err());
    assert!(decode(vec![profile(), profile()], &supported()).is_err());
    assert!(
        decode(
            vec![
                profile(),
                WireProfile {
                    profile: "other".into(),
                    ..profile()
                }
            ],
            &supported()
        )
        .is_err()
    );
    for invalid in [
        WireProfile {
            profile: String::new(),
            ..profile()
        },
        WireProfile {
            model: "unsafe\nlabel".into(),
            ..profile()
        },
        WireProfile {
            provider_profile: "p".repeat(513),
            ..profile()
        },
        WireProfile {
            default_roles: vec!["primary".into(); 65],
            ..profile()
        },
        WireProfile {
            reasoning_effort: Some("unknown".into()),
            ..profile()
        },
    ] {
        assert!(decode(vec![invalid], &supported()).is_err());
    }
}

#[test]
fn tool_projection_rejects_unsupported_or_ambiguous_catalogs() {
    use colossus_api_proto::v1alpha1::ToolInterfaceProfile as Profile;
    let profile = Profile {
        role: "primary".into(),
        default_interface: "direct".into(),
        allowed_interfaces: vec!["direct".into(), "code_only".into()],
        model_override_interfaces: vec![],
        unavailable_reason: None,
    };
    let capabilities = crate::ServerCapabilities::from_enabled(["tools.code_mode.v1".into()]);
    let mut alternate = profile.clone();
    alternate.allowed_interfaces = vec!["direct".into()];
    alternate.model_override_interfaces = vec!["direct".into(), "hybrid".into()];
    assert_eq!(
        decode_tool_interfaces(vec![alternate.clone()], &capabilities).unwrap()[0]
            .model_override_interfaces
            .len(),
        2
    );
    alternate.model_override_interfaces = vec!["hybrid".into()];
    assert!(decode_tool_interfaces(vec![alternate], &capabilities).is_err());
    assert!(
        decode_tool_interfaces(vec![profile.clone()], &crate::ServerCapabilities::default())
            .is_err()
    );
    assert!(decode_tool_interfaces(vec![profile.clone(), profile.clone()], &capabilities).is_err());
    let decoded = decode_tool_interfaces(vec![profile], &capabilities).unwrap();
    assert_eq!(
        decoded[0].allowed_interfaces,
        [crate::ToolInterface::Direct, crate::ToolInterface::CodeOnly]
    );
    assert!(
        decode_tool_interfaces(vec![], &crate::ServerCapabilities::default())
            .unwrap()
            .is_empty()
    );
}
