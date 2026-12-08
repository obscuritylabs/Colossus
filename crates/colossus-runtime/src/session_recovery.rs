//! Native terminal recovery of an incomplete conversation from durable evidence.

use super::*;
use colossus_contracts::{
    EventEnvelope, MAX_MODEL_TOOL_CALL_ID_BYTES, MAX_MODEL_TOOL_CALLS_PER_TURN, ModelToolCall,
    PendingSessionToolTurn, SessionRecoveryEvidence, SessionRecoveryLink, SessionRecoveryToolCall,
};
use colossus_ports::RecoveryEffectReview;

mod effect_evidence;
mod evidence;

const MAX_COPIED_MESSAGES: usize = 512;
const MAX_COPIED_BYTES: usize = 2 * 1024 * 1024;

/// An explicit command from the owner of the local terminal or worker connection.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum SessionRecoveryAction {
    /// Reconcile blocked tool history before sending a new operator-submitted Execute turn.
    PrepareSend {},
    /// Show available recovery and the exact confirmation bound to this assessment.
    Inspect {},
    /// Apply the inspected recovery to the same canonical state.
    Apply {
        /// Confirmation returned by `Inspect`, checked again under admission.
        confirmation: String,
    },
    /// Acknowledge possible external effects before the linked conversation can use tools.
    ReviewEffects {},
}

/// Bounded, display-only recovery state without released tool output or private replay.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum SessionRecoveryStatus {
    /// Canonical history needs no explicit recovery.
    Healthy,
    /// The original conversation can be repaired with exact admitted evidence.
    Settle {
        /// Blocked run with a pending tool turn.
        run_id: String,
        /// One-based tool turn.
        turn: u16,
        /// Confirmation for this recovery plan.
        confirmation: String,
    },
    /// A separate conversation can continue from the validated prefix.
    Link {
        /// Last validated canonical message sequence.
        through_sequence: u64,
        /// Number of conversational messages that will be copied.
        copied_messages: usize,
        /// Tool call metadata for operator review.
        evidence: SessionRecoveryEvidence,
        /// Whether the linked conversation will require explicit review.
        review_required: bool,
        /// Confirmation for this recovery plan.
        confirmation: String,
    },
    /// The validated turn was settled in the original conversation.
    Settled,
    /// The original conversation has this linked continuation.
    Linked {
        /// Durable link and copied history boundary.
        link: SessionRecoveryLink,
        /// Whether tools remain paused in this linked conversation.
        review_required: bool,
    },
    /// Agent tool use awaits review of possible external effects.
    ReviewRequired {
        /// Safe lineage and call identifiers retained for review after restart.
        link: SessionRecoveryLink,
    },
    /// Operator review completed and ordinary tool policy now applies.
    Reviewed,
}

enum Recovery {
    Settle {
        pending: PendingSessionToolTurn,
        messages: Vec<SessionMessageAppend>,
        settlement: Vec<NewEvent>,
    },
    Link {
        through_sequence: u64,
        messages: Vec<SessionMessageAppend>,
        evidence: SessionRecoveryEvidence,
        effects: RecoveryEffectReview,
    },
}

impl Runtime {
    /// Compare a local terminal's model selection with its saved Messages setup.
    pub async fn inspect_terminal_replay_setup(
        &self,
        session_id: &str,
        options: colossus_contracts::WorkflowAgentOptions,
        terminal_model: Option<colossus_contracts::TerminalModelProfile>,
        saved_model: Option<Box<colossus_contracts::SavedTerminalModelRef>>,
    ) -> Result<Option<colossus_contracts::ReplaySetupChange>, RuntimeError> {
        let model_count = usize::from(options.model_profile.is_some())
            + usize::from(terminal_model.is_some())
            + usize::from(saved_model.is_some());
        if model_count > 1 {
            return Err(RuntimeError::Config(
                "Choose one model for replay review.".into(),
            ));
        }

        let inspect = async {
            self.agent
                .inspect_terminal_replay_setup(session_id)
                .map_err(RuntimeError::from)
        };
        let interface = colossus_contracts::WorkflowAgentOptions {
            tool_interface: options.tool_interface,
            ..Default::default()
        };
        self.with_model_selection(interface, async {
            if let Some(profile) = terminal_model {
                self.with_terminal_model_selection(
                    "primary",
                    session_id,
                    &profile,
                    options.reasoning_effort,
                    inspect,
                )?
                .await
            } else if let Some(model) = saved_model {
                self.with_saved_terminal_model(
                    "primary",
                    &model,
                    options.reasoning_effort,
                    inspect,
                )?
                .await
            } else {
                self.with_model_selection(options, inspect).await
            }
        })
        .await
    }

    /// Inspect or recover a native conversation using saved data alone.
    ///
    /// Mutations require the local operator and an idle conversation. A new prompt
    /// authorizes preparation without a separate confirmation; it dispatches no effects here.
    /// Tool policy applies after durable verification or explicit operator review.
    pub fn recover_session(
        &self,
        session_id: &str,
        action: SessionRecoveryAction,
    ) -> Result<SessionRecoveryStatus, RuntimeError> {
        if matches!(action, SessionRecoveryAction::PrepareSend {})
            && !self.terminal_send_requires_recovery(session_id)?
        {
            return Ok(SessionRecoveryStatus::Healthy);
        }
        self.native_session_lifecycle.with_recovery_admission(
            session_id,
            |unconfirmed_process_work| {
                self.recover_idle_session(session_id, action, unconfirmed_process_work)
            },
        )
    }

    fn terminal_send_requires_recovery(&self, session_id: &str) -> Result<bool, RuntimeError> {
        if self.sessions.pending_recovery_review(session_id)?.is_some() {
            return Ok(true);
        }
        match self.sessions.turn_history(session_id)? {
            colossus_ports::SessionTurnHistory::PendingToolTurn(_) => Ok(true),
            colossus_ports::SessionTurnHistory::Messages(records) => {
                let messages = records
                    .into_iter()
                    .map(|record| record.message)
                    .collect::<Vec<_>>();
                Ok(validate_model_transcript(&messages).is_err()
                    || self
                        .native_session_lifecycle
                        .has_unconfirmed_process_work(session_id)?)
            }
        }
    }

    fn recover_idle_session(
        &self,
        session_id: &str,
        action: SessionRecoveryAction,
        unconfirmed_process_work: bool,
    ) -> Result<SessionRecoveryStatus, RuntimeError> {
        let preparing_send = matches!(action, SessionRecoveryAction::PrepareSend {});
        if !matches!(action, SessionRecoveryAction::Inspect {}) && self.journal.is_recovery_mode() {
            return Err(StoreError::RecoveryMode.into());
        }
        if matches!(action, SessionRecoveryAction::ReviewEffects {}) {
            if self.sessions.pending_recovery_review(session_id)?.is_none() {
                return Ok(SessionRecoveryStatus::Healthy);
            }
            self.sessions
                .review_recovery_effects(session_id, terminal_actor())?;
            return Ok(SessionRecoveryStatus::Reviewed);
        }
        if let Some(link) = self.sessions.pending_recovery_review(session_id)? {
            if preparing_send
                && !unconfirmed_process_work
                && self
                    .native_session_lifecycle
                    .recovery_processes_confirmed(session_id)?
            {
                self.native_session_lifecycle.try_with_recovery_admission(
                    &link.source_session_id,
                    |source_unconfirmed| {
                        let source = self.recovery_source_tail(&link.source_session_id)?;
                        if self.verified_link_source(&link, &source, source_unconfirmed)? {
                            self.sessions.verify_recovery_effects(session_id)?;
                        }
                        Ok(())
                    },
                )?;
            }
            if self.sessions.pending_recovery_review(session_id)?.is_some() {
                return Ok(SessionRecoveryStatus::ReviewRequired { link });
            }
        }
        let tail = self.recovery_source_tail(session_id)?;
        if let Some(link) = self
            .sessions
            .recovery_continuation(session_id, tail.stream_version)?
        {
            if preparing_send
                && !unconfirmed_process_work
                && self
                    .sessions
                    .pending_recovery_review(&link.session_id)?
                    .as_ref()
                    == Some(&link)
                && self.verified_link_source(&link, &tail, false)?
            {
                self.native_session_lifecycle.try_with_recovery_admission(
                    &link.session_id,
                    |target_unconfirmed| {
                        if !target_unconfirmed
                            && self
                                .native_session_lifecycle
                                .recovery_processes_confirmed(&link.session_id)?
                        {
                            self.sessions.verify_recovery_effects(&link.session_id)?;
                        }
                        Ok(())
                    },
                )?;
            }
            let review_required = self
                .sessions
                .pending_recovery_review(&link.session_id)?
                .is_some();
            if preparing_send && unconfirmed_process_work && !review_required {
                return Err(StoreError::Adapter(
                    "the linked conversation has already restored tool access; check the unconfirmed shell work before opening it with /session recover open".into(),
                ).into());
            }
            return Ok(SessionRecoveryStatus::Linked {
                link,
                review_required,
            });
        }

        let epoch = self
            .recovery_provider
            .snapshots
            .activation_epoch(session_id)?;
        let Some(plan) = self.assess_session_recovery(
            session_id,
            &tail,
            unconfirmed_process_work,
            preparing_send,
        )?
        else {
            return Ok(SessionRecoveryStatus::Healthy);
        };
        if self.recovery_source_tail(session_id)?.record_hash != tail.record_hash
            || self
                .recovery_provider
                .snapshots
                .activation_epoch(session_id)?
                != epoch
        {
            return Err(recovery_revision_changed());
        }
        let mode = match &plan {
            Recovery::Settle { .. } => "settle",
            Recovery::Link { .. } if unconfirmed_process_work => "link-with-unconfirmed-process",
            Recovery::Link {
                effects: RecoveryEffectReview::Verified,
                ..
            } => "link-verified",
            Recovery::Link { .. } => "link",
        };
        let confirmation = hex::encode(Sha256::digest(format!(
            "{}:{epoch}:{mode}",
            tail.record_hash
        )));
        let confirmation = &confirmation[..16];
        match action {
            SessionRecoveryAction::Inspect {} => {
                return Ok(match plan {
                    Recovery::Settle { pending, .. } => SessionRecoveryStatus::Settle {
                        run_id: pending.run_id,
                        turn: pending.turn,
                        confirmation: confirmation.into(),
                    },
                    Recovery::Link {
                        through_sequence,
                        messages,
                        evidence,
                        effects,
                    } => SessionRecoveryStatus::Link {
                        through_sequence,
                        copied_messages: messages.len(),
                        evidence,
                        review_required: effects == RecoveryEffectReview::Required,
                        confirmation: confirmation.into(),
                    },
                });
            }
            SessionRecoveryAction::Apply {
                confirmation: supplied,
            } if supplied != confirmation => return Err(recovery_revision_changed()),
            SessionRecoveryAction::Apply { .. } | SessionRecoveryAction::PrepareSend {} => {}
            SessionRecoveryAction::ReviewEffects {} => {
                unreachable!("handled before recovery assessment")
            }
        }
        match plan {
            Recovery::Settle {
                pending,
                messages,
                settlement,
            } => {
                self.sessions.complete_tool_turn_with_events(
                    session_id,
                    &pending,
                    messages,
                    terminal_actor(),
                    settlement,
                )?;
                Ok(SessionRecoveryStatus::Settled)
            }
            Recovery::Link {
                through_sequence,
                messages,
                evidence,
                effects,
            } => {
                let link = SessionRecoveryLink {
                    source_session_id: session_id.into(),
                    source_revision: tail.stream_version,
                    session_id: format!(
                        "{}{}",
                        SessionRecoveryLink::SESSION_PREFIX,
                        Uuid::now_v7()
                    ),
                    through_sequence,
                    copied_messages: messages.len(),
                    evidence,
                };
                self.sessions.create_recovery_continuation(
                    &link,
                    messages,
                    terminal_actor(),
                    effects,
                )?;
                Ok(SessionRecoveryStatus::Linked {
                    link,
                    review_required: effects == RecoveryEffectReview::Required,
                })
            }
        }
    }

    fn verified_link_source(
        &self,
        link: &SessionRecoveryLink,
        tail: &EventEnvelope,
        unconfirmed_process_work: bool,
    ) -> Result<bool, RuntimeError> {
        if unconfirmed_process_work
            || link.source_revision != tail.stream_version
            || self
                .sessions
                .pending_recovery_review(&link.source_session_id)?
                .is_some()
            || self
                .sessions
                .recovery_continuation(&link.source_session_id, link.source_revision)?
                .as_ref()
                != Some(link)
        {
            return Ok(false);
        }
        Ok(matches!(
            self.assess_session_recovery(&link.source_session_id, tail, false, false)?,
            Some(
                Recovery::Settle { .. }
                    | Recovery::Link {
                        effects: RecoveryEffectReview::Verified,
                        ..
                    }
            )
        ))
    }

    fn recovery_source_tail(&self, session_id: &str) -> Result<EventEnvelope, StoreError> {
        self.journal
            .read_stream_backwards(&format!("session:{session_id}"), None, 1)?
            .pop()
            .ok_or_else(|| StoreError::NotFound("recovery source session".into()))
    }

    fn assess_session_recovery(
        &self,
        session_id: &str,
        tail: &EventEnvelope,
        unconfirmed_process_work: bool,
        preparing_send: bool,
    ) -> Result<Option<Recovery>, RuntimeError> {
        let pending = self.sessions.pending_tool_turn(session_id)?;
        let records = self.sessions.list_messages(session_id)?;
        let canonical = records
            .iter()
            .map(|record| record.message.clone())
            .collect::<Vec<_>>();
        match validate_model_transcript(&canonical) {
            Ok(()) => {
                let Some(pending) = pending else {
                    if unconfirmed_process_work {
                        return Ok(Some(link_plan(
                            &records,
                            SessionRecoveryEvidence::default(),
                            RecoveryEffectReview::Required,
                        )));
                    }
                    if preparing_send {
                        return Ok(None);
                    }
                    return self.link_unfinished_replay(session_id, tail, &records);
                };
                let effects = if !unconfirmed_process_work
                    && let Some(proof) = self.verify_pending_effects(tail, session_id, &pending)?
                    && self
                        .native_session_lifecycle
                        .recovery_processes_confirmed(session_id)?
                {
                    if let Some(recovered) =
                        self.verified_settlement(session_id, &pending, canonical, proof)?
                    {
                        return Ok(Some(recovered));
                    }
                    RecoveryEffectReview::Verified
                } else {
                    RecoveryEffectReview::Required
                };
                Ok(Some(link_plan(
                    &records,
                    self.unsettled_tool_evidence(session_id, &pending)?,
                    effects,
                )))
            }
            Err(error) => {
                let end = error.message_index.min(canonical.len());
                let prefix = &canonical[..end];
                let boundary = if validate_model_transcript(prefix).is_ok() {
                    end
                } else {
                    prefix
                        .iter()
                        .rposition(|message| {
                            message.role == ModelMessageRole::Assistant
                                && !message.tool_calls.is_empty()
                        })
                        .unwrap_or(0)
                };
                validate_model_transcript(&canonical[..boundary]).map_err(|_| {
                    StoreError::Verification("unable to verify the recovery prefix".into())
                })?;
                let calls = canonical[boundary..]
                    .iter()
                    .flat_map(|message| &message.tool_calls)
                    .take(MAX_MODEL_TOOL_CALLS_PER_TURN)
                    .filter_map(recovery_tool_call)
                    .collect::<Vec<_>>();
                let evidence = if let Some(pending) = pending {
                    self.unsettled_tool_evidence(session_id, &pending)?
                } else {
                    SessionRecoveryEvidence {
                        run_id: records
                            .get(boundary)
                            .and_then(|record| printable_id(&record.run_id)),
                        turn: None,
                        calls,
                    }
                };
                Ok(Some(link_plan(
                    &records[..boundary],
                    evidence,
                    RecoveryEffectReview::Required,
                )))
            }
        }
    }

    fn link_unfinished_replay(
        &self,
        session_id: &str,
        tail: &EventEnvelope,
        records: &[SessionMessage],
    ) -> Result<Option<Recovery>, RuntimeError> {
        let Some(assistant) = records
            .iter()
            .rev()
            .find(|record| record.message.role == ModelMessageRole::Assistant)
            .filter(|record| !record.message.tool_calls.is_empty())
        else {
            return Ok(None);
        };
        let continuations = &self.recovery_provider.continuations;
        let replay = match continuations.load(session_id)? {
            Some(state) => Some(state),
            None => continuations.retired_replay(session_id)?,
        };
        if !replay.is_some_and(|state| state.view.replay && state.assistant == assistant.message) {
            return Ok(None);
        }
        // Exact replay can still depend on the next prompt's route and tool scope.
        // Retain a deliberate local fallback until the unfinished exchange completes.
        Ok(Some(link_plan(
            records,
            SessionRecoveryEvidence {
                run_id: printable_id(&assistant.run_id),
                turn: None,
                calls: assistant
                    .message
                    .tool_calls
                    .iter()
                    .filter_map(recovery_tool_call)
                    .collect(),
            },
            if self.verify_committed_effects(tail, session_id, assistant)?
                && self
                    .native_session_lifecycle
                    .recovery_processes_confirmed(session_id)?
            {
                RecoveryEffectReview::Verified
            } else {
                RecoveryEffectReview::Required
            },
        )))
    }
}

fn recovery_revision_changed() -> RuntimeError {
    StoreError::Adapter(
        "recovery confirmation changed or expired; inspect the session again".into(),
    )
    .into()
}

fn printable_id(id: &str) -> Option<String> {
    (!id.is_empty()
        && id.len() <= MAX_MODEL_TOOL_CALL_ID_BYTES
        && id.bytes().all(|byte| byte.is_ascii_graphic()))
    .then(|| id.into())
}

fn recovery_tool_name(name: &str) -> Option<String> {
    (!name.is_empty()
        && name.len() <= MAX_MODEL_TOOL_CALL_ID_BYTES
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte)))
    .then(|| name.into())
}

fn recovery_tool_call(call: &ModelToolCall) -> Option<SessionRecoveryToolCall> {
    Some(SessionRecoveryToolCall {
        id: printable_id(&call.call_id)?,
        name: recovery_tool_name(&call.name),
    })
}

fn link_plan(
    records: &[SessionMessage],
    evidence: SessionRecoveryEvidence,
    effects: RecoveryEffectReview,
) -> Recovery {
    let mut bytes = 0_usize;
    let mut messages = Vec::new();
    for record in records.iter().rev() {
        let source = &record.message;
        if !matches!(
            source.role,
            ModelMessageRole::User | ModelMessageRole::Assistant
        ) || source.agent_message_origin.is_some()
        {
            continue;
        }
        let text = source.content.plain_text();
        if text.trim().is_empty() {
            continue;
        }
        bytes = bytes.saturating_add(text.len());
        if bytes > MAX_COPIED_BYTES || messages.len() == MAX_COPIED_MESSAGES {
            break;
        }
        messages.push(SessionMessageAppend {
            message: ModelMessage {
                role: source.role,
                content: text.into_owned().into(),
                tool_calls: Vec::new(),
                tool_call_id: None,
                agent_message_origin: None,
            },
            actor: system_actor("session-recovery"),
        });
    }
    messages.reverse();
    Recovery::Link {
        through_sequence: records.last().map_or(0, |record| record.sequence),
        messages,
        evidence,
        effects,
    }
}

#[cfg(test)]
mod tests;
