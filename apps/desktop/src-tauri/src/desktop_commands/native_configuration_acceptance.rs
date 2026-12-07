//! Live profile recovery through native persistence, sidecar restarts and worker IPC.

use super::*;
use futures_util::FutureExt as _;
#[path = "native_configuration_acceptance/fleet.rs"]
mod fleet;

#[tokio::test]
#[ignore = "requires prepared debug Desktop sidecars, native key storage and loopback; no external provider request or computer input"]
async fn native_reused_provider_profiles_restart_and_expose_authenticated_inventory() {
    let parent = std::env::var_os("LOCALAPPDATA").expect("owned fixture parent");
    let root = tempfile::Builder::new()
        .prefix("ColossusProfileTest-")
        .tempdir_in(parent)
        .expect("owned fixture root");
    let home = root.path().join("home");
    let workspace = root.path().join("workspace");
    std::fs::create_dir(&workspace).expect("fixture workspace");
    let store = SettingsStore::open_test_home(home.clone()).expect("private Desktop home");
    let provider = crate::provider_acceptance_fixture::Server::start(2, fleet::completion);
    let mut settings = DesktopSettings {
        access_profile: AccessProfileSetting::Minimal,
        execution_boundary: crate::desktop_settings::ExecutionBoundarySetting::WorkspaceIsolated,
        providers: vec![ProviderSetting {
            profile: "fixture-provider".into(),
            kind: ProviderKindSetting::Compatible,
            base_url: format!("{}/v1", provider.origin),
            credential_required: false,
            credential_id: None,
            timeout_ms: Some(1_000),
        }],
        models: vec![ModelSetting {
            profile: "primary".into(),
            provider_profile: "fixture-provider".into(),
            model: "profile-fixture".into(),
            context_window_tokens: 32_768,
            max_output_tokens: 1_024,
            capabilities: ModelCapabilitiesSetting {
                tool_calls: true.into(),
                streaming: false.into(),
                image_inputs: false.into(),
                ..Default::default()
            },
            reasoning_effort: None,
        }],
        model_roles: [("primary".into(), "primary".into())].into(),
        ..DesktopSettings::default()
    };
    settings
        .add_space(validate_workspace(&workspace).expect("native workspace identity"))
        .expect("fixture workspace settings");
    let settings =
        crate::desktop_settings::normalized_settings_snapshot(&settings).expect("initial catalog");
    store
        .save(&settings)
        .expect("persist initial Minimal settings");
    let state = AppState::default();
    let result = std::panic::AssertUnwindSafe(async {
        check_profiles(&state, &store, &format!("{}/v1", provider.origin)).await;
    })
    .catch_unwind()
    .await;
    let closed = state.close_all_settled().await;
    let cleaned = crate::uninstall::cleanup(&home);
    closed.expect("acknowledged sidecar cleanup");
    cleaned.expect("remove only generated runtime keys and home");
    assert!(!home.exists(), "generated profile home survived cleanup");
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
    provider.finish();
    assert_eq!(
        std::fs::read_to_string(workspace.join("fleet-helper.js")).unwrap(),
        fleet::HELPER
    );
}

async fn check_profiles(state: &AppState, store: &SettingsStore, local_provider: &str) {
    for (index, profile) in [
        AccessProfileSetting::Minimal,
        AccessProfileSetting::Development,
        AccessProfileSetting::Minimal,
        AccessProfileSetting::AllowAll,
    ]
    .into_iter()
    .enumerate()
    {
        let mut settings = store.load().expect("reopen persisted profile settings");
        let space_id = settings.selected_space_id.clone().expect("selected space");
        let primary_default = if profile == AccessProfileSetting::Minimal {
            colossus_sdk::ToolInterface::Direct
        } else {
            colossus_sdk::ToolInterface::CodeOnly
        };
        save_profile(store, &mut settings, &space_id, profile, primary_default);
        let reopened = store.load().expect("read the settings the host will use");
        let resolved = crate::managed_configuration_commands::resolved_for(&reopened, &space_id)
            .expect("resolve persisted workspace catalog");
        assert_eq!(resolved.access_profile, profile);
        assert_eq!(resolved.providers.len(), 1);
        assert_eq!(resolved.providers[0].base_url, local_provider);
        state.select_target(Some(space_id.clone())).await;
        tokio::time::timeout(
            Duration::from_secs(90),
            managed_runtime::start(state, store, &reopened, index > 0),
        )
        .await
        .expect("bounded real sidecar restart")
        .expect("start selected profile in the verified sidecar");
        assert!(state.managed_lifecycle_ready_for(&space_id).await);
        let target = state
            .target(&space_id)
            .await
            .expect("managed public client");
        for profiles in [
            target.client.tool_interface_profiles(),
            target.client.connector_tool_interface_profiles(),
        ] {
            let primary = profiles
                .iter()
                .find(|record| record.role == "primary")
                .expect("authenticated primary profile");
            assert_eq!(primary.default_interface, primary_default);
            assert_eq!(
                primary
                    .allowed_interfaces
                    .contains(&colossus_sdk::ToolInterface::CodeOnly),
                profile != AccessProfileSetting::Minimal,
                "Desktop and its Fleet connector must honor the same application ceiling"
            );
        }
        let worker = state
            .managed_worker_for(&space_id)
            .await
            .expect("authenticated worker");
        if profile != AccessProfileSetting::Development {
            worker
                .set_approval_mode(colossus_worker_protocol::WorkerApprovalMode::Ask)
                .await
                .expect("interactive decisions for the fixture");
            fleet::check(&target.client, profile == AccessProfileSetting::AllowAll).await;
        }
        let tools = worker
            .tools()
            .await
            .expect("authenticated live tool catalog");
        let tools = tools.as_array().expect("live tool inventory array");
        let expected_profile = serde_json::to_value(profile).expect("known access profile");
        assert!(!tools.is_empty(), "live runtime must expose support tools");
        assert!(
            tools
                .iter()
                .all(|tool| tool.get("profile") == Some(&expected_profile)),
            "every live tool must report the requested effective access profile"
        );
        assert_eq!(
            tools.iter().any(|tool| tool["name"] == "filesystem.read"),
            profile != AccessProfileSetting::Minimal,
            "restored profiles must actually regain workspace reads"
        );
        for (source, result) in [
            ("mcp", worker.mcp_servers().await),
            ("search", worker.search_profiles().await),
            ("plugins", worker.plugins().await),
        ] {
            let inventory = result.expect("authenticated live inventory");
            assert!(
                inventory.is_array(),
                "{source} must return a real inventory"
            );
        }
    }
}

fn save_profile(
    store: &SettingsStore,
    settings: &mut DesktopSettings,
    space_id: &str,
    profile: AccessProfileSetting,
    primary_default: colossus_sdk::ToolInterface,
) {
    let space = settings
        .spaces
        .iter_mut()
        .find(|space| space.id == space_id)
        .unwrap();
    space.configuration.field_overrides = [
        ("agent.toolInterface", serde_json::json!("hybrid")),
        (
            "agent.allowedToolInterfaces",
            serde_json::json!(["direct", "hybrid", "code_only"]),
        ),
        (
            "agent.roleToolInterfaces",
            serde_json::json!({"primary": primary_default}),
        ),
    ]
    .into_iter()
    .map(
        |(field_id, value)| crate::managed_configuration::FieldOverrideSetting {
            field_id: field_id.into(),
            value,
        },
    )
    .collect();
    let mut request = ConfigureManagedRuntimeInput {
        workspace_id: space_id.to_owned(),
        provider_kind: ProviderKindSetting::Compatible,
        model: "profile-fixture".into(),
        access_profile: profile,
        execution_boundary: crate::desktop_settings::ExecutionBoundarySetting::WorkspaceIsolated,
        replace_credential: false,
        base_url: None,
        credential_id: None,
        no_credential: false,
        model_metadata: None,
    };
    persist_reused_provider_configuration(settings, &mut request, |value| store.save(value))
        .expect("persist legacy reused-provider change");
}
