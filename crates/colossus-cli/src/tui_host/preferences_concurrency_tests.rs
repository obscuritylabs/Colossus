use super::*;
use colossus_contracts::{AgentRunMode, AuditEvidence, NextPromptMode};
use colossus_ports::{CredentialResolutionError, CredentialResolver};
use colossus_runtime::{RuntimeConfig, RuntimeOpenOptions};
use colossus_worker::{WorkerAuthenticationKey, WorkerServer};
use std::path::Path;

struct NoCredentials;
impl CredentialResolver for NoCredentials {
    fn resolve(&self, _: &str) -> Result<String, CredentialResolutionError> {
        panic!("offline TUI fixture must never resolve a provider credential")
    }
}

fn fixture_config(root: &Path) -> RuntimeConfig {
    let mut config = RuntimeConfig::offline_template(root.join("state.redb"));
    config.use_ephemeral_storage();
    config.workflows.repository = root.join("workflows-bundled");
    config.workflows.user = root.join("workflows-user");
    for path in [&config.workflows.repository, &config.workflows.user] {
        std::fs::create_dir_all(path).expect("fixture workflows");
    }
    config
}

fn fixture_themes(root: &Path) -> ThemeLibrary {
    let directory = root.join("themes");
    std::fs::create_dir(&directory).expect("fixture theme directory");
    let theme = ThemeLibrary::default()
        .scaffold("reset")
        .expect("reserved-name theme");
    std::fs::write(directory.join("reset.toml"), theme.content).expect("fixture theme");
    ThemeLibrary::load(&[directory]).expect("fixture theme library")
}

fn embedded_host(root: &Path) -> (Arc<dyn InteractiveHost>, Arc<Runtime>) {
    embedded_host_with_config(root, &fixture_config(root))
}

fn embedded_host_with_config(
    root: &Path,
    config: &RuntimeConfig,
) -> (Arc<dyn InteractiveHost>, Arc<Runtime>) {
    let router = Arc::new(TuiPromptRouter::default());
    let approvals = Arc::new(TuiApprovalProvider::new(
        Arc::clone(&router),
        ApprovalMode::Deny,
    ));
    let runtime = Runtime::open_with_provider_credentials(
        config,
        approvals.clone(),
        None,
        RuntimeOpenOptions::for_workspace(root).expect("fixture workspace"),
        Arc::new(NoCredentials),
    )
    .expect("ephemeral runtime");
    let runtime = Arc::new(runtime);
    let host = Arc::new(EmbeddedInteractiveHost::new(
        Arc::clone(&runtime),
        fixture_themes(root),
        router,
        approvals,
    ));
    (host, runtime)
}

struct WorkerFixture {
    host: Arc<dyn InteractiveHost>,
    client: WorkerClient,
    shutdown: Option<oneshot::Sender<()>>,
    server: Option<tokio::task::JoinHandle<Result<(), WorkerError>>>,
}
impl Drop for WorkerFixture {
    fn drop(&mut self) {
        if let Some(server) = self.server.take() {
            server.abort();
        }
    }
}
impl WorkerFixture {
    async fn open(root: &Path) -> Self {
        Self::open_with_config(root, &fixture_config(root)).await
    }

    async fn open_with_config(root: &Path, config: &RuntimeConfig) -> Self {
        let authentication = WorkerAuthenticationKey::new([0x71; 32]);
        let server =
            WorkerServer::open_with_mode_at_workspace_provider_credentials_and_authentication(
                config,
                colossus_worker::WorkerApprovalMode::Deny,
                RuntimeOpenOptions::for_workspace(root).expect("fixture workspace"),
                Arc::new(NoCredentials),
                authentication.clone(),
            )
            .expect("ephemeral worker")
            .prepare_worker_ipc()
            .await
            .expect("bound private IPC");
        let client = WorkerClient::from_config_with_authentication(config, authentication)
            .expect("fixture client");
        let (shutdown, shutdown_rx) = oneshot::channel();
        let task = tokio::spawn(server.serve_until(async {
            let _ = shutdown_rx.await;
        }));
        tokio::time::timeout(Duration::from_secs(5), client.ping())
            .await
            .expect("worker readiness deadline")
            .expect("worker readiness");
        Self {
            host: Arc::new(WorkerInteractiveHost::new(
                client.clone(),
                fixture_themes(root),
                Some(ApprovalMode::Deny),
            )),
            client,
            shutdown: Some(shutdown),
            server: Some(task),
        }
    }

    async fn stop(mut self) {
        self.shutdown.take().unwrap().send(()).expect("shutdown");
        tokio::time::timeout(Duration::from_secs(5), self.server.take().unwrap())
            .await
            .expect("worker shutdown deadline")
            .expect("worker task")
            .expect("worker shutdown");
    }
}

async fn command(
    host: &dyn InteractiveHost,
    session_id: &str,
    name: &str,
    arguments: &str,
) -> HostCommandResult {
    let (events, _receiver) = mpsc::channel(8);
    tokio::time::timeout(
        Duration::from_secs(5),
        host.execute_command(
            RuntimeCommand::Known {
                name: name.into(),
                arguments: arguments.into(),
            },
            session_id,
            &[],
            None,
            events,
            RunControl::default(),
        ),
    )
    .await
    .expect("preference edit must not wait for an unrelated picker")
    .expect("preference command")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_recovery_prepares_send_and_routes_commands_in_both_terminal_hosts() {
    use colossus_contracts::{
        Actor, EventClassification, ExecutionContext, NewEvent, ProcessLifetime,
        ProcessSessionStatus, ProcessSessionSummary,
    };
    use colossus_journal_redb::{DisabledCheckpointSigner, PlaintextKeyProvider, RedbEventJournal};
    use colossus_ports::EventJournal;
    use colossus_presentation::TerminalDocumentRenderer;
    use colossus_runtime::StorageAdapter;

    let source = "test-incomplete-conversation";
    let renderer = TerminalDocumentRenderer::new(TerminalPreferences::default(), 100);
    let rendered = |result: &HostCommandResult| {
        renderer
            .render(&result.document)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    for worker in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let mut config = fixture_config(directory.path());
        config.storage.adapter = StorageAdapter::Redb;
        let original_provider = config.providers.profiles["echo"].clone();
        config
            .providers
            .profiles
            .insert("original-provider".into(), original_provider);
        let mut original_model = config.models.profiles["echo"].clone();
        original_model.provider_profile = "original-provider".into();
        config
            .models
            .profiles
            .insert("original-model".into(), original_model);
        let journal = RedbEventJournal::open(
            &config.storage.path,
            Arc::new(PlaintextKeyProvider),
            Arc::new(DisabledCheckpointSigner),
        )
        .unwrap();
        let run = "test-incomplete-run";
        for (version, event_type, payload) in [
            (
                0,
                "session.created.v1",
                json!({"title":"Retained conversation"}),
            ),
            (
                1,
                "session.message.appended.v1",
                json!({
                    "run_id": run, "sequence": 1,
                    "message":{
                        "role":"user", "content":"Question before interruption", "tool_call_id":null, "tool_calls":[]
                    }
                }),
            ),
            (
                2,
                "session.tool_turn.pending.v1",
                json!({"run_id":run,"turn":1,"call_ids":["missing-outcome"]}),
            ),
        ] {
            journal
                .append(NewEvent {
                    event_version: 1,
                    stream_id: format!("session:{source}"),
                    expected_stream_version: version,
                    classification: EventClassification::Domain,
                    event_type: event_type.into(),
                    actor: Actor {
                        actor_type: ActorType::User,
                        id: "terminal-user".into(),
                    },
                    context: ExecutionContext {
                        correlation_id: run.into(),
                        session_id: Some(source.into()),
                        run_id: Some(run.into()),
                        ..Default::default()
                    },
                    payload,
                })
                .unwrap();
        }
        // An older managed shell may need review in addition to the pending call.
        let process_id = uuid::Uuid::now_v7().to_string();
        let older_run = "older-shell-run";
        let summary = ProcessSessionSummary {
            id: process_id.clone(),
            session_id: source.into(),
            run_id: older_run.into(),
            owner: Actor {
                actor_type: ActorType::User,
                id: "terminal-user".into(),
            },
            subagent_id: None,
            lifetime: ProcessLifetime::Workspace,
            status: ProcessSessionStatus::OutcomeUnknown,
            command: "fixture command".into(),
            cwd: ".".into(),
            created_at_ms: 0,
            deadline_ms: None,
            exit_code: None,
            reason: Some("Process cleanup could not be confirmed".into()),
            truncated: false,
            output_sequence: 0,
        };
        journal
            .append_batch(vec![
                NewEvent {
                    event_version: 1,
                    stream_id: format!("process-session:{process_id}"),
                    expected_stream_version: 0,
                    classification: EventClassification::Domain,
                    event_type: "process_session.changed".into(),
                    actor: summary.owner.clone(),
                    context: ExecutionContext {
                        session_id: Some(source.into()),
                        run_id: Some(older_run.into()),
                        ..Default::default()
                    },
                    payload: json!(summary),
                },
                NewEvent {
                    event_version: 1,
                    stream_id: "process-session-catalog".into(),
                    expected_stream_version: 0,
                    classification: EventClassification::System,
                    event_type: "process_session.catalog".into(),
                    actor: Actor {
                        actor_type: ActorType::System,
                        id: "process-sessions".into(),
                    },
                    context: ExecutionContext::default(),
                    payload: json!({"ids":[process_id]}),
                },
            ])
            .unwrap();
        drop(journal);
        let fixture = if worker {
            Some(WorkerFixture::open_with_config(directory.path(), &config).await)
        } else {
            None
        };
        let host = match &fixture {
            Some(fixture) => fixture.host.clone(),
            None => embedded_host_with_config(directory.path(), &config).0,
        };
        let inspect = command(host.as_ref(), source, "session", "recover").await;
        assert!(!inspect.continue_queue);
        let text = rendered(&inspect);
        assert!(text.contains("missing-outcome"));
        assert!(text.contains("including managed shell work"));
        let token = text
            .split_once("/session recover apply ")
            .unwrap()
            .1
            .split_whitespace()
            .next()
            .unwrap();
        let (events, _run_events) = mpsc::channel(128);
        host.select_catalog_model(
            source,
            ModelCatalogSelection::Configured("original-model".into()),
            events.clone(),
            RunControl::default(),
        )
        .await
        .unwrap();
        let message = "Continue after recovery";
        let mut request = InteractiveRunRequest {
            session_id: source.into(),
            submitted_input: Some(message.into()),
            recovery_model: None,
            prompt: message.into(),
            images: Vec::new(),
            mode: AgentRunMode::Execute,
            explicit_skills: Vec::new(),
            sticky_skills: Vec::new(),
            include_provider_response_diagnostics: false,
        };
        let mut empty_request = request.clone();
        empty_request.prompt = " ".into();
        assert!(host.prepare_send(&empty_request).await.is_err());
        assert!(
            rendered(&command(host.as_ref(), source, "session", "recover").await)
                .contains("recover apply")
        );
        let SendPreparation::Linked {
            snapshot: prepared,
            model,
            review: prepared_review,
        } = host.prepare_send(&request).await.unwrap()
        else {
            panic!("Send should automatically prepare a linked continuation");
        };
        assert_ne!(prepared.session_id, source);
        assert_eq!(
            prepared_review.as_ref().unwrap().session_id,
            prepared.session_id
        );
        assert_eq!(prepared.transcript.messages.len(), 1);
        assert!(prepared.footer.route.ends_with(" via echo"));
        let applied = command(
            host.as_ref(),
            source,
            "session",
            &format!("recover apply {token}"),
        )
        .await;
        assert!(rendered(&applied).contains("/session recover open"));
        assert!(!applied.continue_queue);
        let opened = command(host.as_ref(), source, "session", "recover open").await;
        let (linked, page, _) = opened.session.unwrap();
        assert_eq!(linked, prepared.session_id);
        assert_eq!(
            page.messages[0].message.content.plain_text(),
            "Question before interruption"
        );
        let review = command(host.as_ref(), &linked, "session", "recover").await;
        let text = rendered(&review);
        assert!(text.contains("paused agent tools"));
        assert!(text.contains(source));
        assert!(text.contains("missing-outcome"));
        assert!(text.contains("including managed shell work"));
        assert_eq!(review.recovery_review, prepared_review);
        request.session_id.clone_from(&linked);
        assert!(matches!(host.prepare_send(&request).await.unwrap(),
            SendPreparation::ReviewRequired(link) if link.session_id == linked));
        request.recovery_model = Some(model);
        let result = tokio::time::timeout(
            Duration::from_secs(20),
            host.run_turn(request.clone(), events, RunControl::default()),
        )
        .await
        .unwrap()
        .unwrap();
        let AgentRunOutcome::Completed { result } = result.outcome else {
            panic!("the first prompt in the continuation should finish");
        };
        assert_eq!(result.session_id.as_deref(), Some(linked.as_str()));
        assert_eq!(result.output, message);
        assert_eq!(result.model_profile, "original-model");
        assert_eq!(result.provider_profile, "original-provider");
        for (session, message_count) in [(source, 1), (&linked, 3)] {
            let snapshot = host
                .bootstrap(BootstrapRequest {
                    session_id: Some(session.into()),
                    resume_latest: false,
                })
                .await
                .unwrap();
            assert_eq!(snapshot.transcript.messages.len(), message_count);
        }
        let reviewed = command(host.as_ref(), &linked, "session", "recover review-effects").await;
        assert!(rendered(&reviewed).contains("Effect review recorded"));
        let mut runs_after_review = Vec::new();
        for paused in [true, false] {
            let control = RunControl::default();
            let control = if paused {
                control.with_tools_paused()
            } else {
                control
            };
            let (events, _receiver) = mpsc::channel(128);
            let result = tokio::time::timeout(
                Duration::from_secs(20),
                host.run_turn(request.clone(), events, control),
            )
            .await
            .unwrap()
            .unwrap();
            let AgentRunOutcome::Completed { result } = result.outcome else {
                panic!("the provider fixture should answer after review");
            };
            runs_after_review.push((result.run_id, paused));
        }
        drop(host);
        if let Some(fixture) = fixture {
            fixture.stop().await;
        }
        let journal = RedbEventJournal::open(
            &config.storage.path,
            Arc::new(PlaintextKeyProvider),
            Arc::new(DisabledCheckpointSigner),
        )
        .unwrap();
        for (run_id, paused) in runs_after_review {
            let event = journal
                .read_stream(&format!("run:{run_id}"))
                .unwrap()
                .into_iter()
                .find(|event| event.event_type == "model.request.prepared.v1")
                .expect("recorded provider request");
            let tools = journal.decrypt_payload(&event).unwrap()["tool_count"]
                .as_u64()
                .unwrap();
            assert_eq!(tools == 0, paused);
        }
    }
}

async fn assert_read_only_transcript_export(
    host: &dyn InteractiveHost,
    root: &Path,
    saved_session_id: String,
) {
    let session = host
        .bootstrap(BootstrapRequest {
            session_id: Some(saved_session_id),
            resume_latest: false,
        })
        .await
        .expect("export session");
    assert!(session.session_saved);
    let output = root.join("active-conversation.json");
    let result = command(
        host,
        &session.session_id,
        "session",
        &format!("export '{}' --format json", output.display()),
    )
    .await;
    assert_eq!(
        result.document,
        crate::transcript_export::interactive_export_status()
    );
    let document: Value = serde_json::from_slice(&std::fs::read(output).unwrap()).unwrap();
    assert_eq!(document["complete"], true);
    assert_eq!(document["snapshot"]["session_id"], session.session_id);
    assert_eq!(document["messages"].as_array().unwrap().len(), 0);
    let cancelled_output = root.join("cancelled-conversation.md");
    let control = RunControl::default();
    control.cancel();
    let (events, _receiver) = mpsc::channel(1);
    assert!(
        host.execute_command(
            RuntimeCommand::Known {
                name: "session".into(),
                arguments: format!("export '{}'", cancelled_output.display()),
            },
            &session.session_id,
            &[],
            None,
            events,
            control
        )
        .await
        .is_err()
    );
    assert!(!cancelled_output.exists());
}

#[tokio::test]
async fn full_tui_exports_without_provider_credentials_in_embedded_and_worker_hosts() {
    let embedded = tempfile::tempdir().unwrap();
    let (host, runtime) = embedded_host(embedded.path());
    let saved = runtime.create_session(None).expect("saved empty session");
    assert_read_only_transcript_export(host.as_ref(), embedded.path(), saved.id).await;
    drop(host);
    let worker = tempfile::tempdir().unwrap();
    let fixture = WorkerFixture::open(worker.path()).await;
    let saved: SessionSummary = serde_json::from_value(
        fixture
            .client
            .call(WorkerOperation::SessionCreate { title: None })
            .await
            .expect("saved empty session"),
    )
    .expect("session summary");
    assert_read_only_transcript_export(fixture.host.as_ref(), worker.path(), saved.id).await;
    fixture.stop().await;
}

async fn fixture_turn(
    host: &dyn InteractiveHost,
    session_id: &str,
    prompt: &str,
) -> Result<HostRunResult, String> {
    let (events, mut receiver) = mpsc::channel(8);
    let request = InteractiveRunRequest {
        submitted_input: None,
        recovery_model: None,
        session_id: session_id.into(),
        prompt: prompt.into(),
        images: Vec::new(),
        mode: AgentRunMode::Execute,
        explicit_skills: Vec::new(),
        sticky_skills: Vec::new(),
        include_provider_response_diagnostics: false,
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        let (result, ()) = tokio::join!(
            host.run_turn(request, events, RunControl::default()),
            async { while receiver.recv().await.is_some() {} },
        );
        result
    })
    .await
    .expect("offline turn deadline")
}

async fn assert_tui_saves_only_after_work(host: &dyn InteractiveHost) -> String {
    let idle = host
        .bootstrap(BootstrapRequest::default())
        .await
        .expect("idle launch");
    assert!(idle.fresh_session);
    assert!(!idle.session_saved);
    assert!(idle.transcript.messages.is_empty());
    assert_eq!(idle.footer.message_count, 0);
    assert!(idle.pending_sandbox_boundary_acknowledgement.is_none());
    assert!(host.session_catalog(false).await.unwrap().is_empty());

    command(host, &idle.session_id, "status", "").await;
    let (events, _receiver) = mpsc::channel(8);
    let mut preferences = idle.preferences;
    preferences.show_reasoning = true;
    let updated = host
        .save_preferences(&idle.session_id, preferences, events, RunControl::default())
        .await
        .expect("change presentation without saving a conversation");
    assert!(updated.show_reasoning);

    let draft = host
        .bootstrap(BootstrapRequest::default())
        .await
        .expect("another fresh launch");
    assert_ne!(draft.session_id, idle.session_id);
    assert!(!draft.session_saved);
    assert!(draft.preferences.show_reasoning);
    assert!(
        host.bootstrap(BootstrapRequest {
            session_id: Some(idle.session_id),
            resume_latest: false,
        })
        .await
        .is_err(),
        "idle conversation is unavailable for exact resume"
    );
    assert!(fixture_turn(host, &draft.session_id, "").await.is_err());
    assert!(host.sessions().await.unwrap().is_empty());
    assert!(host.session_catalog(false).await.unwrap().is_empty());
    assert!(host.session_catalog(true).await.unwrap().is_empty());

    for prompt in ["First task in this session", "Continue my task"] {
        let turn = fixture_turn(host, &draft.session_id, prompt)
            .await
            .expect("offline Echo turn");
        let AgentRunOutcome::Completed { result } = turn.outcome else {
            panic!("offline turn was cancelled");
        };
        assert_eq!(
            result.session_id.as_deref(),
            Some(draft.session_id.as_str())
        );
        let history = host.session_catalog(false).await.unwrap();
        assert_eq!(
            history.len(),
            1,
            "work saves the active identity exactly once"
        );
        assert_eq!(history[0].id, draft.session_id);
        assert_eq!(
            history[0].last_run_id.as_deref(),
            Some(result.run_id.as_str())
        );
    }
    let resumed = host
        .bootstrap(BootstrapRequest {
            session_id: Some(draft.session_id),
            resume_latest: false,
        })
        .await
        .expect("resume the saved conversation");
    assert!(resumed.session_saved);
    assert!(!resumed.fresh_session);
    let prompts = resumed
        .transcript
        .messages
        .iter()
        .filter(|entry| entry.message.role == ModelMessageRole::User)
        .map(|entry| entry.message.content.plain_text())
        .collect::<Vec<_>>();
    assert_eq!(prompts, ["First task in this session", "Continue my task"]);
    resumed.session_id
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn idle_tui_launches_stay_out_of_history_in_both_hosts() {
    let embedded = tempfile::tempdir().expect("embedded fixture directory");
    let (host, runtime) = embedded_host(embedded.path());
    let saved = assert_tui_saves_only_after_work(host.as_ref()).await;
    let sessions = runtime
        .list_sessions(100)
        .expect("canonical embedded sessions");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].id, saved);

    let worker = tempfile::tempdir().expect("worker fixture directory");
    let fixture = WorkerFixture::open(worker.path()).await;
    let saved = assert_tui_saves_only_after_work(fixture.host.as_ref()).await;
    let sessions: Vec<SessionSummary> = serde_json::from_value(
        fixture
            .client
            .call(WorkerOperation::SessionList { limit: 100 })
            .await
            .expect("canonical worker sessions"),
    )
    .expect("session summaries");
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].id, saved);
    fixture.stop().await;
}

async fn assert_session_open_defers_metrics(host: &dyn InteractiveHost) {
    const PROMPT: &str = "Calculate the context only when requested";
    let first = host.bootstrap(BootstrapRequest::default()).await.unwrap();
    fixture_turn(host, &first.session_id, PROMPT).await.unwrap();
    let current = host.bootstrap(BootstrapRequest::default()).await.unwrap();
    let request = BootstrapRequest {
        session_id: Some(first.session_id.clone()),
        resume_latest: false,
    };
    let opened = host.bootstrap(request.clone()).await.unwrap();
    let latest = host
        .bootstrap(BootstrapRequest {
            session_id: None,
            resume_latest: true,
        })
        .await
        .unwrap();
    let switched = command(host, &current.session_id, "resume", &first.session_id).await;
    let (selected, page, _) = switched.session.expect("selected session");
    let switched_footer = switched.footer.expect("selected session footer");
    assert_eq!(selected, first.session_id);
    let count = page.messages.last().expect("saved messages").sequence;
    for footer in [&opened.footer, &latest.footer, &switched_footer] {
        assert_eq!(footer.message_count, count);
        assert!(footer.context.is_none());
        assert!(footer.usage.is_none());
    }
    assert_eq!(latest.session_id, first.session_id);
    assert_eq!(opened.transcript, page);

    let status = command(host, &first.session_id, "context", "status").await;
    let [PresentationBlock::Card { title, body, .. }] = status.document.blocks.as_slice() else {
        panic!("expected the context status card");
    };
    assert_eq!(title, "Context");
    let [PresentationBlock::KeyValue(fields)] = body.as_slice() else {
        panic!("expected context status fields");
    };
    assert!(fields.iter().any(|(key, value)| {
        key == "Tokens"
            && value
                .split_once(" / ")
                .is_some_and(|(used, _)| used.parse::<u64>().is_ok_and(|used| used > 0))
    }));

    host.set_session_archived(&first.session_id, true)
        .await
        .unwrap();
    assert!(
        host.bootstrap(request.clone())
            .await
            .unwrap_err()
            .contains("archived")
    );
    let (events, _receiver) = mpsc::channel(8);
    let Err(error) = host
        .execute_command(
            RuntimeCommand::Known {
                name: "resume".into(),
                arguments: first.session_id.clone(),
            },
            &current.session_id,
            &[],
            None,
            events,
            RunControl::default(),
        )
        .await
    else {
        panic!("archived session cannot be opened");
    };
    assert!(error.contains("archived"));
    let preview = host.preview_session(&first.session_id).await.unwrap();
    assert!(preview.iter().any(|message| message.content == PROMPT));

    host.set_session_archived(&first.session_id, false)
        .await
        .unwrap();
    let restored = host.bootstrap(request).await.unwrap();
    assert_eq!(restored.footer, opened.footer);
    assert_eq!(restored.transcript, opened.transcript);

    assert!(
        host.bootstrap(BootstrapRequest {
            session_id: Some("missing-session".into()),
            resume_latest: false,
        })
        .await
        .unwrap_err()
        .contains("not found")
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn opening_a_saved_tui_session_defers_metrics_in_both_hosts() {
    let embedded = tempfile::tempdir().expect("embedded fixture directory");
    let (host, _) = embedded_host(embedded.path());
    assert_session_open_defers_metrics(host.as_ref()).await;

    let worker = tempfile::tempdir().expect("worker fixture directory");
    let fixture = WorkerFixture::open(worker.path()).await;
    assert_session_open_defers_metrics(fixture.host.as_ref()).await;
    fixture.stop().await;
}

fn unacknowledged_full_access_fixture(root: &Path) -> RuntimeConfig {
    let mut config = fixture_config(root);
    config.sandbox.backend = "danger_full_access".into();
    config.sandbox.acknowledge_danger_full_access = false;
    config
}

async fn next_fixture_event(events: &mut mpsc::Receiver<HostEvent>) -> HostEvent {
    tokio::time::timeout(Duration::from_secs(5), events.recv())
        .await
        .expect("interactive fixture event deadline")
        .expect("interactive fixture event")
}

async fn draft_settings_prompt(events: &mut mpsc::Receiver<HostEvent>) -> InteractivePrompt {
    let HostEvent::Prompt(prompt) = next_fixture_event(events).await else {
        panic!("expected settings-only acknowledgement");
    };
    assert_eq!(prompt.title, SAVE_TERMINAL_SETTINGS);
    assert_eq!(
        prompt.choices,
        [SAVE_TERMINAL_SETTINGS, "Keep settings unchanged"]
    );
    assert!(prompt.initial_choice.is_none());
    assert!(!prompt.allow_free_form);
    prompt
}

async fn assert_full_access_draft_presentation_and_retry(host: Arc<dyn InteractiveHost>) {
    let draft = host.bootstrap(BootstrapRequest::default()).await.unwrap();
    assert!(!draft.session_saved);
    assert!(draft.pending_sandbox_boundary_acknowledgement.is_none());
    let (events, mut receiver) = mpsc::channel(16);
    host.append_history(&draft.session_id, "/status".into(), events.clone())
        .await
        .expect("unacknowledged history remains local without a prompt");
    assert!(receiver.try_recv().is_err());
    let second_draft = host.bootstrap(BootstrapRequest::default()).await.unwrap();
    assert_eq!(second_draft.history, draft.history);
    assert!(host.session_catalog(false).await.unwrap().is_empty());

    let mut stale = draft.preferences.clone();
    stale.multiline = !stale.multiline;
    let stale_task = {
        let host = Arc::clone(&host);
        let id = draft.session_id.clone();
        let events = events.clone();
        tokio::spawn(async move {
            host.save_preferences(&id, stale, events, RunControl::default())
                .await
        })
    };
    let stale_prompt = draft_settings_prompt(&mut receiver).await;
    assert_eq!(
        host.presentation_preferences().await.unwrap(),
        draft.preferences
    );

    // An interactive menu selection takes this real slash-command path. It
    // must reach its own prompt while the first snapshot waits for a human.
    let show_reasoning = !draft.preferences.show_reasoning;
    let command_task = {
        let host = Arc::clone(&host);
        let events = events.clone();
        tokio::spawn(async move {
            host.execute_command(
                RuntimeCommand::Known {
                    name: "reasoning".into(),
                    arguments: if show_reasoning { "on" } else { "off" }.into(),
                },
                &second_draft.session_id,
                &[],
                None,
                events,
                RunControl::default(),
            )
            .await
        })
    };
    let command_prompt = draft_settings_prompt(&mut receiver).await;
    command_prompt
        .response
        .send(PromptResponse::Answer(SAVE_TERMINAL_SETTINGS.into()))
        .unwrap();
    let changed = tokio::time::timeout(Duration::from_secs(5), command_task)
        .await
        .expect("settings command deadline")
        .unwrap()
        .expect("settings command saved");
    assert_eq!(changed.preferences.unwrap().show_reasoning, show_reasoning);
    stale_prompt
        .response
        .send(PromptResponse::Answer(SAVE_TERMINAL_SETTINGS.into()))
        .unwrap();
    let stale_result = tokio::time::timeout(Duration::from_secs(5), stale_task)
        .await
        .expect("stale settings deadline")
        .unwrap();
    assert!(
        stale_result.is_err(),
        "stale snapshot must not replace current settings"
    );
    assert_eq!(
        host.presentation_preferences()
            .await
            .unwrap()
            .show_reasoning,
        show_reasoning
    );
    assert_eq!(
        host.presentation_preferences().await.unwrap().multiline,
        draft.preferences.multiline
    );
    assert!(host.session_catalog(false).await.unwrap().is_empty());
    assert!(receiver.try_recv().is_err());

    let acknowledge =
        sandbox_boundary_acknowledgement_choice(SandboxBoundaryMode::DangerFullAccess);
    for (attempt, (line, cancel, answer)) in [
        ("Cancelled first input", true, acknowledge),
        (
            "Declined first input",
            false,
            "Keep process execution blocked",
        ),
        ("Accepted first input", false, acknowledge),
    ]
    .into_iter()
    .enumerate()
    {
        let control = RunControl::default();
        let task = {
            let host = Arc::clone(&host);
            let request = InteractiveRunRequest {
                session_id: draft.session_id.clone(),
                submitted_input: Some(line.into()),
                recovery_model: None,
                prompt: line.into(),
                images: Vec::new(),
                mode: AgentRunMode::Execute,
                explicit_skills: Vec::new(),
                sticky_skills: Vec::new(),
                include_provider_response_diagnostics: false,
            };
            let (tx, rx) = mpsc::channel(64);
            let work_control = control.clone();
            (
                tokio::spawn(async move { host.run_turn(request, tx, work_control).await }),
                rx,
            )
        };
        let (completion, mut work_events) = task;
        if attempt == 0 {
            let HostEvent::SessionSaved { session_id } = next_fixture_event(&mut work_events).await
            else {
                panic!("first work should save the draft's exact ID");
            };
            assert_eq!(session_id, draft.session_id);
        }
        let HostEvent::Prompt(prompt) = next_fixture_event(&mut work_events).await else {
            panic!("the attempt must request full work acknowledgement exactly once");
        };
        assert_eq!(
            prompt.kind,
            InteractivePromptKind::SandboxBoundaryAcknowledgement
        );
        assert_eq!(
            host.bootstrap(BootstrapRequest::default())
                .await
                .unwrap()
                .history,
            draft.history
        );
        assert!(prompt.choices.iter().any(|choice| choice == answer));
        if cancel {
            control.cancel();
        }
        let _ = prompt.response.send(PromptResponse::Answer(answer.into()));
        let result = tokio::time::timeout(Duration::from_secs(10), completion)
            .await
            .expect("first work deadline")
            .unwrap();
        if !cancel && answer == acknowledge {
            assert!(matches!(
                result.unwrap().outcome,
                AgentRunOutcome::Completed { .. }
            ));
        } else {
            assert!(result.is_err(), "unaccepted acknowledgement must stop work");
            while let Ok(event) = work_events.try_recv() {
                assert!(!matches!(
                    event,
                    HostEvent::Run(_) | HostEvent::SandboxBoundaryAcknowledgement(Ok(Some(_)))
                ));
            }
        }
    }
    let saved = host
        .bootstrap(BootstrapRequest {
            session_id: Some(draft.session_id.clone()),
            resume_latest: false,
        })
        .await
        .unwrap();
    assert_eq!(saved.history, ["Accepted first input"]);
    assert_eq!(host.session_catalog(false).await.unwrap().len(), 1);
    assert_eq!(saved.session_id, draft.session_id);
    let prompts = saved
        .transcript
        .messages
        .iter()
        .filter(|entry| entry.message.role == ModelMessageRole::User)
        .map(|entry| entry.message.content.plain_text())
        .collect::<Vec<_>>();
    assert_eq!(prompts, ["Accepted first input"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn full_access_draft_settings_and_first_input_preserve_authority_in_both_hosts() {
    let embedded = tempfile::tempdir().unwrap();
    let (host, _) = embedded_host_with_config(
        embedded.path(),
        &unacknowledged_full_access_fixture(embedded.path()),
    );
    assert_full_access_draft_presentation_and_retry(host).await;
    let worker = tempfile::tempdir().unwrap();
    let fixture = WorkerFixture::open_with_config(
        worker.path(),
        &unacknowledged_full_access_fixture(worker.path()),
    )
    .await;
    assert_full_access_draft_presentation_and_retry(Arc::clone(&fixture.host)).await;
    fixture.stop().await;
}

fn external_boundary_fixture(root: &Path) -> RuntimeConfig {
    let mut config = fixture_config(root);
    config.sandbox.backend = "external".into();
    config
}

async fn cancel_first_work_at_boundary(host: Arc<dyn InteractiveHost>) -> String {
    let draft = host
        .bootstrap(BootstrapRequest::default())
        .await
        .expect("bootstrap draft with an external boundary");
    assert!(!draft.session_saved);
    assert!(draft.pending_sandbox_boundary_acknowledgement.is_none());
    assert!(host.session_catalog(false).await.unwrap().is_empty());

    let (events, mut receiver) = mpsc::channel(8);
    let control = RunControl::default();
    let command = {
        let host = Arc::clone(&host);
        let session_id = draft.session_id.clone();
        let control = control.clone();
        tokio::spawn(async move {
            host.execute_command(
                RuntimeCommand::Known {
                    name: "goal".into(),
                    arguments: "A goal that must never start".into(),
                },
                &session_id,
                &[],
                None,
                events,
                control,
            )
            .await
        })
    };
    let Some(HostEvent::SessionSaved { session_id }) =
        tokio::time::timeout(Duration::from_secs(5), receiver.recv())
            .await
            .expect("first-work save deadline")
    else {
        panic!("expected the draft to be saved for this work");
    };
    assert_eq!(session_id, draft.session_id);
    let Some(HostEvent::Prompt(prompt)) =
        tokio::time::timeout(Duration::from_secs(5), receiver.recv())
            .await
            .expect("first-work acknowledgement deadline")
    else {
        panic!("expected the deferred sandbox acknowledgement");
    };
    assert_eq!(
        prompt.kind,
        InteractivePromptKind::SandboxBoundaryAcknowledgement
    );
    control.cancel();
    // The worker may already have discarded its cancelled prompt receiver.
    let _ = prompt.response.send(PromptResponse::Answer(
        sandbox_boundary_acknowledgement_choice(SandboxBoundaryMode::External).into(),
    ));
    let result = tokio::time::timeout(Duration::from_secs(5), command)
        .await
        .expect("cancelled work deadline")
        .expect("command task");
    let Err(error) = result else {
        panic!("cancelled Goal command returned success");
    };
    assert!(error.to_ascii_lowercase().contains("cancel"), "{error}");
    while let Ok(event) = receiver.try_recv() {
        assert!(!matches!(
            event,
            HostEvent::Run(_) | HostEvent::SandboxBoundaryAcknowledgement(Ok(Some(_)))
        ));
    }

    let saved = host
        .bootstrap(BootstrapRequest {
            session_id: Some(session_id.clone()),
            resume_latest: false,
        })
        .await
        .expect("inspect canonical session after cancellation");
    assert!(saved.session_saved);
    assert!(saved.transcript.messages.is_empty());
    assert_eq!(
        saved.pending_sandbox_boundary_acknowledgement,
        Some(SandboxBoundaryMode::External)
    );
    session_id
}

fn assert_no_boundary_grant(evidence: &[AuditEvidence], session_id: &str) {
    assert!(
        !evidence.iter().any(|entry| {
            entry.context.session_id.as_deref() == Some(session_id)
                && entry.event_type == "sandbox.boundary.acknowledged.v1"
        }),
        "a cancelled prompt must not record a sandbox boundary grant"
    );
}

#[tokio::test]
async fn cancelling_first_work_does_not_grant_boundary_or_start_goal_in_either_host() {
    let embedded = tempfile::tempdir().expect("embedded fixture directory");
    let (host, runtime) =
        embedded_host_with_config(embedded.path(), &external_boundary_fixture(embedded.path()));
    let session_id = cancel_first_work_at_boundary(host).await;
    assert!(
        runtime
            .list_goals(Some(&session_id), None, 10)
            .unwrap()
            .is_empty()
    );
    assert_no_boundary_grant(&runtime.audit_evidence(1, 100).unwrap(), &session_id);

    let worker = tempfile::tempdir().expect("worker fixture directory");
    let fixture =
        WorkerFixture::open_with_config(worker.path(), &external_boundary_fixture(worker.path()))
            .await;
    let session_id = cancel_first_work_at_boundary(Arc::clone(&fixture.host)).await;
    let goals = fixture
        .client
        .call(WorkerOperation::GoalList {
            session_id: Some(session_id.clone()),
            status: None,
            limit: 10,
        })
        .await
        .expect("read canonical worker goals");
    assert!(goals.as_array().unwrap().is_empty());
    let evidence = fixture
        .client
        .call(WorkerOperation::AuditRead {
            from: 1,
            limit: 100,
        })
        .await
        .expect("read worker audit evidence");
    let evidence: Vec<AuditEvidence> = serde_json::from_value(evidence).unwrap();
    assert_no_boundary_grant(&evidence, &session_id);
    fixture.stop().await;
}

async fn acknowledged_session(host: Arc<dyn InteractiveHost>) -> String {
    let snapshot = host
        .bootstrap(BootstrapRequest::default())
        .await
        .expect("session");
    if let Some(mode) = snapshot.pending_sandbox_boundary_acknowledgement {
        let (events, mut receiver) = mpsc::channel(2);
        let session = snapshot.session_id.clone();
        let owned = Arc::clone(&host);
        let task = tokio::spawn(async move {
            owned
                .acknowledge_sandbox_boundary(&session, mode, events)
                .await
        });
        let HostEvent::Prompt(prompt) =
            tokio::time::timeout(Duration::from_secs(5), receiver.recv())
                .await
                .expect("acknowledgement deadline")
                .expect("acknowledgement prompt")
        else {
            panic!("expected fixture acknowledgement prompt")
        };
        prompt
            .response
            .send(PromptResponse::Answer(
                sandbox_boundary_acknowledgement_choice(mode).into(),
            ))
            .expect("fixture acknowledgement");
        assert!(
            task.await
                .expect("acknowledgement task")
                .expect("acknowledgement")
        );
    }
    snapshot.session_id
}

async fn assert_theme_and_snapshot_cannot_restore_model(host: Arc<dyn InteractiveHost>) {
    let session_id = acknowledged_session(Arc::clone(&host)).await;
    let other_session_id = acknowledged_session(Arc::clone(&host)).await;
    assert_ne!(session_id, other_session_id);
    let stale_model = command(host.as_ref(), &session_id, "suggestions", "model")
        .await
        .preferences
        .expect("initial Model");
    assert_eq!(stale_model.next_prompt_mode, NextPromptMode::Model);

    let (events, mut receiver) = mpsc::channel(2);
    let theme_task = {
        let host = Arc::clone(&host);
        let session_id = session_id.clone();
        tokio::spawn(async move {
            host.execute_command(
                RuntimeCommand::Known {
                    name: "theme".into(),
                    arguments: String::new(),
                },
                &session_id,
                &[],
                None,
                events,
                RunControl::default(),
            )
            .await
        })
    };
    let HostEvent::ThemePicker(picker) =
        tokio::time::timeout(Duration::from_secs(5), receiver.recv())
            .await
            .expect("theme picker deadline")
            .expect("theme picker")
    else {
        panic!("expected real host theme picker")
    };
    assert!(
        picker
            .themes
            .iter()
            .all(|entry| entry.preferences.next_prompt_mode == NextPromptMode::Model)
    );
    assert!(!theme_task.is_finished());

    // The human has not selected a theme. A second session can still opt out.
    let off = command(host.as_ref(), &other_session_id, "suggestions", "off").await;
    assert_eq!(
        off.preferences.unwrap().next_prompt_mode,
        NextPromptMode::Off
    );
    let reasoning = command(host.as_ref(), &other_session_id, "reasoning", "on").await;
    assert_eq!(
        reasoning.preferences.unwrap().next_prompt_mode,
        NextPromptMode::Off
    );
    picker
        .response
        .send(PromptResponse::Answer("reset".into()))
        .expect("select theme");
    let applied = tokio::time::timeout(Duration::from_secs(5), theme_task)
        .await
        .expect("theme apply deadline")
        .expect("theme task")
        .expect("theme result")
        .preferences
        .expect("canonical theme result");
    assert_eq!(applied.next_prompt_mode, NextPromptMode::Off);
    assert!(applied.show_reasoning);
    assert_eq!(
        applied.theme_name(),
        "reset",
        "picker identities are not command verbs"
    );

    let (events, _receiver) = mpsc::channel(8);
    let restored = host
        .save_preferences(
            &session_id,
            stale_model.clone(),
            events.clone(),
            RunControl::default(),
        )
        .await
        .expect("old UI snapshot save");
    assert_eq!(restored.next_prompt_mode, NextPromptMode::Off);
    assert_eq!(host.presentation_preferences().await.unwrap(), restored);

    let reset = host
        .save_preferences(
            &session_id,
            TerminalPreferences::default(),
            events.clone(),
            RunControl::default(),
        )
        .await
        .expect("reset permits Local default");
    assert_eq!(reset.next_prompt_mode, NextPromptMode::Local);
    let restored = host
        .save_preferences(
            &session_id,
            stale_model.clone(),
            events.clone(),
            RunControl::default(),
        )
        .await
        .expect("old Model snapshot after Local");
    assert_eq!(restored.next_prompt_mode, NextPromptMode::Local);

    let explicit = command(host.as_ref(), &session_id, "suggestions", "model")
        .await
        .preferences
        .expect("explicit Model opt-in");
    assert_eq!(explicit.next_prompt_mode, NextPromptMode::Model);
    let roundtrip = host
        .save_preferences(&session_id, explicit, events, RunControl::default())
        .await
        .expect("current Model snapshot roundtrip");
    assert_eq!(roundtrip.next_prompt_mode, NextPromptMode::Model);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn embedded_theme_picker_and_snapshot_preserve_concurrent_model_opt_out() {
    let directory = tempfile::tempdir().expect("fixture directory");
    let root = directory.path().canonicalize().expect("fixture root");
    let (host, _runtime) = embedded_host(&root);
    assert_theme_and_snapshot_cannot_restore_model(host).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn worker_theme_picker_and_snapshot_preserve_concurrent_model_opt_out() {
    let directory = tempfile::tempdir().expect("fixture directory");
    let root = directory.path().canonicalize().expect("fixture root");
    let fixture = WorkerFixture::open(&root).await;
    assert_theme_and_snapshot_cannot_restore_model(Arc::clone(&fixture.host)).await;
    fixture.stop().await;
}
