use super::*;
use crate::{RuntimeConfig, RuntimeOpenOptions};
use colossus_contracts::{TerminalModelProfile, WorkflowAgentOptions};
use colossus_policy::DenyApproval;
use std::sync::atomic::{AtomicUsize, Ordering};

fn card(id: &str) -> ProviderModelInfo {
    ProviderModelInfo {
        id: id.into(),
        ..ProviderModelInfo::default()
    }
}

#[tokio::test]
async fn concurrent_catalog_requests_share_refresh_results_and_keep_the_last_success() {
    let cache = TerminalModelCatalog::default();
    let calls = AtomicUsize::new(0);
    let fetch = || async {
        calls.fetch_add(1, Ordering::Relaxed);
        tokio::task::yield_now().await;
        Ok(vec![card("original")])
    };
    let (first, second) = tokio::join!(
        cache.get_or_fetch("provider", false, fetch),
        cache.get_or_fetch("provider", false, fetch),
    );
    assert_eq!(first.unwrap(), second.unwrap());
    assert_eq!(calls.load(Ordering::Relaxed), 1);

    let fail = || async {
        calls.fetch_add(1, Ordering::Relaxed);
        tokio::task::yield_now().await;
        Err(RuntimeError::Config("catalog offline".into()))
    };
    let (first, second) = tokio::join!(
        cache.get_or_fetch("provider", true, fail),
        cache.get_or_fetch("provider", true, fail),
    );
    assert!(first.unwrap_err().to_string().contains("catalog offline"));
    assert!(second.unwrap_err().to_string().contains("catalog offline"));
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    assert_eq!(
        cache.get_or_fetch("provider", false, fail).await.unwrap(),
        vec![card("original")],
    );
    assert_eq!(calls.load(Ordering::Relaxed), 2);

    cache
        .get_or_fetch("provider", true, || async { Ok(vec![card("updated")]) })
        .await
        .unwrap();
    assert_eq!(cache.current("provider").unwrap().unwrap()[0].id, "updated");
}

#[tokio::test]
async fn terminal_catalog_keeps_a_bounded_number_of_recent_providers() {
    let cache = TerminalModelCatalog::default();
    for index in 0..=MAX_CACHED_CATALOGS {
        cache
            .get_or_fetch(&index.to_string(), false, || async {
                Ok(vec![card("model")])
            })
            .await
            .unwrap();
    }
    assert_eq!(cache.entries.lock().unwrap().len(), MAX_CACHED_CATALOGS);
    assert!(cache.current("0").unwrap().is_none());
    assert!(
        cache
            .current(&MAX_CACHED_CATALOGS.to_string())
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn reconfirmation_uses_current_capabilities_and_preserves_issued_routes() {
    let workspace = crate::test_support::private_tempdir();
    let mut config = RuntimeConfig::controlled_chat_template(workspace.path().join("state.redb"));
    config.use_ephemeral_storage();
    let options = RuntimeOpenOptions::for_controlled_chat(workspace.path()).unwrap();
    let runtime =
        Runtime::open_with_options(&config, Arc::new(DenyApproval), None, options).unwrap();
    let legacy_wire = serde_json::json!({
        "provider_profile": "echo",
        "model": "echo",
        "context_window_tokens": 8192,
        "max_output_tokens": 512,
    });
    let choice: TerminalModelProfile = serde_json::from_value(legacy_wire.clone()).unwrap();
    assert_eq!(serde_json::to_value(&choice).unwrap(), legacy_wire);
    let session_id = "terminal-catalog-reconfirmation";

    let mut before = card("echo");
    before.streaming = Some(true);
    runtime
        .terminal_model_catalog
        .get_or_fetch("echo", false, || async { Ok(vec![before]) })
        .await
        .unwrap();
    let first = runtime
        .terminal_model_route("primary", session_id, &choice, None)
        .unwrap();
    assert!(first.capabilities.streaming);
    let mut first_choice = choice.clone();
    first_choice.record_confirmation(&first.model_profile);
    assert!(first_choice.confirmed_profile.is_some());

    let mut after = card("echo");
    after.streaming = Some(false);
    runtime
        .terminal_model_catalog
        .get_or_fetch("echo", true, || async { Ok(vec![after]) })
        .await
        .unwrap();
    let second = runtime
        .terminal_model_route("primary", session_id, &choice, None)
        .unwrap();
    assert_eq!(first.limits, second.limits);
    assert!(!second.capabilities.streaming);
    assert_ne!(first.model_profile, second.model_profile);

    // A confirmation that has not reached the caller does not replace the
    // first choice, including requests from a client without a confirmation ID.
    for earlier in [&choice, &first_choice] {
        assert_eq!(
            runtime
                .pinned_terminal_model_route("primary", session_id, earlier, None)
                .unwrap(),
            first
        );
    }
    let mut second_choice = choice.clone();
    second_choice.record_confirmation(&second.model_profile);
    assert_eq!(
        runtime
            .pinned_terminal_model_route("primary", session_id, &second_choice, None)
            .unwrap(),
        second
    );
    assert!(
        runtime
            .pinned_terminal_model_route("primary", "another-session", &second_choice, None)
            .is_err()
    );
    let mut legacy = choice;
    legacy.record_confirmation(&format!("terminal-{}", "a".repeat(64)));
    assert_eq!(serde_json::to_value(&legacy).unwrap(), legacy_wire);
}

#[tokio::test]
async fn terminal_model_uses_released_limits_only_for_the_scoped_agent_operation() {
    let workspace = crate::test_support::private_tempdir();
    let mut config = RuntimeConfig::controlled_chat_template(workspace.path().join("state.redb"));
    config.use_ephemeral_storage();
    let options = RuntimeOpenOptions::for_controlled_chat(workspace.path())
        .unwrap()
        .with_unavailable_model_roles(["blocked".to_owned()].into_iter().collect());
    let runtime =
        Runtime::open_with_options(&config, Arc::new(DenyApproval), None, options).unwrap();
    let saved = runtime.provider_route("primary").unwrap();
    let session = runtime.create_session(Some("Temporary model")).unwrap();
    let profile = TerminalModelProfile {
        provider_profile: "echo".into(),
        model: "echo".into(),
        context_window_tokens: 16_384,
        max_output_tokens: 1_024,
        confirmed_profile: None,
    };
    assert!(
        runtime
            .terminal_model_route("primary", &session.id, &profile, None)
            .is_err()
    );
    let mut catalog = runtime.terminal_model_catalog("echo", false).await.unwrap();
    let echo = catalog.iter_mut().find(|card| card.id == "echo").unwrap();
    echo.context_window_tokens = Some(profile.context_window_tokens);
    echo.max_output_tokens = Some(profile.max_output_tokens);
    runtime
        .terminal_model_catalog
        .get_or_fetch("echo", true, || async { Ok(catalog) })
        .await
        .unwrap();
    let route = runtime
        .terminal_model_route("primary", &session.id, &profile, None)
        .unwrap();
    assert_eq!(
        route.limits.context_window_tokens,
        profile.context_window_tokens
    );
    assert_eq!(route.limits.max_output_tokens, profile.max_output_tokens);
    assert!(
        runtime
            .terminal_model_route("blocked", &session.id, &profile, None)
            .is_err()
    );
    for invalid in [
        TerminalModelProfile {
            model: "absent".into(),
            ..profile.clone()
        },
        TerminalModelProfile {
            context_window_tokens: profile.context_window_tokens + 1,
            ..profile.clone()
        },
        TerminalModelProfile {
            max_output_tokens: profile.max_output_tokens + 1,
            ..profile.clone()
        },
        TerminalModelProfile {
            context_window_tokens: 1_024,
            ..profile.clone()
        },
    ] {
        assert!(
            runtime
                .terminal_model_route("primary", &session.id, &invalid, None)
                .is_err()
        );
    }

    // Simulate a successful server confirmation whose reply never reaches the client.
    let unacknowledged = TerminalModelProfile {
        max_output_tokens: profile.max_output_tokens - 1,
        ..profile.clone()
    };
    runtime
        .terminal_model_route("primary", &session.id, &unacknowledged, None)
        .unwrap();
    assert!(
        runtime
            .pinned_terminal_model_route("primary", "other-session", &profile, None)
            .is_err()
    );
    assert!(
        runtime
            .with_terminal_model_selection(
                "primary",
                "other-session",
                &profile,
                None,
                std::future::ready(()),
            )
            .is_err()
    );

    runtime
        .terminal_model_catalog
        .get_or_fetch("echo", true, || async { Ok(vec![card("replacement")]) })
        .await
        .unwrap();
    assert!(
        runtime
            .terminal_model_route("primary", &session.id, &profile, None,)
            .is_err()
    );
    for index in 0..MAX_CACHED_CATALOGS {
        runtime
            .terminal_model_catalog
            .get_or_fetch(&index.to_string(), false, || async {
                Ok(vec![card("model")])
            })
            .await
            .unwrap();
    }
    assert!(
        runtime
            .terminal_model_catalog
            .current("echo")
            .unwrap()
            .is_none()
    );
    assert_eq!(
        runtime
            .pinned_terminal_model_route("primary", &session.id, &profile, None)
            .unwrap(),
        route
    );

    let chosen = runtime
        .with_terminal_model_selection(
            "primary",
            &session.id,
            &profile,
            None,
            runtime.run_model_in_session(
                "primary",
                "test model selection",
                "transient echo",
                None,
                &session.id,
            ),
        )
        .unwrap()
        .await
        .unwrap();
    assert_eq!(chosen.model_profile, route.model_profile);
    assert_eq!(chosen.provider_profile, "echo");
    assert!(chosen.output.contains("transient echo"));

    let public_options = WorkflowAgentOptions {
        tool_interface: None,
        model_profile: Some(route.model_profile),
        reasoning_effort: None,
    };
    assert!(
        runtime
            .model_route_with_options("primary", &public_options)
            .is_err()
    );
    let ordinary = runtime
        .run_model("primary", "test model selection", "saved echo")
        .await
        .unwrap();
    assert_eq!(ordinary.model_profile, saved.model_profile);
}

#[tokio::test]
async fn saved_discovery_adopts_refreshed_defaults_only_when_saved_again() {
    use colossus_contracts::{
        TerminalModelCardUpdate, TerminalModelOverrides, TerminalModelTarget,
    };
    use colossus_ports::RunControl;

    let workspace = crate::test_support::private_tempdir();
    let config = RuntimeConfig::controlled_chat_template(workspace.path().join("state.redb"));
    let open = || {
        Runtime::open_with_options(
            &config,
            Arc::new(DenyApproval),
            None,
            RuntimeOpenOptions::for_controlled_chat(workspace.path()).unwrap(),
        )
        .unwrap()
    };
    let runtime = open();
    let session = "catalog-refresh";
    let target = TerminalModelTarget::Discovered {
        provider_profile: "echo".into(),
        model: "echo".into(),
    };
    let refresh = |context, output, streaming| {
        let card = ProviderModelInfo {
            id: "echo".into(),
            context_window_tokens: Some(context),
            max_output_tokens: Some(output),
            streaming: Some(streaming),
            ..ProviderModelInfo::default()
        };
        runtime
            .terminal_model_catalog
            .get_or_fetch("echo", true, move || std::future::ready(Ok(vec![card])))
    };
    refresh(65_536, 8_192, true).await.unwrap();
    let original = runtime.terminal_model_card(&target).unwrap();
    let mut edit = TerminalModelCardUpdate {
        target: target.clone(),
        expected_binding: original.binding,
        expected_revision: 0,
        overrides: TerminalModelOverrides {
            input_budget_tokens: Some(48_000),
            ..Default::default()
        },
    };
    let control = RunControl::default();
    let saved = runtime
        .save_terminal_model_card(session, edit.clone(), &control)
        .await
        .unwrap();
    let selection = saved.saved_ref();
    refresh(16_384, 1_024, false).await.unwrap();

    let reopened = runtime.terminal_model_card(&target).unwrap();
    assert_eq!(reopened.default_limits.context_window_tokens, 16_384);
    assert_eq!(reopened.default_limits.max_output_tokens, 1_024);
    assert_eq!(reopened.default_features.declared.streaming, Some(false));
    assert_eq!(reopened.overrides.input_budget_tokens, Some(48_000));
    assert_eq!(reopened.route, saved.route);
    assert_eq!(runtime.terminal_model_cards().unwrap(), vec![saved.clone()]);

    edit.expected_revision = reopened.revision;
    assert!(
        runtime
            .save_terminal_model_card(session, edit.clone(), &control)
            .await
            .is_err()
    );
    assert_eq!(
        runtime
            .saved_terminal_model_route("primary", &selection, None)
            .unwrap(),
        saved.route
    );
    refresh(24_576, 2_048, false).await.unwrap();
    edit.overrides.input_budget_tokens = Some(10_000);
    let updated = runtime
        .save_terminal_model_card(session, edit, &control)
        .await
        .unwrap();
    assert_eq!(updated.route.limits.context_window_tokens, 24_576);
    assert_eq!(updated.route.limits.max_output_tokens, 2_048);
    assert_eq!(updated.route.limits.input_budget_tokens, 10_000);
    assert!(!updated.route.capabilities.streaming);
    drop(runtime);

    let restored = open();
    assert_eq!(restored.terminal_model_card(&target).unwrap(), updated);
    assert_eq!(
        restored
            .saved_terminal_model_route("primary", &selection, None)
            .unwrap(),
        updated.route
    );
}
