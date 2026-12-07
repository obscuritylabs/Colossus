//! Bind a protected provider candidate to the exact released outcomes of its run.

use super::*;
use colossus_contracts::WorkflowAgentOptions;

const TURN_PENDING: &str = "session.tool_turn.pending.v1";
const TURN_COMPLETED: &str = "session.tool_turn.completed.v1";
const RUN_EVENT_PAGE: usize = 128;
const MAX_RECOVERY_RUN_EVENTS: usize = 8192;
const MAX_RECOVERY_RESULT_BYTES: usize = 16 * 1024 * 1024;
const TURN_EVENT_PAGE: usize = 8;
// The latest turn includes at most one observation per call and the assistant
// message. Allow extra metadata events and fail closed when history exceeds it.
const MAX_TURN_EVENTS: usize = MAX_MODEL_TOOL_CALLS_PER_TURN * 2 + 32;

pub(super) struct VerifiedToolTurn {
    start: EventEnvelope,
    run: Value,
    first_outcome: u64,
    outcomes: Vec<RecordedOutcome>,
}

enum RecordedOutcome {
    Completed(ToolResult),
    Cancelled(String),
}

impl RecordedOutcome {
    fn name(&self) -> &str {
        match self {
            Self::Completed(result) => &result.name,
            Self::Cancelled(name) => name,
        }
    }
}

impl Runtime {
    pub(super) fn unsettled_tool_evidence(
        &self,
        session_id: &str,
        pending: &PendingSessionToolTurn,
    ) -> Result<SessionRecoveryEvidence, StoreError> {
        let run_id = printable_id(&pending.run_id);
        let mut calls = pending
            .call_ids
            .iter()
            .filter_map(|id| {
                Some(SessionRecoveryToolCall {
                    id: printable_id(id)?,
                    name: None,
                })
            })
            .collect::<Vec<_>>();
        if let Some(run_id) = &run_id {
            self.read_started_tool_names(session_id, run_id, pending, &mut calls)?;
        }
        Ok(SessionRecoveryEvidence {
            run_id,
            turn: Some(pending.turn),
            calls,
        })
    }

    fn read_started_tool_names(
        &self,
        session_id: &str,
        run_id: &str,
        pending: &PendingSessionToolTurn,
        calls: &mut Vec<SessionRecoveryToolCall>,
    ) -> Result<(), StoreError> {
        let stream_id = format!("run:{run_id}");
        let mut after = 0_u64;
        let mut inspected = 0_usize;
        while calls.iter().any(|call| {
            call.name.is_none() || call.name.as_deref() == Some(colossus_tools::CODE_EXEC)
        }) && inspected < MAX_RECOVERY_RUN_EVENTS
        {
            let page = self
                .journal
                .read_stream_from(&stream_id, after, RUN_EVENT_PAGE)?;
            if page.is_empty() {
                break;
            }
            inspected = inspected.saturating_add(page.len());
            for event in page {
                after = event.stream_version;
                if !matches!(
                    event.event_type.as_str(),
                    "tool.call.started.v1" | "code.child.started.v1"
                ) || !belongs_to_pending(&event, session_id, pending)
                {
                    continue;
                }
                let payload = self.journal.decrypt_payload(&event)?;
                if payload["turn"].as_u64() != Some(u64::from(pending.turn)) {
                    continue;
                }
                if event.event_type == "code.child.started.v1" {
                    if let Some(lineage) = &event.context.code_cell
                        && payload["dispatch_call_id"]
                            .as_str()
                            .is_some_and(|id| pending.call_ids.iter().any(|parent| parent == id))
                        && let Some(id) = payload["call_id"].as_str().and_then(printable_id)
                        && let Some(name) = recovery_tool_name(&lineage.child_tool)
                        && calls.len() < MAX_MODEL_TOOL_CALLS_PER_TURN
                        && !calls.iter().any(|call| call.id == id)
                    {
                        calls.push(SessionRecoveryToolCall {
                            id,
                            name: Some(name),
                        });
                    }
                    continue;
                }
                if let Some(call) = calls.iter_mut().find(|call| payload["call_id"] == call.id) {
                    call.name = payload["name"].as_str().and_then(recovery_tool_name);
                }
            }
        }
        Ok(())
    }

    pub(super) fn verify_pending_effects(
        &self,
        tail: &EventEnvelope,
        session_id: &str,
        pending: &PendingSessionToolTurn,
    ) -> Result<Option<VerifiedToolTurn>, StoreError> {
        let Some((marker, turn)) = self.latest_tool_turn_marker(tail, None, session_id)? else {
            return Ok(None);
        };
        if marker.event_type != TURN_PENDING || &turn != pending {
            return Ok(None);
        }
        self.verify_tool_outcomes(session_id, pending, marker.global_sequence, None)
    }

    pub(super) fn verify_committed_effects(
        &self,
        tail: &EventEnvelope,
        session_id: &str,
        assistant: &SessionMessage,
    ) -> Result<bool, StoreError> {
        let Some((completion, turn)) = self.latest_tool_turn_marker(tail, None, session_id)? else {
            return Ok(false);
        };
        let calls = &assistant.message.tool_calls;
        if completion.event_type != TURN_COMPLETED
            || turn.run_id != assistant.run_id
            || !calls.iter().map(|call| &call.call_id).eq(&turn.call_ids)
        {
            return Ok(false);
        }
        let Some((admission, admitted_turn)) =
            self.latest_tool_turn_marker(tail, Some(completion.stream_version), session_id)?
        else {
            return Ok(false);
        };
        if admission.event_type != TURN_PENDING || admitted_turn != turn {
            return Ok(false);
        }
        let Some(proof) = self.verify_tool_outcomes(
            session_id,
            &turn,
            admission.global_sequence,
            Some(completion.global_sequence),
        )?
        else {
            return Ok(false);
        };
        Ok(proof
            .outcomes
            .iter()
            .map(RecordedOutcome::name)
            .eq(calls.iter().map(|call| call.name.as_str())))
    }

    fn latest_tool_turn_marker(
        &self,
        tail: &EventEnvelope,
        mut before: Option<u64>,
        session_id: &str,
    ) -> Result<Option<(EventEnvelope, PendingSessionToolTurn)>, StoreError> {
        for _ in 0..MAX_TURN_EVENTS.div_ceil(TURN_EVENT_PAGE) {
            let page =
                self.journal
                    .read_stream_backwards(&tail.stream_id, before, TURN_EVENT_PAGE)?;
            if page.is_empty() {
                break;
            }
            for event in page {
                before = Some(event.stream_version);
                if event.stream_version > tail.stream_version
                    || !matches!(event.event_type.as_str(), TURN_PENDING | TURN_COMPLETED)
                {
                    continue;
                }
                let turn: PendingSessionToolTurn =
                    serde_json::from_value(self.journal.decrypt_payload(&event)?).map_err(
                        |_| StoreError::Verification("invalid recovery tool turn marker".into()),
                    )?;
                let trusted_actor = event.actor.actor_type == ActorType::System
                    || (event.event_type == TURN_COMPLETED && event.actor == terminal_actor());
                return Ok(
                    (trusted_actor && belongs_to_turn(&event, session_id, &turn))
                        .then_some((event, turn)),
                );
            }
        }
        Ok(None)
    }

    pub(super) fn verified_settlement(
        &self,
        session_id: &str,
        pending: &PendingSessionToolTurn,
        mut canonical: Vec<ModelMessage>,
        proof: VerifiedToolTurn,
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
            || !proof
                .outcomes
                .iter()
                .map(RecordedOutcome::name)
                .eq(calls.iter().map(|call| call.name.as_str()))
            || proof.start.global_sequence >= admitted_at
            || proof.first_outcome <= admitted_at
        {
            return Ok(None);
        }
        let VerifiedToolTurn {
            start,
            run,
            outcomes,
            ..
        } = proof;
        let Some(role) = run.get("role").and_then(Value::as_str) else {
            return Ok(None);
        };
        let Some(model_profile) = run.get("model_profile").and_then(Value::as_str) else {
            return Ok(None);
        };
        let Some(results) = outcomes
            .into_iter()
            .map(|outcome| match outcome {
                RecordedOutcome::Completed(result) => Some(result),
                RecordedOutcome::Cancelled(_) => None,
            })
            .collect::<Option<Vec<_>>>()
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
            tool_interface: run["tool_interface"]
                .as_str()
                .and_then(|value| value.parse().ok()),
            ..WorkflowAgentOptions::default()
        };
        let Some(settlement) = self.recovery_provider.recovered_settlement(
            candidate,
            &canonical,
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

    fn verify_tool_outcomes(
        &self,
        session_id: &str,
        pending: &PendingSessionToolTurn,
        admitted_at: u64,
        completed_at: Option<u64>,
    ) -> Result<Option<VerifiedToolTurn>, StoreError> {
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
        // A failed Plan or delegated execution can also own lifecycle state elsewhere.
        if run["mode"] != json!(AgentRunMode::Execute)
            || start.context.goal_id.is_some()
            || start.context.plan_id.is_some()
            || start.context.workflow_id.is_some()
            || start.context.subagent_id.is_some()
        {
            return Ok(None);
        }
        let mut results = BTreeMap::new();
        let mut after = start.stream_version;
        let mut inspected = 1_usize;
        let mut result_bytes = 0_usize;
        let mut first_outcome = None;
        let mut last_outcome = admitted_at;
        'pages: loop {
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
                if completed_at.is_some_and(|limit| event.global_sequence >= limit) {
                    break 'pages;
                }
                if event.global_sequence <= admitted_at
                    || !matches!(
                        event.event_type.as_str(),
                        "tool.call.completed.v1" | "tool.call.cancelled.v1"
                    )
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
                if !pending.call_ids.iter().any(|id| id == call_id) {
                    return Ok(None);
                }
                let call_id = call_id.to_owned();
                let Some(name) = payload
                    .get("name")
                    .and_then(Value::as_str)
                    .and_then(recovery_tool_name)
                else {
                    return Ok(None);
                };
                // The Code Mode parent can return while a cell or child is still
                // outstanding. A parent result alone does not close those effects.
                if name == colossus_tools::CODE_EXEC || name == "agent.delegate" {
                    return Ok(None);
                }
                let outcome = if event.event_type == "tool.call.cancelled.v1" {
                    if payload["turn"].as_u64() != Some(u64::from(pending.turn))
                        || payload["outcome_certainty"] != "not_executed"
                    {
                        return Ok(None);
                    }
                    RecordedOutcome::Cancelled(name)
                } else {
                    if payload
                        .as_object_mut()
                        .and_then(|object| object.remove("outcome_certainty"))
                        .is_some_and(|value| value != "not_executed")
                    {
                        return Ok(None);
                    }
                    let Ok(result) = serde_json::from_value::<ToolResult>(payload) else {
                        return Ok(None);
                    };
                    result_bytes = result_bytes.saturating_add(result.output.len());
                    RecordedOutcome::Completed(result)
                };
                first_outcome.get_or_insert(event.global_sequence);
                last_outcome = event.global_sequence;
                if result_bytes > MAX_RECOVERY_RESULT_BYTES
                    || results.insert(call_id, outcome).is_some()
                {
                    return Ok(None);
                }
            }
        }
        let Some(outcomes) = pending
            .call_ids
            .iter()
            .map(|call_id| results.remove(call_id))
            .collect::<Option<Vec<_>>>()
        else {
            return Ok(None);
        };
        if !self.verify_gateway_effects(session_id, &pending.run_id, admitted_at, last_outcome)? {
            return Ok(None);
        }
        Ok(first_outcome.map(|first_outcome| VerifiedToolTurn {
            start,
            run,
            first_outcome,
            outcomes,
        }))
    }
}

fn belongs_to_pending(
    event: &EventEnvelope,
    session_id: &str,
    pending: &PendingSessionToolTurn,
) -> bool {
    event.actor.actor_type == ActorType::System && belongs_to_turn(event, session_id, pending)
}

fn belongs_to_turn(
    event: &EventEnvelope,
    session_id: &str,
    pending: &PendingSessionToolTurn,
) -> bool {
    event.event_version == 1
        && event.context.session_id.as_deref() == Some(session_id)
        && event.context.run_id.as_deref() == Some(pending.run_id.as_str())
}
