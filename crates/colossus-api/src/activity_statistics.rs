use crate::{
    ApiResult, TokenUsage,
    validation::{MAX_IDENTIFIER_BYTES, token},
};
use serde::{Deserialize, Serialize};

/// Authenticated discovery for caller-visible session statistics.
pub const SESSION_ACTIVITY_STATISTICS_CAPABILITY: &str = "sessions.activity_statistics";

/// Authenticated discovery for supervised local workspace statistics.
pub const WORKSPACE_ACTIVITY_STATISTICS_CAPABILITY: &str = "workspace.activity_statistics";

/// Select one visible session or the supervised local workspace.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActivityStatisticsRequest {
    /// A visible run binding selects its session. Absence requests workspace totals.
    pub source_run_id: Option<String>,
}

impl ActivityStatisticsRequest {
    /// Validate the optional run binding without treating an empty ID as workspace scope.
    pub fn validate(&self) -> ApiResult<()> {
        if let Some(run_id) = &self.source_run_id {
            token(run_id, "source_run_id", MAX_IDENTIFIER_BYTES)?;
        }
        Ok(())
    }
}

/// Canonical activity counters and the coverage of the underlying projection.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActivityStatistics {
    /// Durable sessions in scope, including archives.
    pub session_count: u64,
    /// Canonically started agent runs.
    pub run_count: u64,
    /// Runs with at least one reported usage observation.
    pub usage_run_count: u64,
    /// Number of valid provider usage reports.
    pub usage_report_count: u64,
    /// Provider-reported counts. Omitted when unavailable, including overflow.
    pub usage: Option<TokenUsage>,
    /// Runs with a trustworthy measured elapsed duration.
    pub timed_run_count: u64,
    /// Sum of measured elapsed run durations, including waits.
    pub run_time_ms: Option<u64>,
    /// Whether the reported counters cover the observed journal head.
    pub caught_up: bool,
}
