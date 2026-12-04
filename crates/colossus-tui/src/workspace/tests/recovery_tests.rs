use super::*;
use crate::SendPreparation;

struct RecoveryHost {
    sent: mpsc::UnboundedSender<InteractiveRunRequest>,
    ready: tokio::sync::Semaphore,
    reject: bool,
    settle: bool,
}

#[async_trait]
impl InteractiveHost for RecoveryHost {
    async fn prepare_send(
        &self,
        request: &InteractiveRunRequest,
    ) -> Result<SendPreparation, String> {
        assert_eq!(request.session_id, "source");
        self.ready.acquire().await.unwrap().forget();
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
        _: RuntimeCommand,
        _: &str,
        _: &[String],
        _: Option<String>,
        _: mpsc::Sender<HostEvent>,
        _: RunControl,
    ) -> Result<HostCommandResult, String> {
        unreachable!("Send does not require a recovery command")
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
    for cancelled in [true, false] {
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
        });
        if !cancelled {
            open_snapshot(&mut workspace, "linked");
            workspace.composer.insert("another draft");
            workspace
                .pending_images
                .push(crate::tests::image_reference(1));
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
            assert_eq!(
                workspace.pending_images,
                vec![crate::tests::image_reference(1)]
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
