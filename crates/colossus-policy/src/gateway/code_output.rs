use super::*;
use colossus_contracts::ExecutionContext;
use colossus_ports::{
    CodeModeOutputError, CodeModeOutputRelease, CodeModeReleaseIdentity, ToolError,
};
use serde::de::{DeserializeSeed, Error as _, MapAccess, SeqAccess, Visitor};
use std::{fmt, sync::LazyLock};

// serde_json::Value normally keeps the last duplicate member. Every byte
// released to the recipient must have been included in the policy decision.
struct UniqueMembers;

impl<'de> DeserializeSeed<'de> for UniqueMembers {
    type Value = ();
    fn deserialize<D: serde::Deserializer<'de>>(self, de: D) -> Result<(), D::Error> {
        de.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for UniqueMembers {
    type Value = ();
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("unambiguous JSON")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut object: A) -> Result<(), A::Error> {
        let mut keys = BTreeSet::new();
        while let Some(key) = object.next_key::<String>()? {
            if !keys.insert(key) {
                return Err(A::Error::custom("duplicate JSON member"));
            }
            object.next_value_seed(UniqueMembers)?;
        }
        Ok(())
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        while seq.next_element_seed(UniqueMembers)?.is_some() {}
        Ok(())
    }
    fn visit_bool<E>(self, _: bool) -> Result<(), E> {
        Ok(())
    }
    fn visit_i64<E>(self, _: i64) -> Result<(), E> {
        Ok(())
    }
    fn visit_u64<E>(self, _: u64) -> Result<(), E> {
        Ok(())
    }
    fn visit_f64<E>(self, _: f64) -> Result<(), E> {
        Ok(())
    }
    fn visit_str<E>(self, _: &str) -> Result<(), E> {
        Ok(())
    }
    fn visit_unit<E>(self) -> Result<(), E> {
        Ok(())
    }
}

fn structured_output(output: &str) -> Result<Value, GatewayError> {
    let mut de = serde_json::Deserializer::from_str(output);
    UniqueMembers
        .deserialize(&mut de)
        .and_then(|()| de.end())
        .map_err(|_| GatewayError::Denied("ambiguous structured code output".into()))?;
    serde_json::from_str(output)
        .map_err(|_| GatewayError::Denied("invalid structured code output".into()))
}

fn logical_output(output: &str) -> Result<Value, GatewayError> {
    static SENSITIVE_TEXT: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
        r#"(?i)(-----BEGIN (?:[A-Z0-9 ]+ )?PRIVATE KEY-----|\b(?:authorization|proxy[-_]authorization|api[-_]?key|access[-_]token|refresh[-_]token|private[-_]key|client[-_]secret|password|key[-_]material|hidden[-_]reasoning)\s*["']?\s*[:=])"#
    ).expect("static protected text pattern")
    });
    let check_text = |text: &str| {
        if SENSITIVE_TEXT.is_match(text) {
            Err(GatewayError::Denied("protected code output".into()))
        } else {
            Ok(())
        }
    };
    let structured = |text: &str| text.trim_start().starts_with(['{', '[', '"']);
    let parsed = if structured(output) {
        structured_output(output)?
    } else {
        serde_json::from_str(output).unwrap_or_else(|_| Value::String(output.into()))
    };
    // The evaluator quotes ambiguous strings. Keep JSON carried in those
    // strings subject to the same member, credential and policy checks as
    // before. A bounded bracketed log label is unambiguously plain text.
    static LOG_LABEL: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"^\[[A-Z][A-Z0-9_.-]{0,31}\](\s|$)").expect("static log label")
    });
    let parsed = match parsed {
        Value::String(text) if structured(&text) && !LOG_LABEL.is_match(text.trim_start()) => {
            check_text(&text)?;
            structured_output(&text)?
        }
        other => other,
    };
    let mut pending = vec![&parsed];
    while let Some(value) = pending.pop() {
        match value {
            Value::String(text) => check_text(text)?,
            Value::Object(object) => {
                for (name, value) in object {
                    check_text(name)?;
                    pending.push(value);
                }
            }
            Value::Array(array) => pending.extend(array),
            _ => {}
        }
    }
    Ok(parsed)
}

impl From<GatewayError> for CodeModeOutputError {
    fn from(error: GatewayError) -> Self {
        Self::Terminal(match error {
            GatewayError::OutcomeUnknown(_) => {
                ToolError::OutcomeUnknown("code output release could not be settled".into())
            }
            _ => ToolError::Denied("code output withheld by the runtime release policy".into()),
        })
    }
}

/// A cell can combine otherwise harmless child results. Check the full result
/// at its own disclosure boundary. The gateway alone records the decision.
#[async_trait]
impl CodeModeOutputRelease for EffectGateway {
    async fn release(
        &self,
        output: &str,
        context: &ExecutionContext,
        identity: CodeModeReleaseIdentity<'_>,
    ) -> Result<(), ToolError> {
        self.release_cell(output, context, identity)
            .await
            .map_err(|error| match error {
                CodeModeOutputError::ContentWithheld => {
                    ToolError::Denied("code output withheld by the runtime release policy".into())
                }
                CodeModeOutputError::Terminal(error) => error,
            })
    }

    async fn release_cell(
        &self,
        output: &str,
        context: &ExecutionContext,
        identity: CodeModeReleaseIdentity<'_>,
    ) -> Result<(), CodeModeOutputError> {
        self.verify_execution_fence()?;
        let run_id = context
            .run_id
            .as_deref()
            .filter(|id| !id.is_empty())
            .ok_or_else(|| GatewayError::Safety("code output requires a run".into()))?;
        let CodeModeReleaseIdentity {
            cell_id,
            outer_call_id,
            delivery_call_id: call_id,
        } = identity;
        if cell_id.is_empty()
            || outer_call_id.is_empty()
            || call_id.is_empty()
            || output.len() > 65_536
        {
            return Err(GatewayError::Safety("invalid code output".into()).into());
        }
        let actor = Actor {
            actor_type: if context.subagent_id.is_some() {
                ActorType::Subagent
            } else {
                ActorType::Model
            },
            id: context.subagent_id.as_ref().map_or_else(
                || format!("tool-call:{call_id}"),
                |id| format!("subagent:{id}:tool-call:{call_id}"),
            ),
        };
        let bytes = output.as_bytes();
        let mut receipt = json!({
            "call_id": call_id,
            "outer_call_id": outer_call_id,
            "cell_id": cell_id,
            "size": bytes.len(),
            "content_hash": sha256_hex(bytes)
        });
        let mut request = effect_request(actor, "code.output.release", run_id, receipt.clone());
        request.capabilities.push("code.output.release".into());
        request.context = context.clone();
        request.phase = EffectPhase::PostEffect;
        self.event(
            &request,
            "effect.release_requested.v1",
            EventClassification::Effect,
            receipt.clone(),
        )?;
        let logical = match logical_output(output) {
            Ok(value) => value,
            Err(GatewayError::Denied(_)) => {
                self.event(
                    &request,
                    "effect.release_denied.v1",
                    EventClassification::Effect,
                    receipt,
                )?;
                return Err(CodeModeOutputError::ContentWithheld);
            }
            Err(error) => return Err(error.into()),
        };
        request.content = json!({"value":logical, "size":bytes.len(), "cell_id":cell_id, "outer_call_id":outer_call_id, "call_id":call_id});
        let prepared = self.kernel.prepare(&request)?;
        // Only the redacted policy projection may leave the kernel. Withhold
        // an original value if mandatory redaction changed its content.
        if request.content != prepared.content {
            self.event(
                &prepared,
                "effect.release_denied.v1",
                EventClassification::Effect,
                receipt,
            )?;
            return Err(CodeModeOutputError::ContentWithheld);
        }
        // Expose the exact bounded bytes as well as the logical value, as with
        // other result releases. A policy may distinguish string encodings.
        request.content["content_base64"] = Value::String(BASE64.encode(bytes));
        let prepared = self.kernel.prepare(&request)?;
        let decision = self.decide(&prepared).await?;
        let allowed = decision.outcome == DecisionOutcome::Allow
            && decision.obligations.required_redactions.is_empty()
            && u64::try_from(bytes.len())
                .is_ok_and(|size| size <= decision.obligations.max_output_bytes);
        self.verify_execution_fence()?;
        let event_type = if allowed {
            "code.output.released.v1"
        } else {
            "effect.release_denied.v1"
        };
        receipt["decision_id_hash"] = Value::String(sha256_hex(decision.decision_id.as_bytes()));
        self.event(&prepared, event_type, EventClassification::Effect, receipt)?;
        if allowed {
            Ok(())
        } else {
            Err(GatewayError::Denied("code output release denied".into()).into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use colossus_testkit::InMemoryEventJournal;

    fn identity(delivery_call_id: &str) -> CodeModeReleaseIdentity<'_> {
        CodeModeReleaseIdentity {
            cell_id: "host-cell",
            outer_call_id: "original-call",
            delivery_call_id,
        }
    }

    fn gateway(outcome: DecisionOutcome, max_bytes: u64) -> EffectGateway {
        let policy = BuiltInPolicy::offline_default()
            .with_action("code.output.release", outcome)
            .with_action_max_output_bytes("code.output.release", max_bytes);
        EffectGateway::new(
            Arc::new(InMemoryEventJournal::default()),
            Arc::new(policy),
            Arc::new(AllowApproval {
                approved_by: "test".into(),
            }),
            SafetyKernel::new(["code.output.release".to_owned()]),
            [9; 32],
        )
    }

    #[tokio::test]
    async fn only_a_recorded_content_rejection_distinguishes_withheld_output_from_a_denial() {
        let context = ExecutionContext {
            run_id: Some("run".into()),
            correlation_id: "correlation".into(),
            ..Default::default()
        };
        let gate = gateway(DecisionOutcome::Allow, 1024);
        let id = identity("result");
        assert!(matches!(
            gate.release_cell("Authorization: synthetic", &context, id)
                .await,
            Err(CodeModeOutputError::ContentWithheld)
        ));
        gate.release("fixed notice", &context, id).await.unwrap();
        let events = gate.journal.read_global(1, 20).unwrap();
        let recorded = events
            .iter()
            .filter_map(|event| match event.event_type.as_str() {
                "effect.release_denied.v1" | "code.output.released.v1" => {
                    Some(event.event_type.as_str())
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            recorded,
            ["effect.release_denied.v1", "code.output.released.v1"]
        );
        for blocked in [
            gateway(DecisionOutcome::Deny, 1024),
            gateway(DecisionOutcome::Allow, 1),
        ] {
            assert!(matches!(
                blocked.release_cell("normal result", &context, id).await,
                Err(CodeModeOutputError::Terminal(ToolError::Denied(_)))
            ));
        }
    }

    #[tokio::test]
    async fn quoted_log_text_is_released_without_relaxing_structured_checks() {
        let context = ExecutionContext {
            run_id: Some("run".into()),
            correlation_id: "correlation".into(),
            ..Default::default()
        };
        let gate = gateway(DecisionOutcome::Allow, 1024);
        let quoted = |text: &str| serde_json::to_string(text).unwrap();
        let line = "[INFO] build complete";
        assert_eq!(logical_output(&quoted(line)).unwrap(), line);
        assert!(
            gate.release(&quoted(line), &context, identity("log"))
                .await
                .is_ok()
        );
        for text in [
            "[INFO] password=private",
            r#"{"a":1,"a":2}"#,
            r#"{"bad":"unfinished"#,
            r#"{"\u0061pi_key":"private"}"#,
        ] {
            assert!(
                gate.release(&quoted(text), &context, identity("unsafe"))
                    .await
                    .is_err()
            );
        }
        assert!(logical_output("[INFO] untyped legacy frame").is_err());
    }

    #[tokio::test]
    async fn protected_member_names_are_withheld_before_policy_and_journaling() {
        struct UnexpectedPolicy;
        #[async_trait]
        impl PolicyDecisionPoint for UnexpectedPolicy {
            async fn decide(&self, _: &EffectRequest) -> Result<PolicyDecision, PolicyError> {
                panic!("protected output must be withheld before contacting the policy service")
            }

            async fn doctor(&self) -> Result<Value, PolicyError> {
                Ok(Value::Null)
            }
        }
        let mut gateway = gateway(DecisionOutcome::Allow, 1024);
        gateway.policy = Arc::new(UnexpectedPolicy);
        let context = ExecutionContext {
            run_id: Some("run-1".into()),
            correlation_id: "correlation".into(),
            ..Default::default()
        };
        let output = r#"{"records":[{"Authorization\u003a synthetic-marker":0}]}"#;
        assert!(matches!(
            gateway.release(output, &context, identity("cell-1")).await,
            Err(ToolError::Denied(_))
        ));
        let events = gateway.journal.read_global(1, 10).unwrap();
        for event in &events {
            let payload = gateway.journal.decrypt_payload(event).unwrap();
            assert_eq!(payload["cell_id"], "host-cell");
            assert_eq!(payload["outer_call_id"], "original-call");
            assert_eq!(payload["call_id"], "cell-1");
            assert!(!payload.to_string().contains("synthetic-marker"));
        }
        let types: Vec<_> = events
            .iter()
            .map(|event| event.event_type.as_str())
            .collect();
        assert_eq!(
            types,
            ["effect.release_requested.v1", "effect.release_denied.v1"]
        );
        assert!(
            !serde_json::to_string(&events)
                .unwrap()
                .contains("synthetic-marker")
        );
    }

    #[tokio::test]
    async fn computed_results_require_policy_and_cannot_release_hard_secret_fields() {
        let context = ExecutionContext {
            run_id: Some("run-1".into()),
            correlation_id: "correlation".into(),
            ..Default::default()
        };
        let allowed = gateway(DecisionOutcome::Allow, 64);
        assert!(
            allowed
                .release(r#"{"count":3}"#, &context, identity("cell-a"))
                .await
                .is_ok()
        );
        assert!(
            allowed
                .release(
                    r#"{"record":{"api_key":"protected"}}"#,
                    &context,
                    identity("cell-b")
                )
                .await
                .is_err()
        );
        assert!(
            allowed
                .release(
                    r#"{"r":{"api_key":"protected"},"r":0}"#,
                    &context,
                    identity("cell-e")
                )
                .await
                .is_err()
        );
        assert!(
            allowed
                .release(r#"{"bad":"unterminated"#, &context, identity("cell-f"))
                .await
                .is_err()
        );
        assert!(
            allowed
                .release("Authorization: protected", &context, identity("cell-g"))
                .await
                .is_err()
        );
        assert_eq!(logical_output("false").unwrap(), Value::Bool(false));
        assert!(logical_output(r#""{\"api_key\":\"protected\"}""#).is_err());
        assert!(
            allowed
                .release(&"x".repeat(65), &context, identity("cell-c"))
                .await
                .is_err()
        );
        assert!(
            gateway(DecisionOutcome::Deny, 64)
                .release("3", &context, identity("cell-d"))
                .await
                .is_err()
        );
    }
}
