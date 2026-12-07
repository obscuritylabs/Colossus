use super::*;
use colossus_ports::SessionTurnHistory;

/// Journal-backed canonical session repository.
pub struct EventSourcedSessionRepository {
    pub(super) journal: Arc<dyn EventJournal>,
    pub(super) catalog: Option<Arc<dyn SessionCatalog>>,
}

impl EventSourcedSessionRepository {
    /// Bind the repository to the authoritative journal.
    pub fn new(journal: Arc<dyn EventJournal>) -> Self {
        Self {
            journal,
            catalog: None,
        }
    }

    /// Use a rebuildable read model from the same canonical journal partition.
    #[must_use]
    pub fn with_catalog(mut self, catalog: Arc<dyn SessionCatalog>) -> Self {
        self.catalog = Some(catalog);
        self
    }

    pub(super) fn append_event(&self, event: NewEvent) -> Result<EventEnvelope, StoreError> {
        let envelope = self.journal.append(event)?;
        self.update_catalog();
        Ok(envelope)
    }

    pub(super) fn append_events(
        &self,
        events: Vec<NewEvent>,
    ) -> Result<Vec<EventEnvelope>, StoreError> {
        let envelopes = self.journal.append_batch(events)?;
        self.update_catalog();
        Ok(envelopes)
    }

    fn update_catalog(&self) {
        if let Some(catalog) = &self.catalog {
            catalog.session_committed();
        }
    }

    pub(super) fn stream(id: &str) -> String {
        format!("session:{id}")
    }
}

impl SessionRepository for EventSourcedSessionRepository {
    fn recovery_continuation(
        &self,
        source_id: &str,
        source_revision: u64,
    ) -> Result<Option<colossus_contracts::SessionRecoveryLink>, StoreError> {
        self.read_recovery_continuation(source_id, source_revision)
    }

    fn create_recovery_continuation(
        &self,
        link: &colossus_contracts::SessionRecoveryLink,
        messages: Vec<SessionMessageAppend>,
        actor: Actor,
        effects: colossus_ports::RecoveryEffectReview,
    ) -> Result<(), StoreError> {
        self.write_recovery_continuation(link, messages, actor, effects)
    }

    fn pending_recovery_review(
        &self,
        id: &str,
    ) -> Result<Option<colossus_contracts::SessionRecoveryLink>, StoreError> {
        self.read_recovery_review(id)
    }

    fn review_recovery_effects(&self, id: &str, actor: Actor) -> Result<(), StoreError> {
        self.release_recovery_hold(id, actor)
    }

    fn verify_recovery_effects(&self, id: &str) -> Result<(), StoreError> {
        self.verify_recovery_hold(id)
    }

    fn create_session(
        &self,
        id: &str,
        title: Option<&str>,
        actor: Actor,
    ) -> Result<SessionSummary, StoreError> {
        validate_session_id(id)?;
        let title = title.map(str::trim).filter(|title| !title.is_empty());
        if title.is_some_and(|title| title.len() > MAX_TITLE_BYTES) {
            return Err(StoreError::Adapter(format!(
                "session title exceeds {MAX_TITLE_BYTES} bytes"
            )));
        }
        let envelope = self.append_event(NewEvent {
            event_version: 1,
            stream_id: Self::stream(id),
            expected_stream_version: 0,
            classification: EventClassification::Domain,
            event_type: SESSION_EVENT.into(),
            actor,
            context: ExecutionContext {
                correlation_id: id.into(),
                session_id: Some(id.into()),
                ..ExecutionContext::default()
            },
            payload: json!({"title": title}),
        })?;
        Ok(SessionSummary {
            id: id.into(),
            title: title.map(str::to_owned),
            created_at: envelope.occurred_at.clone(),
            updated_at: envelope.occurred_at,
            message_count: 0,
            last_run_id: None,
            last_user_preview: None,
        })
    }

    fn set_title(&self, id: &str, title: &str, actor: Actor) -> Result<SessionSummary, StoreError> {
        validate_session_id(id)?;
        let title = title.trim();
        if title.is_empty()
            || title.len() > MAX_TITLE_BYTES
            || title.chars().any(|character| {
                character.is_control()
                    || matches!(
                        character,
                        '\u{061c}'
                            | '\u{200e}'
                            | '\u{200f}'
                            | '\u{202a}'..='\u{202e}'
                            | '\u{2066}'..='\u{2069}'
                    )
            })
        {
            return Err(StoreError::Adapter(format!(
                "session title must be 1..={MAX_TITLE_BYTES} bytes without unsafe formatting"
            )));
        }
        let stream_id = Self::stream(id);
        let created = self.journal.read_stream_from(&stream_id, 0, 1)?;
        if created
            .first()
            .is_none_or(|event| event.event_type != SESSION_EVENT)
        {
            return Err(StoreError::NotFound(format!("session {id}")));
        }
        let version = self
            .journal
            .read_stream_backwards(&stream_id, None, 1)?
            .first()
            .map_or(0, |event| event.stream_version);
        let index_stream = format!("session-title:{id}");
        let index_version = self
            .journal
            .read_stream_backwards(&index_stream, None, 1)?
            .first()
            .map_or(0, |event| event.stream_version);
        let context = ExecutionContext {
            correlation_id: id.into(),
            session_id: Some(id.into()),
            ..ExecutionContext::default()
        };
        self.append_events(vec![
            NewEvent {
                event_version: 1,
                stream_id,
                expected_stream_version: version,
                classification: EventClassification::Domain,
                event_type: TITLE_EVENT.into(),
                actor: actor.clone(),
                context: context.clone(),
                payload: json!({"title": title}),
            },
            NewEvent {
                event_version: 1,
                stream_id: index_stream,
                expected_stream_version: index_version,
                classification: EventClassification::Domain,
                event_type: TITLE_INDEX_EVENT.into(),
                actor,
                context,
                payload: json!({"title": title}),
            },
        ])?;
        self.get_session(id)?
            .ok_or_else(|| StoreError::NotFound(format!("session {id}")))
    }

    fn get_session(&self, id: &str) -> Result<Option<SessionSummary>, StoreError> {
        validate_session_id(id)?;
        let events = self.journal.read_stream(&Self::stream(id))?;
        if events.is_empty() {
            return Ok(None);
        }
        reconstruct_summary(self.journal.as_ref(), id, &events).map(Some)
    }

    fn list_sessions(&self, limit: usize) -> Result<Vec<SessionSummary>, StoreError> {
        self.list_catalog(false, limit)
    }

    fn list_archived_sessions(&self, limit: usize) -> Result<Vec<SessionSummary>, StoreError> {
        self.list_catalog(true, limit)
    }

    fn session_lifecycle(&self, id: &str) -> Result<Option<SessionLifecycle>, StoreError> {
        self.read_lifecycle(id)
    }

    fn set_session_archived(
        &self,
        id: &str,
        archived: bool,
        expected_revision: u64,
        actor: Actor,
    ) -> Result<SessionLifecycle, StoreError> {
        self.write_lifecycle(id, archived, expected_revision, actor)
    }

    fn append_messages(
        &self,
        session_id: &str,
        run_id: &str,
        messages: Vec<SessionMessageAppend>,
    ) -> Result<Vec<SessionMessage>, StoreError> {
        self.append_messages_with_events(session_id, run_id, messages, Vec::new())
    }

    fn append_messages_with_events(
        &self,
        session_id: &str,
        run_id: &str,
        messages: Vec<SessionMessageAppend>,
        additional_events: Vec<NewEvent>,
    ) -> Result<Vec<SessionMessage>, StoreError> {
        validate_session_id(session_id)?;
        if run_id.is_empty() {
            return Err(StoreError::Adapter("message run id is required".into()));
        }
        for message in &messages {
            validate_message(&message.message)?;
        }
        if messages.is_empty() {
            return Ok(Vec::new());
        }
        let stream_id = Self::stream(session_id);
        let events = self.journal.read_stream(&stream_id)?;
        if events
            .first()
            .is_none_or(|event| event.event_type != SESSION_EVENT)
        {
            return Err(StoreError::NotFound(format!("session {session_id}")));
        }
        if pending_tool_turn_from_events(self.journal.as_ref(), &events)?.is_some() {
            return Err(StoreError::Adapter(
                "session has an unsettled provider tool turn".into(),
            ));
        }
        let first_sequence = events
            .iter()
            .filter(|event| event.event_type == MESSAGE_EVENT)
            .count()
            .saturating_add(1);
        let first_sequence = u64::try_from(first_sequence)
            .map_err(|error| StoreError::Adapter(error.to_string()))?;
        let first_stream_version = events.last().map_or(0, |event| event.stream_version);
        let mut pending = messages
            .iter()
            .enumerate()
            .map(|(index, append)| {
                let offset =
                    u64::try_from(index).map_err(|error| StoreError::Adapter(error.to_string()))?;
                let sequence = first_sequence.saturating_add(offset);
                Ok(NewEvent {
                    event_version: 1,
                    stream_id: stream_id.clone(),
                    expected_stream_version: first_stream_version.saturating_add(offset),
                    classification: EventClassification::Domain,
                    event_type: MESSAGE_EVENT.into(),
                    actor: append.actor.clone(),
                    context: ExecutionContext {
                        correlation_id: run_id.into(),
                        session_id: Some(session_id.into()),
                        run_id: Some(run_id.into()),
                        ..ExecutionContext::default()
                    },
                    payload: json!({
                        "run_id": run_id,
                        "sequence": sequence,
                        "message": append.message,
                    }),
                })
            })
            .collect::<Result<Vec<_>, StoreError>>()?;
        let expected_envelopes = messages.len() + additional_events.len();
        pending.extend(additional_events);
        let envelopes = self.append_events(pending)?;
        if envelopes.len() != expected_envelopes {
            return Err(StoreError::Adapter(
                "session batch append returned an unexpected event count".into(),
            ));
        }
        messages
            .into_iter()
            .zip(envelopes)
            .enumerate()
            .map(|(index, (append, envelope))| {
                let offset =
                    u64::try_from(index).map_err(|error| StoreError::Adapter(error.to_string()))?;
                Ok(SessionMessage {
                    session_id: session_id.into(),
                    run_id: run_id.into(),
                    sequence: first_sequence.saturating_add(offset),
                    message: append.message,
                    created_at: envelope.occurred_at,
                })
            })
            .collect()
    }

    fn pending_tool_turn(
        &self,
        session_id: &str,
    ) -> Result<Option<PendingSessionToolTurn>, StoreError> {
        validate_session_id(session_id)?;
        let events = self.journal.read_stream(&Self::stream(session_id))?;
        if events
            .first()
            .is_none_or(|event| event.event_type != SESSION_EVENT)
        {
            return Err(StoreError::NotFound(format!("session {session_id}")));
        }
        pending_tool_turn_from_events(self.journal.as_ref(), &events)
    }

    fn begin_tool_turn(
        &self,
        session_id: &str,
        pending: PendingSessionToolTurn,
        actor: Actor,
    ) -> Result<(), StoreError> {
        self.begin_tool_turn_with_events(session_id, pending, actor, Vec::new())
    }

    fn begin_tool_turn_with_events(
        &self,
        session_id: &str,
        pending: PendingSessionToolTurn,
        actor: Actor,
        additional_events: Vec<NewEvent>,
    ) -> Result<(), StoreError> {
        validate_session_id(session_id)?;
        validate_pending_tool_turn(&pending)?;
        let stream_id = Self::stream(session_id);
        let events = self.journal.read_stream(&stream_id)?;
        if events
            .first()
            .is_none_or(|event| event.event_type != SESSION_EVENT)
        {
            return Err(StoreError::NotFound(format!("session {session_id}")));
        }
        if pending_tool_turn_from_events(self.journal.as_ref(), &events)?.is_some() {
            return Err(StoreError::Adapter(
                "session already has an unsettled provider tool turn".into(),
            ));
        }
        let mut batch = vec![NewEvent {
            event_version: 1,
            stream_id,
            expected_stream_version: events.last().map_or(0, |event| event.stream_version),
            classification: EventClassification::Domain,
            event_type: TOOL_TURN_PENDING_EVENT.into(),
            actor,
            context: ExecutionContext {
                correlation_id: pending.run_id.clone(),
                session_id: Some(session_id.into()),
                run_id: Some(pending.run_id.clone()),
                ..ExecutionContext::default()
            },
            payload: serde_json::to_value(pending)
                .map_err(|error| StoreError::Adapter(error.to_string()))?,
        }];
        batch.extend(additional_events);
        self.append_events(batch)?;
        Ok(())
    }

    fn complete_tool_turn(
        &self,
        session_id: &str,
        pending: &PendingSessionToolTurn,
        messages: Vec<SessionMessageAppend>,
        actor: Actor,
    ) -> Result<Vec<SessionMessage>, StoreError> {
        self.complete_tool_turn_with_events(session_id, pending, messages, actor, Vec::new())
    }

    fn complete_tool_turn_with_events(
        &self,
        session_id: &str,
        pending: &PendingSessionToolTurn,
        messages: Vec<SessionMessageAppend>,
        actor: Actor,
        additional_events: Vec<NewEvent>,
    ) -> Result<Vec<SessionMessage>, StoreError> {
        validate_session_id(session_id)?;
        validate_pending_tool_turn(pending)?;
        for message in &messages {
            validate_message(&message.message)?;
        }
        let transcript = messages
            .iter()
            .map(|append| append.message.clone())
            .collect::<Vec<_>>();
        validate_model_transcript(&transcript)
            .map_err(|error| StoreError::Adapter(error.to_string()))?;
        let call_ids = transcript
            .first()
            .filter(|message| message.role == ModelMessageRole::Assistant)
            .map(|message| {
                message
                    .tool_calls
                    .iter()
                    .map(|call| call.call_id.clone())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if call_ids != pending.call_ids {
            return Err(StoreError::Adapter(
                "tool-turn messages do not match the pending call ids".into(),
            ));
        }
        let stream_id = Self::stream(session_id);
        let events = self.journal.read_stream(&stream_id)?;
        if events
            .first()
            .is_none_or(|event| event.event_type != SESSION_EVENT)
        {
            return Err(StoreError::NotFound(format!("session {session_id}")));
        }
        if pending_tool_turn_from_events(self.journal.as_ref(), &events)?.as_ref() != Some(pending)
        {
            return Err(StoreError::Adapter(
                "session pending tool turn changed before completion".into(),
            ));
        }
        let first_sequence = u64::try_from(
            events
                .iter()
                .filter(|event| event.event_type == MESSAGE_EVENT)
                .count()
                .saturating_add(1),
        )
        .map_err(|error| StoreError::Adapter(error.to_string()))?;
        let first_stream_version = events.last().map_or(0, |event| event.stream_version);
        let mut batch = messages
            .iter()
            .enumerate()
            .map(|(index, append)| {
                let offset =
                    u64::try_from(index).map_err(|error| StoreError::Adapter(error.to_string()))?;
                Ok(NewEvent {
                    event_version: 1,
                    stream_id: stream_id.clone(),
                    expected_stream_version: first_stream_version.saturating_add(offset),
                    classification: EventClassification::Domain,
                    event_type: MESSAGE_EVENT.into(),
                    actor: append.actor.clone(),
                    context: ExecutionContext {
                        correlation_id: pending.run_id.clone(),
                        session_id: Some(session_id.into()),
                        run_id: Some(pending.run_id.clone()),
                        ..ExecutionContext::default()
                    },
                    payload: json!({
                        "run_id": &pending.run_id,
                        "sequence": first_sequence.saturating_add(offset),
                        "message": append.message,
                    }),
                })
            })
            .collect::<Result<Vec<_>, StoreError>>()?;
        let completion_offset = u64::try_from(messages.len())
            .map_err(|error| StoreError::Adapter(error.to_string()))?;
        batch.push(NewEvent {
            event_version: 1,
            stream_id,
            expected_stream_version: first_stream_version.saturating_add(completion_offset),
            classification: EventClassification::Domain,
            event_type: TOOL_TURN_COMPLETED_EVENT.into(),
            actor,
            context: ExecutionContext {
                correlation_id: pending.run_id.clone(),
                session_id: Some(session_id.into()),
                run_id: Some(pending.run_id.clone()),
                ..ExecutionContext::default()
            },
            payload: serde_json::to_value(pending)
                .map_err(|error| StoreError::Adapter(error.to_string()))?,
        });
        let expected_envelopes = batch.len().saturating_add(additional_events.len());
        batch.extend(additional_events);
        let envelopes = self.append_events(batch)?;
        let completion = envelopes.get(messages.len()).ok_or_else(|| {
            StoreError::Adapter("tool-turn append returned no completion marker".into())
        })?;
        if completion.event_type != TOOL_TURN_COMPLETED_EVENT
            || envelopes.len() != expected_envelopes
        {
            return Err(StoreError::Adapter(
                "tool-turn append returned an unexpected event batch".into(),
            ));
        }
        messages
            .into_iter()
            .zip(envelopes)
            .enumerate()
            .map(|(index, (append, envelope))| {
                let offset =
                    u64::try_from(index).map_err(|error| StoreError::Adapter(error.to_string()))?;
                Ok(SessionMessage {
                    session_id: session_id.into(),
                    run_id: pending.run_id.clone(),
                    sequence: first_sequence.saturating_add(offset),
                    message: append.message,
                    created_at: envelope.occurred_at,
                })
            })
            .collect()
    }

    fn list_messages(&self, session_id: &str) -> Result<Vec<SessionMessage>, StoreError> {
        validate_session_id(session_id)?;
        let events = self.journal.read_stream(&Self::stream(session_id))?;
        if events.is_empty() {
            return Err(StoreError::NotFound(format!("session {session_id}")));
        }
        events
            .iter()
            .filter(|event| event.event_type == MESSAGE_EVENT)
            .map(|event| message_from_event(self.journal.as_ref(), session_id, event))
            .collect()
    }

    fn turn_history(&self, session_id: &str) -> Result<SessionTurnHistory, StoreError> {
        validate_session_id(session_id)?;
        let events = self.journal.read_stream(&Self::stream(session_id))?;
        if events
            .first()
            .is_none_or(|event| event.event_type != SESSION_EVENT)
        {
            return Err(StoreError::NotFound(format!("session {session_id}")));
        }
        if let Some(pending) = pending_tool_turn_from_events(self.journal.as_ref(), &events)? {
            return Ok(SessionTurnHistory::PendingToolTurn(pending));
        }
        events
            .iter()
            .filter(|event| event.event_type == MESSAGE_EVENT)
            .map(|event| message_from_event(self.journal.as_ref(), session_id, event))
            .collect::<Result<_, _>>()
            .map(SessionTurnHistory::Messages)
    }

    fn list_messages_page(
        &self,
        session_id: &str,
        before_sequence: Option<u64>,
        limit: usize,
        max_bytes: usize,
    ) -> Result<colossus_contracts::SessionMessagePage, StoreError> {
        self.read_message_page(session_id, before_sequence, limit, max_bytes)
    }
}
