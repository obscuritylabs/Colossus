//! Safe provider transport progress released independently of model output.

use serde::{Deserialize, Serialize};

/// Current stage of bounded automatic provider recovery.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderRetryState {
    /// Waiting until the next permitted request attempt.
    Backoff,
    /// The next request is being dispatched.
    Retrying,
    /// The provider accepted the request again.
    Recovered,
}

/// Credential-free progress for one confirmed transient HTTP response.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderRetry {
    /// One-based retry number, excluding the original request.
    pub attempt: u32,
    /// Maximum number of retries for the request.
    pub max_retries: u32,
    /// Confirmed transient upstream status.
    pub http_status: u32,
    /// Current recovery stage.
    pub state: ProviderRetryState,
    /// UTC RFC3339 backoff deadline; present only while waiting.
    pub retry_at: Option<String>,
}

impl ProviderRetry {
    /// Retry allowance for new provider requests.
    pub const MAX_RETRIES: u32 = 10;

    /// Valid progress counters for current requests and replayed five-retry requests.
    #[must_use]
    pub const fn supports_attempt(attempt: u32, max_retries: u32) -> bool {
        matches!(max_retries, 5 | Self::MAX_RETRIES) && attempt > 0 && attempt <= max_retries
    }

    /// Confirmed upstream statuses eligible for bounded retry before model output.
    #[must_use]
    pub const fn supports_http_status(status: u32) -> bool {
        matches!(status, 500 | 502..=504)
    }
}
