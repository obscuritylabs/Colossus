use super::*;
use colossus_contracts::ModelToolCall;

fn message(role: ModelMessageRole, body: &str) -> ModelMessage {
    ModelMessage {
        role,
        content: body.into(),
        tool_calls: Vec::new(),
        tool_call_id: None,
        agent_message_origin: None,
    }
}

#[tokio::test]
async fn session_recovery_links_a_validated_prefix_and_preserves_review_across_restart() {
    for adapter in [StorageAdapter::Redb, StorageAdapter::Sqlite] {
        let directory = crate::test_support::private_tempdir();
        let mut config = RuntimeConfig::offline_template(directory.path().join("journal"));
        config.storage.adapter = adapter;
        let open = || {
            Runtime::open_with_options(
                &config,
                Arc::new(DenyApproval),
                None,
                RuntimeOpenOptions::for_workspace(directory.path()).unwrap(),
            )
            .unwrap()
        };
        let runtime = open();
        let source = runtime
            .create_session(Some("Restore my history"))
            .unwrap()
            .id;
        let call_id = "legacy-call";
        let mut dangling = message(ModelMessageRole::Assistant, "incomplete turn");
        dangling.tool_calls.push(ModelToolCall {
            call_id: call_id.into(),
            name: "test.write".into(),
            arguments: json!({}),
        });
        for entry in [
            message(ModelMessageRole::User, "first question"),
            message(ModelMessageRole::Assistant, "first answer"),
            message(ModelMessageRole::User, "later question"),
            dangling,
        ] {
            runtime
                .sessions
                .append_message(&source, "legacy-run", entry, terminal_actor())
                .unwrap();
        }
        let original = runtime.session_messages(&source).unwrap();
        drop(runtime);

        let runtime = open();
        let before_inspect = runtime.journal.head().unwrap();
        let SessionRecoveryStatus::Link {
            confirmation,
            evidence,
            through_sequence,
            copied_messages,
        } = runtime
            .recover_session(&source, SessionRecoveryAction::Inspect {})
            .unwrap()
        else {
            panic!("legacy tool history should offer a linked continuation");
        };
        assert_eq!(before_inspect, runtime.journal.head().unwrap());
        assert_eq!(through_sequence, 3);
        assert_eq!(copied_messages, 3);
        assert_eq!(evidence.run_id.as_deref(), Some("legacy-run"));
        assert_eq!(
            evidence.calls,
            [SessionRecoveryToolCall {
                id: call_id.into(),
                name: Some("test.write".into())
            }]
        );
        assert!(
            runtime
                .recover_session(
                    &source,
                    SessionRecoveryAction::Apply {
                        confirmation: "stale".into()
                    }
                )
                .is_err()
        );
        let request = if adapter == StorageAdapter::Sqlite {
            SessionRecoveryAction::PrepareSend {}
        } else {
            SessionRecoveryAction::Apply { confirmation }
        };
        let SessionRecoveryStatus::Linked { link } =
            runtime.recover_session(&source, request.clone()).unwrap()
        else {
            panic!("application should return a recovery link");
        };
        assert_eq!(link.source_session_id, source);
        assert_eq!(runtime.session_messages(&source).unwrap(), original);
        assert_eq!(
            runtime
                .recover_session(&link.session_id, SessionRecoveryAction::Inspect {})
                .unwrap(),
            SessionRecoveryStatus::ReviewRequired { link: link.clone() },
        );
        let recovered = runtime.session_messages(&link.session_id).unwrap();
        assert_eq!(recovered.len(), 3);
        assert_eq!(recovered[1].message.content.plain_text(), "first answer");
        validate_model_transcript(
            &recovered
                .into_iter()
                .map(|record| record.message)
                .collect::<Vec<_>>(),
        )
        .unwrap();
        drop(runtime);

        let runtime = open();
        assert_eq!(
            runtime
                .recover_session(&link.session_id, SessionRecoveryAction::Inspect {})
                .unwrap(),
            SessionRecoveryStatus::ReviewRequired { link: link.clone() },
        );
        runtime
            .run_model_in_session(
                "default",
                "fixture",
                "a new question",
                Some(2),
                &link.session_id,
            )
            .await
            .unwrap();
        assert_eq!(
            runtime.recover_session(&source, request).unwrap(),
            SessionRecoveryStatus::Linked { link: link.clone() },
        );
        assert_eq!(runtime.session_messages(&source).unwrap(), original);
        assert_eq!(
            runtime
                .recover_session(&link.session_id, SessionRecoveryAction::ReviewEffects {})
                .unwrap(),
            SessionRecoveryStatus::Reviewed,
        );
        assert!(
            runtime
                .sessions
                .pending_recovery_review(&link.session_id)
                .unwrap()
                .is_none()
        );
        let mut resolved_call = message(ModelMessageRole::Tool, "restored by operator fixture");
        resolved_call.tool_call_id = Some(call_id.into());
        runtime
            .sessions
            .append_message(&source, "legacy-run", resolved_call, terminal_actor())
            .unwrap();
        runtime
            .sessions
            .append_message(
                &source,
                "legacy-run",
                message(ModelMessageRole::Assistant, "finished"),
                terminal_actor(),
            )
            .unwrap();
        assert_eq!(
            runtime
                .recover_session(&source, SessionRecoveryAction::Inspect {})
                .unwrap(),
            SessionRecoveryStatus::Healthy,
        );
        let mut next = message(ModelMessageRole::Assistant, "another unfinished turn");
        next.tool_calls.push(ModelToolCall {
            call_id: "later-call".into(),
            name: "test.write".into(),
            arguments: json!({}),
        });
        runtime
            .sessions
            .append_message(&source, "later-run", next, terminal_actor())
            .unwrap();
        let SessionRecoveryStatus::Link { confirmation, .. } = runtime
            .recover_session(&source, SessionRecoveryAction::Inspect {})
            .unwrap()
        else {
            panic!("a later interrupted revision must get its own recovery plan");
        };
        let SessionRecoveryStatus::Linked { link: later } = runtime
            .recover_session(&source, SessionRecoveryAction::Apply { confirmation })
            .unwrap()
        else {
            panic!("applying new recovery should return its own link");
        };
        assert_ne!(link.session_id, later.session_id);
        assert!(later.source_revision > link.source_revision);
        runtime.journal.verify().unwrap();
    }
}

#[tokio::test]
async fn session_recovery_requires_idle_source_and_keeps_missing_outcomes_pending() {
    let directory = crate::test_support::private_tempdir();
    let mut config = RuntimeConfig::offline_template(directory.path().join("journal"));
    config.use_ephemeral_storage();
    let runtime = Runtime::open_with_options(
        &config,
        Arc::new(DenyApproval),
        None,
        RuntimeOpenOptions::for_workspace(directory.path()).unwrap(),
    )
    .unwrap();
    let source = runtime.create_session(None).unwrap().id;
    let pending = PendingSessionToolTurn {
        run_id: "lost-run".into(),
        turn: 1,
        call_ids: vec!["possibly-executed".into(), "\rlegacy-invalid".into()],
    };
    runtime
        .sessions
        .begin_tool_turn(&source, pending.clone(), terminal_actor())
        .unwrap();
    let run = ExecutionContext {
        run_id: Some(pending.run_id.clone()),
        session_id: Some(source.clone()),
        ..ExecutionContext::default()
    };
    runtime
        .journal
        .append(NewEvent {
            event_version: 1,
            stream_id: format!("run:{}", pending.run_id),
            expected_stream_version: 0,
            classification: EventClassification::Domain,
            event_type: "tool.call.started.v1".into(),
            actor: system_actor("agent"),
            context: run.clone(),
            payload: json!({"turn":1,"call_id":"possibly-executed","name":"code.exec"}),
        })
        .unwrap();
    let child = ExecutionContext {
        code_cell: Some(colossus_contracts::CodeCellLineage {
            cell_id: "owned-cell".into(),
            outer_call_id: "earlier-start".into(),
            ordinal: 1,
            child_tool: "test.write".into(),
        }),
        ..run.clone()
    };
    for (version, kind) in [(1, "code.child.started.v1"), (2, "code.child.completed.v1")] {
        runtime.journal.append(NewEvent {
            event_version:1,stream_id:format!("run:{}",pending.run_id),expected_stream_version:version,
            classification:EventClassification::Domain,event_type:kind.into(),actor:system_actor("agent"),context:child.clone(),
            payload:json!({"turn":1,"dispatch_call_id":"possibly-executed","call_id":"child-write","name":"test.write","outcome":"tool.outcome_unknown"}),
        }).unwrap();
    }
    runtime.native_session_lifecycle.begin_run(&run).unwrap();
    assert!(
        runtime
            .recover_session(&source, SessionRecoveryAction::Inspect {})
            .is_err()
    );
    runtime.native_session_lifecycle.finish_run(&pending.run_id);
    let SessionRecoveryStatus::Link {
        confirmation,
        evidence,
        ..
    } = runtime
        .recover_session(&source, SessionRecoveryAction::Inspect {})
        .unwrap()
    else {
        panic!("missing evidence requires a linked continuation");
    };
    assert_eq!(evidence.run_id.as_deref(), Some("lost-run"));
    assert_eq!(evidence.turn, Some(1));
    assert_eq!(
        evidence.calls,
        [
            SessionRecoveryToolCall {
                id: "possibly-executed".into(),
                name: Some("code.exec".into())
            },
            SessionRecoveryToolCall {
                id: "child-write".into(),
                name: Some("test.write".into())
            }
        ]
    );
    assert!(matches!(
        runtime
            .recover_session(&source, SessionRecoveryAction::Apply { confirmation })
            .unwrap(),
        SessionRecoveryStatus::Linked { .. }
    ));
    assert_eq!(
        runtime.sessions.pending_tool_turn(&source).unwrap(),
        Some(pending)
    );
}
