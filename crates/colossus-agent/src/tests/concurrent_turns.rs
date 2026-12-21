use super::*;

// A second writer commits a valid exchange after setup or provider evaluation
// has already taken a snapshot of the session.
struct CompetingRun {
    sessions: Arc<EventSourcedSessionRepository>,
    call_id: &'static str,
    requests: AtomicUsize,
}

impl CompetingRun {
    fn commit(&self) {
        let pending = PendingSessionToolTurn {
            run_id: "other".into(),
            turn: 1,
            call_ids: vec!["other-call".into()],
        };
        self.sessions
            .begin_tool_turn("shared", pending.clone(), test_actor())
            .unwrap();
        let assistant = ModelMessage {
            role: ModelMessageRole::Assistant,
            content: "Checking".into(),
            agent_message_origin: None,
            tool_calls: vec![ModelToolCall {
                call_id: "other-call".into(),
                name: "echo".into(),
                arguments: json!({"text": "other"}),
            }],
            tool_call_id: None,
        };
        let tool = ModelMessage {
            role: ModelMessageRole::Tool,
            content: "other".into(),
            agent_message_origin: None,
            tool_calls: vec![],
            tool_call_id: Some("other-call".into()),
        };
        self.sessions
            .complete_tool_turn(
                "shared",
                &pending,
                [assistant, tool]
                    .into_iter()
                    .map(|message| SessionMessageAppend {
                        message,
                        actor: test_actor(),
                    })
                    .collect(),
                test_actor(),
            )
            .unwrap();
    }
}

#[async_trait]
impl colossus_ports::AgentRunLifecycle for CompetingRun {
    fn begin_run(&self, _: &ExecutionContext, _: &Actor, _: RunControl) -> Result<(), ToolError> {
        self.commit();
        Ok(())
    }

    fn cancel_run(&self, _: &str) {}
    async fn finish_run(&self, _: &str) {}
}

#[async_trait]
impl ModelProvider for CompetingRun {
    fn route(&self, role: &str) -> Result<ProviderRoute, ModelProviderError> {
        Ok(test_route(role, "shared"))
    }

    async fn turn(
        &self,
        _: &str,
        request: ModelRequest,
        _: ExecutionContext,
    ) -> Result<ProviderTurn, ModelProviderError> {
        if self.requests.fetch_add(1, Ordering::SeqCst) == 0 {
            self.commit();
            return turn(vec![ProviderEvent::ToolCallRequested {
                call_id: self.call_id.into(),
                name: "echo".into(),
                arguments: json!({"text": "current"}),
            }]);
        }
        assert_eq!(request.messages.len(), 5);
        assert_eq!(request.messages[1].tool_calls[0].call_id, "other-call");
        assert_eq!(request.messages[3].tool_calls[0].call_id, self.call_id);
        turn(vec![ProviderEvent::FinalOutput {
            text: "done".into(),
        }])
    }
}

fn shared_session(call_id: &'static str) -> (AgentService, Arc<CompetingRun>, Arc<CountingTools>) {
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let sessions = Arc::new(EventSourcedSessionRepository::new(journal.clone()));
    sessions
        .create_session("shared", None, test_actor())
        .unwrap();
    let writer = Arc::new(CompetingRun {
        sessions: Arc::new(EventSourcedSessionRepository::new(journal.clone())),
        call_id,
        requests: AtomicUsize::new(0),
    });
    let tools = Arc::new(CountingTools {
        calls: AtomicUsize::new(0),
    });
    let service = AgentService::new(
        journal,
        writer.clone(),
        Arc::new(StaticToolRegistry::builtins(&["echo".into()]).unwrap()),
        tools.clone(),
        sessions,
    );
    (service, writer, tools)
}

#[tokio::test]
async fn setup_rechecks_plan_recovery_identity_before_appending_the_prompt() {
    let (service, writer, tools) = shared_session("current");
    let error = service
        .with_run_lifecycle(writer.clone())
        .run_in_session("primary", "test", "prompt", 2, Some("shared"))
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("history changed during run setup")
    );
    assert_eq!(writer.sessions.list_messages("shared").unwrap().len(), 2);
    assert_eq!(writer.requests.load(Ordering::SeqCst), 0);
    assert_eq!(tools.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn competing_call_id_is_rejected_before_marker_or_effect() {
    let (service, writer, tools) = shared_session("other-call");
    let error = service
        .run_in_session("primary", "test", "prompt", 2, Some("shared"))
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("already contains a requested tool call id")
    );
    assert_eq!(writer.sessions.list_messages("shared").unwrap().len(), 3);
    assert!(
        writer
            .sessions
            .pending_tool_turn("shared")
            .unwrap()
            .is_none()
    );
    assert_eq!(tools.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn distinct_competing_exchange_is_included_in_the_next_request() {
    let (service, writer, tools) = shared_session("current");
    service
        .run_in_session("primary", "test", "prompt", 2, Some("shared"))
        .await
        .unwrap();
    assert_eq!(writer.sessions.list_messages("shared").unwrap().len(), 6);
    assert!(
        writer
            .sessions
            .pending_tool_turn("shared")
            .unwrap()
            .is_none()
    );
    assert_eq!(tools.calls.load(Ordering::SeqCst), 1);
}
