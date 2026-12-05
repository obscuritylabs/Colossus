use super::*;

#[derive(Debug, Default)]
struct QueuedFence {
    pending: tokio::sync::Notify,
    lost: std::sync::atomic::AtomicBool,
}

#[async_trait]
impl CodeModeEvaluator for QueuedFence {
    async fn verify_placement(&self) -> Result<(), ToolError> {
        if self.lost.load(Ordering::Acquire) {
            return Err(ToolError::Denied("old owner generation".into()));
        }
        Ok(())
    }
    async fn evaluate(
        &self,
        _execution: &colossus_ports::CodeModeExecution,
        _source: &str,
        broker: &mut dyn CodeModeBroker,
        _: &RunControl,
    ) -> Result<String, ToolError> {
        self.pending.notify_one();
        broker
            .request(CodeModeOperation::Call {
                name: "echo".into(),
                arguments: json!({"text":"queued"}),
            })
            .await?;
        Ok("done".into())
    }
}

struct MoveOwner {
    attempts: AtomicUsize,
    fence: Arc<QueuedFence>,
    revoke_before_wait: bool,
}

#[async_trait]
impl ModelProvider for MoveOwner {
    fn route(&self, role: &str) -> Result<ProviderRoute, ModelProviderError> {
        Ok(test_route(role, "move-owner"))
    }
    async fn turn(
        &self,
        _: &str,
        request: ModelRequest,
        _: ExecutionContext,
    ) -> Result<ProviderTurn, ModelProviderError> {
        let args = match self.attempts.fetch_add(1, Ordering::AcqRel) {
            0 => json!({"op":"start","code":"queue"}),
            1 => {
                self.fence.pending.notified().await;
                if self.revoke_before_wait {
                    self.fence.lost.store(true, Ordering::Release);
                }
                let first = request
                    .messages
                    .iter()
                    .find(|msg| msg.role == ModelMessageRole::Tool)
                    .unwrap();
                let started: Value = serde_json::from_str(&first.content.plain_text()).unwrap();
                json!({"op":"wait","cell_id":started["cell_id"]})
            }
            _ => panic!("stale owner resumed provider execution"),
        };
        turn(vec![ProviderEvent::ToolCallRequested {
            call_id: Uuid::now_v7().to_string(),
            name: "code.exec".into(),
            arguments: args,
        }])
    }
}

struct RevokeBeforeDispatch(Arc<QueuedFence>);

#[async_trait]
impl RunEventObserver for RevokeBeforeDispatch {
    async fn observe(&mut self, envelope: RunEventEnvelope) -> Result<(), ModelProviderError> {
        if envelope.code_cell.is_some() && matches!(envelope.event, RunEvent::ToolStarted { .. }) {
            self.0.lost.store(true, Ordering::Release);
        }
        Ok(())
    }
}

#[tokio::test]
async fn queued_cell_requests_recheck_placement_at_wait_and_after_the_child_start_observer() {
    for revoke_before_wait in [true, false] {
        let fence = Arc::new(QueuedFence::default());
        let provider = Arc::new(MoveOwner {
            attempts: AtomicUsize::new(0),
            fence: fence.clone(),
            revoke_before_wait,
        });
        let executor = Arc::new(DeniedChild {
            calls: AtomicUsize::new(0),
            unknown: false,
        });
        let service = with_cells(
            provider,
            executor.clone(),
            &["echo"],
            ToolInterface::CodeOnly,
        )
        .with_code_mode(
            Some(fence.clone()),
            ToolInterface::CodeOnly,
            Default::default(),
            vec![ToolInterface::CodeOnly],
        );
        let error = service
            .run_in_session_with_skills_stream(
                "primary",
                "instructions",
                "test",
                2,
                None,
                &[],
                &mut RevokeBeforeDispatch(fence),
            )
            .await
            .unwrap_err();
        assert!(matches!(error, AgentError::Tool(ToolError::Denied(_))));
        assert_eq!(executor.calls.load(Ordering::Acquire), 0);
    }
}
