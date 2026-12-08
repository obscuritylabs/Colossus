//! Atomic materialization and effect review of linked recovery conversations.

use super::*;
use colossus_contracts::{ActorType, SessionRecoveryLink};
use colossus_ports::RecoveryEffectReview;

const LINKED: &str = "session.recovery.linked.v1";
const HELD: &str = "session.recovery.review_required.v1";
const REVIEWED: &str = "session.recovery.reviewed.v1";
const VERIFIED: &str = "session.recovery.effects_verified.v1";

fn verifier() -> Actor {
    Actor {
        actor_type: ActorType::System,
        id: "session-recovery".into(),
    }
}

impl EventSourcedSessionRepository {
    pub(super) fn read_recovery_continuation(
        &self,
        source_id: &str,
        source_revision: u64,
    ) -> Result<Option<SessionRecoveryLink>, StoreError> {
        validate_session_id(source_id)?;
        let tail =
            self.journal
                .read_stream_from(&source_link_stream(source_id, source_revision), 0, 1)?;
        let Some(event) = tail.first() else {
            return Ok(None);
        };
        let link: SessionRecoveryLink =
            serde_json::from_value(self.journal.decrypt_payload(event)?)
                .map_err(|_| StoreError::Verification("invalid session recovery link".into()))?;
        if event.event_type != LINKED
            || event.context.session_id.as_deref() != Some(source_id)
            || link.source_session_id != source_id
            || link.source_revision != source_revision
            || !link
                .session_id
                .starts_with(SessionRecoveryLink::SESSION_PREFIX)
        {
            return Err(StoreError::Verification(
                "invalid session recovery source".into(),
            ));
        }
        Ok(Some(link))
    }

    pub(super) fn write_recovery_continuation(
        &self,
        link: &SessionRecoveryLink,
        messages: Vec<SessionMessageAppend>,
        actor: Actor,
        effects: RecoveryEffectReview,
    ) -> Result<(), StoreError> {
        validate_session_id(&link.source_session_id)?;
        validate_session_id(&link.session_id)?;
        if actor.actor_type != ActorType::User
            || !link
                .session_id
                .starts_with(SessionRecoveryLink::SESSION_PREFIX)
            || link.session_id == link.source_session_id
            || link.source_revision == 0
            || link.copied_messages != messages.len()
            || link.evidence.calls.len() > colossus_contracts::MAX_MODEL_TOOL_CALLS_PER_TURN
            || link.evidence.calls.iter().any(|call| {
                call.id.is_empty()
                    || call.id.len() > colossus_contracts::MAX_MODEL_TOOL_CALL_ID_BYTES
                    || !call.id.bytes().all(|byte| byte.is_ascii_graphic())
            })
        {
            return Err(StoreError::Adapter(
                "invalid recovery branch admission".into(),
            ));
        }
        let source = self
            .get_session(&link.source_session_id)?
            .ok_or_else(|| StoreError::NotFound("recovery source session".into()))?;
        let current =
            self.journal
                .read_stream_backwards(&Self::stream(&link.source_session_id), None, 1)?;
        if link.through_sequence > source.message_count
            || current
                .first()
                .is_none_or(|event| event.stream_version != link.source_revision)
        {
            return Err(StoreError::Verification(
                "invalid recovery message boundary".into(),
            ));
        }
        let stream_id = Self::stream(&link.session_id);
        let context = ExecutionContext {
            correlation_id: link.session_id.clone(),
            session_id: Some(link.session_id.clone()),
            ..ExecutionContext::default()
        };
        let mut events = vec![NewEvent {
            event_version: 1,
            stream_id: stream_id.clone(),
            expected_stream_version: 0,
            classification: EventClassification::Domain,
            event_type: SESSION_EVENT.into(),
            actor: actor.clone(),
            context: context.clone(),
            payload: json!({"title": source.title}),
        }];
        for (index, append) in messages.into_iter().enumerate() {
            validate_message(&append.message)?;
            if !matches!(
                append.message.role,
                ModelMessageRole::User | ModelMessageRole::Assistant
            ) || !append.message.tool_calls.is_empty()
                || append.message.tool_call_id.is_some()
                || append.message.agent_message_origin.is_some()
            {
                return Err(StoreError::Verification(
                    "invalid recovery conversation message".into(),
                ));
            }
            let sequence = u64::try_from(index.saturating_add(1))
                .map_err(|_| StoreError::Adapter("invalid recovery message sequence".into()))?;
            events.push(NewEvent {
                event_version: 1,
                stream_id: stream_id.clone(),
                expected_stream_version: sequence,
                classification: EventClassification::Domain,
                event_type: MESSAGE_EVENT.into(),
                actor: append.actor,
                context: ExecutionContext {
                    run_id: Some(link.session_id.clone()),
                    ..context.clone()
                },
                payload: json!({
                    "run_id": &link.session_id,
                    "sequence": sequence,
                    "message": append.message,
                }),
            });
        }
        events.push(NewEvent {
            event_version: 1,
            stream_id: source_link_stream(&link.source_session_id, link.source_revision),
            expected_stream_version: 0,
            classification: EventClassification::Domain,
            event_type: LINKED.into(),
            actor: actor.clone(),
            context: ExecutionContext {
                session_id: Some(link.source_session_id.clone()),
                ..context.clone()
            },
            payload: serde_json::to_value(link)
                .map_err(|_| StoreError::Adapter("unable to encode recovery link".into()))?,
        });
        let (review_event, review_actor) = match effects {
            RecoveryEffectReview::Required => (HELD, actor),
            RecoveryEffectReview::Verified => (VERIFIED, verifier()),
        };
        events.push(NewEvent {
            event_version: 1,
            stream_id: format!("session-recovery-review:{}", link.session_id),
            expected_stream_version: 0,
            classification: EventClassification::Domain,
            event_type: review_event.into(),
            actor: review_actor,
            context,
            payload: serde_json::to_value(link)
                .map_err(|_| StoreError::Adapter("unable to encode recovery hold".into()))?,
        });
        self.append_events(events)?;
        Ok(())
    }

    pub(super) fn read_recovery_review(
        &self,
        id: &str,
    ) -> Result<Option<SessionRecoveryLink>, StoreError> {
        let Some(hold) = self.recovery_hold(id)? else {
            return Ok(None);
        };
        let link: SessionRecoveryLink =
            serde_json::from_value(self.journal.decrypt_payload(&hold)?)
                .map_err(|_| StoreError::Verification("invalid recovery hold".into()))?;
        if link.session_id != id {
            return Err(StoreError::Verification(
                "recovery hold session differs".into(),
            ));
        }
        Ok(Some(link))
    }

    fn recovery_hold(&self, id: &str) -> Result<Option<EventEnvelope>, StoreError> {
        if !id.starts_with(SessionRecoveryLink::SESSION_PREFIX) {
            return Ok(None);
        }
        validate_session_id(id)?;
        let mut tail = self.journal.read_stream_backwards(
            &format!("session-recovery-review:{id}"),
            None,
            1,
        )?;
        let Some(event) = tail.pop() else {
            return Ok(None);
        };
        match (
            event.event_type.as_str(),
            event.stream_version,
            event.context.session_id.as_deref(),
        ) {
            (HELD, 1, Some(owner)) if owner == id && event.actor.actor_type == ActorType::User => {
                Ok(Some(event))
            }
            (REVIEWED, 2, Some(owner))
                if owner == id && event.actor.actor_type == ActorType::User =>
            {
                Ok(None)
            }
            (VERIFIED, 1 | 2, Some(owner)) if owner == id && event.actor == verifier() => Ok(None),
            _ => Err(StoreError::Verification(
                "invalid session recovery review history".into(),
            )),
        }
    }

    pub(super) fn release_recovery_hold(&self, id: &str, actor: Actor) -> Result<(), StoreError> {
        if actor.actor_type != ActorType::User {
            return Err(StoreError::Adapter(
                "session recovery requires operator review".into(),
            ));
        }
        self.finish_recovery_hold(id, REVIEWED, actor)
    }

    pub(super) fn verify_recovery_hold(&self, id: &str) -> Result<(), StoreError> {
        self.finish_recovery_hold(id, VERIFIED, verifier())
    }

    fn finish_recovery_hold(
        &self,
        id: &str,
        event_type: &str,
        actor: Actor,
    ) -> Result<(), StoreError> {
        let Some(hold) = self.recovery_hold(id)? else {
            return Ok(());
        };
        self.append_event(NewEvent {
            event_version: 1,
            stream_id: hold.stream_id,
            expected_stream_version: hold.stream_version,
            classification: EventClassification::Domain,
            event_type: event_type.into(),
            actor,
            context: hold.context,
            payload: Value::Null,
        })?;
        Ok(())
    }
}

fn source_link_stream(source_id: &str, source_revision: u64) -> String {
    format!("session-recovery-source:{source_id}:{source_revision}")
}
