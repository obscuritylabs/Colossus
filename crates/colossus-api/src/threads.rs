//! Bounded owner-scoped discovery of durable public threads.

use crate::{ApiError, ApiErrorReason, ApiResult, RunMode, RunStatus};
use serde::{Deserialize, Serialize};

/// Advertised by services that can list indexed thread summaries.
pub const THREAD_SUMMARIES_CAPABILITY: &str = "agent_runs.thread_summaries.v1";
/// Maximum number of distinct threads per page.
pub const MAX_THREAD_PAGE_SIZE: u32 = 100;

/// Select one page ordered by most recent run activity.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListThreadsRequest {
    /// Maximum threads to return. Zero selects 100.
    pub page_size: u32,
    /// Opaque continuation returned for this caller and archive filter.
    pub page_token: Option<String>,
    /// Include archived threads alongside active threads.
    pub include_archived: bool,
}

impl ListThreadsRequest {
    /// Validate bounded input before reading the index.
    pub fn validate(&self) -> ApiResult<()> {
        if self.page_size > MAX_THREAD_PAGE_SIZE {
            return Err(ApiError::invalid(
                ApiErrorReason::InvalidArgument,
                "page_size",
                "page_size must be at most 100",
            ));
        }
        if self.page_token.as_deref().is_some_and(|token| {
            token.is_empty()
                || token.len() > 512
                || token.trim() != token
                || token.chars().any(char::is_control)
        }) {
            return Err(ApiError::invalid(
                ApiErrorReason::InvalidArgument,
                "page_token",
                "a bounded nonempty thread cursor is required",
            ));
        }
        Ok(())
    }

    /// Effective page size after applying the default and ceiling.
    pub fn bounded_page_size(&self) -> usize {
        let size = if self.page_size == 0 {
            MAX_THREAD_PAGE_SIZE
        } else {
            self.page_size.min(MAX_THREAD_PAGE_SIZE)
        };
        size as usize
    }
}

/// Metadata for a caller-owned thread and its representative run.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThreadSummary {
    /// Stable session identity.
    pub session_id: String,
    /// Caller-owned run to open for detail.
    pub latest_run_id: String,
    /// Released display title.
    pub title: String,
    /// Canonical session-title revision, or zero for the opening title.
    pub title_revision: u64,
    /// Logical role of the representative run.
    pub role: String,
    /// Execution mode of the representative run.
    pub mode: RunMode,
    /// Current lifecycle of the representative run.
    pub status: RunStatus,
    /// UTC RFC3339 allocation time of the representative run.
    pub created_at: String,
    /// UTC RFC3339 latest activity time.
    pub updated_at: String,
    /// Last released sequence of the representative run.
    pub last_sequence: u64,
    /// Number of unanswered interactions on the representative run.
    pub pending_interaction_count: u32,
    /// Opaque concurrency token of the representative run.
    pub etag: String,
    /// Whether the thread is archived.
    pub archived: bool,
}

/// Distinct thread rows with a forward-only continuation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListThreadsResponse {
    /// Threads in decreasing activity order.
    pub threads: Vec<ThreadSummary>,
    /// Cursor for the next page, absent at the end.
    pub next_page_token: Option<String>,
}

/// Compatibility error for backends without indexed thread discovery.
pub fn thread_summaries_unavailable() -> ApiError {
    ApiError::failed_precondition(
        ApiErrorReason::ThreadSummariesUnsupported,
        "indexed thread discovery is unsupported by this backend",
    )
}
