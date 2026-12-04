use colossus_contracts::ProviderRetry;
use std::time::Duration;

/// Retry only confirmed transient HTTP responses, before any model output is read.
pub(super) fn retry_delay(
    status: u16,
    retries: u32,
    retry_after_ms: Option<u64>,
) -> Option<Duration> {
    if !ProviderRetry::supports_http_status(u32::from(status))
        || retries >= ProviderRetry::MAX_RETRIES
    {
        return None;
    }
    let backoff = Duration::from_secs((1_u64 << retries).min(16));
    Some(backoff.max(Duration::from_millis(retry_after_ms.unwrap_or(0))))
}
