//! Explicit operator recovery of an incomplete conversation from durable evidence.

use super::*;
use colossus_contracts::{PendingSessionToolTurn, SessionRecoveryLink};

mod evidence;

const MAX_COPIED_MESSAGES: usize = 512;
const MAX_COPIED_BYTES: usize = 2 * 1024 * 1024;

/// An explicit command from the owner of the local terminal or worker connection.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum SessionRecoveryAction {
    /// Show available recovery and the exact confirmation bound to this assessment.
    Inspect,
    /// Apply the inspected recovery to the same canonical state.
    Apply {
        /// Confirmation returned by `Inspect`, checked again under admission.
        confirmation: String,
    },
    /// Acknowledge possible external effects before the linked conversation can use tools.
    ReviewEffects,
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
        /// Tool call IDs in the incomplete exchange, for operator review.
        call_ids: Vec<String>,
        /// Confirmation for this recovery plan.
        confirmation: String,
    },
    /// The validated turn was settled in the original conversation.
    Settled,
    /// The original conversation has this linked continuation.
    Linked {
        /// Durable link and copied history boundary.
        link: SessionRecoveryLink,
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
        call_ids: Vec<String>,
    },
}

impl Runtime {
    /// Inspect or recover an idle native conversation using saved data alone.
    ///
    /// Both mutations require the local operator and preserve the canonical record.
    /// A linked conversation remains tool-free until the operator reviews the effects.
    pub fn recover_session(
        &self,
        session_id: &str,
        action: SessionRecoveryAction,
    ) -> Result<SessionRecoveryStatus, RuntimeError> {
        self.native_session_lifecycle
            .with_recovery_admission(session_id, || self.recover_idle_session(session_id, action))
    }

    fn recover_idle_session(
        &self,
        session_id: &str,
        action: SessionRecoveryAction,
    ) -> Result<SessionRecoveryStatus, RuntimeError> {
        if action != SessionRecoveryAction::Inspect && self.journal.is_recovery_mode() {
            return Err(StoreError::RecoveryMode.into());
        }
        if action == SessionRecoveryAction::ReviewEffects {
            if self.sessions.pending_recovery_review(session_id)?.is_none() {
                return Ok(SessionRecoveryStatus::Healthy);
            }
            self.sessions
                .review_recovery_effects(session_id, terminal_actor())?;
            return Ok(SessionRecoveryStatus::Reviewed);
        }
        if let Some(link) = self.sessions.recovery_continuation(session_id)? {
            return Ok(SessionRecoveryStatus::Linked { link });
        }
        if let Some(link) = self.sessions.pending_recovery_review(session_id)? {
            return Ok(SessionRecoveryStatus::ReviewRequired { link });
        }

        let Some(plan) = self.assess_session_recovery(session_id)? else {
            return Ok(SessionRecoveryStatus::Healthy);
        };
        let tail = self
            .journal
            .read_stream_backwards(&format!("session:{session_id}"), None, 1)?;
        let Some(tail) = tail.first() else {
            return Err(StoreError::NotFound("recovery source session".into()).into());
        };
        let mode = match &plan {
            Recovery::Settle { .. } => "settle",
            Recovery::Link { .. } => "link",
        };
        let confirmation = hex::encode(Sha256::digest(format!("{}:{mode}", tail.record_hash)));
        let confirmation = &confirmation[..16];
        match action {
            SessionRecoveryAction::Inspect => Ok(match plan {
                Recovery::Settle { pending, .. } => SessionRecoveryStatus::Settle {
                    run_id: pending.run_id,
                    turn: pending.turn,
                    confirmation: confirmation.into(),
                },
                Recovery::Link {
                    through_sequence,
                    messages,
                    call_ids,
                } => SessionRecoveryStatus::Link {
                    through_sequence,
                    copied_messages: messages.len(),
                    call_ids,
                    confirmation: confirmation.into(),
                },
            }),
            SessionRecoveryAction::Apply {
                confirmation: supplied,
            } if supplied == confirmation => match plan {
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
                    call_ids,
                } => {
                    let link = SessionRecoveryLink {
                        source_session_id: session_id.into(),
                        session_id: format!(
                            "{}{}",
                            SessionRecoveryLink::SESSION_PREFIX,
                            Uuid::now_v7()
                        ),
                        through_sequence,
                        copied_messages: messages.len(),
                        call_ids,
                    };
                    self.sessions.create_recovery_continuation(
                        &link,
                        messages,
                        terminal_actor(),
                    )?;
                    Ok(SessionRecoveryStatus::Linked { link })
                }
            },
            SessionRecoveryAction::Apply { .. } => Err(StoreError::Adapter(
                "recovery confirmation changed or expired; inspect the session again".into(),
            )
            .into()),
            SessionRecoveryAction::ReviewEffects => {
                unreachable!("handled before recovery assessment")
            }
        }
    }

    fn assess_session_recovery(&self, session_id: &str) -> Result<Option<Recovery>, RuntimeError> {
        let pending = self.sessions.pending_tool_turn(session_id)?;
        let records = self.sessions.list_messages(session_id)?;
        let mut canonical = records
            .iter()
            .map(|record| record.message.clone())
            .collect::<Vec<_>>();
        match validate_model_transcript(&canonical) {
            Ok(()) => {
                let Some(pending) = pending else {
                    return Ok(None);
                };
                if let Some(recovered) =
                    self.verified_settlement(session_id, &pending, &mut canonical)?
                {
                    return Ok(Some(recovered));
                }
                Ok(Some(link_plan(&records, pending.call_ids)))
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
                let mut call_ids = canonical[boundary..]
                    .iter()
                    .flat_map(|message| &message.tool_calls)
                    .take(colossus_contracts::MAX_MODEL_TOOL_CALLS_PER_TURN)
                    .map(|call| call.call_id.clone())
                    .collect::<Vec<_>>();
                if let Some(pending) = pending {
                    call_ids.extend(pending.call_ids);
                    call_ids.truncate(colossus_contracts::MAX_MODEL_TOOL_CALLS_PER_TURN);
                }
                Ok(Some(link_plan(&records[..boundary], call_ids)))
            }
        }
    }
}

fn link_plan(records: &[SessionMessage], mut call_ids: Vec<String>) -> Recovery {
    // Older pending markers could retain IDs that do not meet today's wire limits.
    // Keep those markers in the source journal without displaying their raw IDs.
    call_ids.retain(|id| {
        !id.is_empty()
            && id.len() <= colossus_contracts::MAX_MODEL_TOOL_CALL_ID_BYTES
            && id.bytes().all(|byte| byte.is_ascii_graphic())
    });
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
            actor: terminal_actor(),
        });
    }
    messages.reverse();
    Recovery::Link {
        through_sequence: records.last().map_or(0, |record| record.sequence),
        messages,
        call_ids,
    }
}

#[cfg(test)]
mod tests;
