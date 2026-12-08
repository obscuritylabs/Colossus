//! Serialize native archive transitions with runtime-owned execution admission.

use crate::prelude::*;
use crate::process_sessions::UnresolvedProcessOwner;
use colossus_contracts::SessionLifecycle;
use std::sync::Mutex;

mod recovery_processes;

pub(super) struct NativeSessionLifecycle {
    sessions: Arc<dyn SessionRepository>,
    work: Arc<dyn WorkRepository>,
    journal: Arc<dyn EventJournal>,
    activities: Mutex<HashMap<String, Activity>>,
    processes: Option<Arc<crate::ProcessSessions>>,
}

struct Activity {
    sessions: Vec<String>,
    kind: ActivityKind,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum ActivityKind {
    Run,
    Operation,
    Recovery,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum ProcessWork {
    Idle,
    Unconfirmed,
    Active,
}

struct RecoveryAdmission<'a> {
    owner: &'a NativeSessionLifecycle,
    id: String,
}

impl Drop for RecoveryAdmission<'_> {
    fn drop(&mut self) {
        self.owner.finish_run(&self.id);
    }
}

impl NativeSessionLifecycle {
    pub(super) fn new(
        sessions: Arc<dyn SessionRepository>,
        work: Arc<dyn WorkRepository>,
        journal: Arc<dyn EventJournal>,
    ) -> Self {
        Self {
            sessions,
            work,
            journal,
            activities: Mutex::new(HashMap::new()),
            processes: None,
        }
    }

    pub(super) fn with_process_sessions(mut self, processes: Arc<crate::ProcessSessions>) -> Self {
        self.processes = Some(processes);
        self
    }

    pub(super) fn begin_run(&self, context: &ExecutionContext) -> Result<(), ToolError> {
        let run_id = context
            .run_id
            .as_deref()
            .ok_or_else(|| ToolError::Denied("native run identity is absent".into()))?;
        let session_id = context
            .session_id
            .as_deref()
            .ok_or_else(|| ToolError::Denied("native session identity is absent".into()))?;
        let mut sessions = vec![session_id.to_owned()];
        if let Some(job_id) = context.subagent_id.as_deref() {
            let job = self
                .work
                .get_subagent(job_id)
                .map_err(store_tool_error)?
                .ok_or_else(|| {
                    ToolError::Denied("delegated native session owner is absent".into())
                })?;
            if job.child_session_id != session_id {
                return Err(ToolError::Denied(
                    "delegated native session owner differs".into(),
                ));
            }
            if job.session_id != session_id {
                sessions.push(job.session_id);
            }
        }
        self.begin(run_id, sessions, ActivityKind::Run)
            .map_err(store_tool_error)
    }

    fn begin(&self, id: &str, sessions: Vec<String>, kind: ActivityKind) -> Result<(), StoreError> {
        let mut activities = self
            .activities
            .lock()
            .map_err(|_| StoreError::Adapter("native session admission unavailable".into()))?;
        if activities.contains_key(id) {
            return Err(StoreError::Adapter(
                "native session activity identity already active".into(),
            ));
        }
        if kind == ActivityKind::Run
            && let Some(session_id) = sessions.first()
            && primary_run_active(&activities, session_id)
            && crate::always_on::is_enrolled_session(self.journal.as_ref(), session_id)?
        {
            return Err(StoreError::Adapter(
                "the Always On conversation already has an active run".into(),
            ));
        }
        for session in &sessions {
            if activities.values().any(|activity| {
                activity.kind == ActivityKind::Recovery && activity.sessions.contains(session)
            }) {
                return Err(StoreError::Adapter(
                    "session recovery is in progress".into(),
                ));
            }
            let lifecycle = self
                .sessions
                .session_lifecycle(session)?
                .ok_or_else(|| StoreError::NotFound(format!("session {session}")))?;
            if lifecycle.archived {
                return Err(StoreError::Adapter(
                    "session is archived; restore it before starting work".into(),
                ));
            }
        }
        activities.insert(id.into(), Activity { sessions, kind });
        Ok(())
    }

    pub(super) fn has_live_primary_run(&self, session_id: &str) -> Result<bool, StoreError> {
        let activities = self
            .activities
            .lock()
            .map_err(|_| StoreError::Adapter("native session admission unavailable".into()))?;
        Ok(primary_run_active(&activities, session_id))
    }

    /// Serialize a bounded synchronous wake claim with run admission and archival.
    pub(super) fn with_always_on_admission<T>(
        &self,
        session_id: &str,
        claim: impl FnOnce(bool) -> Result<T, crate::RuntimeError>,
    ) -> Result<T, crate::RuntimeError> {
        let activities = self
            .activities
            .lock()
            .map_err(|_| StoreError::Adapter("native session admission unavailable".into()))?;
        let result = claim(primary_run_active(&activities, session_id));
        drop(activities);
        result
    }

    pub(super) fn finish_run(&self, run_id: &str) {
        if let Ok(mut activities) = self.activities.lock() {
            activities.remove(run_id);
        }
    }

    /// Detect unresolved shell outcomes before attempting to reserve a recovery transaction.
    pub(super) fn has_unconfirmed_process_work(
        &self,
        session_id: &str,
    ) -> Result<bool, StoreError> {
        if let Some(processes) = &self.processes {
            for owner in processes.unresolved_session_owners() {
                if !owner.status.is_active()
                    && self.process_owner_is_related(
                        session_id,
                        &owner.session_id,
                        owner.subagent_id.as_deref(),
                        false,
                    )?
                {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// Keep the source conversation idle throughout recovery and report prior uncertainty.
    pub(super) fn with_recovery_admission<T>(
        &self,
        session_id: &str,
        recover: impl FnOnce(bool) -> Result<T, crate::RuntimeError>,
    ) -> Result<T, crate::RuntimeError> {
        let (_admission, unconfirmed) = self
            .reserve_recovery(session_id, true)?
            .expect("required admission returns a reservation or error");
        recover(unconfirmed)
    }

    pub(super) fn try_with_recovery_admission<T>(
        &self,
        session_id: &str,
        recover: impl FnOnce(bool) -> Result<T, crate::RuntimeError>,
    ) -> Result<Option<T>, crate::RuntimeError> {
        let Some((_admission, unconfirmed)) = self.reserve_recovery(session_id, false)? else {
            return Ok(None);
        };
        recover(unconfirmed).map(Some)
    }

    fn reserve_recovery(
        &self,
        session_id: &str,
        required: bool,
    ) -> Result<Option<(RecoveryAdmission<'_>, bool)>, StoreError> {
        let unavailable = |reason: &str| {
            if required {
                Err(StoreError::Adapter(reason.into()))
            } else {
                Ok(None)
            }
        };
        let mut activities = self
            .activities
            .lock()
            .map_err(|_| StoreError::Adapter("native session admission unavailable".into()))?;
        let lifecycle = self
            .sessions
            .session_lifecycle(session_id)?
            .ok_or_else(|| StoreError::NotFound("recovery source session".into()))?;
        if lifecycle.archived {
            return unavailable("restore this session before recovering it");
        }
        let process_work = match &self.processes {
            Some(processes) => {
                self.process_work(session_id, &processes.unresolved_session_owners())?
            }
            None => ProcessWork::Idle,
        };
        if process_work == ProcessWork::Active {
            return unavailable(
                "session has active managed shell work; wait for it to finish or stop it before recovery",
            );
        }
        if activities
            .values()
            .any(|activity| activity.sessions.iter().any(|id| id == session_id))
            || crate::always_on::has_claimed_wake(self.journal.as_ref(), session_id)?
            || !self
                .work
                .list_subagents(Some(session_id), Some(SubagentStatus::Queued), 1)?
                .is_empty()
            || !self
                .work
                .list_subagents(Some(session_id), Some(SubagentStatus::Running), 1)?
                .is_empty()
        {
            return unavailable("session has active or waiting work; stop it before recovery");
        }
        let id = format!("native-recovery:{}", Uuid::now_v7());
        activities.insert(
            id.clone(),
            Activity {
                sessions: vec![session_id.into()],
                kind: ActivityKind::Recovery,
            },
        );
        Ok(Some((
            RecoveryAdmission { owner: self, id },
            process_work == ProcessWork::Unconfirmed,
        )))
    }

    /// A dropped in-flight future retains its fence: cancellation is not confirmed cleanup.
    /// Callers release explicitly after the operation returns, including normal errors.
    pub(super) fn begin_operation(&self, session_id: &str) -> Result<String, StoreError> {
        let id = format!("native-operation:{}", Uuid::now_v7());
        self.begin(&id, vec![session_id.into()], ActivityKind::Operation)?;
        Ok(id)
    }

    pub(super) async fn during<T>(
        &self,
        session_id: &str,
        operation: impl std::future::Future<Output = T>,
    ) -> Result<T, StoreError> {
        let id = self.begin_operation(session_id)?;
        let result = operation.await;
        self.finish_run(&id);
        Ok(result)
    }

    pub(super) async fn during_optional<T>(
        &self,
        session_id: Option<&str>,
        operation: impl std::future::Future<Output = T>,
    ) -> Result<T, StoreError> {
        match session_id {
            Some(id) => self.during(id, operation).await,
            None => Ok(operation.await),
        }
    }

    pub(super) fn set_archived(
        &self,
        session_id: &str,
        archived: bool,
        actor: Actor,
    ) -> Result<SessionLifecycle, StoreError> {
        let activities = self
            .activities
            .lock()
            .map_err(|_| StoreError::Adapter("native session admission unavailable".into()))?;
        let current = self
            .sessions
            .session_lifecycle(session_id)?
            .ok_or_else(|| StoreError::NotFound(format!("session {session_id}")))?;
        if archived {
            if let Some(processes) = &self.processes {
                self.ensure_processes_archivable(
                    session_id,
                    &processes.unresolved_session_owners(),
                )?;
            }
            if activities
                .values()
                .any(|activity| activity.sessions.iter().any(|id| id == session_id))
            {
                return Err(StoreError::Adapter(
                    "session has active or waiting work; stop it before archiving".into(),
                ));
            }
            if crate::always_on::has_claimed_wake(self.journal.as_ref(), session_id)? {
                return Err(StoreError::Adapter(
                    "session has a claimed Always On wake; wait for its outcome before archiving"
                        .into(),
                ));
            }
            for status in [SubagentStatus::Queued, SubagentStatus::Running] {
                if !self
                    .work
                    .list_subagents(Some(session_id), Some(status), 1)?
                    .is_empty()
                {
                    return Err(StoreError::Adapter(
                        "session has queued or running delegated work; stop it before archiving"
                            .into(),
                    ));
                }
            }
        }
        // Hold admission through the canonical CAS. A competing start observes either
        // its live registration or the archived state, never a gap between both.
        self.sessions
            .set_session_archived(session_id, archived, current.revision, actor)
    }

    fn ensure_processes_archivable(
        &self,
        session_id: &str,
        owners: &[UnresolvedProcessOwner],
    ) -> Result<(), StoreError> {
        for owner in owners {
            if !self.process_owner_is_related(
                session_id,
                &owner.session_id,
                owner.subagent_id.as_deref(),
                false,
            )? {
                continue;
            }
            if owner.status.is_active() {
                return Err(StoreError::Adapter(
                    "session has active managed shell work; wait for it to finish or stop it before archiving"
                        .into(),
                ));
            }
            // Archive may preserve a recorded unknown outcome. A failed terminal
            // write can leave the canonical process record active.
            if owner.terminal_write_failed {
                return Err(StoreError::Adapter(
                    "session has a managed shell outcome with a failed journal write".into(),
                ));
            }
        }
        Ok(())
    }

    fn process_work(
        &self,
        session_id: &str,
        owners: &[UnresolvedProcessOwner],
    ) -> Result<ProcessWork, StoreError> {
        let mut work = ProcessWork::Idle;
        for owner in owners {
            if self.process_owner_is_related(
                session_id,
                &owner.session_id,
                owner.subagent_id.as_deref(),
                false,
            )? {
                if owner.status.is_active() {
                    return Ok(ProcessWork::Active);
                }
                work = ProcessWork::Unconfirmed;
            }
        }
        Ok(work)
    }

    fn process_owner_is_related(
        &self,
        session_id: &str,
        process_session_id: &str,
        subagent_id: Option<&str>,
        require_run_owner: bool,
    ) -> Result<bool, StoreError> {
        if process_session_id == session_id {
            return Ok(true);
        }
        let mut child_session_id = process_session_id.to_owned();
        let mut job_id = subagent_id.map(str::to_owned);
        let mut visited = BTreeSet::new();
        // Nested model delegation is currently disabled. Preserve known imported
        // ancestry without unbounded catalog scans or guessing a parent identity.
        for _ in 0..16 {
            let Some(id) = job_id else {
                return Ok(false);
            };
            if !visited.insert(id.clone()) {
                return Err(StoreError::Verification(
                    "cyclic delegated process ownership".into(),
                ));
            }
            let job = self
                .work
                .get_subagent(&id)?
                .ok_or_else(|| StoreError::NotFound("delegated process owner".into()))?;
            if job.child_session_id != child_session_id {
                return Err(StoreError::Verification(
                    "delegated process session identity mismatch".into(),
                ));
            }
            if job.session_id == session_id {
                return Ok(true);
            }
            if job.parent_run_id == job.parent_call_id
                && job.allowed_tools.is_none()
                && job
                    .parent_run_id
                    .strip_prefix("manual-")
                    .is_some_and(|id| Uuid::parse_str(id).is_ok())
            {
                return Ok(false);
            }
            let parent = self
                .journal
                .read_stream_from(&format!("run:{}", job.parent_run_id), 0, 16)?
                .into_iter()
                .find(|event| {
                    ((event.event_type == "run.started.v1"
                        && event.actor.actor_type == ActorType::System)
                        || (!require_run_owner && event.event_type == "model.request.prepared.v1"))
                        && event.context.run_id.as_deref() == Some(job.parent_run_id.as_str())
                        && event.context.session_id.as_deref() == Some(job.session_id.as_str())
                });
            if require_run_owner && parent.is_none() {
                return Err(StoreError::Verification(
                    "missing canonical parent run for a delegated process".into(),
                ));
            }
            job_id = parent.and_then(|event| event.context.subagent_id);
            child_session_id = job.session_id;
        }
        Err(StoreError::Verification(
            "delegated process ownership exceeds archive ancestry bound".into(),
        ))
    }
}

fn primary_run_active(activities: &HashMap<String, Activity>, session_id: &str) -> bool {
    activities.values().any(|activity| {
        activity.kind != ActivityKind::Operation
            && activity.sessions.first().is_some_and(|id| id == session_id)
    })
}

fn store_tool_error(error: StoreError) -> ToolError {
    ToolError::Denied(error.to_string())
}

#[cfg(test)]
mod tests;
