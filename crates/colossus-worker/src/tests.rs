use super::*;

#[path = "session_lifecycle_tests.rs"]
mod session_lifecycle_tests;

#[test]
fn native_plugin_requests_preserve_the_exact_authenticated_wire_document() {
    for operation in [
        json!({"operation": "plugin_manage", "request": {"operation": "skill_read", "skill_id": "colossus/coding", "digest": format!("sha256:{}", "a".repeat(64))}}),
        json!({"operation": "run_interactive", "request": {"kind": "plugin_manage", "request": {"operation": "disable", "name": "colossus"}}, "approval_mode": "ask"}),
    ] {
        let parsed: WorkerOperation =
            serde_json::from_value(operation.clone()).expect("native request contract");
        assert_eq!(
            canonical_authentication_bytes(&parsed).expect("parsed bytes"),
            canonical_authentication_bytes(&operation).expect("native bytes")
        );
    }
}

#[cfg(windows)]
#[test]
fn windows_pipe_saturation_is_classified_as_busy() {
    let error = std::io::Error::from_raw_os_error(231);
    assert!(platform::connection_is_busy(&error));
}

#[cfg(unix)]
#[test]
fn only_an_accepting_endpoint_reports_an_incompatible_worker() {
    let directory = tempfile::tempdir().expect("directory");
    let endpoint = directory.path().join("worker.sock");
    let path = endpoint.to_str().expect("endpoint path");

    assert!(!platform::endpoint_is_live(path));
    assert!(missing_secret_outcome(path).is_ok());

    let listener = std::os::unix::net::UnixListener::bind(&endpoint).expect("listener");
    assert!(platform::endpoint_is_live(path));
    assert!(matches!(
        missing_secret_outcome(path),
        Err(WorkerError::Incompatible(reported)) if reported == path
    ));

    // A killed worker leaves its socket file behind while accepting nothing.
    drop(listener);
    assert!(endpoint.exists());
    assert!(!platform::endpoint_is_live(path));
    assert!(missing_secret_outcome(path).is_ok());
}

#[test]
fn delayed_authenticated_handshake_is_never_worker_absence() {
    assert!(matches!(
        handshake_timeout_error("worker-endpoint"),
        WorkerError::Busy(endpoint) if endpoint == "worker-endpoint"
    ));
}

#[test]
fn only_explicit_transport_absence_allows_worker_fallback() {
    assert!(platform::connection_is_absent(&std::io::Error::from(
        std::io::ErrorKind::NotFound
    )));
    assert!(!platform::connection_is_absent(&std::io::Error::from(
        std::io::ErrorKind::PermissionDenied
    )));
}

#[test]
fn artifact_operations_round_trip_without_artifact_bytes_or_credentials() {
    let encoded = serde_json::to_value(WorkerOperation::ArtifactUpload {
        path: "docs/review.md".into(),
        purpose: ArtifactPurpose::RunInput,
        idempotency_key: "upload-review".into(),
    })
    .expect("serialize artifact upload");
    assert_eq!(encoded["operation"], "artifact_upload");
    assert_eq!(encoded["purpose"], "run_input");
    assert!(encoded.get("bytes").is_none());
    assert!(encoded.get("credential").is_none());

    let decoded: WorkerOperation =
        serde_json::from_value(encoded).expect("deserialize artifact upload");
    assert!(matches!(
        decoded,
        WorkerOperation::ArtifactUpload {
            purpose: ArtifactPurpose::RunInput,
            ..
        }
    ));
}

#[test]
fn approval_mode_control_is_an_explicit_authenticated_operation() {
    let operation = WorkerOperation::SetApprovalMode {
        approval_mode: WorkerApprovalMode::FullAccess,
    };
    let encoded = serde_json::to_value(&operation).expect("serialize approval mode");
    assert_eq!(encoded["operation"], "set_approval_mode");
    assert_eq!(encoded["approval_mode"], "full_access");
    assert_eq!(operation_name(&operation), "set_approval_mode");
    assert!(matches!(
        serde_json::from_value::<WorkerOperation>(encoded).expect("deserialize approval mode"),
        WorkerOperation::SetApprovalMode {
            approval_mode: WorkerApprovalMode::FullAccess
        }
    ));
}

#[test]
fn sandbox_boundary_acknowledgement_is_session_and_mode_bound() {
    let encoded = serde_json::to_value(WorkerOperation::RunInteractive {
        model_options: None,
        terminal_model: None,
        saved_terminal_model: None,
        request: InteractiveWorkerRequest::SandboxBoundaryAcknowledge {
            session_id: "session-1".into(),
            mode: SandboxBoundaryMode::External,
        },
        approval_mode: None,
        sandbox_boundary_acknowledgement: None,
    })
    .expect("serialize sandbox boundary acknowledgement");
    assert_eq!(encoded["operation"], "run_interactive");
    assert!(encoded.get("terminal_model").is_none());
    assert!(encoded.get("saved_terminal_model").is_none());
    assert_eq!(encoded["request"]["kind"], "sandbox_boundary_acknowledge");
    assert_eq!(encoded["request"]["session_id"], "session-1");
    assert_eq!(encoded["request"]["mode"], "external");
    let decoded: WorkerOperation =
        serde_json::from_value(encoded).expect("deserialize sandbox boundary acknowledgement");
    assert!(matches!(
        decoded,
        WorkerOperation::RunInteractive {
            model_options: None,
            terminal_model: None,
            saved_terminal_model: None,
            request: InteractiveWorkerRequest::SandboxBoundaryAcknowledge {
                session_id,
                mode: SandboxBoundaryMode::External,
            },
            approval_mode: None,
            sandbox_boundary_acknowledgement: None,
        } if session_id == "session-1"
    ));
    assert!(
        serde_json::from_value::<WorkerOperation>(json!({
            "operation": "sandbox_boundary_acknowledge",
            "session_id": "session-1",
            "mode": "external",
        }))
        .is_err()
    );
    assert_eq!(
        operation_name(&WorkerOperation::SandboxBoundaryStatus {
            session_id: "session-1".into(),
        }),
        "sandbox_boundary_status"
    );
}

#[test]
fn terminal_model_card_save_carries_its_observed_binding_and_revision() {
    let update = colossus_contracts::TerminalModelCardUpdate {
        target: colossus_contracts::TerminalModelTarget::Configured {
            profile: "echo".into(),
        },
        expected_binding: "a".repeat(64),
        expected_revision: 7,
        overrides: colossus_contracts::TerminalModelOverrides {
            input_budget_tokens: Some(1_024),
            streaming: Some(colossus_contracts::ModelFeatureMode::Off),
            ..Default::default()
        },
    };
    let encoded = serde_json::to_value(WorkerOperation::RunInteractive {
        model_options: None,
        terminal_model: None,
        saved_terminal_model: None,
        request: InteractiveWorkerRequest::TerminalModelCardSave {
            session_id: "session-1".into(),
            update: update.clone(),
        },
        approval_mode: None,
        sandbox_boundary_acknowledgement: None,
    })
    .unwrap();
    let decoded: WorkerOperation = serde_json::from_value(encoded).unwrap();
    assert_eq!(operation_name(&decoded), "terminal_model_card_save");
    assert!(matches!(decoded, WorkerOperation::RunInteractive {
        request: InteractiveWorkerRequest::TerminalModelCardSave { session_id, update: actual },
        ..
    } if session_id == "session-1" && actual == update));
}

#[test]
fn mcp_oauth_worker_operations_carry_only_server_and_callback_metadata() {
    let encoded = serde_json::to_value(WorkerOperation::McpAuthComplete {
        server: "splunk".into(),
        callback_url: "http://127.0.0.1:8787/callback?code=code&state=state".into(),
    })
    .expect("serialize MCP OAuth completion");
    assert_eq!(encoded["operation"], "mcp_auth_complete");
    assert_eq!(
        operation_name(&WorkerOperation::McpAuthStatus {
            server: "splunk".into(),
        }),
        "mcp_auth_status"
    );
    assert!(encoded.get("access_token").is_none());
    assert!(encoded.get("refresh_token").is_none());
    let decoded: WorkerOperation =
        serde_json::from_value(encoded).expect("deserialize MCP OAuth completion");
    assert!(matches!(
        decoded,
        WorkerOperation::McpAuthComplete { server, .. } if server == "splunk"
    ));
}

#[test]
fn model_attachment_protocol_carries_paths_without_client_read_content() {
    let operation = WorkerOperation::RunModel {
        role: "primary".into(),
        instructions: "Review safely".into(),
        prompt: "Inspect the attachment".into(),
        attachments: vec!["docs/review.md".into()],
        max_turns: Some(2),
        session_id: None,
        explicit_skills: Vec::new(),
        sticky_skills: Vec::new(),
    };
    let encoded = serde_json::to_value(&operation).expect("serialize model attachment");
    assert_eq!(
        encoded["attachments"],
        serde_json::json!(["docs/review.md"])
    );
    assert!(
        !encoded["prompt"]
            .as_str()
            .expect("prompt")
            .contains("private")
    );

    let mut preview_payload = encoded;
    preview_payload
        .as_object_mut()
        .expect("operation object")
        .remove("attachments");
    let decoded: WorkerOperation =
        serde_json::from_value(preview_payload).expect("read preview-era operation");
    assert!(matches!(
        decoded,
        WorkerOperation::RunModel { attachments, .. } if attachments.is_empty()
    ));
}

#[test]
fn interactive_run_diagnostics_are_explicit_and_backward_compatible() {
    const CAPABILITY: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let operation = WorkerOperation::RunInteractive {
        model_options: None,
        terminal_model: None,
        saved_terminal_model: None,
        request: InteractiveWorkerRequest::Run {
            mode: AgentRunMode::Execute,
            role: "primary".into(),
            instructions: "test".into(),
            prompt: "reproduce".into(),
            images: Vec::new(),
            max_turns: None,
            session_id: "session".into(),
            explicit_skills: Vec::new(),
            sticky_skills: Vec::new(),
            tools_paused: true,
            include_provider_response_diagnostics: true,
        },
        approval_mode: Some(WorkerApprovalMode::RiskAuto),
        sandbox_boundary_acknowledgement: Some(
            SandboxBoundaryAcknowledgement::new(CAPABILITY.into()).expect("capability"),
        ),
    };
    assert!(!format!("{operation:?}").contains(CAPABILITY));
    let encoded = serde_json::to_value(&operation).expect("serialize interactive run");
    assert_eq!(
        encoded["request"]["include_provider_response_diagnostics"],
        true
    );
    assert_eq!(encoded["approval_mode"], "risk_auto");
    assert_eq!(encoded["request"]["tools_paused"], true);

    let mut prior = encoded;
    prior["request"]
        .as_object_mut()
        .expect("interactive request object")
        .remove("include_provider_response_diagnostics");
    prior["request"]
        .as_object_mut()
        .unwrap()
        .remove("tools_paused");
    let decoded: WorkerOperation =
        serde_json::from_value(prior).expect("deserialize interactive run without diagnostics");
    assert!(matches!(
        decoded,
        WorkerOperation::RunInteractive {
            model_options: None,
            terminal_model: None,
            saved_terminal_model: None,
            request: InteractiveWorkerRequest::Run {
                include_provider_response_diagnostics: false,
                tools_paused: false,
                ..
            },
            approval_mode: Some(WorkerApprovalMode::RiskAuto),
            sandbox_boundary_acknowledgement: Some(acknowledgement),
        } if acknowledgement.expose() == CAPABILITY
    ));
    assert!(
        serde_json::from_value::<SandboxBoundaryAcknowledgement>(json!("low-entropy")).is_err()
    );
}

#[test]
fn interactive_shell_preserves_exact_source_and_session_without_accepting_authority_fields() {
    let command = "source ./env.sh && printf '%s\\n' 'two  spaces'\nprintf done";
    let operation = WorkerOperation::RunInteractive {
        model_options: None,
        terminal_model: None,
        saved_terminal_model: None,
        request: InteractiveWorkerRequest::ShellRun {
            session_id: "session-1".into(),
            command: command.into(),
        },
        approval_mode: Some(WorkerApprovalMode::Ask),
        sandbox_boundary_acknowledgement: None,
    };
    assert_eq!(operation_name(&operation), "run_interactive.shell_run");
    let mut encoded = serde_json::to_value(operation).expect("encode shell request");
    assert_eq!(encoded["request"]["kind"], "shell_run");
    assert!(matches!(
        serde_json::from_value::<WorkerOperation>(encoded.clone()).expect("decode shell request"),
        WorkerOperation::RunInteractive {
            request: InteractiveWorkerRequest::ShellRun { session_id, command: source },
            approval_mode: Some(WorkerApprovalMode::Ask),
            ..
        } if session_id == "session-1" && source == command
    ));
    encoded["request"]["approved"] = json!(true);
    assert!(serde_json::from_value::<WorkerOperation>(encoded).is_err());
}

#[test]
fn interactive_github_read_has_a_fixed_operation_identity() {
    let arguments = json!({"owner": "owner", "repo": "repository", "number": 42});
    let operation = WorkerOperation::RunInteractive {
        model_options: None,
        terminal_model: None,
        saved_terminal_model: None,
        request: InteractiveWorkerRequest::GitHubPullRequest {
            arguments: arguments.clone(),
        },
        approval_mode: Some(WorkerApprovalMode::Ask),
        sandbox_boundary_acknowledgement: None,
    };
    assert_eq!(
        operation_name(&operation),
        "run_interactive.github_pull_request"
    );
    let mut encoded = serde_json::to_value(operation).expect("encode GitHub read request");
    assert_eq!(
        encoded["request"],
        json!({"kind": "github_pull_request", "arguments": arguments})
    );
    assert!(matches!(
        serde_json::from_value::<WorkerOperation>(encoded.clone()).expect("decode GitHub read"),
        WorkerOperation::RunInteractive {
            request: InteractiveWorkerRequest::GitHubPullRequest { arguments: decoded },
            approval_mode: Some(WorkerApprovalMode::Ask),
            ..
        } if decoded == arguments
    ));
    encoded["request"]["tool"] = json!("github.issue_create");
    assert!(serde_json::from_value::<WorkerOperation>(encoded).is_err());
}

#[test]
fn interactive_presentation_requests_bind_the_acknowledged_session() {
    let history = WorkerOperation::RunInteractive {
        model_options: None,
        terminal_model: None,
        saved_terminal_model: None,
        request: InteractiveWorkerRequest::PresentationHistoryAppend {
            session_id: "session-1".into(),
            entry: "hello".into(),
        },
        approval_mode: None,
        sandbox_boundary_acknowledgement: None,
    };
    let encoded = serde_json::to_value(&history).expect("serialize history request");
    assert_eq!(encoded["request"]["session_id"], "session-1");
    assert_eq!(encoded["request"]["entry"], "hello");
    assert_eq!(
        operation_name(&history),
        "run_interactive.presentation_history_append"
    );
    assert!(matches!(
        serde_json::from_value::<WorkerOperation>(encoded).expect("history request"),
        WorkerOperation::RunInteractive {
            model_options: None,
            terminal_model: None,
            saved_terminal_model: None,
            request: InteractiveWorkerRequest::PresentationHistoryAppend {
                session_id,
                entry,
            },
            ..
        } if session_id == "session-1" && entry == "hello"
    ));

    let preferences = TerminalPreferences {
        theme: colossus_contracts::ThemeName::HighContrast,
        ..TerminalPreferences::default()
    };
    let save = WorkerOperation::RunInteractive {
        model_options: None,
        terminal_model: None,
        saved_terminal_model: None,
        request: InteractiveWorkerRequest::PresentationSave {
            session_id: "session-1".into(),
            preferences: preferences.clone(),
        },
        approval_mode: None,
        sandbox_boundary_acknowledgement: None,
    };
    let encoded = serde_json::to_value(&save).expect("serialize preference request");
    assert_eq!(encoded["request"]["session_id"], "session-1");
    assert_eq!(operation_name(&save), "run_interactive.presentation_save");
    assert!(matches!(
        serde_json::from_value::<WorkerOperation>(encoded).expect("preference request"),
        WorkerOperation::RunInteractive {
            model_options: None,
            terminal_model: None,
            saved_terminal_model: None,
            request: InteractiveWorkerRequest::PresentationSave {
                session_id,
                preferences: decoded,
            },
            ..
        } if session_id == "session-1" && decoded == preferences
    ));
}

#[test]
fn interactive_plan_run_binds_the_selected_revision() {
    let encoded = serde_json::to_value(WorkerOperation::RunInteractive {
        model_options: None,
        terminal_model: None,
        saved_terminal_model: None,
        request: InteractiveWorkerRequest::Run {
            mode: AgentRunMode::Plan(colossus_contracts::PlanDraftTarget::Update {
                plan_id: "plan".into(),
                revision: 7,
            }),
            role: "primary".into(),
            instructions: "plan safely".into(),
            prompt: "refine the plan".into(),
            images: Vec::new(),
            max_turns: None,
            session_id: "session".into(),
            explicit_skills: Vec::new(),
            sticky_skills: Vec::new(),
            tools_paused: false,
            include_provider_response_diagnostics: false,
        },
        approval_mode: None,
        sandbox_boundary_acknowledgement: None,
    })
    .expect("serialize interactive Plan Mode run");
    assert_eq!(encoded["request"]["mode"]["mode"], "plan");
    assert_eq!(encoded["request"]["mode"]["target"]["operation"], "update");
    assert_eq!(encoded["request"]["mode"]["target"]["plan_id"], "plan");
    assert_eq!(encoded["request"]["mode"]["target"]["revision"], 7);
    serde_json::from_value::<WorkerOperation>(encoded)
        .expect("deserialize interactive Plan Mode run");
}

#[test]
fn interactive_plan_lifecycle_requests_round_trip_strictly() {
    for request in [
        InteractiveWorkerRequest::PlanApprove {
            session_id: "session".into(),
            plan_id: "plan".into(),
            revision: 2,
        },
        InteractiveWorkerRequest::PlanDiscard {
            session_id: "session".into(),
            plan_id: "plan".into(),
            revision: 2,
        },
        InteractiveWorkerRequest::PlanExecute {
            role: "primary".into(),
            session_id: "session".into(),
            plan_id: "plan".into(),
            revision: 2,
            strategy: PlanExecutionStrategy::Direct,
            max_turns: Some(4),
        },
        InteractiveWorkerRequest::GoalResume {
            role: "primary".into(),
            session_id: "session".into(),
            goal_id: "goal".into(),
        },
    ] {
        let encoded = serde_json::to_value(WorkerOperation::RunInteractive {
            model_options: None,
            terminal_model: None,
            saved_terminal_model: None,
            request: request.clone(),
            approval_mode: None,
            sandbox_boundary_acknowledgement: None,
        })
        .expect("serialize interactive request");
        assert_eq!(encoded["operation"], "run_interactive");
        let decoded: WorkerOperation =
            serde_json::from_value(encoded).expect("deserialize interactive request");
        assert!(matches!(decoded, WorkerOperation::RunInteractive { .. }));
    }

    let invalid = json!({
        "operation": "run_interactive",
        "request": {
            "kind": "plan_approve",
            "plan_id": "plan",
            "revision": 2,
            "unexpected": true
        }
    });
    assert!(serde_json::from_value::<WorkerOperation>(invalid).is_err());

    assert_eq!(
        operation_name(&WorkerOperation::RunInteractive {
            model_options: None,
            terminal_model: None,
            saved_terminal_model: None,
            request: InteractiveWorkerRequest::PlanExecute {
                role: "primary".into(),
                session_id: "session".into(),
                plan_id: "plan".into(),
                revision: 2,
                strategy: PlanExecutionStrategy::Direct,
                max_turns: None,
            },
            approval_mode: None,
            sandbox_boundary_acknowledgement: None,
        }),
        "run_interactive.plan_execute"
    );
}

#[test]
fn workflow_schedule_operation_round_trips_the_worker_contract() {
    let encoded = serde_json::to_value(WorkerOperation::WorkflowScheduleCreate {
        schedule_id: "nightly".into(),
        name: "smoke".into(),
        version: "1.0.0".into(),
        inputs_source: r#"{"message":"scheduled"}"#.into(),
        cadence_seconds: 3_600,
        misfire_policy: WorkflowScheduleMisfirePolicy::Skip,
        enabled: false,
        starts_at: Some("2026-01-01T12:00:00Z".into()),
    })
    .expect("serialize schedule operation");
    assert_eq!(encoded["operation"], "workflow_schedule_create");
    assert_eq!(encoded["misfire_policy"], "skip");
    let decoded: WorkerOperation =
        serde_json::from_value(encoded).expect("deserialize schedule operation");
    let WorkerOperation::WorkflowScheduleCreate {
        schedule_id,
        cadence_seconds,
        misfire_policy,
        enabled,
        starts_at,
        ..
    } = decoded
    else {
        panic!("expected schedule creation operation");
    };
    assert_eq!(schedule_id, "nightly");
    assert_eq!(cadence_seconds, 3_600);
    assert_eq!(misfire_policy, WorkflowScheduleMisfirePolicy::Skip);
    assert!(!enabled);
    assert_eq!(starts_at.as_deref(), Some("2026-01-01T12:00:00Z"));
}

#[test]
fn durable_queue_operations_wake_the_background_drain() {
    for operation in [
        WorkerOperation::AgentQueue {
            session_id: "session".into(),
            task: "task".into(),
            role: "primary".into(),
        },
        WorkerOperation::AgentRequeue {
            job_id: "job".into(),
        },
        WorkerOperation::WorkflowStart {
            name: "workflow".into(),
            version: "1.0.0".into(),
            inputs_source: "{}".into(),
            queued: true,
        },
    ] {
        assert!(server::operation_requests_drain(&operation));
    }

    assert!(!server::operation_requests_drain(
        &WorkerOperation::WorkflowStart {
            name: "workflow".into(),
            version: "1.0.0".into(),
            inputs_source: "{}".into(),
            queued: false,
        }
    ));
    assert!(!server::operation_requests_drain(&WorkerOperation::Ping));
}

#[test]
fn workflow_webhook_operation_round_trips_without_secret_material() {
    let encoded = serde_json::to_value(WorkerOperation::WorkflowWebhookCreate {
        webhook_id: "github-main".into(),
        name: "smoke".into(),
        version: "1.0.0".into(),
        secret_reference: "env:COLOSSUS_WEBHOOK_SECRET".into(),
        replay_window_seconds: 300,
        max_body_bytes: 4096,
        enabled: true,
    })
    .expect("serialize webhook operation");
    assert_eq!(encoded["operation"], "workflow_webhook_create");
    assert_eq!(encoded["secret_reference"], "env:COLOSSUS_WEBHOOK_SECRET");
    assert!(encoded.to_string().find("actual-secret-value").is_none());
    let decoded: WorkerOperation =
        serde_json::from_value(encoded).expect("deserialize webhook operation");
    let WorkerOperation::WorkflowWebhookCreate {
        webhook_id,
        replay_window_seconds,
        max_body_bytes,
        enabled,
        ..
    } = decoded
    else {
        panic!("expected webhook creation operation");
    };
    assert_eq!(webhook_id, "github-main");
    assert_eq!(replay_window_seconds, 300);
    assert_eq!(max_body_bytes, 4096);
    assert!(enabled);
}

#[test]
fn workflow_subscription_operation_round_trips_the_worker_contract() {
    let encoded = serde_json::to_value(WorkerOperation::WorkflowSubscriptionCreate {
        subscription_id: "new-tasks".into(),
        name: "subscription-smoke".into(),
        version: "1.0.0".into(),
        event_type: "task.created.v1".into(),
        stream_prefix: Some("task:".into()),
        enabled: true,
        after_sequence: Some(41),
    })
    .expect("serialize subscription operation");
    assert_eq!(encoded["operation"], "workflow_subscription_create");
    let decoded: WorkerOperation =
        serde_json::from_value(encoded).expect("deserialize subscription operation");
    let WorkerOperation::WorkflowSubscriptionCreate {
        subscription_id,
        event_type,
        stream_prefix,
        enabled,
        after_sequence,
        ..
    } = decoded
    else {
        panic!("expected subscription creation operation");
    };
    assert_eq!(subscription_id, "new-tasks");
    assert_eq!(event_type, "task.created.v1");
    assert_eq!(stream_prefix.as_deref(), Some("task:"));
    assert!(enabled);
    assert_eq!(after_sequence, Some(41));
}

#[test]
fn authenticated_frames_cover_exact_serialized_payload_bytes() {
    let key = [6_u8; 32];
    let content = WorkerFrameContent::Complete {
        result: json!({
            "z": {"two": 2, "one": 1},
            "a": [true, null, "value"],
        }),
    };
    let timestamp_ms = now_ms();
    let content_base64 = BASE64.encode(serde_json::to_vec(&content).expect("content JSON"));
    let authentication_tag = request_tag(
        &key,
        &UnsignedFrame {
            version: PROTOCOL_VERSION,
            request_id: "canonical-frame",
            sequence: 1,
            timestamp_ms,
            content_base64: &content_base64,
        },
    )
    .expect("tag");
    let encoded = serde_json::to_vec(&WorkerFrame {
        version: PROTOCOL_VERSION,
        request_id: "canonical-frame".into(),
        sequence: 1,
        timestamp_ms,
        content_base64,
        authentication_tag,
    })
    .expect("frame JSON");
    let decoded: WorkerFrame = serde_json::from_slice(&encoded).expect("decoded frame");
    let mut sequence = 0;
    let decoded = validate_frame(&key, "canonical-frame", &mut sequence, &decoded).expect("frame");
    assert!(matches!(decoded, WorkerFrameContent::Complete { .. }));
    assert_eq!(sequence, 1);
}

#[test]
fn worker_frames_round_trip_both_approval_review_notice_kinds() {
    for notice in [
        ApprovalReviewNotice::AutomaticApproval {
            notice: AutomaticApprovalNotice {
                action: "web.search".into(),
                resource: "configured search provider".into(),
                risk_level: colossus_contracts::RiskLevel::Low,
                reason: "read-only configured search".into(),
            },
        },
        ApprovalReviewNotice::RiskReviewFallback {
            notice: RiskReviewFallbackNotice {
                action: "web.search".into(),
                resource: "configured search provider".into(),
                failure: colossus_contracts::RiskReviewFailure::InvalidAssessment,
                reason: "manual approval is required".into(),
            },
        },
    ] {
        let encoded = serde_json::to_vec(&WorkerFrameContent::Notice {
            notice: notice.clone(),
        })
        .expect("notice frame");
        let decoded: WorkerFrameContent =
            serde_json::from_slice(&encoded).expect("decode notice frame");
        assert!(matches!(
            decoded,
            WorkerFrameContent::Notice {
                notice: decoded_notice
            } if decoded_notice == notice
        ));
    }
}

#[test]
fn authentication_detects_tampering_and_replay() {
    let key = [7_u8; 32];
    let mut request =
        signed_request(&key, WorkerOperation::Ping, None, "connection-one").expect("request");
    request.tool_interface = Some(colossus_contracts::ToolInterface::CodeOnly);
    assert!(
        validate_request(
            &key,
            &request,
            &Mutex::new(ReplayGuard::default()),
            "connection-one"
        )
        .is_err()
    );
    request.tool_interface = None;
    request.operation = WorkerOperation::Echo {
        message: "tampered".into(),
    };
    let replay = Mutex::new(ReplayGuard::default());
    assert!(matches!(
        validate_request(&key, &request, &replay, "connection-one"),
        Err(WorkerError::Protocol(_))
    ));

    let request =
        signed_request(&key, WorkerOperation::Ping, None, "connection-two").expect("request");
    validate_request(&key, &request, &replay, "connection-two").expect("first request");
    assert!(matches!(
        validate_request(&key, &request, &replay, "connection-two"),
        Err(WorkerError::Protocol(message)) if message.contains("replayed")
    ));
}

fn signed_client_frame(
    key: &[u8; 32],
    request_id: &str,
    connection_nonce: &str,
    sequence: u64,
    content: ClientFrameContent,
) -> WorkerClientFrame {
    let timestamp_ms = now_ms();
    let content_base64 = BASE64.encode(serde_json::to_vec(&content).expect("content"));
    let authentication_tag = request_tag(
        key,
        &UnsignedClientFrame {
            version: PROTOCOL_VERSION,
            request_id,
            connection_nonce,
            sequence,
            timestamp_ms,
            content_base64: &content_base64,
        },
    )
    .expect("tag");
    WorkerClientFrame {
        version: PROTOCOL_VERSION,
        request_id: request_id.into(),
        connection_nonce: connection_nonce.into(),
        sequence,
        timestamp_ms,
        content_base64,
        authentication_tag,
    }
}

#[test]
fn client_frames_reject_wrong_connection_request_and_replay() {
    let key = [11_u8; 32];
    let frame = signed_client_frame(
        &key,
        "request-one",
        "connection-one",
        1,
        ClientFrameContent::Cancel,
    );
    let mut sequence = 0;
    assert!(matches!(
        validate_client_frame(
            &key,
            "request-one",
            "wrong-connection",
            &mut sequence,
            &frame,
        ),
        Err(WorkerError::Protocol(_))
    ));
    assert!(matches!(
        validate_client_frame(
            &key,
            "wrong-request",
            "connection-one",
            &mut sequence,
            &frame,
        ),
        Err(WorkerError::Protocol(_))
    ));
    validate_client_frame(&key, "request-one", "connection-one", &mut sequence, &frame)
        .expect("first frame");
    assert!(matches!(
        validate_client_frame(&key, "request-one", "connection-one", &mut sequence, &frame,),
        Err(WorkerError::Protocol(_))
    ));
}

#[tokio::test]
async fn prompt_ids_are_one_use_and_unknown_ids_fail_closed() {
    let (outbound_tx, _outbound_rx) = tokio::sync::mpsc::channel(1);
    let bridge = InteractiveRunBridge::new(outbound_tx.clone(), None);
    let (response_tx, response_rx) = tokio::sync::oneshot::channel();
    bridge
        .responses
        .lock()
        .await
        .pending
        .insert("prompt-one".into(), response_tx);
    bridge
        .respond("prompt-one", Some("answer".into()))
        .await
        .expect("first response");
    assert_eq!(
        response_rx.await.expect("answer").as_deref(),
        Some("answer")
    );
    assert!(matches!(
        bridge.respond("prompt-one", None).await,
        Err(WorkerError::Protocol(message)) if message.contains("replayed")
    ));
    assert!(matches!(
        bridge.respond("wrong-prompt", None).await,
        Err(WorkerError::Protocol(_))
    ));
}

fn test_prompt(id: &str, kind: WorkerPromptKind) -> WorkerPrompt {
    WorkerPrompt {
        command_context: None,
        prompt_id: id.into(),
        kind,
        title: "Test prompt".into(),
        question: "Continue?".into(),
        choices: vec!["Allow once".into(), "Deny".into()],
        allow_free_form: false,
        details: Value::Null,
    }
}

async fn receive_test_prompt(
    outbound: &mut tokio::sync::mpsc::Receiver<WorkerFrameContent>,
) -> WorkerPrompt {
    match outbound.recv().await.expect("worker outbound frame") {
        WorkerFrameContent::Prompt { prompt } => prompt,
        other => panic!("expected prompt, received {other:?}"),
    }
}

#[tokio::test]
async fn prompt_bridge_covers_answer_cancel_disconnect_timeout_and_run_cancel() {
    let (outbound_tx, mut outbound_rx) = tokio::sync::mpsc::channel(4);
    let bridge = InteractiveRunBridge::new(outbound_tx, None);

    let answered_bridge = bridge.clone();
    let answered = tokio::spawn(async move {
        answered_bridge
            .request(test_prompt("answered", WorkerPromptKind::UserInput))
            .await
    });
    let prompt = receive_test_prompt(&mut outbound_rx).await;
    bridge
        .respond(&prompt.prompt_id, Some("Allow once".into()))
        .await
        .expect("answer prompt");
    assert_eq!(
        answered.await.expect("answered task").expect("answer"),
        Some("Allow once".into())
    );

    let timeout_bridge = bridge.clone();
    let timed_out = tokio::spawn(async move {
        timeout_bridge
            .request_with_timeout(
                test_prompt("timeout", WorkerPromptKind::UserInput),
                Duration::from_millis(1),
            )
            .await
    });
    receive_test_prompt(&mut outbound_rx).await;
    assert!(matches!(
        timed_out.await.expect("timeout task"),
        Err(message) if message.contains("timed out")
    ));

    let cancelled_bridge = bridge.clone();
    let cancelled = tokio::spawn(async move {
        cancelled_bridge
            .request(test_prompt("cancelled", WorkerPromptKind::UserInput))
            .await
    });
    receive_test_prompt(&mut outbound_rx).await;
    let control = RunControl::default();
    bridge.cancel_run(&control).await;
    assert!(control.is_cancelled());
    assert_eq!(cancelled.await.expect("cancel task").expect("cancel"), None);
    assert_eq!(
        bridge
            .request(test_prompt("after-cancel", WorkerPromptKind::Approval))
            .await
            .expect("post-cancel request"),
        None
    );
    assert!(matches!(
        outbound_rx.try_recv(),
        Err(tokio::sync::mpsc::error::TryRecvError::Empty)
    ));

    let (disconnected_tx, disconnected_rx) = tokio::sync::mpsc::channel(1);
    drop(disconnected_rx);
    let disconnected = InteractiveRunBridge::new(disconnected_tx, None);
    assert!(matches!(
        disconnected
            .request(test_prompt("disconnect", WorkerPromptKind::Approval))
            .await,
        Err(message) if message.contains("disconnected")
    ));
}

struct SocketTestObserver {
    order: Arc<Mutex<Vec<&'static str>>>,
}

#[async_trait]
impl RunEventObserver for SocketTestObserver {
    async fn observe(&mut self, _event: RunEventEnvelope) -> Result<(), ModelProviderError> {
        self.order.lock().expect("order lock").push("event");
        Ok(())
    }
}

struct SilentSocketObserver;

#[async_trait]
impl RunEventObserver for SilentSocketObserver {
    async fn observe(&mut self, _event: RunEventEnvelope) -> Result<(), ModelProviderError> {
        Ok(())
    }
}

struct SocketTestPromptHandler {
    order: Arc<Mutex<Vec<&'static str>>>,
}

#[async_trait]
impl WorkerPromptHandler for SocketTestPromptHandler {
    async fn notice(&self, _notice: ApprovalReviewNotice) -> Result<(), WorkerError> {
        self.order.lock().expect("order lock").push("notice");
        Ok(())
    }

    async fn prompt(&self, _prompt: WorkerPrompt) -> Result<Option<String>, WorkerError> {
        self.order.lock().expect("order lock").push("prompt");
        Ok(Some("Allow once".into()))
    }
}

struct PromptDropSignal(Option<tokio::sync::oneshot::Sender<()>>);

impl Drop for PromptDropSignal {
    fn drop(&mut self) {
        if let Some(signal) = self.0.take() {
            let _ = signal.send(());
        }
    }
}

struct BlockingSocketPromptHandler {
    started: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    dropped: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    calls: Arc<std::sync::atomic::AtomicUsize>,
}

#[async_trait]
impl WorkerPromptHandler for BlockingSocketPromptHandler {
    async fn prompt(&self, _prompt: WorkerPrompt) -> Result<Option<String>, WorkerError> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        let _drop_signal = PromptDropSignal(self.dropped.lock().expect("drop signal lock").take());
        if let Some(started) = self.started.lock().expect("start signal lock").take() {
            let _ = started.send(());
        }
        std::future::pending().await
    }
}

struct FailingSocketPromptHandler;

#[async_trait]
impl WorkerPromptHandler for FailingSocketPromptHandler {
    async fn prompt(&self, _prompt: WorkerPrompt) -> Result<Option<String>, WorkerError> {
        Err(WorkerError::Unavailable(
            "test interactive client disconnected".into(),
        ))
    }
}

struct HostedWorkerFixture {
    runtime: Arc<Runtime>,
    _directory: tempfile::TempDir,
    client: WorkerClient,
    control: colossus_worker_protocol::WorkerControlClient,
    shutdown: tokio::sync::oneshot::Sender<()>,
    server: tokio::task::JoinHandle<Result<(), WorkerError>>,
}

impl HostedWorkerFixture {
    async fn stop(self) {
        let _ = self.shutdown.send(());
        tokio::time::timeout(Duration::from_secs(5), self.server)
            .await
            .expect("worker fixture shutdown timeout")
            .expect("worker fixture server task")
            .expect("worker fixture graceful shutdown");
    }
}

async fn hosted_worker_fixture_with_configure(
    configure: impl FnOnce(&mut RuntimeConfig),
) -> HostedWorkerFixture {
    hosted_worker_fixture_with_home(false, configure).await
}

async fn hosted_worker_fixture_with_home(
    home_backed: bool,
    configure: impl FnOnce(&mut RuntimeConfig),
) -> HostedWorkerFixture {
    #[cfg(windows)]
    let directory = if home_backed {
        let user_profile = std::env::var_os("COLOSSUS_NATIVE_TEST_ROOT")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(std::path::PathBuf::from)
            .filter(|path| path.is_absolute())
            .expect("absolute Windows user profile");
        tempfile::Builder::new()
            .prefix("colossus-worker-")
            .tempdir_in(user_profile)
            .expect("worker fixture directory")
    } else {
        tempfile::tempdir().expect("worker fixture directory")
    };
    #[cfg(not(windows))]
    let directory = tempfile::tempdir().expect("worker fixture directory");
    #[cfg(windows)]
    let root = if home_backed {
        // An explicit home validates its ancestors, so the fixture must not
        // inherit broad permissions from the Windows temporary directory.
        let path = directory.path().join("private-runtime");
        colossus_windows_native::create_private_directory(&path)
            .expect("private worker fixture root");
        path
    } else {
        directory.path().to_owned()
    };
    #[cfg(not(windows))]
    let root = directory.path().to_owned();
    let root = root
        .canonicalize()
        .expect("canonical worker fixture directory");
    let mut config = RuntimeConfig::offline_template(root.join("state.redb"));
    config.workflows.repository = root.join("workflows-bundled");
    config.workflows.user = root.join("workflows-user");
    configure(&mut config);
    for path in [&config.workflows.repository, &config.workflows.user] {
        std::fs::create_dir_all(path).expect("worker fixture library directory");
    }

    let options = RuntimeOpenOptions::for_workspace(&root).expect("worker fixture options");
    let options = if home_backed {
        options
            .with_colossus_home(root.join("home"))
            .expect("explicit home")
    } else {
        options
    };
    let server = WorkerServer::open_at_workspace(
        &config,
        Arc::new(AllowApproval {
            approved_by: "worker-stack-regression".into(),
        }),
        options,
    )
    .expect("worker fixture server")
    .prepare_worker_ipc()
    .await
    .expect("bound worker fixture server");
    let client = WorkerClient::from_config(&config).expect("worker fixture client");
    let authentication = WorkerAuthenticationKey::load(
        &config
            .worker_ipc_auth_path()
            .expect("worker fixture authentication path"),
    )
    .expect("worker fixture authentication");
    let control = colossus_worker_protocol::WorkerControlClient::new(
        client.endpoint(),
        zeroize::Zeroizing::new(*authentication.expose()),
    )
    .expect("native worker control client");
    let runtime = Arc::clone(&server.runtime);
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
    let server_task = tokio::spawn(server.serve_until(async move {
        let _ = shutdown_rx.await;
    }));
    tokio::time::timeout(Duration::from_secs(5), client.ping())
        .await
        .expect("worker fixture readiness timeout")
        .expect("worker fixture readiness");
    HostedWorkerFixture {
        runtime,
        _directory: directory,
        client,
        control,
        shutdown: shutdown_tx,
        server: server_task,
    }
}

async fn hosted_worker_fixture() -> HostedWorkerFixture {
    hosted_worker_fixture_with_configure(|_| {}).await
}

struct DraftSettingsPromptHandler {
    answer: Option<&'static str>,
    calls: std::sync::atomic::AtomicUsize,
}

#[async_trait]
impl WorkerPromptHandler for DraftSettingsPromptHandler {
    async fn prompt(&self, prompt: WorkerPrompt) -> Result<Option<String>, WorkerError> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        assert_eq!(
            prompt.kind,
            WorkerPromptKind::TerminalDraftPreferencesAcknowledgement
        );
        assert_eq!(
            prompt.choices,
            ["Save terminal settings", "Keep settings unchanged"]
        );
        assert!(!prompt.allow_free_form);
        assert!(prompt.command_context.is_none());
        Ok(self.answer.map(str::to_owned))
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn authenticated_draft_settings_prompt_authorizes_only_the_selected_save() {
    let fixture = hosted_worker_fixture_with_home(true, |config| {
        config.sandbox.backend = "danger_full_access".into();
        config.sandbox.acknowledge_danger_full_access = false;
    })
    .await;
    let draft = Uuid::now_v7().to_string();
    let initial = fixture.runtime.presentation_preferences().unwrap();
    let updated = TerminalPreferences {
        theme: colossus_contracts::ThemeName::HighContrast,
        ..initial.clone()
    };
    let operation = || WorkerOperation::RunInteractive {
        model_options: None,
        terminal_model: None,
        saved_terminal_model: None,
        request: InteractiveWorkerRequest::TuiDraftPresentationSave {
            session_id: draft.clone(),
            preferences: updated.clone(),
            expected_preferences: Box::new(initial.clone()),
        },
        approval_mode: None,
        sandbox_boundary_acknowledgement: None,
    };
    let status = fixture
        .client
        .call(WorkerOperation::TuiDraftPresentationBoundaryStatus {
            session_id: draft.clone(),
        })
        .await
        .expect("draft boundary status");
    assert_eq!(
        serde_json::from_value::<Option<SandboxBoundaryMode>>(status).unwrap(),
        Some(SandboxBoundaryMode::DangerFullAccess)
    );
    let mut forged = serde_json::to_value(operation()).unwrap();
    forged["request"]["acknowledged"] = json!(true);
    assert!(serde_json::from_value::<WorkerOperation>(forged).is_err());
    assert_eq!(
        operation_name(&operation()),
        "run_interactive.tui_draft_presentation_save"
    );

    let mut observer = SilentSocketObserver;
    for answer in [
        Some("Keep settings unchanged"),
        Some("Save terminal settings"),
    ] {
        let prompts = DraftSettingsPromptHandler {
            answer,
            calls: std::sync::atomic::AtomicUsize::new(0),
        };
        let result = fixture
            .client
            .call_interactive::<TerminalPreferences>(
                operation(),
                &mut observer,
                &prompts,
                &RunControl::default(),
            )
            .await;
        assert_eq!(prompts.calls.load(std::sync::atomic::Ordering::Acquire), 1);
        if answer == Some("Save terminal settings") {
            assert_eq!(result.expect("acknowledged settings saved"), updated);
        } else {
            assert!(
                matches!(result, Err(WorkerError::Remote(message)) if message.contains("declined"))
            );
            assert_eq!(fixture.runtime.presentation_preferences().unwrap(), initial);
        }
        assert!(fixture.runtime.get_session(&draft).unwrap().is_none());
        assert!(fixture.runtime.list_sessions(100).unwrap().is_empty());
    }
    assert_eq!(fixture.runtime.presentation_preferences().unwrap(), updated);
    assert!(
        fixture
            .runtime
            .append_terminal_history_for_session(&draft, "no prior work authorization")
            .await
            .is_err()
    );
    fixture.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn authenticated_terminal_draft_materialization_is_exact_and_idempotent() {
    let fixture = hosted_worker_fixture().await;
    let id = Uuid::now_v7().to_string();
    let materialize = |session_id| {
        fixture
            .client
            .call(WorkerOperation::TuiSessionMaterialize { session_id })
    };
    let document = json!({"operation": "tui_session_materialize", "session_id": id});
    let operation: WorkerOperation =
        serde_json::from_value(document.clone()).expect("terminal draft wire contract");
    assert_eq!(
        canonical_authentication_bytes(&operation).expect("typed bytes"),
        canonical_authentication_bytes(&document).expect("wire bytes"),
    );
    assert!(
        serde_json::from_value::<WorkerOperation>(json!({
            "operation": "tui_session_materialize",
            "session_id": id,
            "owner": "caller-supplied"
        }))
        .is_err()
    );

    assert!(fixture.runtime.list_sessions(100).unwrap().is_empty());
    for invalid in [
        "not-a-uuid",
        "0196f16e-15c7-447d-b224-8a9f5199633b",
        "0196F16E-15C7-747D-B224-8A9F5199633B",
    ] {
        assert!(matches!(
            materialize(invalid.into()).await,
            Err(WorkerError::Remote(message)) if message.contains("canonical UUIDv7")
        ));
    }
    assert!(fixture.runtime.list_sessions(100).unwrap().is_empty());
    let (first, repeated) = tokio::join!(materialize(id.clone()), materialize(id.clone()));
    let first = first.expect("materialize terminal draft");
    assert_eq!(first["id"], id);
    assert_eq!(first, repeated.expect("retry same draft"));
    let stream_id = format!("session:{id}");
    let records = fixture.runtime.journal().read_stream(&stream_id).unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].actor.id, "terminal-user");
    assert_eq!(fixture.runtime.list_sessions(100).unwrap().len(), 1);

    let titled = fixture
        .runtime
        .create_session(Some("Keep this title"))
        .unwrap();
    let restored = materialize(titled.id)
        .await
        .expect("existing native summary");
    assert_eq!(restored["title"], "Keep this title");
    fixture.runtime.set_session_archived(&id, true).unwrap();
    assert!(matches!(
        materialize(id.clone()).await,
        Err(WorkerError::Remote(message)) if message.contains("session is archived")
    ));
    assert!(
        fixture
            .runtime
            .session_lifecycle(&id)
            .unwrap()
            .unwrap()
            .archived
    );

    let foreign = Uuid::now_v7().to_string();
    fixture
        .runtime
        .create_application_session(
            &foreign,
            Some("Application conversation"),
            colossus_contracts::Actor {
                actor_type: colossus_contracts::ActorType::User,
                id: "application-user".into(),
            },
        )
        .unwrap();
    assert!(matches!(
        materialize(foreign).await,
        Err(WorkerError::Remote(message)) if message.contains("optimistic concurrency conflict")
    ));
    fixture.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_provider_and_model_diagnostics_authenticate_against_the_real_worker() {
    let fixture = hosted_worker_fixture().await;
    let status = fixture.client.ping().await;
    let provider = fixture.control.provider_doctor("echo").await;
    let model = fixture.control.model_doctor("echo").await;
    let catalog = fixture
        .client
        .call(WorkerOperation::TerminalModelCatalog {
            profile: "echo".into(),
            refresh: false,
        })
        .await;
    let terminal = fixture
        .client
        .call(WorkerOperation::TerminalModelRoute {
            session_id: "terminal-model-test".into(),
            profile: colossus_contracts::TerminalModelProfile {
                provider_profile: "echo".into(),
                model: "echo".into(),
                context_window_tokens: 8_192,
                max_output_tokens: 512,
                confirmed_profile: None,
            },
            reasoning_effort: None,
            use_pinned: false,
        })
        .await;
    let saved_models = fixture.client.call(WorkerOperation::ModelProfiles).await;
    fixture.stop().await;

    assert_eq!(
        status.expect("native worker readiness authenticates")["terminal_model_cards"],
        true
    );
    let provider = provider.expect("native provider diagnostic authenticates");
    let model = model.expect("native model diagnostic authenticates");
    assert_eq!(provider["ready"], true);
    assert_eq!(model["ready"], true);
    assert!(!provider.to_string().contains("provider_response"));
    assert!(!model.to_string().contains("provider_response"));
    assert!(
        catalog
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| entry["id"] == "echo")
    );
    let terminal: colossus_contracts::ModelRoute =
        serde_json::from_value(terminal.expect("terminal model route authenticates"))
            .expect("normalized model route");
    assert_eq!(terminal.model, "echo");
    assert_eq!(terminal.limits.context_window_tokens, 8_192);
    assert_eq!(terminal.limits.max_output_tokens, 512);
    assert!(
        saved_models
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .all(|entry| entry["model_profile"] != terminal.model_profile.as_str())
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hosted_core_previews_and_lifecycle_fit_the_standard_worker_stack() {
    use colossus_contracts::PluginManagementRequest as Op;
    let fixture = hosted_worker_fixture_with_home(true, |_| {}).await;
    let inventory = fixture
        .client
        .call(WorkerOperation::PluginsInventory)
        .await
        .expect("inventory");
    assert_eq!(inventory[0]["manifest"]["name"], "colossus");
    assert_eq!(inventory[0]["skills"].as_array().expect("skills").len(), 5);
    assert!(!inventory.to_string().contains("instructions"));
    let digest = inventory[0]["digest"].as_str().expect("digest").to_owned();
    let preview = fixture
        .client
        .call(WorkerOperation::PluginManage {
            request: Op::SkillRead {
                skill_id: "colossus/plugin-authoring".into(),
                digest: digest.clone(),
            },
        })
        .await
        .expect("instruction preview on normal Tokio stack");
    assert!(
        preview["instructions"]
            .as_str()
            .expect("instructions")
            .contains("plugin.json")
    );
    let resources = fixture
        .client
        .call(WorkerOperation::PluginManage {
            request: Op::ResourceList {
                skill_id: "colossus/plugin-authoring".into(),
                digest,
            },
        })
        .await
        .expect("resources");
    assert!(
        resources
            .as_array()
            .expect("resources")
            .iter()
            .any(|entry| entry["path"] == "references/oci-distribution.md")
    );
    fixture
        .client
        .call(WorkerOperation::PluginManage {
            request: Op::Disable {
                name: "colossus".into(),
            },
        })
        .await
        .expect("disable");
    let inventory = fixture
        .client
        .call(WorkerOperation::PluginsInventory)
        .await
        .expect("live disabled inventory");
    assert_eq!(inventory[0]["status"], "disabled");
    assert_eq!(inventory[0]["available"], false);
    fixture
        .client
        .ping()
        .await
        .expect("worker remains responsive");
    fixture.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hosted_network_get_carries_default_permitted_large_response_over_worker_ipc() {
    const RESPONSE_BYTES: usize = 3 * 1024 * 1024;

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("large response listener");
    let address = listener.local_addr().expect("large response address");
    let origin = format!("http://{address}");
    let url = format!("{origin}/large-response");
    let http_server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("large response accept");
        let mut request = [0_u8; 1024];
        let request_bytes = stream
            .read(&mut request)
            .await
            .expect("large response request");
        assert!(
            request_bytes > 0,
            "large response request must not be empty"
        );
        let headers = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {RESPONSE_BYTES}\r\nContent-Type: application/octet-stream\r\nConnection: close\r\n\r\n"
        );
        stream
            .write_all(headers.as_bytes())
            .await
            .expect("large response headers");
        stream
            .write_all(&vec![b'x'; RESPONSE_BYTES])
            .await
            .expect("large response body");
    });
    let fixture = hosted_worker_fixture_with_configure(|config| {
        config.sandbox.network_destinations = vec![origin];
    })
    .await;

    let result = tokio::time::timeout(
        Duration::from_secs(20),
        fixture.client.call(WorkerOperation::NetworkGet { url }),
    )
    .await
    .expect("hosted large network response timeout")
    .expect("hosted large network response");
    let bytes = BASE64
        .decode(
            result["bytes_base64"]
                .as_str()
                .expect("large response base64"),
        )
        .expect("decode large response");
    assert_eq!(bytes.len(), RESPONSE_BYTES);
    assert!(bytes.iter().all(|byte| *byte == b'x'));

    http_server.await.expect("large response server");
    fixture.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hosted_run_plan_polls_snapshot_scoped_agent_on_worker_stack() {
    let fixture = hosted_worker_fixture().await;
    let mut observer = SilentSocketObserver;
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        fixture.client.run_model(
            WorkerOperation::RunPlan {
                role: "primary".into(),
                instructions: "Create one bounded plan".into(),
                prompt: "Plan a bounded test change".into(),
                attachments: Vec::new(),
                max_turns: Some(1),
                session_id: None,
                explicit_skills: Vec::new(),
                sticky_skills: Vec::new(),
            },
            &mut observer,
        ),
    )
    .await
    .expect("hosted RunPlan timeout");
    assert!(
        matches!(result, Err(WorkerError::Remote(ref message)) if message.contains("required plan create or update")),
        "the echo provider should reach the expected Plan finalization error: {result:?}"
    );
    fixture
        .client
        .ping()
        .await
        .expect("worker survived hosted RunPlan");
    fixture.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hosted_direct_plan_execute_polls_snapshot_scoped_agent_on_worker_stack() {
    let fixture = hosted_worker_fixture().await;
    let session = fixture
        .client
        .call(WorkerOperation::SessionCreate {
            title: Some("worker stack regression".into()),
        })
        .await
        .expect("create hosted Plan session");
    let session_id = session["id"]
        .as_str()
        .expect("hosted session id")
        .to_owned();
    let draft = fixture
        .client
        .call(WorkerOperation::PlanCreate {
            session_id: session_id.clone(),
            prompt: "Execute the bounded hosted Plan".into(),
            content: "# Hosted Plan".into(),
            steps: vec![PlanStep {
                index: 1,
                title: "Echo".into(),
                detail: "Complete one offline provider turn".into(),
                requires_mutation: false,
            }],
        })
        .await
        .expect("create hosted Plan");
    let plan_id = draft["id"].as_str().expect("hosted Plan id").to_owned();
    let approved = fixture
        .client
        .call(WorkerOperation::PlanApprove {
            plan_id: plan_id.clone(),
        })
        .await
        .expect("approve hosted Plan");
    let revision = approved["revision"]
        .as_u64()
        .expect("approved hosted Plan revision");

    let mut observer = SilentSocketObserver;
    let outcome = tokio::time::timeout(
        Duration::from_secs(10),
        fixture
            .client
            .call_interactive::<colossus_contracts::PlanExecutionOutcome>(
                WorkerOperation::RunInteractive {
                    model_options: None,
                    terminal_model: None,
                    saved_terminal_model: None,
                    request: InteractiveWorkerRequest::PlanExecute {
                        role: "primary".into(),
                        session_id,
                        plan_id,
                        revision,
                        strategy: PlanExecutionStrategy::Direct,
                        max_turns: Some(1),
                    },
                    approval_mode: None,
                    sandbox_boundary_acknowledgement: None,
                },
                &mut observer,
                &FailingSocketPromptHandler,
                &RunControl::default(),
            ),
    )
    .await
    .expect("hosted direct Plan execution timeout")
    .expect("hosted direct Plan execution");
    assert!(matches!(
        outcome,
        colossus_contracts::PlanExecutionOutcome::Direct {
            terminal: colossus_contracts::ControlledAgentTerminal::Completed { .. },
            ..
        }
    ));
    fixture
        .client
        .ping()
        .await
        .expect("worker survived hosted direct Plan execution");
    fixture.stop().await;
}

fn socket_test_event() -> RunEventEnvelope {
    RunEventEnvelope {
        code_cell: None,
        schema_version: 1,
        run_id: "run".into(),
        session_id: "session".into(),
        event: colossus_contracts::RunEvent::Phase {
            phase: colossus_contracts::RunPhase::Preparing,
            turn: None,
            action: Some("test".into()),
            elapsed_seconds: 0.0,
        },
    }
}

fn socket_test_notice() -> ApprovalReviewNotice {
    ApprovalReviewNotice::AutomaticApproval {
        notice: AutomaticApprovalNotice {
            action: "filesystem.read".into(),
            resource: "test".into(),
            risk_level: colossus_contracts::RiskLevel::Low,
            reason: "test".into(),
        },
    }
}

const SOCKET_TEST_REQUEST_ID: &str = "interactive-request";
const SOCKET_TEST_CONNECTION_NONCE: &str = "interactive-connection";

#[tokio::test]
async fn interactive_socket_preserves_event_notice_prompt_order() {
    let key = [21_u8; 32];
    let (client_stream, server_stream) = tokio::io::duplex(64 * 1024);
    let server = tokio::spawn(async move {
        let (outbound_tx, outbound_rx) = tokio::sync::mpsc::channel(8);
        let bridge = InteractiveRunBridge::new(outbound_tx.clone(), None);
        let run_bridge = bridge.clone();
        let control = RunControl::default();
        let run = async move {
            outbound_tx
                .send(WorkerFrameContent::Event {
                    event: socket_test_event(),
                })
                .await
                .map_err(|_| WorkerError::Protocol("ordered event channel closed".into()))?;
            outbound_tx
                .send(WorkerFrameContent::Notice {
                    notice: socket_test_notice(),
                })
                .await
                .map_err(|_| WorkerError::Protocol("ordered notice channel closed".into()))?;
            let answer = run_bridge
                .request(test_prompt("ordered", WorkerPromptKind::Approval))
                .await
                .map_err(WorkerError::Protocol)?;
            Ok(json!({ "answer": answer }))
        };
        server::drive_interactive_connection(
            server_stream,
            server::InteractiveConnectionContext {
                key: &key,
                request_id: SOCKET_TEST_REQUEST_ID,
                connection_nonce: SOCKET_TEST_CONNECTION_NONCE,
                settle_without_client: false,
            },
            outbound_rx,
            bridge,
            &control,
            run,
        )
        .await
    });

    let order = Arc::new(Mutex::new(Vec::new()));
    let mut observer = SocketTestObserver {
        order: Arc::clone(&order),
    };
    let prompts = SocketTestPromptHandler {
        order: Arc::clone(&order),
    };
    let result = client::drive_interactive_client::<_, Value>(
        client_stream,
        &key,
        SOCKET_TEST_REQUEST_ID,
        SOCKET_TEST_CONNECTION_NONCE,
        &mut observer,
        &prompts,
        &RunControl::default(),
    )
    .await
    .expect("interactive result");
    assert_eq!(result["answer"], "Allow once");
    assert_eq!(
        *order.lock().expect("order lock"),
        vec!["event", "notice", "prompt"]
    );
    server
        .await
        .expect("server task")
        .expect("server connection");
}

#[tokio::test]
async fn interactive_socket_cancel_releases_waiter_and_rejects_late_prompt() {
    let key = [22_u8; 32];
    let (client_stream, server_stream) = tokio::io::duplex(64 * 1024);
    let server = tokio::spawn(async move {
        let (outbound_tx, outbound_rx) = tokio::sync::mpsc::channel(8);
        let bridge = InteractiveRunBridge::new(outbound_tx, None);
        let run_bridge = bridge.clone();
        let control = RunControl::default();
        let run_control = control.clone();
        let run = async move {
            let first = run_bridge
                .request(test_prompt("cancelled", WorkerPromptKind::UserInput))
                .await
                .map_err(WorkerError::Protocol)?;
            let second = run_bridge
                .request(test_prompt("after-cancel", WorkerPromptKind::Approval))
                .await
                .map_err(WorkerError::Protocol)?;
            Ok(json!({
                "first": first,
                "second": second,
                "cancelled": run_control.is_cancelled(),
            }))
        };
        server::drive_interactive_connection(
            server_stream,
            server::InteractiveConnectionContext {
                key: &key,
                request_id: SOCKET_TEST_REQUEST_ID,
                connection_nonce: SOCKET_TEST_CONNECTION_NONCE,
                settle_without_client: false,
            },
            outbound_rx,
            bridge,
            &control,
            run,
        )
        .await
    });

    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let (dropped_tx, dropped_rx) = tokio::sync::oneshot::channel();
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let prompts = BlockingSocketPromptHandler {
        started: Mutex::new(Some(started_tx)),
        dropped: Mutex::new(Some(dropped_tx)),
        calls: Arc::clone(&calls),
    };
    let control = RunControl::default();
    let client_control = control.clone();
    let client_task = tokio::spawn(async move {
        let mut observer = SilentSocketObserver;
        client::drive_interactive_client::<_, Value>(
            client_stream,
            &key,
            SOCKET_TEST_REQUEST_ID,
            SOCKET_TEST_CONNECTION_NONCE,
            &mut observer,
            &prompts,
            &client_control,
        )
        .await
    });
    started_rx.await.expect("prompt started");
    control.cancel();
    let result = tokio::time::timeout(Duration::from_secs(2), client_task)
        .await
        .expect("cancelled client timeout")
        .expect("client task")
        .expect("cancelled interactive result");
    dropped_rx.await.expect("local prompt future dropped");
    assert_eq!(result["first"], Value::Null);
    assert_eq!(result["second"], Value::Null);
    assert_eq!(result["cancelled"], true);
    assert_eq!(
        calls.load(std::sync::atomic::Ordering::Acquire),
        1,
        "the post-cancel prompt must never reach the client"
    );
    server
        .await
        .expect("server task")
        .expect("server connection");
}

#[tokio::test]
async fn interactive_socket_interrupts_open_prompt_on_terminal_frame_or_disconnect() {
    for terminal in [
        Some(WorkerFrameContent::Error {
            message: "terminal failure".into(),
        }),
        None,
    ] {
        let key = [23_u8; 32];
        let (client_stream, mut server_stream) = tokio::io::duplex(64 * 1024);
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            write_signed_frame(
                &mut server_stream,
                &key,
                SOCKET_TEST_REQUEST_ID,
                1,
                WorkerFrameContent::Prompt {
                    prompt: test_prompt("blocking", WorkerPromptKind::UserInput),
                },
            )
            .await
            .expect("write prompt frame");
            started_rx.await.expect("client opened prompt");
            if let Some(content) = terminal {
                write_signed_frame(&mut server_stream, &key, SOCKET_TEST_REQUEST_ID, 2, content)
                    .await
                    .expect("write terminal frame");
            }
        });

        let (dropped_tx, dropped_rx) = tokio::sync::oneshot::channel();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let prompts = BlockingSocketPromptHandler {
            started: Mutex::new(Some(started_tx)),
            dropped: Mutex::new(Some(dropped_tx)),
            calls: Arc::clone(&calls),
        };
        let mut observer = SilentSocketObserver;
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            client::drive_interactive_client::<_, Value>(
                client_stream,
                &key,
                SOCKET_TEST_REQUEST_ID,
                SOCKET_TEST_CONNECTION_NONCE,
                &mut observer,
                &prompts,
                &RunControl::default(),
            ),
        )
        .await
        .expect("prompt interruption timeout");
        assert!(result.is_err());
        dropped_rx.await.expect("prompt future dropped");
        assert_eq!(calls.load(std::sync::atomic::Ordering::Acquire), 1);
        server.await.expect("server task");
    }
}

#[tokio::test]
async fn interactive_socket_disconnect_cancels_server_and_clears_waiters() {
    let key = [24_u8; 32];
    let (client_stream, server_stream) = tokio::io::duplex(64 * 1024);
    let server = tokio::spawn(async move {
        let (outbound_tx, outbound_rx) = tokio::sync::mpsc::channel(8);
        let bridge = InteractiveRunBridge::new(outbound_tx, None);
        let inspect = bridge.clone();
        let run_bridge = bridge.clone();
        let control = RunControl::default();
        let run = async move {
            run_bridge
                .request(test_prompt("disconnect", WorkerPromptKind::Approval))
                .await
                .map(|answer| json!({ "answer": answer }))
                .map_err(WorkerError::Protocol)
        };
        let result = server::drive_interactive_connection(
            server_stream,
            server::InteractiveConnectionContext {
                key: &key,
                request_id: SOCKET_TEST_REQUEST_ID,
                connection_nonce: SOCKET_TEST_CONNECTION_NONCE,
                settle_without_client: false,
            },
            outbound_rx,
            bridge,
            &control,
            run,
        )
        .await;
        let responses = inspect.responses.lock().await;
        (result, responses.cancelled, responses.pending.len())
    });

    let mut observer = SilentSocketObserver;
    let result = client::drive_interactive_client::<_, Value>(
        client_stream,
        &key,
        SOCKET_TEST_REQUEST_ID,
        SOCKET_TEST_CONNECTION_NONCE,
        &mut observer,
        &FailingSocketPromptHandler,
        &RunControl::default(),
    )
    .await;
    assert!(matches!(result, Err(WorkerError::Unavailable(_))));
    let (server_result, cancelled, pending) = tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .expect("server disconnect timeout")
        .expect("server task");
    assert!(server_result.is_err());
    assert!(cancelled);
    assert_eq!(pending, 0);
}

#[tokio::test]
async fn failed_stop_write_preserves_an_authenticated_terminal_receipt() {
    let key = [29_u8; 32];
    let (client_reader, mut server_writer) = tokio::io::duplex(4096);
    let (client_writer, closed_server_reader) = tokio::io::duplex(1024);
    drop(closed_server_reader);

    let control = RunControl::interruptible();
    control.interrupt();
    let mut observer = SilentSocketObserver;
    let client = client::drive_interactive_client::<_, Value>(
        tokio::io::join(client_reader, client_writer),
        &key,
        SOCKET_TEST_REQUEST_ID,
        SOCKET_TEST_CONNECTION_NONCE,
        &mut observer,
        &FailingSocketPromptHandler,
        &control,
    );
    let reply = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        write_signed_frame(
            &mut server_writer,
            &key,
            SOCKET_TEST_REQUEST_ID,
            1,
            WorkerFrameContent::Complete {
                result: json!("settled"),
            },
        )
        .await
        .expect("terminal receipt");
    };
    let (result, ()) = tokio::join!(client, reply);
    assert_eq!(result.expect("signed terminal reply"), "settled");
}

#[tokio::test]
async fn acknowledged_interrupt_settles_after_terminal_disconnect() {
    let key = [30_u8; 32];
    let (mut client_stream, server_stream) = tokio::io::duplex(64 * 1024);
    let (interrupted_tx, interrupted_rx) = tokio::sync::oneshot::channel();
    let (settled_tx, settled_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (outbound_tx, outbound_rx) = tokio::sync::mpsc::channel(8);
        let bridge = InteractiveRunBridge::new(outbound_tx.clone(), None);
        let control = RunControl::interruptible();
        let run = async {
            control.interrupted().await;
            interrupted_tx.send(()).expect("client sees interrupt");
            // Make settlement depend on the server observing EOF first.
            outbound_tx.closed().await;
            settled_tx
                .send(())
                .expect("run retained settlement ownership");
            Ok(Value::Null)
        };
        server::drive_interactive_connection(
            server_stream,
            server::InteractiveConnectionContext {
                key: &key,
                request_id: SOCKET_TEST_REQUEST_ID,
                connection_nonce: SOCKET_TEST_CONNECTION_NONCE,
                settle_without_client: false,
            },
            outbound_rx,
            bridge,
            &control,
            run,
        )
        .await
    });

    write_signed_client_frame(
        &mut client_stream,
        &key,
        SOCKET_TEST_REQUEST_ID,
        SOCKET_TEST_CONNECTION_NONCE,
        1,
        ClientFrameContent::Interrupt,
    )
    .await
    .expect("authenticated interrupt");
    tokio::time::timeout(Duration::from_secs(2), interrupted_rx)
        .await
        .expect("server accepts interrupt")
        .expect("runtime receives interrupt");
    drop(client_stream);
    let server_result = tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .expect("settlement survives disconnect")
        .expect("server task");
    assert!(server_result.is_err());
    settled_rx.await.expect("operation settled");
}

#[tokio::test]
async fn interactive_socket_disconnect_settles_bounded_operation() {
    let key = [26_u8; 32];
    let (client_stream, server_stream) = tokio::io::duplex(64 * 1024);
    let (started_tx, started_rx) = tokio::sync::oneshot::channel();
    let (settled_tx, settled_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (outbound_tx, outbound_rx) = tokio::sync::mpsc::channel(8);
        let bridge = InteractiveRunBridge::new(outbound_tx, None);
        let control = RunControl::default();
        let run = async {
            started_tx.send(()).expect("client observes effect start");
            while !control.is_cancelled() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            settled_tx
                .send(())
                .expect("client observes effect settlement");
            Ok(Value::Null)
        };
        server::drive_interactive_connection(
            server_stream,
            server::InteractiveConnectionContext {
                key: &key,
                request_id: SOCKET_TEST_REQUEST_ID,
                connection_nonce: SOCKET_TEST_CONNECTION_NONCE,
                settle_without_client: true,
            },
            outbound_rx,
            bridge,
            &control,
            run,
        )
        .await
    });

    started_rx.await.expect("operation begins");
    drop(client_stream);
    let server_result = tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .expect("disconnected operation settlement timeout")
        .expect("server task");
    assert!(server_result.is_err());
    settled_rx.await.expect("active operation settled");
}

#[tokio::test]
async fn interactive_client_stale_worker_error_has_restart_guidance() {
    let key = [25_u8; 32];
    let (mut client_stream, mut server_stream) = tokio::io::duplex(1024);
    let server = tokio::spawn(async move {
        let hello: ClientHello = read_message(&mut server_stream, 1024)
            .await
            .expect("client hello");
        write_message(
            &mut server_stream,
            &ServerHello {
                version: PROTOCOL_VERSION - 1,
                challenge: hello.challenge,
                server_nonce: "a".repeat(64),
                timestamp_ms: now_ms(),
                authentication_tag: String::new(),
            },
            1024,
        )
        .await
        .expect("stale server hello");
    });

    let error = client_handshake(&mut client_stream, &key)
        .await
        .expect_err("stale worker must fail");
    assert!(error.to_string().contains("restart the worker"));
    server.await.expect("server task");
}

#[tokio::test]
async fn interactive_worker_approval_accepts_only_the_exact_allow_choice() {
    let mut request = colossus_policy::effect_request(
        colossus_policy::system_actor("worker-test"),
        "filesystem.write",
        "note.txt",
        json!({"content": "bounded"}),
    );
    request.risk.reason = Some("risk-auto skipped because this action is ineligible".into());
    let decision = PolicyDecision {
        decision_id: "decision-test".into(),
        policy_revision: "test-v1".into(),
        outcome: colossus_contracts::DecisionOutcome::RequireApproval,
        reason: "operator must approve".into(),
        obligations: colossus_contracts::PolicyObligations::default(),
    };

    for (answer, expected_approval) in [("Allow once", true), ("Deny", false)] {
        let (outbound_tx, mut outbound_rx) = tokio::sync::mpsc::channel(1);
        let bridge = InteractiveRunBridge::new(outbound_tx, None);
        let responder_bridge = bridge.clone();
        let answer = answer.to_owned();
        let responder = tokio::spawn(async move {
            let prompt = receive_test_prompt(&mut outbound_rx).await;
            assert_eq!(prompt.kind, WorkerPromptKind::Approval);
            assert!(prompt.question.contains("risk-auto skipped"));
            assert_eq!(
                prompt.details["risk"]["reason"],
                "risk-auto skipped because this action is ineligible"
            );
            assert_eq!(prompt.details["actor"]["actor_type"], "system");
            assert_eq!(prompt.details["actor"]["id"], "worker-test");
            assert_eq!(prompt.details["reason"], "operator must approve");
            responder_bridge
                .respond(&prompt.prompt_id, Some(answer))
                .await
                .expect("approval response");
        });
        let provider = WorkerInteractiveApproval::new(WorkerApprovalModeState::new(Some(
            WorkerApprovalMode::Ask,
        )));
        let proof = ACTIVE_INTERACTIVE_RUN
            .scope(
                bridge,
                provider.request_approval(&request, "request-hash", &decision, None),
            )
            .await
            .expect("approval result");
        responder.await.expect("responder");
        assert_eq!(proof.is_some(), expected_approval);
    }
}

#[tokio::test]
async fn interactive_worker_forwards_automatic_approval_notices_without_prompting() {
    let (outbound_tx, mut outbound_rx) = tokio::sync::mpsc::channel(1);
    let bridge = InteractiveRunBridge::new(outbound_tx, None);
    let provider = WorkerInteractiveApproval::new(WorkerApprovalModeState::new(Some(
        WorkerApprovalMode::RiskAuto,
    )));
    let notice = AutomaticApprovalNotice {
        action: "web.search".into(),
        resource: "configured search provider".into(),
        risk_level: colossus_contracts::RiskLevel::Low,
        reason: "read-only configured search".into(),
    };

    ACTIVE_INTERACTIVE_RUN
        .scope(bridge, provider.automatic_approval_granted(notice.clone()))
        .await;

    assert_eq!(
        outbound_rx.recv().await,
        Some(WorkerFrameContent::Notice {
            notice: ApprovalReviewNotice::AutomaticApproval { notice }
        })
    );
}

#[tokio::test]
async fn interactive_worker_uses_the_client_scoped_approval_mode_override() {
    let (outbound_tx, mut outbound_rx) = tokio::sync::mpsc::channel(1);
    let bridge = InteractiveRunBridge::new(outbound_tx, Some(WorkerApprovalMode::FullAccess));
    let provider = WorkerInteractiveApproval::new(WorkerApprovalModeState::new(Some(
        WorkerApprovalMode::Deny,
    )));
    let request = colossus_policy::effect_request(
        colossus_policy::system_actor("worker-mode-test"),
        "shell.run",
        "workspace",
        json!({"command": "cargo test"}),
    );
    let decision = PolicyDecision {
        decision_id: "decision-mode-test".into(),
        policy_revision: "test-v1".into(),
        outcome: colossus_contracts::DecisionOutcome::RequireApproval,
        reason: "operator must approve".into(),
        obligations: colossus_contracts::PolicyObligations::default(),
    };

    let proof = ACTIVE_INTERACTIVE_RUN
        .scope(
            bridge,
            provider.request_approval(&request, "request-hash", &decision, None),
        )
        .await
        .expect("client-scoped full access");
    assert!(proof.is_some());
    assert!(outbound_rx.try_recv().is_err());

    let (outbound_tx, _outbound_rx) = tokio::sync::mpsc::channel(1);
    let bridge = InteractiveRunBridge::new(outbound_tx, Some(WorkerApprovalMode::RiskAuto));
    assert!(
        ACTIVE_INTERACTIVE_RUN
            .scope(bridge, async { provider.risk_auto_enabled() })
            .await
    );
}

#[tokio::test]
async fn worker_wide_approval_mode_changes_apply_without_a_restart() {
    let mode = WorkerApprovalModeState::new(Some(WorkerApprovalMode::Deny));
    assert_eq!(
        colossus_api_runtime::PublicApprovalModeProvider::public_approval_mode(&mode),
        colossus_api_runtime::PublicApprovalMode::Deny
    );
    let provider = WorkerInteractiveApproval::new(mode.clone());
    let request = colossus_policy::effect_request(
        colossus_policy::system_actor("worker-live-mode-test"),
        "shell.run",
        "workspace",
        json!({"command": "cargo test"}),
    );
    let decision = PolicyDecision {
        decision_id: "decision-live-mode-test".into(),
        policy_revision: "test-v1".into(),
        outcome: colossus_contracts::DecisionOutcome::RequireApproval,
        reason: "operator must approve".into(),
        obligations: colossus_contracts::PolicyObligations::default(),
    };

    assert!(
        provider
            .request_approval(&request, "deny-hash", &decision, None)
            .await
            .expect("deny mode")
            .is_none()
    );
    assert!(mode.set(WorkerApprovalMode::FullAccess));
    assert_eq!(
        colossus_api_runtime::PublicApprovalModeProvider::public_approval_mode(&mode),
        colossus_api_runtime::PublicApprovalMode::FullAccess
    );
    assert!(
        provider
            .request_approval(&request, "allow-hash", &decision, None)
            .await
            .expect("full access mode")
            .is_some()
    );
}

#[tokio::test]
async fn interactive_worker_forwards_risk_review_fallback_without_prompting() {
    let (outbound_tx, mut outbound_rx) = tokio::sync::mpsc::channel(1);
    let bridge = InteractiveRunBridge::new(outbound_tx, None);
    let provider = WorkerInteractiveApproval::new(WorkerApprovalModeState::new(Some(
        WorkerApprovalMode::RiskAuto,
    )));
    let notice = RiskReviewFallbackNotice {
        action: "web.search".into(),
        resource: "configured search provider".into(),
        failure: colossus_contracts::RiskReviewFailure::InvalidAssessment,
        reason:
            "The risk evaluator response failed strict validation, so manual approval is required."
                .into(),
    };

    ACTIVE_INTERACTIVE_RUN
        .scope(bridge, provider.risk_review_fallback(notice.clone()))
        .await;

    assert_eq!(
        outbound_rx.recv().await,
        Some(WorkerFrameContent::Notice {
            notice: ApprovalReviewNotice::RiskReviewFallback { notice }
        })
    );
}

#[tokio::test]
async fn interactive_worker_drops_approval_review_notice_when_queue_is_full() {
    let (outbound_tx, mut outbound_rx) = tokio::sync::mpsc::channel(1);
    let queued = ApprovalReviewNotice::AutomaticApproval {
        notice: AutomaticApprovalNotice {
            action: "web.search".into(),
            resource: "first configured search".into(),
            risk_level: colossus_contracts::RiskLevel::Low,
            reason: "first read-only configured search".into(),
        },
    };
    outbound_tx
        .try_send(WorkerFrameContent::Notice {
            notice: queued.clone(),
        })
        .expect("fill worker notice queue");
    let bridge = InteractiveRunBridge::new(outbound_tx.clone(), None);
    let provider = WorkerInteractiveApproval::new(WorkerApprovalModeState::new(Some(
        WorkerApprovalMode::RiskAuto,
    )));

    tokio::time::timeout(
        Duration::from_millis(100),
        ACTIVE_INTERACTIVE_RUN.scope(
            bridge,
            provider.risk_review_fallback(RiskReviewFallbackNotice {
                action: "web.search".into(),
                resource: "second configured search".into(),
                failure: colossus_contracts::RiskReviewFailure::EvaluatorUnavailable,
                reason: "The risk evaluator was unavailable, so manual approval is required."
                    .into(),
            }),
        ),
    )
    .await
    .expect("a best-effort worker notice must not wait for queue capacity");

    assert_eq!(
        outbound_rx.recv().await,
        Some(WorkerFrameContent::Notice { notice: queued })
    );
    assert!(matches!(
        outbound_rx.try_recv(),
        Err(tokio::sync::mpsc::error::TryRecvError::Empty)
    ));
}

#[tokio::test]
async fn protocol_version_mismatch_has_restart_guidance() {
    assert_eq!(PROTOCOL_VERSION, 34);
    let key = [13_u8; 32];
    for incompatible_version in [PROTOCOL_VERSION - 1, PROTOCOL_VERSION + 1] {
        let mut frame =
            signed_client_frame(&key, "request", "connection", 1, ClientFrameContent::Cancel);
        frame.version = incompatible_version;
        let mut sequence = 0;
        assert!(matches!(
            validate_client_frame(&key, "request", "connection", &mut sequence, &frame),
            Err(WorkerError::Protocol(message)) if message.contains("version")
        ));

        let (mut client, mut server) = tokio::io::duplex(1024);
        let writer = tokio::spawn(async move {
            write_message(
                &mut client,
                &ClientHello {
                    version: incompatible_version,
                    challenge: "a".repeat(64),
                },
                1024,
            )
            .await
        });
        assert!(matches!(
            server_handshake(&mut server, &key).await,
            Err(WorkerError::Protocol(message)) if message.contains("restart the worker")
        ));
        writer.await.expect("hello writer").expect("hello");
    }
}

#[tokio::test]
async fn stale_worker_that_closes_the_handshake_is_reported_as_incompatible() {
    let key = [17_u8; 32];
    let (mut client, mut server) = tokio::io::duplex(1024);
    // A worker from the previous protocol rejects this client's hello and drops
    // the stream before it writes any ServerHello.
    let stale_worker = tokio::spawn(async move {
        let _hello: ClientHello = read_message(&mut server, 1024).await.expect("client hello");
        drop(server);
    });

    let error = client_handshake(&mut client, &key)
        .await
        .expect_err("stale worker must fail the client handshake");
    assert!(matches!(error, WorkerError::Io(_)));
    let outcome = handshake_failure_outcome("worker-endpoint", error);
    assert!(
        matches!(&outcome, WorkerError::Incompatible(endpoint) if endpoint == "worker-endpoint")
    );
    assert!(outcome.to_string().contains("restart the worker"));
    stale_worker.await.expect("stale worker task");
}

#[tokio::test]
async fn client_handshake_protocol_rejection_is_not_reported_as_incompatible() {
    let outcome = handshake_failure_outcome(
        "worker-endpoint",
        WorkerError::Protocol("invalid handshake".into()),
    );
    assert!(matches!(outcome, WorkerError::Protocol(message) if message.contains("invalid")));
}

#[tokio::test]
async fn oversized_client_prompt_response_is_rejected_before_write() {
    let key = [12_u8; 32];
    let (mut writer, _reader) = tokio::io::duplex(64);
    let result = write_signed_client_frame(
        &mut writer,
        &key,
        "request",
        "connection",
        1,
        ClientFrameContent::PromptResponse {
            prompt_id: "prompt".into(),
            answer: Some("x".repeat(MAX_REQUEST_BYTES + 1)),
        },
    )
    .await;
    assert!(matches!(result, Err(WorkerError::Protocol(message)) if message.contains("1 MiB")));
}

#[tokio::test]
async fn framing_rejects_oversized_lengths_before_allocation() {
    let (mut writer, mut reader) = tokio::io::duplex(64);
    let task = tokio::spawn(async move {
        writer
            .write_u32((MAX_REQUEST_BYTES + 1) as u32)
            .await
            .expect("length");
    });
    let result = read_message::<_, WorkerRequest>(&mut reader, MAX_REQUEST_BYTES).await;
    assert!(matches!(result, Err(WorkerError::Protocol(_))));
    task.await.expect("writer");
}

#[tokio::test]
async fn client_discloses_no_operation_to_an_unauthenticated_server() {
    let expected_key = [8_u8; 32];
    let fake_key = [9_u8; 32];
    let (mut client, mut server) = tokio::io::duplex(4_096);
    let fake = tokio::spawn(async move {
        let hello: ClientHello = read_message(&mut server, 1024).await.expect("hello");
        let server_nonce = hex::encode([3_u8; 32]);
        let timestamp_ms = now_ms();
        let authentication_tag = request_tag(
            &fake_key,
            &UnsignedServerHello {
                version: PROTOCOL_VERSION,
                challenge: &hello.challenge,
                server_nonce: &server_nonce,
                timestamp_ms,
            },
        )
        .expect("tag");
        write_message(
            &mut server,
            &ServerHello {
                version: PROTOCOL_VERSION,
                challenge: hello.challenge,
                server_nonce,
                timestamp_ms,
                authentication_tag,
            },
            1024,
        )
        .await
        .expect("server hello");
        read_message::<_, WorkerRequest>(&mut server, MAX_REQUEST_BYTES).await
    });
    assert!(matches!(
        client_handshake(&mut client, &expected_key).await,
        Err(WorkerError::Protocol(_))
    ));
    drop(client);
    assert!(matches!(
        fake.await.expect("fake server"),
        Err(WorkerError::Io(_))
    ));
}

#[test]
fn run_token_usage_operation_keeps_both_exact_identities_in_the_wire_contract() {
    let operation = WorkerOperation::RunTokenUsage {
        session_id: "session-usage".into(),
        run_id: "run-usage".into(),
    };
    let encoded = serde_json::to_value(&operation).expect("serialize usage query");
    assert_eq!(
        encoded,
        json!({
            "operation": "run_token_usage", "session_id": "session-usage", "run_id": "run-usage"
        })
    );
    assert_eq!(operation_name(&operation), "run_token_usage");
    assert!(matches!(
        serde_json::from_value::<WorkerOperation>(encoded).expect("deserialize usage query"),
        WorkerOperation::RunTokenUsage { session_id, run_id }
            if session_id == "session-usage" && run_id == "run-usage"
    ));
    assert!(
        serde_json::from_value::<WorkerOperation>(json!({
            "operation": "run_token_usage", "session_id": "session-usage", "run_id": "run-usage",
            "usage": { "total_tokens": 0 }
        }))
        .is_err()
    );
}

#[tokio::test]
async fn run_token_usage_worker_query_preserves_missing_accounting_without_creating_a_run() {
    let fixture = hosted_worker_fixture_with_configure(|_| {}).await;
    let session = fixture
        .client
        .call(WorkerOperation::SessionCreate { title: None })
        .await
        .expect("create query session");
    let session_id = session["id"].as_str().expect("session id").to_owned();
    let error = fixture
        .client
        .call(WorkerOperation::RunTokenUsage {
            session_id: session_id.clone(),
            run_id: "missing-run".into(),
        })
        .await
        .expect_err("absent run is not fabricated zero usage");
    assert!(error.to_string().contains("run token usage"));
    let after = fixture
        .client
        .call(WorkerOperation::SessionGet { session_id })
        .await
        .expect("session after read-only query");
    assert_eq!(after["message_count"], 0);
    assert!(after["last_run_id"].is_null());
    fixture.stop().await;
}
