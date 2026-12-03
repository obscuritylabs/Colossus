//! Compact rows returned by indexed, caller-owned thread discovery.

use crate::{PageRequest, PageResponse, RunMode, RunStatus};

/// Request for a keyset page of caller-owned threads.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
#[cfg_attr(
    feature = "serialization",
    derive(serde::Serialize, serde::Deserialize)
)]
#[cfg_attr(feature = "serialization", serde(deny_unknown_fields))]
pub struct ListThreadsRequest {
    /// Up to 100 distinct threads; omission selects the default of 100.
    pub page: Option<PageRequest>,
    /// Include archived threads along with active threads.
    pub include_archived: bool,
}

#[cfg(any(feature = "daemon", feature = "embedded"))]
impl ListThreadsRequest {
    pub(crate) fn into_core(self) -> crate::ApiResult<colossus_api::ListThreadsRequest> {
        let page = self.page.unwrap_or(PageRequest {
            page_size: 0,
            page_token: String::new(),
        });
        let request = colossus_api::ListThreadsRequest {
            page_size: page.page_size,
            page_token: (!page.page_token.is_empty()).then_some(page.page_token),
            include_archived: self.include_archived,
        };
        request.validate()?;
        Ok(request)
    }
}

/// Compact thread metadata. Use `get_run` to read the representative run.
/// Both timestamps use UTC RFC3339 with zero, three, six, or nine fractional digits.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(
    feature = "serialization",
    derive(serde::Serialize, serde::Deserialize)
)]
#[cfg_attr(feature = "serialization", serde(deny_unknown_fields))]
pub struct ThreadSummary {
    /// Stable caller-owned thread.
    pub session_id: String,
    /// Representative run to open.
    pub latest_run_id: String,
    /// Released display title.
    pub title: String,
    /// Canonical title revision, or zero for the opening title.
    pub title_revision: u64,
    /// Logical role of the representative run.
    pub role: String,
    /// Execution mode of the representative run.
    pub mode: RunMode,
    /// Current lifecycle state of the representative run.
    pub status: RunStatus,
    /// UTC RFC3339 time the representative run was created.
    pub created_at: String,
    /// UTC RFC3339 latest activity time.
    pub updated_at: String,
    /// Latest released sequence for the representative run.
    pub last_sequence: u64,
    /// Number of unanswered interactions on the representative run.
    pub pending_interaction_count: u32,
    /// Opaque concurrency token of the representative run.
    pub etag: String,
    /// Whether the thread has been archived.
    pub archived: bool,
}

/// A page of distinct threads from newest to oldest activity.
#[derive(Clone, Debug, Eq, PartialEq)]
#[cfg_attr(
    feature = "serialization",
    derive(serde::Serialize, serde::Deserialize)
)]
#[cfg_attr(feature = "serialization", serde(deny_unknown_fields))]
pub struct ListThreadsResponse {
    /// Compact discovery rows.
    pub threads: Vec<ThreadSummary>,
    /// Continuation token, empty at the end.
    pub page: Option<PageResponse>,
}
