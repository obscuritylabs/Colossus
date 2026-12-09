use super::*;
use crate::SendPreparation;
use colossus_contracts::{SessionRecoveryEvidence, SessionRecoveryLink, SessionRecoveryToolCall};

struct RecoveryHost {
    sent: mpsc::UnboundedSender<InteractiveRunRequest>,
    ready: tokio::sync::Semaphore,
    reject: bool,
    settle: bool,
    review: Option<ReviewFixture>,
}

struct ReviewFixture {
    acknowledgements: mpsc::UnboundedSender<String>,
    failed: bool,
    already_linked: bool,
}

fn recovery_link() -> SessionRecoveryLink {
    SessionRecoveryLink {
        source_session_id: "source".into(),
        source_revision: 3,
        session_id: "linked".into(),
        through_sequence: 1,
        copied_messages: 1,
        evidence: SessionRecoveryEvidence {
            run_id: Some("tool-run".into()),
            turn: Some(1),
            calls: vec![SessionRecoveryToolCall {
                id: "write".into(),
                name: Some("shell.run".into()),
            }],
        },
    }
}

#[async_trait]
impl InteractiveHost for RecoveryHost {
    async fn prepare_send(
        &self,
        request: &InteractiveRunRequest,
    ) -> Result<SendPreparation, String> {
        assert_eq!(request.session_id, "source");
        self.ready.acquire().await.unwrap().forget();
        if self
            .review
            .as_ref()
            .is_some_and(|review| review.already_linked)
        {
            let mut link = recovery_link();
            link.source_session_id = "original".into();
            link.session_id.clone_from(&request.session_id);
            return Ok(SendPreparation::ReviewRequired(link));
        }
        if self.settle {
            let mut page = crate::tests::snapshot().transcript;
            page.messages[0].session_id = request.session_id.clone();
            page.messages[0].message.content = "verified assistant row".into();
            return Ok(SendPreparation::Settled(page));
        }
        let mut snapshot = source("linked");
        snapshot.pending_sandbox_boundary_acknowledgement = Some(SandboxBoundaryMode::External);
        Ok(SendPreparation::Linked {
            snapshot: Box::new(snapshot),
            model: crate::RecoverySendModel::default(),
            review: self.review.as_ref().map(|_| recovery_link()),
        })
    }

    async fn run_turn(
        &self,
        request: InteractiveRunRequest,
        events: mpsc::Sender<HostEvent>,
        control: RunControl,
    ) -> Result<HostRunResult, String> {
        assert!(!control.is_cancelled());
        let id = request.session_id.clone();
        self.sent.send(request).unwrap();
        if self.reject {
            return Err("The destination model does not accept images.".into());
        }
        events.send(delta(&id, "continued response")).await.unwrap();
        Ok(HostRunResult {
            outcome: AgentRunOutcome::Completed {
                result: colossus_contracts::AgentRunResult {
                    run_id: format!("run-{id}"),
                    session_id: Some(id),
                    role: "primary".into(),
                    profile: "fixture".into(),
                    model_profile: "fixture".into(),
                    provider_profile: "fixture".into(),
                    model: "fixture".into(),
                    plan: None,
                    output: "continued response".into(),
                    event_count: 1,
                    elapsed_seconds: 0.1,
                },
            },
            footer: FooterState::default(),
            plan_selection: PlanSelectionUpdate::Unchanged,
        })
    }

    async fn bootstrap(&self, _: BootstrapRequest) -> Result<InteractiveSnapshot, String> {
        unreachable!("the recovery event supplies the linked snapshot")
    }

    async fn acknowledge_sandbox_boundary(
        &self,
        _: &str,
        _: SandboxBoundaryMode,
        _: mpsc::Sender<HostEvent>,
    ) -> Result<bool, String> {
        unreachable!("this fixture does not acknowledge a sandbox boundary")
    }

    async fn execute_command(
        &self,
        command: RuntimeCommand,
        session_id: &str,
        _: &[String],
        _: Option<String>,
        _: mpsc::Sender<HostEvent>,
        _: RunControl,
    ) -> Result<HostCommandResult, String> {
        let Some(review) = &self.review else {
            unreachable!("Send does not require a recovery command");
        };
        assert!(matches!(
            command,
            RuntimeCommand::Known { name, arguments }
                if name == "session" && arguments == "recover review-effects"
        ));
        review.acknowledgements.send(session_id.into()).unwrap();
        if review.failed {
            return Err("Could not record review".into());
        }
        Ok(HostCommandResult::document(PresentationDocument::new()))
    }

    async fn run_plan_execution(
        &self,
        _: InteractivePlanExecutionRequest,
        _: mpsc::Sender<HostEvent>,
        _: RunControl,
    ) -> Result<HostPlanExecutionResult, String> {
        unreachable!("Send must not run a plan")
    }

    async fn append_history(
        &self,
        _: &str,
        _: String,
        _: mpsc::Sender<HostEvent>,
    ) -> Result<(), String> {
        unreachable!("the sent request carries its input history")
    }

    async fn save_preferences(
        &self,
        _: &str,
        _: TerminalPreferences,
        _: mpsc::Sender<HostEvent>,
        _: RunControl,
    ) -> Result<TerminalPreferences, String> {
        unreachable!("Send does not save preferences")
    }

    async fn older_messages(&self, _: &str, _: u64) -> Result<SessionMessagePage, String> {
        unreachable!("the fixture supplies the linked snapshot")
    }
}

async fn receive(
    workspace: &mut Workspace,
    events: &mut mpsc::Receiver<WorkspaceEvent>,
    host: Arc<dyn InteractiveHost>,
) {
    let event = tokio::time::timeout(Duration::from_secs(2), events.recv())
        .await
        .unwrap()
        .unwrap();
    workspace.receive(event, host);
}

#[tokio::test]
async fn send_recovery_moves_only_the_submitted_prompt_and_renders_its_response_in_the_link() {
    for leave_source in [false, true] {
        let (mut workspace, mut events) = Workspace::new(
            ScreenMode::Alternate,
            TuiState::from_snapshot(source("source")),
        );
        let (sent, mut requests) = mpsc::unbounded_channel();
        let host = Arc::new(RecoveryHost {
            sent,
            ready: tokio::sync::Semaphore::new(0),
            reject: false,
            settle: false,
            review: None,
        });
        let source_events = workspace.sender();
        workspace
            .pending_images
            .push(crate::tests::image_reference(0));
        crate::app::submit_line(
            &mut workspace,
            "send this once".into(),
            host.clone(),
            source_events.clone(),
        );
        crate::app::submit_line(
            &mut workspace,
            "queued separately".into(),
            host.clone(),
            source_events,
        );
        workspace.composer.insert("unsent draft");
        assert_eq!(workspace.operation, Some(OperationKind::PreparingSend));
        assert!(!text(&workspace).contains("send this once"));
        if leave_source {
            open_snapshot(&mut workspace, "other");
        }
        host.ready.add_permits(1);
        receive(&mut workspace, &mut events, host.clone()).await;
        assert_eq!(
            workspace.session_id,
            if leave_source { "other" } else { "linked" }
        );
        let request = tokio::time::timeout(Duration::from_secs(2), requests.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(request.session_id, "linked");
        assert_eq!(request.submitted_input.as_deref(), Some("send this once"));
        assert_eq!(request.prompt, "send this once");
        assert_eq!(request.images, vec![crate::tests::image_reference(0)]);
        assert!(request.recovery_model.is_some());
        if !leave_source {
            let sender = workspace.sender();
            crate::app::start_sandbox_boundary_acknowledgement(
                &mut workspace,
                host.clone(),
                sender,
            );
            assert!(!workspace.sandbox_boundary_acknowledgement_in_progress);
            assert_eq!(
                workspace.pending_sandbox_boundary_acknowledgement,
                Some(SandboxBoundaryMode::External)
            );
        }
        receive(&mut workspace, &mut events, host.clone()).await;
        receive(&mut workspace, &mut events, host.clone()).await;
        assert!(requests.try_recv().is_err());
        workspace.switch("linked");
        assert!(text(&workspace).contains("Continued in a linked conversation"));
        assert!(text(&workspace).contains("send this once"));
        assert!(text(&workspace).contains("continued response"));
        assert!(!workspace.is_busy());
        workspace.switch("source");
        assert!(!text(&workspace).contains("continued response"));
        assert_eq!(workspace.draft(), "unsent draft");
        assert_eq!(
            workspace
                .queue
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["queued separately"]
        );
        assert!(workspace.queue_paused);
        assert!(workspace.pending_images.is_empty());
    }
}

#[tokio::test]
async fn send_preparation_keeps_the_prompt_editable_when_cancelled_or_the_link_is_occupied() {
    for (cancelled, occupied_with_attachment) in [(true, false), (false, false), (false, true)] {
        let (mut workspace, mut events) = Workspace::new(
            ScreenMode::Alternate,
            TuiState::from_snapshot(source("source")),
        );
        let (sent, mut requests) = mpsc::unbounded_channel();
        let host = Arc::new(RecoveryHost {
            sent,
            ready: tokio::sync::Semaphore::new(0),
            reject: false,
            settle: false,
            review: None,
        });
        if !cancelled {
            open_snapshot(&mut workspace, "linked");
            workspace.composer.insert("another draft");
            if occupied_with_attachment {
                workspace
                    .pending_images
                    .push(crate::tests::image_reference(1));
            }
            workspace.switch("source");
        }
        workspace
            .pending_images
            .push(crate::tests::image_reference(0));
        let source_events = workspace.sender();
        crate::app::submit_line(
            &mut workspace,
            "restore this input".into(),
            host.clone(),
            source_events,
        );
        if cancelled {
            workspace.control.as_ref().unwrap().cancel();
        }
        host.ready.add_permits(1);
        receive(&mut workspace, &mut events, host.clone()).await;
        assert!(requests.try_recv().is_err());
        assert!(!workspace.is_busy());
        assert_eq!(workspace.session_id, "source");
        assert_eq!(workspace.draft(), "restore this input");
        assert_eq!(
            workspace.pending_images,
            vec![crate::tests::image_reference(0)]
        );
        if !cancelled {
            workspace.switch("linked");
            assert_eq!(workspace.draft(), "another draft");
            let images = occupied_with_attachment.then(|| crate::tests::image_reference(1));
            assert_eq!(
                workspace.pending_images,
                images.into_iter().collect::<Vec<_>>()
            );
        }
    }
}

#[tokio::test]
async fn send_recovery_keeps_attachments_editable_if_the_linked_run_rejects_the_prompt() {
    let (mut workspace, mut events) = Workspace::new(
        ScreenMode::Alternate,
        TuiState::from_snapshot(source("source")),
    );
    let (sent, _requests) = mpsc::unbounded_channel();
    let host = Arc::new(RecoveryHost {
        sent,
        ready: tokio::sync::Semaphore::new(1),
        reject: true,
        settle: false,
        review: None,
    });
    let attachment = crate::tests::image_reference(0);
    workspace.pending_images.push(attachment.clone());
    let source_events = workspace.sender();
    crate::app::submit_line(
        &mut workspace,
        "describe this picture".into(),
        host.clone(),
        source_events,
    );
    receive(&mut workspace, &mut events, host.clone()).await;
    receive(&mut workspace, &mut events, host).await;
    assert_eq!(workspace.session_id, "linked");
    assert!(!workspace.is_busy());
    assert_eq!(workspace.pending_images, vec![attachment]);
    assert!(text(&workspace).contains("The destination model does not accept images"));
}

#[tokio::test]
async fn send_recovery_shows_settled_history_before_the_new_prompt() {
    let (mut workspace, mut events) = Workspace::new(
        ScreenMode::Alternate,
        TuiState::from_snapshot(source("source")),
    );
    let (sent, mut requests) = mpsc::unbounded_channel();
    let host = Arc::new(RecoveryHost {
        sent,
        ready: tokio::sync::Semaphore::new(1),
        reject: false,
        settle: true,
        review: None,
    });
    let source_events = workspace.sender();
    crate::app::submit_line(
        &mut workspace,
        "follow up".into(),
        host.clone(),
        source_events,
    );
    workspace.composer.insert("independent draft");
    receive(&mut workspace, &mut events, host.clone()).await;
    let request = tokio::time::timeout(Duration::from_secs(2), requests.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(request.session_id, "source");
    assert!(request.recovery_model.is_none());
    let transcript = text(&workspace);
    assert!(
        transcript.find("verified assistant row").unwrap() < transcript.find("follow up").unwrap()
    );
    assert!(transcript.contains("Recovered the interrupted tool turn"));
    assert_eq!(workspace.draft(), "independent draft");
}

#[tokio::test]
async fn replay_setup_popup_keeps_the_message_in_a_compact_terminal() {
    use colossus_contracts::{ReplaySetupChange, ToolInterface};
    use ratatui::backend::TestBackend;

    let mode = ScreenMode::Inline;
    let (mut workspace, _) = Workspace::new(mode, TuiState::from_snapshot(source("source")));
    let (sent, mut actual) = mpsc::unbounded_channel();
    let host = Arc::new(RecoveryHost {
        sent,
        ready: tokio::sync::Semaphore::new(0),
        reject: false,
        settle: false,
        review: None,
    });
    let control = RunControl::default();
    workspace.operation = Some(OperationKind::PreparingSend);
    workspace.control = Some(control.clone());
    let image = crate::tests::image_reference(0);
    workspace.receive_send_preparation(
        "source",
        InteractiveRunRequest {
            session_id: "source".into(),
            submitted_input: Some("exact draft".into()),
            recovery_model: None,
            prompt: "expanded".into(),
            images: vec![image.clone()],
            mode: colossus_contracts::AgentRunMode::Execute,
            explicit_skills: Vec::new(),
            sticky_skills: Vec::new(),
            include_provider_response_diagnostics: false,
        },
        control,
        Ok(SendPreparation::ReplaySetupReview {
            change: ReplaySetupChange {
                saved_interface: Some(ToolInterface::Hybrid),
                requested_interface: Some(ToolInterface::CodeOnly),
                route_changed: true,
                tools_changed: true,
                saved_interface_unavailable: false,
            },
            transcript: None,
        }),
        host.clone(),
    );

    let mut terminal = Terminal::new(TestBackend::new(40, 5)).unwrap();
    terminal
        .draw(|frame| crate::render::render(frame, &mut workspace, 0, mode))
        .unwrap();
    let rendered = terminal
        .backend()
        .buffer()
        .content()
        .iter()
        .map(Cell::symbol)
        .collect::<String>();
    assert!(rendered.contains("Back to draft"));
    assert!(rendered.contains("Provider route or reasoning changed"));
    assert!(rendered.contains("Hybrid"));
    assert!(!text(&workspace).contains("exact draft"));
    assert!(actual.try_recv().is_err());

    let sender = workspace.sender();
    crate::app::handle_key(
        &mut workspace,
        KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        host,
        sender,
        mode,
    );
    assert_eq!(workspace.draft(), "exact draft");
    assert_eq!(workspace.pending_images, vec![image]);
    assert!(actual.try_recv().is_err());
}

#[tokio::test]
async fn recovery_popup_waits_for_a_choice_and_keeps_the_message_on_error_or_escape() {
    use ratatui::backend::TestBackend;

    for (restore, failed, escape, background) in [
        (false, false, false, false),
        (true, false, false, true),
        (true, true, false, false),
        (false, false, true, false),
    ] {
        let mode = if background {
            ScreenMode::Alternate
        } else {
            ScreenMode::Inline
        };
        let (mut workspace, mut events) =
            Workspace::new(mode, TuiState::from_snapshot(source("source")));
        let (sent, mut requests) = mpsc::unbounded_channel();
        let (acknowledgements, mut commands) = mpsc::unbounded_channel();
        let host = Arc::new(RecoveryHost {
            sent,
            ready: tokio::sync::Semaphore::new(0),
            reject: false,
            settle: false,
            review: Some(ReviewFixture {
                acknowledgements,
                failed,
                already_linked: false,
            }),
        });
        let image = crate::tests::image_reference(0);
        workspace.pending_images.push(image.clone());
        let sender = workspace.sender();
        crate::app::submit_line(
            &mut workspace,
            "original prompt".into(),
            host.clone(),
            sender,
        );
        if background {
            open_snapshot(&mut workspace, "other");
        }
        host.ready.add_permits(1);
        receive(&mut workspace, &mut events, host.clone()).await;
        if background {
            assert_eq!(workspace.session_id, "other");
            assert_eq!(workspace.unread.get("linked"), Some(&1));
            workspace.switch("linked");
        }
        assert_eq!(workspace.session_id, "linked");
        assert!(matches!(
            workspace.overlay,
            Some(Overlay::RecoveryReview(_))
        ));
        assert!(!text(&workspace).contains("original prompt"));
        assert!(requests.try_recv().is_err());
        assert!(commands.try_recv().is_err());
        let mut terminal = Terminal::new(TestBackend::new(44, 14)).unwrap();
        terminal
            .draw(|frame| crate::render::render(frame, &mut workspace, 0, mode))
            .unwrap();
        let rendered = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(Cell::symbol)
            .collect::<String>();
        assert!(rendered.contains("Recovery"));
        assert!(rendered.contains("Send with tools paused"));
        assert!(rendered.contains("Restore tools"));
        assert!(rendered.contains("shell.run"));
        if mode == ScreenMode::Inline {
            let mut compact = Terminal::new(TestBackend::new(40, 5)).unwrap();
            compact
                .draw(|frame| crate::render::render(frame, &mut workspace, 0, mode))
                .unwrap();
            let cells = compact
                .backend()
                .buffer()
                .content()
                .iter()
                .map(Cell::symbol)
                .collect::<String>();
            assert!(cells.contains("Send with tools paused"));
            assert!(cells.contains("I reviewed effects. Restore tools"));
        }
        let sender = workspace.sender();
        crate::app::handle_key(
            &mut workspace,
            KeyEvent::new(KeyCode::Char('o'), KeyModifiers::NONE),
            host.clone(),
            sender,
            mode,
        );
        workspace.process_action(host.clone());
        assert_eq!(workspace.session_id, "source");
        workspace.switch("linked");
        assert!(matches!(
            workspace.overlay,
            Some(Overlay::RecoveryReview(_))
        ));
        let sender = workspace.sender();
        if restore {
            crate::app::handle_key(
                &mut workspace,
                KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
                host.clone(),
                sender.clone(),
                mode,
            );
            assert!(commands.try_recv().is_err());
        }
        let decision = if escape { KeyCode::Esc } else { KeyCode::Enter };
        crate::app::handle_key(
            &mut workspace,
            KeyEvent::new(decision, KeyModifiers::NONE),
            host.clone(),
            sender,
            mode,
        );
        if restore {
            assert_eq!(
                tokio::time::timeout(Duration::from_secs(2), commands.recv())
                    .await
                    .unwrap()
                    .as_deref(),
                Some("linked")
            );
            receive(&mut workspace, &mut events, host.clone()).await;
        }
        if failed || escape {
            assert!(requests.try_recv().is_err());
            assert!(!workspace.is_busy());
            assert_eq!(workspace.draft(), "original prompt");
            assert_eq!(workspace.pending_images, [image]);
        } else {
            let request = tokio::time::timeout(Duration::from_secs(2), requests.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(request.session_id, "linked");
            assert_eq!(request.prompt, "original prompt");
            assert_eq!(request.images, [image]);
            assert!(request.recovery_model.is_some());
        }
        assert!(commands.try_recv().is_err());
    }
}

#[tokio::test]
async fn recovery_popup_keeps_a_cancelled_message_editable_in_an_already_linked_pane() {
    for with_image in [false, true] {
        let mode = ScreenMode::Inline;
        let (mut workspace, mut events) =
            Workspace::new(mode, TuiState::from_snapshot(source("source")));
        let (sent, mut requests) = mpsc::unbounded_channel();
        let (acknowledgements, mut commands) = mpsc::unbounded_channel();
        let host = Arc::new(RecoveryHost {
            sent,
            ready: tokio::sync::Semaphore::new(0),
            reject: false,
            settle: false,
            review: Some(ReviewFixture {
                acknowledgements,
                failed: false,
                already_linked: true,
            }),
        });
        let images = with_image
            .then(|| crate::tests::image_reference(0))
            .into_iter()
            .collect::<Vec<_>>();
        workspace.pending_images.clone_from(&images);
        let sender = workspace.sender();
        crate::app::submit_line(
            &mut workspace,
            "original message".into(),
            host.clone(),
            sender,
        );
        workspace.composer.insert("unrelated newer draft");
        host.ready.add_permits(1);
        receive(&mut workspace, &mut events, host.clone()).await;
        assert!(matches!(
            workspace.overlay,
            Some(Overlay::RecoveryReview(_))
        ));
        let sender = workspace.sender();
        crate::app::handle_key(
            &mut workspace,
            KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE),
            host,
            sender,
            mode,
        );
        assert_eq!(workspace.draft(), "original message");
        assert_eq!(workspace.pending_images, images);
        assert!(
            workspace
                .history
                .iter()
                .any(|input| input == "unrelated newer draft")
        );
        assert!(workspace.queue.is_empty());
        assert!(requests.try_recv().is_err());
        assert!(commands.try_recv().is_err());
    }
}
