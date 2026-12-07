//! Canonical process evidence for automatically restoring tool access.

use super::*;
use colossus_contracts::{ProcessSessionStatus, ProcessSessionSummary};

const PROCESS_STREAM_PREFIX: &str = "process-session:";
const PROCESS_STREAM_PAGE: usize = 128;
const MAX_RECOVERY_PROCESSES: usize = 1024;

impl NativeSessionLifecycle {
    /// Call under recovery admission for the conversation being verified. The live
    /// registry can forget evicted outcomes and treats a prior interruption as done.
    pub(crate) fn recovery_processes_confirmed(
        &self,
        session_id: &str,
    ) -> Result<bool, StoreError> {
        let mut cursor = None;
        let mut inspected = 0;
        loop {
            let streams = self.journal.list_stream_ids(
                PROCESS_STREAM_PREFIX,
                cursor.as_deref(),
                PROCESS_STREAM_PAGE,
            )?;
            if streams.is_empty() {
                return Ok(true);
            }
            inspected += streams.len();
            if inspected > MAX_RECOVERY_PROCESSES {
                return Ok(false);
            }
            for stream in &streams {
                let Some(id) = stream.strip_prefix(PROCESS_STREAM_PREFIX) else {
                    return Ok(false);
                };
                let Some(event) = self.journal.read_stream_backwards(stream, None, 1)?.pop() else {
                    return Ok(false);
                };
                let Some(owner) = event.context.session_id.as_deref() else {
                    return Ok(false);
                };
                let lineage = event.context.subagent_id.as_deref();
                let Ok(related) = self.process_owner_is_related(session_id, owner, lineage, true)
                else {
                    return Ok(false);
                };
                if !related {
                    continue;
                }
                if event.event_type != "process_session.changed" || event.event_version != 1 {
                    return Ok(false);
                }
                let Ok(summary) = serde_json::from_value::<ProcessSessionSummary>(
                    self.journal.decrypt_payload(&event)?,
                ) else {
                    return Ok(false);
                };
                if summary.id != id
                    || summary.session_id != owner
                    || summary.subagent_id.as_deref() != lineage
                    || event.context.run_id.as_deref() != Some(summary.run_id.as_str())
                    || event.actor != summary.owner
                    || !matches!(
                        summary.status,
                        ProcessSessionStatus::Exited
                            | ProcessSessionStatus::Stopped
                            | ProcessSessionStatus::TimedOut
                            | ProcessSessionStatus::Failed
                    )
                {
                    return Ok(false);
                }
            }
            cursor = streams.into_iter().last();
        }
    }
}
