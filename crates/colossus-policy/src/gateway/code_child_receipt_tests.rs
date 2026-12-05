use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use colossus_contracts::{CodeCellLineage, EffectPhase, EffectRequest, PolicyDecision};

struct EchoDecision {
    outcome: DecisionOutcome,
    max_output: u64,
    redact: bool,
}

const PRIVATE: &str = "private-structured-child-data";

#[async_trait]
impl PolicyDecisionPoint for EchoDecision {
    async fn decide(&self, request: &EffectRequest) -> Result<PolicyDecision, PolicyError> {
        let mut decision = PostDenyPolicy.decide(request).await?;
        let mut echo = PRIVATE.to_owned();
        if request.phase == EffectPhase::PostEffect {
            let output = request.content["content_base64"]
                .as_str()
                .expect("actual child bytes");
            echo.push_str(output);
            decision.outcome = self.outcome;
            decision.obligations.max_output_bytes = self.max_output;
            if self.redact {
                decision
                    .obligations
                    .required_redactions
                    .push("value".into());
            }
        }
        decision.decision_id = echo.clone();
        decision.reason = echo.clone();
        decision.policy_revision = echo.clone();
        decision.obligations.audit_labels.insert(echo.clone(), echo);
        Ok(decision)
    }

    async fn doctor(&self) -> Result<serde_json::Value, PolicyError> {
        Ok(serde_json::json!({"ready": true}))
    }
}

#[tokio::test]
async fn nested_output_decisions_keep_quarantine_in_unary_and_stream_receipts() {
    for streamed in [false, true] {
        for (outcome, max_output, redact) in [
            (DecisionOutcome::Deny, 512, false),
            (DecisionOutcome::Allow, 1, false),
            (DecisionOutcome::Allow, 512, true),
        ] {
            let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
            let gateway = EffectGateway::new(
                Arc::clone(&journal),
                Arc::new(EchoDecision {
                    outcome,
                    max_output,
                    redact,
                }),
                Arc::new(AllowApproval {
                    approved_by: "operator".into(),
                }),
                SafetyKernel::new([]),
                [3; 32],
            );
            let mut request = effect_request(
                system_actor("child"),
                "provider.remote",
                "fixture",
                serde_json::json!({}),
            );
            request.context.code_cell = Some(CodeCellLineage {
                cell_id: "cell".into(),
                outer_call_id: "parent".into(),
                ordinal: 1,
                child_tool: "fixture".into(),
            });
            let denied = if streamed {
                let mut observer = CountingReleasedObserver::default();
                let result = gateway
                    .execute_stream(request, &OneChunkExecutor, &mut observer)
                    .await;
                assert_eq!(observer.0, 0);
                result
            } else {
                let executor = SecretExecutor {
                    calls: AtomicUsize::new(0),
                    secret: format!(r#"{{"value":"{PRIVATE}"}}"#),
                };
                gateway.execute(request, &executor).await
            }
            .expect_err("nested release remained quarantined");
            assert!(matches!(denied, GatewayError::Denied(_)));
            assert!(!denied.to_string().contains(PRIVATE));
            let events = journal.read_global(1, 32).expect("journal");
            assert!(
                events
                    .iter()
                    .any(|e| e.event_type == "effect.release_denied.v1")
            );
            let encoded_output = if streamed {
                BASE64.encode(b"must-not-release")
            } else {
                BASE64.encode(format!(r#"{{"value":"{PRIVATE}"}}"#))
            };
            for event in events {
                let payload = journal.decrypt_payload(&event).expect("receipt");
                assert!(
                    !payload.to_string().contains(&encoded_output),
                    "quarantined bytes in {}",
                    event.event_type
                );
                assert!(
                    !payload.to_string().contains(PRIVATE),
                    "leaked in {}",
                    event.event_type
                );
                if matches!(
                    event.event_type.as_str(),
                    "policy.decided.v1" | "effect.started.v1" | "effect.release_denied.v1"
                ) {
                    assert!(payload.get("decision_id").is_none());
                    assert!(payload["decision_id_hash"].is_string());
                }
            }
        }
    }
}
