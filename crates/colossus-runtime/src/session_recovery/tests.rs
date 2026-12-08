use super::*;
use colossus_contracts::ModelToolCall;
use colossus_ports::RunControl;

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
            review_required: true,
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
        let SessionRecoveryStatus::Linked {
            link,
            review_required: true,
        } = runtime.recover_session(&source, request.clone()).unwrap()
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
            SessionRecoveryStatus::Linked {
                link: link.clone(),
                review_required: true
            },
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
        let SessionRecoveryStatus::Linked {
            link: later,
            review_required: true,
        } = runtime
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

fn recorded_interruption(runtime: &Runtime, gateway_outcome: Option<&str>) -> String {
    let source = runtime.create_session(None).unwrap().id;
    let run_id = format!("interrupted-{source}");
    let stream = format!("run:{run_id}");
    let call_id = "tool-for-recovery";
    let context = ExecutionContext {
        correlation_id: run_id.clone(),
        session_id: Some(source.clone()),
        run_id: Some(run_id.clone()),
        ..ExecutionContext::default()
    };
    let agent = system_actor("agent");
    runtime
        .sessions
        .append_message(
            &source,
            &run_id,
            message(ModelMessageRole::User, "Try the fixture"),
            terminal_actor(),
        )
        .unwrap();
    runtime.journal.append(NewEvent {
        event_version: 1,
        stream_id: stream.clone(),
        expected_stream_version: 0,
        classification: EventClassification::System,
        event_type: "run.started.v1".into(),
        actor: agent.clone(),
        context: context.clone(),
        payload: json!({"mode": AgentRunMode::Execute, "role":"primary", "model_profile":"echo"}),
    }).unwrap();
    runtime
        .sessions
        .begin_tool_turn(
            &source,
            PendingSessionToolTurn {
                run_id: run_id.clone(),
                turn: 1,
                call_ids: vec![call_id.into()],
            },
            agent.clone(),
        )
        .unwrap();
    for (index, event_type) in std::iter::once("effect.started.v1")
        .chain(gateway_outcome)
        .enumerate()
    {
        runtime
            .journal
            .append(NewEvent {
                event_version: 1,
                stream_id: format!("effect:{run_id}"),
                expected_stream_version: index as u64,
                classification: EventClassification::Effect,
                event_type: event_type.into(),
                actor: terminal_actor(),
                context: context.clone(),
                payload: Value::Null,
            })
            .unwrap();
    }
    runtime.journal.append(NewEvent {
        event_version: 1,
        stream_id: stream,
        expected_stream_version: 1,
        classification: EventClassification::System,
        event_type: "tool.call.completed.v1".into(),
        actor: agent,
        context,
        payload: json!({"call_id":call_id, "name":"workspace.list", "output":"fixture result", "exit_code":0}),
    }).unwrap();
    source
}

fn link_for_send(runtime: &Runtime, source: &str) -> SessionRecoveryLink {
    let SessionRecoveryStatus::Linked { link, .. } = runtime
        .recover_session(source, SessionRecoveryAction::PrepareSend {})
        .unwrap()
    else {
        panic!("a tool turn without a replay candidate should open a linked conversation");
    };
    link
}

fn old_hold(runtime: &Runtime, source: &str) -> SessionRecoveryLink {
    let tail = runtime.recovery_source_tail(source).unwrap();
    let Some(Recovery::Link {
        through_sequence,
        messages,
        evidence,
        ..
    }) = runtime
        .assess_session_recovery(source, &tail, false, false)
        .unwrap()
    else {
        panic!("fixture must have a link without a replay candidate");
    };
    let link = SessionRecoveryLink {
        source_session_id: source.into(),
        source_revision: tail.stream_version,
        session_id: format!("recovered-{}", Uuid::now_v7()),
        through_sequence,
        copied_messages: messages.len(),
        evidence,
    };
    runtime
        .sessions
        .create_recovery_continuation(
            &link,
            messages,
            terminal_actor(),
            RecoveryEffectReview::Required,
        )
        .unwrap();
    link
}

struct IgnoreRunEvents;

#[async_trait::async_trait]
impl colossus_ports::RunEventObserver for IgnoreRunEvents {
    async fn observe(
        &mut self,
        _: colossus_contracts::RunEventEnvelope,
    ) -> Result<(), colossus_ports::ModelProviderError> {
        Ok(())
    }
}

async fn offered_tools(runtime: &Runtime, id: &str, control: &RunControl) -> u64 {
    let AgentRunOutcome::Completed { result } = runtime
        .run_with_mode_with_skills_stream_controlled(
            AgentRunMode::Execute,
            "primary",
            "fixture",
            "New question",
            Some(2),
            Some(id),
            &[],
            &[],
            false,
            &mut IgnoreRunEvents,
            control,
        )
        .await
        .unwrap()
    else {
        panic!("the fixture should complete");
    };
    let request = runtime
        .journal
        .read_stream(&format!("run:{}", result.run_id))
        .unwrap()
        .into_iter()
        .find(|event| event.event_type == "model.request.prepared.v1")
        .expect("model request evidence");
    runtime.journal.decrypt_payload(&request).unwrap()["tool_count"]
        .as_u64()
        .unwrap()
}

#[tokio::test]
async fn session_recovery_restores_verified_tools_without_provider_replay() {
    let directory = crate::test_support::private_tempdir();
    let config = RuntimeConfig::offline_template(directory.path().join("journal"));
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
    let verified = recorded_interruption(&runtime, Some("effect.completed.v1"));
    let missing = recorded_interruption(&runtime, None);
    let unknown = recorded_interruption(&runtime, Some("effect.outcome_unknown.v1"));
    let restored = link_for_send(&runtime, &verified);
    let source_history = runtime.session_messages(&verified).unwrap();
    // A missing policy outcome holds even while the original runtime is still open.
    let missing = link_for_send(&runtime, &missing);
    drop(runtime);

    let runtime = open();
    assert_eq!(runtime.session_messages(&verified).unwrap(), source_history);
    assert_eq!(
        runtime
            .recover_session(&restored.session_id, SessionRecoveryAction::Inspect {})
            .unwrap(),
        SessionRecoveryStatus::Healthy
    );
    let receipt = runtime
        .journal
        .read_stream(&format!("session-recovery-review:{}", restored.session_id))
        .unwrap();
    assert_eq!(
        receipt[0].event_type,
        "session.recovery.effects_verified.v1"
    );
    assert_eq!(receipt[0].actor.actor_type, ActorType::System);
    let control = RunControl::default();
    assert!(offered_tools(&runtime, &restored.session_id, &control).await > 0);
    for held in [missing, link_for_send(&runtime, &unknown)] {
        assert_eq!(
            runtime
                .recover_session(&held.session_id, SessionRecoveryAction::PrepareSend {})
                .unwrap(),
            SessionRecoveryStatus::ReviewRequired { link: held.clone() }
        );
        assert_eq!(offered_tools(&runtime, &held.session_id, &control).await, 0);
        assert_eq!(
            runtime
                .recover_session(&held.session_id, SessionRecoveryAction::ReviewEffects {})
                .unwrap(),
            SessionRecoveryStatus::Reviewed
        );
        assert_eq!(
            offered_tools(
                &runtime,
                &held.session_id,
                &control.clone().with_tools_paused()
            )
            .await,
            0,
        );
        assert!(offered_tools(&runtime, &held.session_id, &control).await > 0);
    }
}

#[tokio::test]
async fn session_recovery_rechecks_an_old_hold_and_respects_canonical_process_outcomes() {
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
    for (status, reverified, send_from_source) in [
        (
            colossus_contracts::ProcessSessionStatus::Exited,
            true,
            false,
        ),
        (colossus_contracts::ProcessSessionStatus::Exited, true, true),
        (
            colossus_contracts::ProcessSessionStatus::Interrupted,
            false,
            false,
        ),
        (
            colossus_contracts::ProcessSessionStatus::OutcomeUnknown,
            false,
            false,
        ),
    ] {
        let source = recorded_interruption(&runtime, Some("effect.completed.v1"));
        let link = old_hold(&runtime, &source);
        let run_id = format!("older-shell-{source}");
        let id = Uuid::now_v7().to_string();
        let context = ExecutionContext {
            correlation_id: run_id.clone(),
            session_id: Some(source.clone()),
            run_id: Some(run_id.clone()),
            ..ExecutionContext::default()
        };
        // A process absent from the live registry can still have an unknown
        // canonical outcome, including after restart or registry eviction.
        let summary = colossus_contracts::ProcessSessionSummary {
            id: id.clone(),
            session_id: source.clone(),
            run_id,
            owner: terminal_actor(),
            subagent_id: None,
            lifetime: colossus_contracts::ProcessLifetime::Workspace,
            status,
            command: "fixture".into(),
            cwd: ".".into(),
            created_at_ms: 0,
            deadline_ms: None,
            exit_code: reverified.then_some(0),
            reason: None,
            truncated: false,
            output_sequence: 0,
        };
        runtime
            .journal
            .append(NewEvent {
                event_version: 1,
                stream_id: format!("process-session:{id}"),
                expected_stream_version: 0,
                classification: EventClassification::Domain,
                event_type: "process_session.changed".into(),
                actor: terminal_actor(),
                context,
                payload: json!(summary),
            })
            .unwrap();
        assert_eq!(
            runtime
                .recover_session(&link.session_id, SessionRecoveryAction::Inspect {})
                .unwrap(),
            SessionRecoveryStatus::ReviewRequired { link: link.clone() },
        );
        if send_from_source {
            assert_eq!(link_for_send(&runtime, &source), link);
        } else {
            let status = runtime
                .recover_session(&link.session_id, SessionRecoveryAction::PrepareSend {})
                .unwrap();
            assert_eq!(
                status,
                if reverified {
                    SessionRecoveryStatus::Healthy
                } else {
                    SessionRecoveryStatus::ReviewRequired { link: link.clone() }
                }
            );
        }
        assert_eq!(
            runtime
                .sessions
                .pending_recovery_review(&link.session_id)
                .unwrap()
                .is_none(),
            reverified
        );
    }
}

#[tokio::test]
async fn session_recovery_can_verify_a_turn_previously_settled_by_the_terminal() {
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
    let source = recorded_interruption(&runtime, Some("effect.completed.v1"));
    let pending = runtime
        .sessions
        .pending_tool_turn(&source)
        .unwrap()
        .unwrap();
    let call = ModelToolCall {
        call_id: pending.call_ids[0].clone(),
        name: "workspace.list".into(),
        arguments: json!({}),
    };
    let mut assistant = message(ModelMessageRole::Assistant, "");
    assistant.tool_calls.push(call.clone());
    let mut observation = message(ModelMessageRole::Tool, "fixture result");
    observation.tool_call_id = Some(call.call_id);
    let completed = runtime
        .sessions
        .complete_tool_turn(
            &source,
            &pending,
            vec![
                SessionMessageAppend {
                    message: assistant,
                    actor: Actor {
                        actor_type: ActorType::Model,
                        id: "echo".into(),
                    },
                },
                SessionMessageAppend {
                    message: observation,
                    actor: system_actor("agent"),
                },
            ],
            terminal_actor(),
        )
        .unwrap();
    let tail = runtime.recovery_source_tail(&source).unwrap();
    assert!(
        runtime
            .verify_committed_effects(&tail, &source, &completed[0])
            .unwrap()
    );
}

#[tokio::test]
async fn session_recovery_accepts_a_later_outcome_for_the_exact_open_effect() {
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
    let source = recorded_interruption(&runtime, None);
    let held = link_for_send(&runtime, &source);
    assert!(
        runtime
            .sessions
            .pending_recovery_review(&held.session_id)
            .unwrap()
            .is_some()
    );
    let start = runtime
        .journal
        .read_stream(&format!("effect:interrupted-{source}"))
        .unwrap()
        .pop()
        .unwrap();
    runtime
        .journal
        .append(NewEvent {
            event_version: 1,
            stream_id: start.stream_id,
            expected_stream_version: start.stream_version,
            classification: EventClassification::Effect,
            event_type: "effect.completed.v1".into(),
            actor: start.actor,
            context: start.context,
            payload: Value::Null,
        })
        .unwrap();
    assert_eq!(
        runtime
            .recover_session(&held.session_id, SessionRecoveryAction::PrepareSend {})
            .unwrap(),
        SessionRecoveryStatus::Healthy
    );
    assert!(
        runtime
            .sessions
            .pending_recovery_review(&held.session_id)
            .unwrap()
            .is_none()
    );
}
