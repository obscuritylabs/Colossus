use super::*;
use colossus_ports::{SessionPreflight, SessionTurnHistory, ToolTurnAdmission};

/// Journal-backed canonical session repository.
pub struct EventSourcedSessionRepository {
    pub(super) journal: Arc<dyn EventJournal>,
    pub(super) catalog: Option<Arc<dyn SessionCatalog>>,
    pub(super) settled: write_head::SettledPrefixes,
}

impl EventSourcedSessionRepository {
    /// Bind the repository to the authoritative journal.
    pub fn new(journal: Arc<dyn EventJournal>) -> Self {
        Self {
            journal,
            catalog: None,
            settled: write_head::SettledPrefixes::default(),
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

    fn commit_messages(
        &self,
        session_id: &str,
        run_id: &str,
        messages: Vec<SessionMessageAppend>,
        completion: Option<(&PendingSessionToolTurn, Actor)>,
        additional_events: Vec<NewEvent>,
    ) -> Result<Vec<SessionMessage>, StoreError> {
        let head = self.write_head(session_id)?;
        if head.pending.as_ref() != completion.as_ref().map(|(pending, _)| *pending) {
            return Err(StoreError::Adapter(if completion.is_some() {
                "session pending tool turn changed before completion".into()
            } else {
                "session has an unsettled provider tool turn".into()
            }));
        }
        let stream_id = Self::stream(session_id);
        let first_sequence = u64::try_from(head.messages.saturating_add(1))
            .map_err(|error| StoreError::Adapter(error.to_string()))?;
        let first_stream_version = head.version;
        let mut batch = messages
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
        let last_type = if let Some((pending, actor)) = completion {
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
                    correlation_id: run_id.into(),
                    session_id: Some(session_id.into()),
                    run_id: Some(run_id.into()),
                    ..ExecutionContext::default()
                },
                payload: serde_json::to_value(pending)
                    .map_err(|error| StoreError::Adapter(error.to_string()))?,
            });
            TOOL_TURN_COMPLETED_EVENT
        } else {
            MESSAGE_EVENT
        };
        // The last session event precedes any auxiliary receipts in the batch.
        let settled = batch.len() - 1;
        batch.extend(additional_events);
        let expected_envelopes = batch.len();
        let envelopes = self.append_events(batch)?;
        if envelopes.len() != expected_envelopes || envelopes[settled].event_type != last_type {
            return Err(StoreError::Adapter(
                "session batch append returned an unexpected event batch".into(),
            ));
        }
        self.settled
            .remember(&envelopes[settled], head.messages + messages.len());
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

    fn session_preflight(&self, id: &str) -> Result<Option<SessionPreflight>, StoreError> {
        validate_session_id(id)?;
        let stream = Self::stream(id);
        let Some(created) = self.journal.read_stream_from(&stream, 0, 1)?.pop() else {
            return Ok(None);
        };
        if created.event_type != SESSION_EVENT {
            return Err(StoreError::Verification(format!(
                "session {id} has no creation event"
            )));
        }
        // Plan recovery needs the most recent assistant even after a batch of
        // tool results or several user messages. Never use a projection for it.
        let mut result = SessionPreflight {
            needs_initial_title: session_title(self.journal.as_ref(), &created, &[])?.is_none(),
            last_assistant_tool_turn: None,
        };
        let mut before = None;
        loop {
            let events = self.journal.read_stream_backwards(&stream, before, 8)?;
            let Some(oldest) = events.last() else { break };
            if before.is_some_and(|cursor| oldest.stream_version >= cursor) {
                return Err(StoreError::Verification(
                    "session preflight cursor did not advance".into(),
                ));
            }
            before = Some(oldest.stream_version);
            for event in &events {
                if event.event_type == TITLE_EVENT {
                    result.needs_initial_title = false;
                } else if event.event_type == MESSAGE_EVENT {
                    result.needs_initial_title = false;
                    let record = message_from_event(self.journal.as_ref(), id, event)?;
                    if record.message.role == ModelMessageRole::Assistant {
                        result.last_assistant_tool_turn =
                            colossus_ports::SessionToolTurn::latest(&[record]);
                        return Ok(Some(result));
                    }
                }
            }
            if oldest.stream_version == 1 {
                break;
            }
        }
        Ok(Some(result))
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
        self.commit_messages(session_id, run_id, messages, None, additional_events)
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
        self.begin_tool_turn_after(
            session_id,
            pending,
            actor,
            ToolTurnAdmission {
                events: additional_events,
                required_message_count: None,
            },
            None,
        )
        .map(|_| ())
    }

    fn begin_tool_turn_after(
        &self,
        session_id: &str,
        pending: PendingSessionToolTurn,
        actor: Actor,
        admission: ToolTurnAdmission,
        validated_messages: Option<usize>,
    ) -> Result<Option<Vec<ModelMessage>>, StoreError> {
        validate_session_id(session_id)?;
        validate_pending_tool_turn(&pending)?;
        let stream_id = Self::stream(session_id);
        let head = self.write_head(session_id)?;
        if head.pending.is_some() {
            return Err(StoreError::Adapter(
                "session already has an unsettled provider tool turn".into(),
            ));
        }
        admission.check_prefix(head.messages)?;
        if admission
            .events
            .iter()
            .any(|event| event.stream_id == stream_id)
        {
            return Err(StoreError::Adapter(
                "auxiliary tool state cannot advance the session stream".into(),
            ));
        }
        // The optimistic append binds validation to this exact stream version.
        let refreshed = (validated_messages != Some(head.messages))
            .then(|| self.checked_tool_prefix(session_id, &pending))
            .transpose()?;
        let mut batch = vec![NewEvent {
            event_version: 1,
            stream_id,
            expected_stream_version: head.version,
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
        batch.extend(admission.events);
        self.append_events(batch)?;
        Ok(refreshed)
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
        self.commit_messages(
            session_id,
            &pending.run_id,
            messages,
            Some((pending, actor)),
            additional_events,
        )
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
        // Preserve verification of historical title updates previously read
        // during summary reconstruction before every turn.
        session_title(self.journal.as_ref(), &events[0], &events)?;
        if let Some(pending) = pending_tool_turn_from_events(self.journal.as_ref(), &events)? {
            return Ok(SessionTurnHistory::PendingToolTurn(pending));
        }
        let messages = events
            .iter()
            .filter(|event| event.event_type == MESSAGE_EVENT)
            .map(|event| message_from_event(self.journal.as_ref(), session_id, event))
            .collect::<Result<Vec<_>, _>>()?;
        if let Some(tail) = events.last() {
            self.settled.remember(tail, messages.len());
        }
        Ok(SessionTurnHistory::Messages(messages))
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
