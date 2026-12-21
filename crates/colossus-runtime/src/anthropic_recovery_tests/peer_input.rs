//! Inject an append at a specific phase, without sleeps or a live model.

use super::*;
use colossus_contracts::{AgentMessageReceipt, RunPhase, SendAgentMessage};

const SESSION: &str = "peer-session";
const RUN: &str = "peer-run";
const PEER_TEXT: &str = "Check the blue folder too";

struct Inject<'a> {
    runtime: &'a Runtime,
    owner: Actor,
    peer_turn: Option<u16>,
    message_id: Option<String>,
    started: usize,
}

#[async_trait]
impl RunEventObserver for Inject<'_> {
    async fn observe(&mut self, event: RunEventEnvelope) -> Result<(), ModelProviderError> {
        match event.event {
            RunEvent::Phase {
                phase: RunPhase::Preparing,
                turn: Some(turn),
                ..
            } if self.peer_turn == Some(turn) => {
                let inbox = self.runtime.communication();
                let recipient_id = inbox.list_participants(&self.owner, RUN).unwrap()[0]
                    .id
                    .clone();
                let message = inbox
                    .send_from_application(
                        &self.owner,
                        SendAgentMessage {
                            recipient_id,
                            text: PEER_TEXT.into(),
                            idempotency_key: "peer-input".into(),
                            reply_to: None,
                        },
                    )
                    .unwrap();
                self.message_id = Some(message.id);
            }
            RunEvent::Phase {
                phase: RunPhase::WaitingForModel,
                turn: Some(1),
                ..
            } if self.peer_turn.is_none() => {
                self.runtime
                    .sessions
                    .append_message(
                        SESSION,
                        "other-run",
                        ModelMessage {
                            role: ModelMessageRole::User,
                            content: "A different request".into(),
                            agent_message_origin: None,
                            tool_calls: Vec::new(),
                            tool_call_id: None,
                        },
                        self.owner.clone(),
                    )
                    .unwrap();
            }
            RunEvent::ToolStarted { .. } => self.started += 1,
            _ => {}
        }
        Ok(())
    }
}

async fn run_with_append(peer_turn: Option<u16>, protected: bool) {
    let calls = usize::from(peer_turn.unwrap_or(1));
    let steps = calls + usize::from(peer_turn.is_some());
    let (base, server) = scripted_messages_server(steps, move |step| {
        let body = if step < calls {
            response_body(step, &signed_title(step), "tool_use", false)
        } else {
            response_body(
                step,
                &[json!({"type":"text","text":"finished"})],
                "end_turn",
                false,
            )
        };
        (200, "application/json", body)
    })
    .await;
    let workspace = crate::test_support::private_tempdir();
    let config = recovery_config(workspace.path(), base, false, protected);
    let keys = protected.then(|| Arc::new(StaticKeyProvider::new("recovery-test", [7; 32])));
    let runtime = open_runtime(&config, workspace.path(), keys.as_ref());
    let owner = Actor {
        actor_type: ActorType::Application,
        id: "test-peer".into(),
    };
    let mut observer = Inject {
        runtime: &runtime,
        owner: owner.clone(),
        peer_turn,
        message_id: None,
        started: 0,
    };
    let result = runtime
        .agent
        .run_public_with_mode_and_skills_stream_controlled(
            "primary",
            "test instructions",
            "Set a title",
            3,
            RUN,
            SESSION,
            true,
            &[],
            &["session.set_title".into()],
            AgentRunMode::Execute,
            None,
            None,
            owner,
            &mut observer,
            &RunControl::default(),
        )
        .await;
    if let Some(turn) = peer_turn {
        let AgentRunOutcome::Completed { result } = result.unwrap() else {
            panic!("cancelled")
        };
        assert_eq!(result.output, "finished");
        assert_eq!(observer.started, calls);
        let message = runtime
            .communication()
            .get_message(&observer.owner, &observer.message_id.unwrap())
            .unwrap();
        assert!(
            matches!(message.receipt, AgentMessageReceipt::IncludedInTurn { turn: included, .. } if included == turn)
        );
        let history = runtime.session_messages(SESSION).unwrap();
        assert_eq!(
            history
                .iter()
                .filter(|record| record.message.agent_message_origin.is_some())
                .count(),
            1
        );
        let requests = server.await.unwrap();
        for (index, request) in requests.iter().enumerate() {
            let body = request.to_string();
            assert_eq!(
                body.matches(PEER_TEXT).count(),
                usize::from(index + 1 >= calls)
            );
            for signature in 0..index {
                assert!(body.contains(&format!("EXACT_RECOVERY_SIGNATURE_{signature}")));
            }
        }
        assert_private_blocks_absent(&runtime, SESSION, calls);
    } else {
        let error = result.unwrap_err().to_string();
        assert_eq!(observer.started, 0, "stale replay reached a tool: {error}");
        assert!(error.contains("canonical"), "{error}");
        assert_private_blocks_absent(&runtime, SESSION, 0);
        assert_eq!(server.await.unwrap().len(), 1);
    }
    assert!(
        runtime
            .sessions
            .pending_tool_turn(SESSION)
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn peer_input_settles_before_the_first_and_replayed_signed_calls() {
    for protected in [true, false] {
        run_with_append(Some(1), protected).await;
        run_with_append(Some(2), protected).await;
    }
}

#[tokio::test]
async fn unrelated_input_after_preparation_rejects_signed_calls_before_effects() {
    for protected in [true, false] {
        run_with_append(None, protected).await;
    }
}
