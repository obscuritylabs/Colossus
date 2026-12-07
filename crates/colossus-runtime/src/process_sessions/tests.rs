use super::*;
use colossus_testkit::InMemoryEventJournal;

pub(crate) fn seed_released_workspace_output(
    registry: &ProcessSessions,
    chat: &str,
    output: &[u8],
) {
    let session = Arc::new(ManagedSession::new(
        registry.journal.clone(),
        context("seed", chat),
        ProcessSessionSummary {
            session_id: chat.into(),
            run_id: "seed".into(),
            owner: terminal_actor(),
            status: ProcessSessionStatus::Exited,
            ..summary(ProcessLifetime::Workspace)
        },
    ));
    state(&session).push(output, b"", true);
    persistence::insert(
        &mut registry.registry(),
        &session,
        registry.journal.as_ref(),
    )
    .unwrap();
}

fn summary(lifetime: ProcessLifetime) -> ProcessSessionSummary {
    ProcessSessionSummary {
        id: Uuid::now_v7().to_string(),
        session_id: "chat-1".into(),
        run_id: "run-1".into(),
        owner: Actor {
            actor_type: ActorType::Application,
            id: "app-1".into(),
        },
        subagent_id: None,
        lifetime,
        status: ProcessSessionStatus::Starting,
        command: "safe command".into(),
        cwd: ".".into(),
        created_at_ms: now_ms(),
        deadline_ms: None,
        exit_code: None,
        reason: None,
        truncated: false,
        output_sequence: 0,
    }
}
fn context(run: &str, chat: &str) -> ExecutionContext {
    ExecutionContext {
        run_id: Some(run.into()),
        session_id: Some(chat.into()),
        ..ExecutionContext::default()
    }
}
fn registry(journal: Arc<dyn EventJournal>, directory: &Path) -> ProcessSessions {
    registry_with_approval(journal, directory, Arc::new(DenyApproval))
}
fn registry_with_approval(
    journal: Arc<dyn EventJournal>,
    directory: &Path,
    approvals: Arc<dyn ApprovalProvider>,
) -> ProcessSessions {
    let lease = Arc::new(
        workspace_lease::WorkspaceOwnershipLease::acquire_at(directory, &directory.join("leases"))
            .expect("lease"),
    );
    let gateway = Arc::new(EffectGateway::new(
        Arc::clone(&journal),
        Arc::new(
            BuiltInPolicy::offline_default()
                .with_sandbox("native", "test", false)
                .with_action("shell.run", DecisionOutcome::RequireApproval),
        ),
        approvals,
        SafetyKernel::new(["shell.run".into()]),
        [3; 32],
    ));
    ProcessSessions::open(
        journal,
        gateway,
        Arc::new(SandboxProcessExecutor::new(
            SandboxExecutorConfig {
                helper_executable: directory.join("missing-helper"),
                oci_runtime: None,
                oci_image: None,
                oci_proxy_image: None,
            },
            [4; 32],
        )),
        lease,
    )
    .expect("registry")
}
fn add(
    registry: &ProcessSessions,
    lifetime: ProcessLifetime,
    status: ProcessSessionStatus,
) -> Arc<ManagedSession> {
    let session = Arc::new(ManagedSession::new(
        Arc::clone(&registry.journal),
        context("run-1", "chat-1"),
        summary(lifetime),
    ));
    state(&session).summary.status = status;
    persistence::insert(
        &mut registry.registry(),
        &session,
        registry.journal.as_ref(),
    )
    .expect("insert");
    session
}

#[test]
fn run_end_stops_run_jobs_and_pending_background_jobs_but_preserves_running_background() {
    let directory = tempfile::tempdir().expect("root");
    let registry = registry(Arc::new(InMemoryEventJournal::default()), directory.path());
    let ordinary = add(
        &registry,
        ProcessLifetime::Run,
        ProcessSessionStatus::Running,
    );
    let pending = add(
        &registry,
        ProcessLifetime::Workspace,
        ProcessSessionStatus::Starting,
    );
    let background = add(
        &registry,
        ProcessLifetime::Workspace,
        ProcessSessionStatus::Running,
    );
    registry.cancel_run("run-1");
    assert!(ordinary.control.is_cancelled());
    assert!(pending.control.is_cancelled());
    assert!(!background.control.is_cancelled());
    drop(registry);
    assert!(
        background.control.is_cancelled(),
        "runtime drop must signal background cleanup"
    );
}

#[test]
fn native_session_lifecycle_accounts_for_background_and_unknown_process_work() {
    let directory = tempfile::tempdir().expect("root");
    let registry = registry(Arc::new(InMemoryEventJournal::default()), directory.path());
    assert!(registry.unresolved_session_owners().is_empty());
    let background = add(
        &registry,
        ProcessLifetime::Workspace,
        ProcessSessionStatus::Running,
    );
    assert_eq!(registry.unresolved_session_owners()[0].session_id, "chat-1");
    state(&background).summary.status = ProcessSessionStatus::OutcomeUnknown;
    assert_eq!(
        registry.unresolved_session_owners()[0].status,
        ProcessSessionStatus::OutcomeUnknown
    );
    state(&background).summary.status = ProcessSessionStatus::Stopped;
    assert!(registry.unresolved_session_owners().is_empty());
}

#[tokio::test]
async fn archive_blocks_when_the_shell_outcome_failed_to_persist() {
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
    runtime
        .sessions
        .create_session("chat-1", None, terminal_actor())
        .unwrap();
    let shell = add(
        &runtime.process_sessions,
        ProcessLifetime::Workspace,
        ProcessSessionStatus::Running,
    );
    let process_stream = {
        let mut current = state(&shell);
        // A stale expected revision forces the terminal append to fail its CAS.
        current.version = 0;
        format!("process-session:{}", current.summary.id)
    };
    shell.complete(Err(GatewayError::OutcomeUnknown(
        "cleanup unconfirmed".into(),
    )));
    assert_eq!(
        state(&shell).summary.status,
        ProcessSessionStatus::OutcomeUnknown
    );
    let canonical = runtime.journal.read_stream(&process_stream).unwrap();
    assert_eq!(canonical.len(), 1);
    let persisted: ProcessSessionSummary =
        serde_json::from_value(runtime.journal.decrypt_payload(&canonical[0]).unwrap()).unwrap();
    assert_eq!(persisted.status, ProcessSessionStatus::Running);
    let error = runtime.set_session_archived("chat-1", true).unwrap_err();
    assert!(error.to_string().contains("failed journal write"));
    assert!(runtime.list_archived_sessions(10).unwrap().is_empty());
}

#[tokio::test]
async fn session_recovery_does_not_block_a_healthy_send_with_a_live_workspace_shell() {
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
    runtime
        .sessions
        .create_session("chat-1", None, terminal_actor())
        .unwrap();
    let _shell = add(
        &runtime.process_sessions,
        ProcessLifetime::Workspace,
        ProcessSessionStatus::Running,
    );
    assert_eq!(
        runtime
            .recover_session("chat-1", crate::SessionRecoveryAction::PrepareSend {})
            .unwrap(),
        crate::SessionRecoveryStatus::Healthy,
    );
}

#[tokio::test]
async fn session_recovery_links_after_unconfirmed_process_cleanup_and_restart() {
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
    let source = runtime.create_session(None).unwrap().id;
    let run_id = "interrupted-shell-run";
    let call_id = "shell-call";
    let actor = terminal_actor();
    runtime
        .sessions
        .append_message(
            &source,
            run_id,
            ModelMessage {
                role: ModelMessageRole::User,
                content: "Check the build output".into(),
                tool_calls: Vec::new(),
                tool_call_id: None,
                agent_message_origin: None,
            },
            actor.clone(),
        )
        .unwrap();
    let pending = colossus_contracts::PendingSessionToolTurn {
        run_id: run_id.into(),
        turn: 1,
        call_ids: vec![call_id.into()],
    };
    runtime
        .sessions
        .begin_tool_turn(&source, pending.clone(), actor.clone())
        .unwrap();
    let inspect = crate::SessionRecoveryAction::Inspect {};
    let crate::SessionRecoveryStatus::Link { confirmation, .. } =
        runtime.recover_session(&source, inspect.clone()).unwrap()
    else {
        panic!("an incomplete tool turn should offer a recovery link");
    };
    let stale_apply = crate::SessionRecoveryAction::Apply { confirmation };
    let process = Arc::new(ManagedSession::new(
        Arc::clone(&runtime.journal),
        context(run_id, &source),
        ProcessSessionSummary {
            session_id: source.clone(),
            run_id: run_id.into(),
            owner: actor.clone(),
            status: ProcessSessionStatus::Running,
            ..summary(ProcessLifetime::Workspace)
        },
    ));
    let process_id = state(&process).summary.id.clone();
    persistence::insert(
        &mut runtime.process_sessions.registry(),
        &process,
        runtime.journal.as_ref(),
    )
    .unwrap();
    let archive_error = runtime.set_session_archived(&source, true).unwrap_err();
    assert!(
        archive_error
            .to_string()
            .contains("active managed shell work")
    );
    let error = runtime
        .recover_session(&source, inspect.clone())
        .unwrap_err();
    assert!(error.to_string().contains("active"));
    assert!(
        runtime
            .recover_session(&source, crate::SessionRecoveryAction::PrepareSend {})
            .is_err()
    );
    assert!(
        runtime
            .recover_session(&source, stale_apply.clone())
            .is_err()
    );

    process.complete(Err(GatewayError::OutcomeUnknown(
        "cleanup unconfirmed".into(),
    )));
    drop(process);
    drop(runtime);

    let runtime = open();
    let original = runtime.session_messages(&source).unwrap();
    let process_stream = format!("process-session:{process_id}");
    let recorded = runtime.journal.read_stream(&process_stream).unwrap();
    assert!(
        runtime
            .set_session_archived(&source, true)
            .unwrap()
            .archived
    );
    assert_eq!(runtime.list_archived_sessions(10).unwrap()[0].id, source);
    assert_eq!(runtime.session_messages(&source).unwrap(), original);
    assert_eq!(
        runtime.journal.read_stream(&process_stream).unwrap(),
        recorded
    );
    assert!(
        !runtime
            .set_session_archived(&source, false)
            .unwrap()
            .archived
    );

    let before_inspect = runtime.journal.head().unwrap();
    let crate::SessionRecoveryStatus::Link {
        confirmation,
        evidence,
        through_sequence,
        ..
    } = runtime.recover_session(&source, inspect.clone()).unwrap()
    else {
        panic!("an unconfirmed process outcome must allow a linked continuation");
    };
    assert_eq!(runtime.journal.head().unwrap(), before_inspect);
    assert!(runtime.recover_session(&source, stale_apply).is_err());
    assert_eq!(runtime.journal.head().unwrap(), before_inspect);
    assert_eq!(through_sequence, 1);
    assert_eq!(evidence.run_id.as_deref(), Some(run_id));
    assert_eq!(evidence.calls[0].id, call_id);
    let prepare = crate::SessionRecoveryAction::PrepareSend {};
    let crate::SessionRecoveryStatus::Linked {
        link,
        review_required: true,
    } = runtime.recover_session(&source, prepare.clone()).unwrap()
    else {
        panic!("recovery must record a link without settling the uncertain turn");
    };
    assert_eq!(
        runtime
            .recover_session(
                &source,
                crate::SessionRecoveryAction::Apply { confirmation }
            )
            .unwrap(),
        crate::SessionRecoveryStatus::Linked {
            link: link.clone(),
            review_required: true
        },
    );
    assert_eq!(
        runtime.recover_session(&source, prepare.clone()).unwrap(),
        crate::SessionRecoveryStatus::Linked {
            link: link.clone(),
            review_required: true
        },
    );
    assert_eq!(runtime.session_messages(&source).unwrap(), original);
    assert_eq!(
        runtime.sessions.pending_tool_turn(&source).unwrap(),
        Some(pending)
    );
    assert_eq!(
        runtime.journal.read_stream(&process_stream).unwrap(),
        recorded
    );
    assert_eq!(
        runtime.recover_session(&link.session_id, inspect).unwrap(),
        crate::SessionRecoveryStatus::ReviewRequired { link: link.clone() },
    );
    assert_eq!(
        runtime
            .recover_session(
                &link.session_id,
                crate::SessionRecoveryAction::ReviewEffects {}
            )
            .unwrap(),
        crate::SessionRecoveryStatus::Reviewed,
    );
    assert!(runtime.recover_session(&source, prepare).is_err());
}

#[test]
fn later_turn_handles_are_bound_to_application_conversation_and_exact_agent_lineage() {
    let directory = tempfile::tempdir().expect("root");
    let registry = registry(Arc::new(InMemoryEventJournal::default()), directory.path());
    let session = add(
        &registry,
        ProcessLifetime::Workspace,
        ProcessSessionStatus::Running,
    );
    let id = state(&session).summary.id.clone();
    let owner = state(&session).summary.owner.clone();
    let next = context("run-2", "chat-1");
    registry
        .begin_run(&next, &owner, RunControl::default())
        .expect("run");
    assert!(registry.authorized(&id, &next).is_ok());
    let wrong_chat = context("run-3", "chat-2");
    registry
        .begin_run(&wrong_chat, &owner, RunControl::default())
        .expect("run");
    assert!(registry.authorized(&id, &wrong_chat).is_err());
    let other_app = context("run-4", "chat-1");
    registry
        .begin_run(
            &other_app,
            &Actor {
                id: "app-2".into(),
                ..owner
            },
            RunControl::default(),
        )
        .expect("run");
    assert!(registry.authorized(&id, &other_app).is_err());
    let child = ExecutionContext {
        subagent_id: Some("child".into()),
        ..next.clone()
    };
    assert!(registry.authorized(&id, &child).is_err());
    state(&session).summary.lifetime = ProcessLifetime::Run;
    assert!(registry.authorized(&id, &next).is_err());
}

#[tokio::test]
async fn cursors_report_retention_gaps_and_waits_do_not_change_the_deadline() {
    let session = ManagedSession::new(
        Arc::new(InMemoryEventJournal::default()),
        context("run-1", "chat-1"),
        summary(ProcessLifetime::Workspace),
    );
    {
        let mut current = state(&session);
        current.summary.deadline_ms = Some(123456);
        for _ in 0..300 {
            current.push(&vec![b'x'; 1024], b"stderr\n", false);
        }
    }
    let first = session.wait(0, 0, 16384).await.expect("snapshot");
    assert!(first.gap && first.session.truncated);
    assert!(!first.chunks.is_empty());
    let second = session
        .wait(first.next_sequence, 0, 65536)
        .await
        .expect("next");
    assert!(
        second
            .chunks
            .iter()
            .all(|chunk| chunk.sequence > first.next_sequence)
    );
    assert_eq!(second.session.deadline_ms, Some(123456));
    let start = std::time::Instant::now();
    let empty = session
        .wait(second.next_sequence, 20, 65536)
        .await
        .expect("yield");
    assert!(start.elapsed() < Duration::from_secs(1));
    assert!(empty.chunks.is_empty());
    assert_eq!(empty.session.deadline_ms, Some(123456));
    assert!(session.wait(u64::MAX, 0, 65536).await.is_err());
}

#[test]
fn restart_records_interruption_without_adopting_a_process_or_replaying_a_command() {
    let directory = tempfile::tempdir().expect("root");
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let registry = registry(Arc::clone(&journal), directory.path());
    let session = add(
        &registry,
        ProcessLifetime::Workspace,
        ProcessSessionStatus::Running,
    );
    let id = state(&session).summary.id.clone();
    drop(registry);
    let restored = persistence::recover(&journal).expect("recover");
    let recovered = restored.sessions.get(&id).expect("recovered");
    assert_eq!(
        state(recovered).summary.status,
        ProcessSessionStatus::Interrupted
    );
    assert!(state(recovered).logs_unavailable);
    assert!(recovered.done.load(Ordering::Acquire));
    assert!(!recovered.launched.load(Ordering::Acquire));
    assert_eq!(
        journal
            .read_stream(&format!("process-session:{id}"))
            .expect("events")
            .len(),
        2
    );
    persistence::recover(&journal).expect("idempotent recovery");
    assert_eq!(
        journal
            .read_stream(&format!("process-session:{id}"))
            .expect("events")
            .len(),
        2
    );
}

#[test]
fn known_startup_failure_and_unconfirmed_execution_have_distinct_states() {
    for (error, expected) in [
        (
            GatewayError::Execution("invalid process spec".into()),
            ProcessSessionStatus::Failed,
        ),
        (
            GatewayError::OutcomeUnknown("helper channel lost".into()),
            ProcessSessionStatus::OutcomeUnknown,
        ),
    ] {
        let session = ManagedSession::new(
            Arc::new(InMemoryEventJournal::default()),
            context("run-1", "chat-1"),
            summary(ProcessLifetime::Run),
        );
        session.executing.store(true, Ordering::Release);
        session.complete(Err(error));
        assert_eq!(state(&session).summary.status, expected);
    }
}

#[tokio::test]
async fn launch_evidence_precedes_policy_release_and_preserves_uncertainty() {
    struct Reject;
    #[async_trait]
    impl QuarantinedEffectObserver for Reject {
        async fn observe(&mut self, _: QuarantinedEffectResult) -> Result<(), ExecutionError> {
            Err(ExecutionError::Failed("release denied".into()))
        }
    }
    let session = ManagedSession::new(
        Arc::new(InMemoryEventJournal::default()),
        context("run-1", "chat-1"),
        summary(ProcessLifetime::Run),
    );
    let mut reject = Reject;
    let mut observer = LaunchObserver {
        session: &session,
        inner: &mut reject,
    };
    assert!(
        observer
            .observe(QuarantinedEffectResult {
                bytes: br#"{"kind":"started","deadline_ms":1234}"#.to_vec(),
                media_type: "application/json".into(),
                effect_succeeded: true,
            })
            .await
            .is_err()
    );
    assert!(session.launched.load(Ordering::Acquire));
    session.complete(Err(GatewayError::Denied("release denied".into())));
    assert_eq!(
        state(&session).summary.status,
        ProcessSessionStatus::OutcomeUnknown
    );
}

#[tokio::test]
async fn managed_approval_retains_caller_scope_and_does_not_yield_before_consent() {
    tokio::task_local! { static CALLER: &'static str; }
    struct ScopedApproval(Arc<AtomicBool>);
    #[async_trait]
    impl ApprovalProvider for ScopedApproval {
        async fn request_approval(
            &self,
            _: &EffectRequest,
            _: &str,
            _: &colossus_contracts::PolicyDecision,
            _: Option<&colossus_contracts::CommandApprovalContext>,
        ) -> Result<Option<colossus_contracts::ApprovalProof>, colossus_ports::PolicyError>
        {
            assert_eq!(CALLER.try_with(|value| *value).ok(), Some("requesting-app"));
            tokio::time::sleep(Duration::from_millis(25)).await;
            assert_eq!(CALLER.try_with(|value| *value).ok(), Some("requesting-app"));
            self.0.store(true, Ordering::Release);
            Ok(None)
        }
    }
    let directory = tempfile::tempdir().unwrap();
    let answered = Arc::new(AtomicBool::new(false));
    let registry = registry_with_approval(
        Arc::new(InMemoryEventJournal::default()),
        directory.path(),
        Arc::new(ScopedApproval(Arc::clone(&answered))),
    );
    let context = context("run-1", "chat-1");
    let mut request = effect_request(
        summary(ProcessLifetime::Run).owner,
        "shell.run",
        "fixture-executable",
        serde_json::to_value(tool_process_spec(
            directory.path().to_path_buf(),
            vec!["--check".into()],
            BTreeMap::new(),
            None,
            None,
        ))
        .unwrap(),
    );
    request.capabilities = vec!["shell.run".into()];
    request.context = context.clone();
    request.command_intent = Some(colossus_contracts::CommandIntent {
        justification: "Check approval routing".into(),
    });
    registry
        .begin_run(&context, &request.actor, RunControl::default())
        .unwrap();
    let result = CALLER
        .scope(
            "requesting-app",
            registry.launch(request, ProcessLifetime::Run, None, 0),
        )
        .await
        .unwrap();
    assert!(
        answered.load(Ordering::Acquire),
        "zero yield time must not escape a pending approval: {result:?}"
    );
    assert_eq!(result.session.status, ProcessSessionStatus::Failed);
    assert_eq!(
        result.session.reason.as_deref(),
        Some("Process was not launched: approval was denied")
    );
    assert_eq!(registry.active.load(Ordering::Acquire), 0);
    assert!(
        registry
            .registry()
            .sessions
            .values()
            .all(|job| !job.executing.load(Ordering::Acquire))
    );
}

#[test]
fn launch_failure_categories_do_not_disclose_underlying_messages() {
    for error in [
        GatewayError::Approval("PRIVATE".into()),
        GatewayError::Denied("PRIVATE".into()),
        GatewayError::Execution("PRIVATE".into()),
        GatewayError::Policy(colossus_ports::PolicyError::Unavailable("PRIVATE".into())),
    ] {
        assert!(!launch_failure_reason(&error).contains("PRIVATE"));
    }
    assert_ne!(
        launch_failure_reason(&GatewayError::Approval(String::new())),
        launch_failure_reason(&GatewayError::Execution(String::new()))
    );
}

#[tokio::test]
async fn wait_ignores_start_notifications_until_exit_or_original_deadline() {
    let session = Arc::new(ManagedSession::new(
        Arc::new(InMemoryEventJournal::default()),
        context("run", "chat"),
        summary(ProcessLifetime::Run),
    ));
    let changed = Arc::clone(&session);
    let job = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(15)).await;
        state(&changed).summary.status = ProcessSessionStatus::Running;
        changed.changed.notify_waiters();
        tokio::time::sleep(Duration::from_millis(15)).await;
        let mut current = state(&changed);
        current.push(b"hello", b"bind failed", false);
        current.summary.status = ProcessSessionStatus::Exited;
        current.summary.exit_code = Some(1);
        drop(current);
        changed.changed.notify_waiters();
    });
    let snapshot = session
        .wait_for_snapshot(0, 1000, RETAINED_OUTPUT, true)
        .await
        .unwrap();
    assert_eq!(snapshot.session.exit_code, Some(1));
    assert_eq!(snapshot.chunks[0].stderr, "bind failed");
    job.await.unwrap();
    state(&session).summary.status = ProcessSessionStatus::Running;
    let snapshot = session.wait(0, 20, RETAINED_OUTPUT).await.unwrap();
    assert_eq!(snapshot.session.status, ProcessSessionStatus::Running);
}

#[tokio::test]
async fn subsequent_wait_returns_available_output_without_waiting_for_exit() {
    let session = ManagedSession::new(
        Arc::new(InMemoryEventJournal::default()),
        context("run", "chat"),
        summary(ProcessLifetime::Workspace),
    );
    {
        let mut current = state(&session);
        current.summary.status = ProcessSessionStatus::Running;
        current.push(b"server ready", b"", false);
    }
    let snapshot = tokio::time::timeout(
        Duration::from_millis(100),
        session.wait(0, 1000, RETAINED_OUTPUT),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(snapshot.session.status, ProcessSessionStatus::Running);
    assert_eq!(snapshot.chunks[0].stdout, "server ready");
}
