//! Reuse only the message count of a settled, immutable prefix. A write still
//! reads the canonical tail, verifies pending markers and commits against the
//! exact stream version it observed. Admission and recovery read full history.

use super::*;
use std::{collections::VecDeque, sync::Mutex};

const MAX_PREFIXES: usize = 64;
const TAIL_EVENTS: usize = 8;

#[derive(Clone)]
struct Prefix {
    stream: String,
    version: u64,
    hash: String,
    messages: usize,
}

#[derive(Default)]
pub(super) struct SettledPrefixes(Mutex<VecDeque<Prefix>>);

impl SettledPrefixes {
    pub(super) fn remember(&self, event: &EventEnvelope, messages: usize) {
        let Ok(mut prefixes) = self.0.lock() else {
            return;
        };
        prefixes.retain(|entry| entry.stream != event.stream_id);
        if prefixes.len() == MAX_PREFIXES {
            prefixes.pop_front();
        }
        prefixes.push_back(Prefix {
            stream: event.stream_id.clone(),
            version: event.stream_version,
            hash: event.record_hash.clone(),
            messages,
        });
    }

    fn get(&self, stream: &str) -> Option<Prefix> {
        self.0
            .lock()
            .ok()?
            .iter()
            .rev()
            .find(|entry| entry.stream == stream)
            .cloned()
    }
}

pub(super) struct WriteHead {
    pub(super) version: u64,
    pub(super) messages: usize,
    pub(super) pending: Option<PendingSessionToolTurn>,
}

impl EventSourcedSessionRepository {
    pub(super) fn write_head(&self, id: &str) -> Result<WriteHead, StoreError> {
        let stream = Self::stream(id);
        if !self.journal.is_recovery_mode()
            && let Some(prefix) = self.settled.get(&stream)
        {
            let tail = self.journal.read_stream_from(
                &stream,
                prefix.version.saturating_sub(1),
                TAIL_EVENTS + 1,
            )?;
            if tail.len() <= TAIL_EVENTS
                && tail
                    .first()
                    .is_some_and(|event| event.record_hash == prefix.hash)
                && tail.iter().enumerate().all(|(offset, event)| {
                    event.stream_id == stream
                        && Some(event.stream_version) == prefix.version.checked_add(offset as u64)
                })
            {
                return self.fold_write_head(prefix.version, prefix.messages, &tail[1..]);
            }
        }
        let events = self.journal.read_stream(&stream)?;
        if events
            .first()
            .is_none_or(|event| event.event_type != SESSION_EVENT)
        {
            return Err(StoreError::NotFound(format!("session {id}")));
        }
        self.fold_write_head(0, 0, &events)
    }

    fn fold_write_head(
        &self,
        after: u64,
        messages: usize,
        events: &[EventEnvelope],
    ) -> Result<WriteHead, StoreError> {
        Ok(WriteHead {
            version: events.last().map_or(after, |event| event.stream_version),
            messages: messages
                + events
                    .iter()
                    .filter(|event| event.event_type == MESSAGE_EVENT)
                    .count(),
            pending: pending_tool_turn_from_events(self.journal.as_ref(), events)?,
        })
    }
}
