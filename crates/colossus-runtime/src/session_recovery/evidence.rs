//! Bind a protected provider candidate to the exact released outcomes of its run.

use super::*;
use colossus_contracts::{EventEnvelope, WorkflowAgentOptions};

const RUN_EVENT_PAGE: usize = 128;
const MAX_RECOVERY_RUN_EVENTS: usize = 8192;
const MAX_RECOVERY_RESULT_BYTES: usize = 16 * 1024 * 1024;

impl Runtime {
    pub(super) fn verified_settlement(
        &self,
        session_id: &str,
        pending: &PendingSessionToolTurn,
        canonical: &mut Vec<ModelMessage>,
    ) -> Result<Option<Recovery>, RuntimeError> {
        let Some((candidate, admitted_at)) = self
            .recovery_provider
            .continuations
            .admitted_for_run(session_id, &pending.run_id)?
        else {
            return Ok(None);
        };
        let calls = &candidate.assistant.tool_calls;
        if candidate.assistant.role != ModelMessageRole::Assistant
            || candidate.plan.source_count != canonical.len()
            || !calls.iter().map(|call| &call.call_id).eq(&pending.call_ids)
        {
            return Ok(None);
        }
        let stream_id = format!("run:{}", pending.run_id);
        let Some(start) = self.journal.read_stream_from(&stream_id, 0, 1)?.pop() else {
            return Ok(None);
        };
        if start.event_type != "run.started.v1"
            || !belongs_to_pending(&start, session_id, pending)
            || start.global_sequence >= admitted_at
        {
            return Ok(None);
        }
        let run = self.journal.decrypt_payload(&start)?;
        let Some(role) = run.get("role").and_then(Value::as_str) else {
            return Ok(None);
        };
        let Some(model_profile) = run.get("model_profile").and_then(Value::as_str) else {
            return Ok(None);
        };
        // A failed Plan or delegated execution also owns lifecycle state elsewhere.
        if run["mode"] != json!(AgentRunMode::Execute)
            || start.context.goal_id.is_some()
            || start.context.plan_id.is_some()
            || start.context.workflow_id.is_some()
            || start.context.subagent_id.is_some()
        {
            return Ok(None);
        }
        let Some(results) =
            self.read_tool_outcomes(&start, admitted_at, calls, session_id, pending)?
        else {
            return Ok(None);
        };
        let actor = system_actor("agent");
        let mut messages = vec![SessionMessageAppend {
            message: candidate.assistant.clone(),
            actor: Actor {
                actor_type: ActorType::Model,
                id: model_profile.into(),
            },
        }];
        messages.extend(
            colossus_tools::tool_result_observation_messages(&results)
                .into_iter()
                .map(|message| SessionMessageAppend {
                    message,
                    actor: actor.clone(),
                }),
        );
        canonical.extend(messages.iter().map(|entry| entry.message.clone()));
        let options = WorkflowAgentOptions {
            model_profile: Some(model_profile.into()),
            ..WorkflowAgentOptions::default()
        };
        let Some(settlement) = self.recovery_provider.recovered_settlement(
            candidate,
            canonical,
            &start.context,
            role,
            &options,
            self.tools.as_ref(),
        )?
        else {
            return Ok(None);
        };
        Ok(Some(Recovery::Settle {
            pending: pending.clone(),
            messages,
            settlement,
        }))
    }

    fn read_tool_outcomes(
        &self,
        start: &EventEnvelope,
        admitted_at: u64,
        calls: &[colossus_contracts::ModelToolCall],
        session_id: &str,
        pending: &PendingSessionToolTurn,
    ) -> Result<Option<Vec<ToolResult>>, StoreError> {
        let mut results = BTreeMap::new();
        let mut after = start.stream_version;
        let mut inspected = 1_usize;
        let mut result_bytes = 0_usize;
        loop {
            let page = self
                .journal
                .read_stream_from(&start.stream_id, after, RUN_EVENT_PAGE)?;
            if page.is_empty() {
                break;
            }
            inspected = inspected.saturating_add(page.len());
            if inspected > MAX_RECOVERY_RUN_EVENTS {
                return Ok(None);
            }
            for event in page {
                after = event.stream_version;
                if event.global_sequence <= admitted_at
                    || event.event_type != "tool.call.completed.v1"
                {
                    continue;
                }
                if !belongs_to_pending(&event, session_id, pending) {
                    return Ok(None);
                }
                let mut payload = self.journal.decrypt_payload(&event)?;
                let Some(call_id) = payload.get("call_id").and_then(Value::as_str) else {
                    return Ok(None);
                };
                let Some(call) = calls.iter().find(|entry| entry.call_id == call_id) else {
                    continue;
                };
                let Some(object) = payload.as_object_mut() else {
                    return Ok(None);
                };
                if object
                    .remove("outcome_certainty")
                    .is_some_and(|value| value != "not_executed")
                {
                    return Ok(None);
                }
                let Ok(result) = serde_json::from_value::<ToolResult>(payload) else {
                    return Ok(None);
                };
                result_bytes = result_bytes.saturating_add(result.output.len());
                if result_bytes > MAX_RECOVERY_RESULT_BYTES
                    || result.name != call.name
                    || results.insert(result.call_id.clone(), result).is_some()
                {
                    return Ok(None);
                }
            }
        }
        Ok(calls
            .iter()
            .map(|call| results.remove(&call.call_id))
            .collect())
    }
}

fn belongs_to_pending(
    event: &EventEnvelope,
    session_id: &str,
    pending: &PendingSessionToolTurn,
) -> bool {
    event.event_version == 1
        && event.actor.actor_type == ActorType::System
        && event.context.session_id.as_deref() == Some(session_id)
        && event.context.run_id.as_deref() == Some(pending.run_id.as_str())
}
