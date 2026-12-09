use crate::{ProjectedSessionActivityReader, ProjectionHandler};
use colossus_contracts::{EventEnvelope, ProjectionMutation, ProviderUsage};
use colossus_ports::{ProjectionStore, StoreError};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use std::time::Duration;

/// Versioned, rebuildable run accounting for the composed workspace.
pub const ACTIVITY_STATISTICS_PROJECTION: &str = "activity-statistics-v1";

const WORKSPACE_KEY: &str = "workspace";
const SESSION_CREATED: &str = "session.created.v1";
const RUN_STARTED: &str = "run.started.v1";
const PROVIDER_USAGE: &str = "provider.usage.v1";
const RUN_COMPLETED: &str = "run.completed.v1";
const RUN_CANCELLED: &str = "run.cancelled.v1";

/// Metadata counted from canonical events through a projection checkpoint.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectedActivityStatistics {
    /// Sessions recorded in the scope, including archived sessions.
    pub session_count: u64,
    /// Canonically started agent runs.
    pub run_count: u64,
    /// Runs with at least one valid provider report.
    pub usage_run_count: u64,
    /// Count of valid canonical provider reports.
    pub usage_report_count: u64,
    /// Combined provider-reported counters. Missing and overflow remain unknown.
    pub usage: Option<ProviderUsage>,
    /// Runs with a reliable elapsed duration on a terminal event.
    pub timed_run_count: u64,
    /// Sum of measured run durations, including any waits in those runs.
    pub run_time_ms: Option<u64>,
}

impl ProjectedActivityStatistics {
    fn record_usage(&mut self, report: &ProviderUsage, first_for_run: bool) {
        self.usage = if self.usage_report_count == 0 {
            Some(report.clone())
        } else {
            self.usage
                .as_ref()
                .and_then(|total| total.checked_add(report))
        };
        self.usage_report_count = self.usage_report_count.saturating_add(1);
        if first_for_run {
            self.usage_run_count = self.usage_run_count.saturating_add(1);
        }
    }

    fn record_duration(&mut self, duration_ms: u64) {
        self.run_time_ms = if self.timed_run_count == 0 {
            Some(duration_ms)
        } else {
            self.run_time_ms
                .and_then(|total| total.checked_add(duration_ms))
        };
        self.timed_run_count = self.timed_run_count.saturating_add(1);
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AccountedRun {
    session_id: String,
    has_usage: bool,
    has_duration: bool,
}

pub(crate) struct ActivityStatisticsProjection;

impl ProjectionHandler for ActivityStatisticsProjection {
    fn name(&self) -> &'static str {
        ACTIVITY_STATISTICS_PROJECTION
    }

    fn applies_to(&self, event: &EventEnvelope) -> bool {
        match event.event_type.as_str() {
            SESSION_CREATED => event.stream_id.starts_with("session:"),
            RUN_STARTED | PROVIDER_USAGE | RUN_COMPLETED | RUN_CANCELLED => {
                event.context.session_id.is_some()
            }
            _ => false,
        }
    }

    fn requires_event_payload(&self, event: &EventEnvelope) -> bool {
        !matches!(event.event_type.as_str(), SESSION_CREATED | RUN_STARTED)
    }

    fn project(
        &self,
        store: &dyn ProjectionStore,
        event: &EventEnvelope,
        payload: &Value,
    ) -> Result<Vec<ProjectionMutation>, StoreError> {
        if event.event_type == SESSION_CREATED {
            // The canonical session stream also identifies older creation records
            // which omit their session context.
            let Some(session_id) = event
                .stream_id
                .strip_prefix("session:")
                .filter(|id| !id.is_empty())
            else {
                return Ok(Vec::new());
            };
            if event
                .context
                .session_id
                .as_deref()
                .is_some_and(|id| id != session_id)
            {
                return Ok(Vec::new());
            }
            let session_key = &event.stream_id;
            let mut session =
                load::<ProjectedActivityStatistics>(store, session_key)?.unwrap_or_default();
            if session.session_count != 0 {
                return Ok(Vec::new());
            }
            let mut workspace =
                load::<ProjectedActivityStatistics>(store, WORKSPACE_KEY)?.unwrap_or_default();
            account_session(&mut session, &mut workspace);
            return counters(session_key, &session, &workspace);
        }

        let Some(session_id) = event.context.session_id.as_deref() else {
            return Ok(Vec::new());
        };
        let session_key = format!("session:{session_id}");
        let Some(run_id) = event.context.run_id.as_deref() else {
            return Ok(Vec::new());
        };
        // The public run feed can mirror usage updates. Only the agent's canonical
        // run stream contributes, and its start anchors both ownership and accounting.
        let run_key = format!("run:{run_id}");
        if event.stream_id != run_key {
            return Ok(Vec::new());
        }
        let existing = load::<AccountedRun>(store, &run_key)?;
        let mut session =
            load::<ProjectedActivityStatistics>(store, &session_key)?.unwrap_or_default();
        let mut workspace =
            load::<ProjectedActivityStatistics>(store, WORKSPACE_KEY)?.unwrap_or_default();
        let mut run = match (event.event_type.as_str(), existing) {
            (RUN_STARTED, None) if event.stream_version == 1 => {
                account_session(&mut session, &mut workspace);
                session.run_count = session.run_count.saturating_add(1);
                workspace.run_count = workspace.run_count.saturating_add(1);
                AccountedRun {
                    session_id: session_id.into(),
                    has_usage: false,
                    has_duration: false,
                }
            }
            (RUN_STARTED, _) => return Ok(Vec::new()),
            (_, Some(run)) if run.session_id == session_id => run,
            _ => return Ok(Vec::new()),
        };
        match event.event_type.as_str() {
            PROVIDER_USAGE => {
                let Ok(report) = ProviderUsage::deserialize(payload) else {
                    // Older data without complete accounting still contributes the run
                    // but cannot turn unknown token usage into a reported zero.
                    return Ok(Vec::new());
                };
                let first_for_run = !run.has_usage;
                session.record_usage(&report, first_for_run);
                workspace.record_usage(&report, first_for_run);
                run.has_usage = true;
            }
            RUN_COMPLETED | RUN_CANCELLED if !run.has_duration => {
                let Some(duration_ms) = measured_duration_ms(payload) else {
                    return Ok(Vec::new());
                };
                session.record_duration(duration_ms);
                workspace.record_duration(duration_ms);
                run.has_duration = true;
            }
            RUN_STARTED => (),
            _ => return Ok(Vec::new()),
        }
        let mut mutations = counters(&session_key, &session, &workspace)?;
        mutations.push(upsert(&run_key, &run)?);
        Ok(mutations)
    }
}

fn account_session(
    session: &mut ProjectedActivityStatistics,
    workspace: &mut ProjectedActivityStatistics,
) {
    if session.session_count == 0 {
        session.session_count = 1;
        workspace.session_count = workspace.session_count.saturating_add(1);
    }
}

fn measured_duration_ms(payload: &Value) -> Option<u64> {
    let seconds = payload.get("elapsed_seconds")?.as_f64()?;
    let duration = Duration::try_from_secs_f64(seconds).ok()?;
    u64::try_from(duration.as_millis()).ok()
}

fn load<T: DeserializeOwned>(
    store: &dyn ProjectionStore,
    key: &str,
) -> Result<Option<T>, StoreError> {
    store
        .get(ACTIVITY_STATISTICS_PROJECTION, key)?
        .map(|value| {
            serde_json::from_value(value)
                .map_err(|_| StoreError::Adapter("invalid activity statistics record".into()))
        })
        .transpose()
}

fn upsert(key: &str, record: &impl Serialize) -> Result<ProjectionMutation, StoreError> {
    let value = serde_json::to_value(record)
        .map_err(|_| StoreError::Adapter("could not encode activity statistics".into()))?;
    Ok(ProjectionMutation::Upsert {
        key: key.into(),
        value,
    })
}

fn counters(
    session_key: &str,
    session: &ProjectedActivityStatistics,
    workspace: &ProjectedActivityStatistics,
) -> Result<Vec<ProjectionMutation>, StoreError> {
    Ok(vec![
        upsert(session_key, session)?,
        upsert(WORKSPACE_KEY, workspace)?,
    ])
}

impl ProjectedSessionActivityReader {
    /// Read one coherent aggregate and its matching checkpoint without scanning history.
    pub fn statistics(
        &self,
        session_id: Option<&str>,
    ) -> Result<(ProjectedActivityStatistics, u64), StoreError> {
        let key = session_id.map_or_else(|| WORKSPACE_KEY.into(), |id| format!("session:{id}"));
        let mut actual = self.store.position(ACTIVITY_STATISTICS_PROJECTION)?;
        let mut expected = actual;
        for _ in 0..3 {
            expected = actual;
            let totals = load(self.store.as_ref(), &key)?.unwrap_or_default();
            actual = self.store.position(ACTIVITY_STATISTICS_PROJECTION)?;
            if actual == expected {
                return Ok((totals, actual));
            }
        }
        Err(StoreError::Conflict {
            stream_id: ACTIVITY_STATISTICS_PROJECTION.into(),
            expected,
            actual,
        })
    }
}
