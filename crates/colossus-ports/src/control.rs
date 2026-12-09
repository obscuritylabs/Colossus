use super::*;

use std::sync::atomic::AtomicU8;

const CANCEL: u8 = 1;
const INTERRUPT: u8 = 2;

/// Cloneable, monotonic stop signal and caller restrictions for a single run.
#[derive(Clone, Default)]
pub struct RunControl {
    shared: Arc<RunStopState>,
    allows_interrupt: bool,
    tools_paused: bool,
}

#[derive(Default)]
struct RunStopState {
    stage: AtomicU8,
    interrupted: tokio::sync::Notify,
}

impl RunControl {
    /// Restrict this turn to tool-free inference even if a recovery hold clears.
    #[must_use]
    pub const fn with_tools_paused(mut self) -> Self {
        self.tools_paused = true;
        self
    }

    /// Whether the operator opted to send this turn with tools paused.
    pub const fn tools_paused(&self) -> bool {
        self.tools_paused
    }

    /// Create a control for an attached native run that can interrupt active effects.
    pub fn interruptible() -> Self {
        Self {
            allows_interrupt: true,
            ..Self::default()
        }
    }

    /// Whether this operation supports interruption in addition to cooperative stop.
    pub const fn allows_interrupt(&self) -> bool {
        self.allows_interrupt
    }

    /// Check whether a completion belongs to this operation's stop signal.
    #[must_use]
    pub fn same_run(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.shared, &other.shared)
    }

    /// Request cancellation at the next safe application boundary.
    pub fn cancel(&self) {
        self.shared.stage.fetch_max(CANCEL, Ordering::AcqRel);
    }

    /// Request interruption while preserving the runtime's settlement obligations.
    /// Controls without escalation support keep cooperative cancellation.
    pub fn interrupt(&self) {
        if self.allows_interrupt {
            if self.shared.stage.fetch_max(INTERRUPT, Ordering::AcqRel) < INTERRUPT {
                self.shared.interrupted.notify_waiters();
            }
        } else {
            self.cancel();
        }
    }

    /// Return whether cancellation or interruption has been requested.
    pub fn is_cancelled(&self) -> bool {
        self.shared.stage.load(Ordering::Acquire) >= CANCEL
    }

    /// Return whether interruption of an active effect has been requested.
    pub fn is_interrupted(&self) -> bool {
        self.shared.stage.load(Ordering::Acquire) == INTERRUPT
    }

    /// Wait for an escalation. Existing signals also wake a newly registered waiter.
    pub async fn interrupted(&self) {
        let notification = self.shared.interrupted.notified();
        if !self.is_interrupted() {
            notification.await;
        }
    }
}

/// Journal and repository failure.
#[derive(Debug, Error)]
pub enum StoreError {
    /// The expected stream version did not match the durable version.
    #[error(
        "optimistic concurrency conflict for {stream_id}: expected {expected}, actual {actual}"
    )]
    Conflict {
        /// Aggregate stream identifier.
        stream_id: String,
        /// Caller expectation.
        expected: u64,
        /// Durable version.
        actual: u64,
    },
    /// Journal verification failed and the runtime must recover read-only.
    #[error("journal verification failed: {0}")]
    Verification(String),
    /// Requested record does not exist.
    #[error("not found: {0}")]
    NotFound(String),
    /// The configured key is absent or invalid.
    #[error("key unavailable: {0}")]
    KeyUnavailable(String),
    /// Another live runtime owns the canonical single-writer lease.
    #[error("runtime writer lease is already held")]
    WriterLeaseHeld,
    /// The configured workspace pathname no longer names the directory whose
    /// identity was captured by the trusted host or running runtime.
    #[error("workspace identity changed")]
    WorkspaceIdentityChanged,
    /// Adapter-specific failure with secrets removed.
    #[error("storage adapter failure: {0}")]
    Adapter(String),
    /// An external mutation may have occurred and must not be retried automatically.
    #[error("external storage outcome is unknown: {0}")]
    OutcomeUnknown(String),
    /// Writes are disabled because startup verification failed.
    #[error("runtime is in read-only recovery mode")]
    RecoveryMode,
}

/// Provider-turn failure classification preserved across the application port.
#[derive(Debug, Error)]
pub enum ModelProviderError {
    /// A protected Messages continuation cannot use the selected setup.
    #[error(
        "Messages continuation requires its original provider route, reasoning effort and authorized tool schemas"
    )]
    ReplaySetupChanged(colossus_contracts::ReplaySetupChange),
    /// Provider reported a safe, categorized terminal rejection.
    #[error(transparent)]
    Rejected(colossus_contracts::ProviderFailure),
    /// Profile or request configuration is invalid.
    #[error("provider configuration failed: {0}")]
    Configuration(String),
    /// A bounded correction turn may safely be attempted.
    #[error("recoverable provider failure {code}: {message}")]
    Recoverable {
        /// Stable machine-readable recovery code.
        code: String,
        /// Bounded safe diagnostic.
        message: String,
        /// HTTP response status when the failure came from a provider response.
        http_status: Option<u16>,
        /// Bounded provider retry lower bound when supplied.
        retry_after_ms: Option<u64>,
    },
    /// Provider returned a known non-success HTTP response.
    #[error("provider turn failed: {message}")]
    HttpStatus {
        /// HTTP response status.
        status: u16,
        /// Bounded safe diagnostic without response headers or body.
        message: String,
    },
    /// An explicitly requested local diagnostic captured a non-success HTTP response.
    ///
    /// The display text remains body-free so durable errors and ordinary observers cannot
    /// disclose the diagnostic accidentally. Trusted local interfaces may inspect the typed
    /// value after the run has terminated.
    #[error("provider turn failed: {}", response_diagnostic_message(.failure, .diagnostic))]
    ResponseDiagnostic {
        /// Safe classification of the explicitly released diagnostic, when recognized.
        failure: Option<colossus_contracts::ProviderFailure>,
        /// Post-policy, bounded provider request and response evidence.
        diagnostic: Box<ProviderResponseDiagnostic>,
    },
    /// Provider failed with a known terminal outcome.
    #[error("provider turn failed: {0}")]
    Failed(String),
    /// The external outcome cannot be proven and must not be retried.
    #[error("provider outcome is unknown: {0}")]
    OutcomeUnknown(String),
}

fn response_diagnostic_message(
    failure: &Option<colossus_contracts::ProviderFailure>,
    diagnostic: &colossus_contracts::ProviderResponseDiagnostic,
) -> String {
    if let Some(failure) = failure
        && failure.http_status.is_none()
    {
        failure.to_string()
    } else {
        format!("endpoint returned HTTP {}", diagnostic.status)
    }
}

impl ModelProviderError {
    /// Return explicitly released provider response evidence without changing safe error text.
    pub fn response_diagnostic(&self) -> Option<&ProviderResponseDiagnostic> {
        match self {
            Self::ResponseDiagnostic { diagnostic, .. } => Some(diagnostic),
            _ => None,
        }
    }
}

/// Search routing, authorization, transport, or normalization failure.
#[derive(Debug, Error)]
pub enum SearchError {
    /// Search is not configured for the requested logical role.
    #[error("search route unavailable: {0}")]
    Unavailable(String),
    /// Search profile or request configuration is invalid.
    #[error("search configuration failed: {0}")]
    Configuration(String),
    /// Policy or approval denied the search before release.
    #[error("search denied: {0}")]
    Denied(String),
    /// Search failed with a known terminal outcome.
    #[error("search failed: {0}")]
    Failed(String),
    /// A dispatched external search may have consumed provider resources.
    #[error("search outcome is unknown: {0}")]
    OutcomeUnknown(String),
}

/// Tool lookup, validation, policy, or execution failure.
#[derive(Debug, Error)]
pub enum ToolError {
    /// Tool name is absent from the active catalog.
    #[error("unknown tool: {0}")]
    Unknown(String),
    /// Arguments failed the strict registered schema.
    #[error("invalid arguments for {tool}: {message}")]
    InvalidArguments {
        /// Requested tool.
        tool: String,
        /// Bounded validation detail.
        message: String,
    },
    /// Policy or approval denied the effect before execution.
    #[error("tool execution denied: {0}")]
    Denied(String),
    /// Adapter reported a known failure.
    #[error("tool execution failed: {0}")]
    Failed(String),
    /// The isolated Code Mode engine exhausted its finite instruction allowance.
    #[error("code cell compute budget exceeded")]
    CodeComputeBudgetExceeded,
    /// Tool effect may have occurred and cannot be retried implicitly.
    #[error("tool outcome is unknown: {0}")]
    OutcomeUnknown(String),
}

/// Result of full journal verification.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct VerificationReport {
    /// Number of verified records.
    pub event_count: u64,
    /// Highest verified global sequence.
    pub last_sequence: u64,
    /// Hash at the verified chain head.
    pub last_hash: String,
    /// Latest verified checkpoint, if present.
    pub checkpoint: Option<SignedCheckpoint>,
}
