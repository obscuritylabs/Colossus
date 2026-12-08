//! Cross-check tool receipts with the policy gateway's canonical effect streams.

use super::*;

const EFFECT_EVENT_PAGE: usize = 32;
const MAX_EFFECT_EVENT_WINDOW: u64 = 8192;
const MAX_EFFECT_LIFECYCLE_EVENTS: usize = 128;

impl Runtime {
    /// Every gateway dispatch for this turn must have its own known outcome.
    /// Output can be withheld, or an audit write can fail after an effect started,
    /// even when the engine records a terminal result for the model's tool call.
    pub(super) fn verify_gateway_effects(
        &self,
        session_id: &str,
        run_id: &str,
        admitted_at: u64,
        outcomes_through: u64,
    ) -> Result<bool, StoreError> {
        if outcomes_through.saturating_sub(admitted_at) > MAX_EFFECT_EVENT_WINDOW {
            return Ok(false);
        }
        let mut open = BTreeMap::new();
        let mut next = admitted_at + 1;
        while next <= outcomes_through {
            let limit = usize::try_from(outcomes_through - next + 1)
                .unwrap_or(EFFECT_EVENT_PAGE)
                .min(EFFECT_EVENT_PAGE);
            let events = self.journal.read_global(next, limit)?;
            if events.len() != limit {
                return Ok(false);
            }
            for event in events {
                if event.global_sequence != next {
                    return Ok(false);
                }
                next += 1;
                if event.context.session_id.as_deref() != Some(session_id)
                    || event.context.run_id.as_deref() != Some(run_id)
                    || !event.stream_id.starts_with("effect:")
                {
                    continue;
                }
                match event.event_type.as_str() {
                    "effect.started.v1" => {
                        if event.event_version != 1
                            || event.classification != EventClassification::Effect
                            || open.insert(event.stream_id.clone(), event).is_some()
                        {
                            return Ok(false);
                        }
                    }
                    "effect.completed.v1" | "effect.failed.v1" => {
                        if open
                            .remove(&event.stream_id)
                            .is_none_or(|started| !matching_terminal(&started, &event))
                        {
                            return Ok(false);
                        }
                    }
                    "effect.outcome_unknown.v1" => return Ok(false),
                    _ => {}
                }
            }
        }
        for started in open.values() {
            if !self.verify_later_effect_outcome(started)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn verify_later_effect_outcome(&self, started: &EventEnvelope) -> Result<bool, StoreError> {
        // A managed shell can return a running snapshot before its gateway
        // effect closes. Only the same effect stream can settle that open start.
        let events = self.journal.read_stream_from(
            &started.stream_id,
            started.stream_version,
            MAX_EFFECT_LIFECYCLE_EVENTS + 1,
        )?;
        if events.len() > MAX_EFFECT_LIFECYCLE_EVENTS {
            return Ok(false);
        }
        let mut closed = false;
        for event in &events {
            match event.event_type.as_str() {
                "effect.completed.v1" | "effect.failed.v1"
                    if !closed && matching_terminal(started, event) =>
                {
                    closed = true;
                }
                "effect.started.v1"
                | "effect.completed.v1"
                | "effect.failed.v1"
                | "effect.outcome_unknown.v1" => return Ok(false),
                _ => {}
            }
        }
        Ok(closed)
    }
}

fn matching_terminal(started: &EventEnvelope, event: &EventEnvelope) -> bool {
    event.event_version == 1
        && event.classification == EventClassification::Effect
        && event.stream_id == started.stream_id
        && event.global_sequence > started.global_sequence
        && event.actor == started.actor
        && event.context == started.context
}
