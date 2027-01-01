use super::super::RuntimeBrowserTools;
use async_trait::async_trait;
use colossus_browser::BrowserError;
use colossus_browser_presentation::{
    Configure, Lease, PageState, PresentationClient, PresentationError,
};
use colossus_contracts::{
    BrowserControlLease, BrowserSessionBinding, BrowserSessionId, BrowserTarget, BrowserUrl,
};
use colossus_ports::{BrowserDriver, BrowserDriverError, BrowserDriverOpenRequest, RunControl};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;

/// Private presentation selected by the verified process supervisor, never a renderer.
#[async_trait]
pub trait RuntimeBrowserPresenter: Send + Sync {
    /// Original host network deadline, when the supervised platform has one.
    /// This is native composition metadata; a viewer cannot renew it.
    async fn expires_at(
        &self,
        _request: &BrowserDriverOpenRequest,
    ) -> Result<Option<std::time::Instant>, BrowserDriverError> {
        Ok(None)
    }
    /// Acquire the original dedicated host's private presentation channel.
    async fn acquire(
        &self,
        request: &BrowserDriverOpenRequest,
    ) -> Result<(PresentationClient, [u8; 32]), BrowserDriverError>;
}

#[cfg(target_os = "linux")]
#[async_trait]
impl RuntimeBrowserPresenter for colossus_sandbox::OciBrowserSupervisor {
    async fn acquire(
        &self,
        request: &BrowserDriverOpenRequest,
    ) -> Result<(PresentationClient, [u8; 32]), BrowserDriverError> {
        self.presentation(request).await
    }
}
#[cfg(windows)]
#[async_trait]
impl RuntimeBrowserPresenter for colossus_sandbox::WindowsBrowserSupervisor {
    async fn expires_at(
        &self,
        request: &BrowserDriverOpenRequest,
    ) -> Result<Option<std::time::Instant>, BrowserDriverError> {
        self.presentation_expires_at(request).await.map(Some)
    }
    async fn acquire(
        &self,
        request: &BrowserDriverOpenRequest,
    ) -> Result<(PresentationClient, [u8; 32]), BrowserDriverError> {
        self.presentation(request).await
    }
}

#[cfg(all(
    target_os = "macos",
    debug_assertions,
    feature = "macos-browser-host-acceptance"
))]
#[async_trait]
impl RuntimeBrowserPresenter for colossus_sandbox::MacosBrowserSupervisor {
    async fn acquire(
        &self,
        request: &BrowserDriverOpenRequest,
    ) -> Result<(PresentationClient, [u8; 32]), BrowserDriverError> {
        self.presentation(request).await
    }
}

/// Categorical native errors contain no page, private protocol or certificate data.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum RuntimeNativeBrowserError {
    /// Verified Embedded host and private presenter are absent.
    #[error("native browser unavailable")]
    Unavailable,
    /// Sealed application, conversation, run or destination authority was rejected.
    #[error("native browser authority denied")]
    Denied,
    /// Target, ownership or authenticated presentation lease changed.
    #[error("native browser state is stale")]
    Stale,
    /// Another operation owns this context.
    #[error("native browser busy")]
    Busy,
    /// Bounded dimensions or resource limits were rejected before effect.
    #[error("native browser bounds exceeded")]
    LimitExceeded,
    /// Native effect or cleanup was not positively acknowledged; never retry automatically.
    #[error("native browser outcome unknown")]
    OutcomeUnknown,
}
impl From<BrowserError> for RuntimeNativeBrowserError {
    fn from(e: BrowserError) -> Self {
        match e {
            BrowserError::Unavailable => Self::Unavailable,
            BrowserError::Busy => Self::Busy,
            BrowserError::LimitExceeded | BrowserError::InvalidArguments => Self::LimitExceeded,
            BrowserError::StaleControl
            | BrowserError::StaleDocument
            | BrowserError::SnapshotRequired => Self::Stale,
            BrowserError::OutcomeUnknown | BrowserError::InvalidEvidence => Self::OutcomeUnknown,
            BrowserError::Driver(e) => e.into(),
            _ => Self::Denied,
        }
    }
}
impl From<BrowserDriverError> for RuntimeNativeBrowserError {
    fn from(e: BrowserDriverError) -> Self {
        match e {
            BrowserDriverError::Unavailable | BrowserDriverError::Unsupported => Self::Unavailable,
            BrowserDriverError::Stale => Self::Stale,
            BrowserDriverError::LimitExceeded => Self::LimitExceeded,
            BrowserDriverError::OutcomeUnknown => Self::OutcomeUnknown,
            _ => Self::Denied,
        }
    }
}
impl From<PresentationError> for RuntimeNativeBrowserError {
    fn from(e: PresentationError) -> Self {
        match e {
            PresentationError::OutcomeUnknown => Self::OutcomeUnknown,
            PresentationError::LimitExceeded | PresentationError::Invalid => Self::LimitExceeded,
            _ => Self::Stale,
        }
    }
}

/// Sealed native-bootstrap role, bound to one runtime and Desktop instance.
/// Native composition must revoke its independent credential on channel loss.
#[derive(Clone)]
pub struct RuntimeNativeBrowserAuthority {
    pub(in crate::browser_tools) runtime_id: String,
    pub(in crate::browser_tools) application_id: String,
    pub(in crate::browser_tools) instance: Uuid,
}

/// Bounded user request. All ownership is derived from the sealed native role.
pub struct NativeBrowserOpenRequest {
    /// Existing canonical application conversation, or create a fresh owned conversation.
    pub conversation_id: Option<String>,
    /// Initial destination; the native envelope is this exact origin.
    pub url: BrowserUrl,
    /// Logical viewport width.
    pub width: u32,
    /// Logical viewport height.
    pub height: u32,
    /// Device scale times one thousand.
    pub scale_milli: u32,
    /// Positive presentation generation.
    pub viewport_generation: u64,
    /// Visibility heartbeat, at most 1500ms.
    pub lease_ms: u16,
}

/// Native-only shared session handle; secrets and process identifiers have no serialization.
#[derive(Clone)]
pub struct RuntimeNativeBrowserSession {
    pub(in crate::browser_tools) entry: Arc<Entry>,
    pub(in crate::browser_tools) client: PresentationClient,
    pub(in crate::browser_tools) digest: [u8; 32],
    pub(in crate::browser_tools) session_id: BrowserSessionId,
}

#[derive(Clone, Copy)]
enum ObservationRejection {
    MissingRequest,
    InvalidUrl,
    Origin,
    Closed,
    Fenced,
    Lease,
    AgentTarget,
    HumanTarget,
    MissingConfiguration,
}

impl RuntimeNativeBrowserSession {
    /// Whether the original network authority reached its immutable deadline.
    /// This receipt remains readable after owned host cleanup for native UI recovery.
    pub fn is_expired(&self) -> Result<bool, RuntimeNativeBrowserError> {
        Ok(self
            .entry
            .view
            .lock()
            .map_err(|_| RuntimeNativeBrowserError::OutcomeUnknown)?
            .expires_at
            .is_some_and(|deadline| std::time::Instant::now() >= deadline))
    }
    /// Exact admitted opaque session.
    pub fn session_id(&self) -> &BrowserSessionId {
        &self.session_id
    }
    /// Canonical application-owned conversation created or verified at admission.
    pub fn conversation_id(&self) -> &str {
        &self.entry.conversation_id
    }
    /// Retained private presentation client for the trusted native relay.
    pub fn presentation(&self) -> PresentationClient {
        self.client.clone()
    }
    /// Exact authenticated native enrollment digest.
    pub fn enrollment_digest(&self) -> [u8; 32] {
        self.digest
    }
    /// Positive full-cleanup receipt; an uncertain close remains false.
    pub fn is_closed(&self) -> Result<bool, RuntimeNativeBrowserError> {
        Ok(self
            .entry
            .view
            .lock()
            .map_err(|_| RuntimeNativeBrowserError::OutcomeUnknown)?
            .retired)
    }
    /// Current authoritative viewport plan; closed or uncertain contexts fail closed.
    pub fn configure(&self) -> Result<Configure, RuntimeNativeBrowserError> {
        let state = self
            .entry
            .view
            .lock()
            .map_err(|_| RuntimeNativeBrowserError::OutcomeUnknown)?;
        if state.closed || state.fenced && state.agent_generation.is_none() {
            return Err(RuntimeNativeBrowserError::Stale);
        }
        state
            .configure
            .clone()
            .ok_or(RuntimeNativeBrowserError::Stale)
    }
    /// Redeem the exact private native lease acknowledged during Core handoff.
    ///
    /// Native relay composition may bind its outer frame codec once without
    /// sending the same Configure to Chromium again. No wire request supplies
    /// a lease or acknowledgement. Wrong plans preserve the pending receipt;
    /// success consumes it and later repeats cannot reset a codec.
    pub fn take_handoff_presentation_lease(
        &self,
        config: &Configure,
    ) -> Result<Option<Lease>, RuntimeNativeBrowserError> {
        config.validate()?;
        let mut state = self
            .entry
            .view
            .lock()
            .map_err(|_| RuntimeNativeBrowserError::OutcomeUnknown)?;
        if state.closed
            || state.retired
            || state.configure.as_ref() != Some(config)
            || state.agent_generation != Some(config.control_generation)
        {
            return Err(RuntimeNativeBrowserError::Stale);
        }
        let Some((expected, lease)) = &state.handoff_relay_lease else {
            return Ok(None);
        };
        if expected != config || state.lease != Some(*lease) || !config.accepts(*lease) {
            return Err(RuntimeNativeBrowserError::Stale);
        }
        Ok(state.handoff_relay_lease.take().map(|(_, lease)| lease))
    }
    /// Register only an actual authenticated Configure acknowledgement from this client.
    /// Worker composition calls this after its native relay receives Configured.
    pub fn confirm_presentation_lease(
        &self,
        config: &Configure,
        lease: Lease,
    ) -> Result<(), RuntimeNativeBrowserError> {
        config.validate()?;
        lease.validate()?;
        let mut state = self
            .entry
            .view
            .lock()
            .map_err(|_| RuntimeNativeBrowserError::OutcomeUnknown)?;
        // A resumed run can already have navigated or selected another tab by
        // the time Desktop reattaches. Its old viewport cannot authenticate an
        // Observe under the new writer; the new native Configure receipt must
        // instead match the exact target already accepted by Core.
        let new_writer = state.agent_generation == Some(config.control_generation)
            && state.agent_target.as_ref() == Some(&config.target)
            && state
                .lease
                .is_some_and(|old| old.control_generation < config.control_generation);
        let retarget = new_writer
            || state
                .retarget_lease
                .as_ref()
                .is_some_and(|(prior, target)| {
                    state.lease == Some(*prior) && target == &config.target
                });
        if state.closed
            || state.fenced && state.agent_generation.is_none()
            || config.session != self.session_id
            || !config.accepts(lease)
            || config.control_generation != state.agent_generation.unwrap_or(0)
            || state.lease.is_some_and(|old| {
                config.viewport_generation <= old.viewport_generation
                    || lease.tab != old.tab && !retarget
                    || lease.session_generation != old.session_generation
                    || lease.document_generation < old.document_generation && !retarget
            })
        {
            return Err(RuntimeNativeBrowserError::Stale);
        }
        let expected = state
            .configure
            .as_ref()
            .ok_or(RuntimeNativeBrowserError::Stale)?;
        if config.target != expected.target && !new_writer
            || config.viewport_generation < expected.viewport_generation
        {
            return Err(RuntimeNativeBrowserError::Stale);
        }
        state.configure = Some(config.clone());
        state.lease = Some(lease);
        state.leased_target = Some(config.target.clone());
        state.retarget_lease = None;
        state.handoff_relay_lease = None;
        Ok(())
    }

    /// Adopt authenticated Observe metadata from this same retained client.
    /// Core keeps its original document until the irreversible handoff transaction.
    pub fn confirm_presentation_state(
        &self,
        prior: Lease,
        page: &PageState,
    ) -> Result<(), RuntimeNativeBrowserError> {
        page.validate()?;
        let request = self
            .entry
            .request
            .lock()
            .map_err(|_| RuntimeNativeBrowserError::OutcomeUnknown)?;
        let original = request
            .as_ref()
            .ok_or_else(|| self.observation_stale(ObservationRejection::MissingRequest))?;
        let url = BrowserUrl::parse(&page.url)
            .map_err(|_| self.observation_stale(ObservationRejection::InvalidUrl))?;
        if !url.origin().admitted_by(
            &original.options.allowed_origins,
            original.options.public_web,
        ) {
            return Err(self.observation_stale(ObservationRejection::Origin));
        }
        let mut state = self
            .entry
            .view
            .lock()
            .map_err(|_| RuntimeNativeBrowserError::OutcomeUnknown)?;
        let rejection = if state.closed {
            Some(ObservationRejection::Closed)
        } else if state.fenced && state.agent_generation.is_none() {
            Some(ObservationRejection::Fenced)
        } else if state.lease != Some(prior) {
            Some(ObservationRejection::Lease)
        } else {
            None
        };
        if let Some(reason) = rejection {
            drop(state);
            return Err(self.observation_stale(reason));
        }
        if let Some(expected) = &state.agent_target {
            if expected != &page.target {
                drop(state);
                return Err(self.observation_stale(ObservationRejection::AgentTarget));
            }
            if state
                .leased_target
                .as_ref()
                .is_some_and(|old| old.tab_id != page.target.tab_id)
            {
                state.retarget_lease = Some((prior, page.target.clone()));
            } else {
                state.retarget_lease = None;
            }
        } else if page.target.tab_id != original.tab_id || state.agent_generation.is_some() {
            drop(state);
            return Err(self.observation_stale(ObservationRejection::HumanTarget));
        }
        let Some(configure) = state.configure.as_mut() else {
            drop(state);
            return Err(self.observation_stale(ObservationRejection::MissingConfiguration));
        };
        configure.target = page.target.clone();
        Ok(())
    }

    fn observation_stale(&self, reason: ObservationRejection) -> RuntimeNativeBrowserError {
        #[cfg(all(windows, debug_assertions))]
        if let Ok(mut state) = self.entry.view.lock() {
            let bit = 1_u16 << reason as u8;
            if state.observation_diagnostics & bit == 0 {
                state.observation_diagnostics |= bit;
                let category = match reason {
                    ObservationRejection::MissingRequest => "missing_request",
                    ObservationRejection::InvalidUrl => "invalid_page_url",
                    ObservationRejection::Origin => "origin_not_admitted",
                    ObservationRejection::Closed => "closed",
                    ObservationRejection::Fenced => "fenced_without_agent",
                    ObservationRejection::Lease => "lease_mismatch",
                    ObservationRejection::AgentTarget => "agent_target_mismatch",
                    ObservationRejection::HumanTarget => "human_target_mismatch",
                    ObservationRejection::MissingConfiguration => "missing_configuration",
                };
                eprintln!("EVIDENCE native-runtime-observe rejected={category}");
            }
        }
        #[cfg(not(all(windows, debug_assertions)))]
        let _ = reason;
        RuntimeNativeBrowserError::Stale
    }
}

/// Authoritative transfer result for reconfiguring the same native GUI relay read-only.
pub struct RuntimeNativeBrowserGranted {
    /// Core's active single-writer grant.
    pub control: BrowserControlLease,
    /// Next viewport generation; native post-transfer configuration was already acknowledged.
    pub configure: Configure,
    /// Existing authenticated native enrollment.
    pub enrollment_digest: [u8; 32],
}
impl RuntimeNativeBrowserGranted {
    /// Actual Core grant selected by the authenticated run transaction.
    pub fn lease(&self) -> &BrowserControlLease {
        &self.control
    }
    /// Next read-only viewport plan for the same retained relay.
    pub fn configure(&self) -> &Configure {
        &self.configure
    }
    /// Exact native enrollment digest, unchanged by transfer.
    pub fn enrollment_digest(&self) -> [u8; 32] {
        self.enrollment_digest
    }
}

pub(in crate::browser_tools) struct NativeState {
    pub(in crate::browser_tools) driver: Arc<dyn BrowserDriver>,
    pub(in crate::browser_tools) presenter: Option<Arc<dyn RuntimeBrowserPresenter>>,
    pub(in crate::browser_tools) entries: Mutex<BTreeMap<Uuid, Arc<Entry>>>,
    pub(in crate::browser_tools) current: Mutex<Option<Arc<Entry>>>,
    pub(in crate::browser_tools) agent_requests:
        Mutex<BTreeMap<BrowserSessionId, BrowserDriverOpenRequest>>,
    pub(in crate::browser_tools) agent_generations: Mutex<BTreeMap<BrowserSessionId, u64>>,
    pub(in crate::browser_tools) identity_attempts:
        Mutex<BTreeMap<BrowserSessionId, colossus_browser_presentation::ClientIdentityKey>>,
    pub(in crate::browser_tools) opening: AsyncMutex<()>,
    pub(in crate::browser_tools) stopped: AtomicBool,
}
impl NativeState {
    pub(in crate::browser_tools) fn new(
        driver: Arc<dyn BrowserDriver>,
        presenter: Option<Arc<dyn RuntimeBrowserPresenter>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            driver,
            presenter,
            entries: Mutex::new(BTreeMap::new()),
            current: Mutex::new(None),
            agent_requests: Mutex::new(BTreeMap::new()),
            agent_generations: Mutex::new(BTreeMap::new()),
            identity_attempts: Mutex::new(BTreeMap::new()),
            opening: AsyncMutex::new(()),
            stopped: AtomicBool::new(false),
        })
    }
    pub(in crate::browser_tools) fn active(&self) -> bool {
        self.entries
            .lock()
            .map_or(true, |entries| !entries.is_empty())
    }
    pub(in crate::browser_tools) fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        if let Ok(entries) = self.entries.lock() {
            for entry in entries.values() {
                super::lifecycle::fence_entry(entry);
            }
        }
    }
}
pub(in crate::browser_tools) struct Entry {
    pub(in crate::browser_tools) id: Uuid,
    pub(in crate::browser_tools) instance: Uuid,
    pub(in crate::browser_tools) binding: BrowserSessionBinding,
    pub(in crate::browser_tools) conversation_id: String,
    pub(in crate::browser_tools) request: Mutex<Option<BrowserDriverOpenRequest>>,
    pub(in crate::browser_tools) control: RunControl,
    pub(in crate::browser_tools) operation: AsyncMutex<()>,
    pub(in crate::browser_tools) view: Mutex<View>,
}
#[derive(Default)]
pub(in crate::browser_tools) struct View {
    #[cfg(all(windows, debug_assertions))]
    pub(in crate::browser_tools) observation_diagnostics: u16,
    pub(in crate::browser_tools) expires_at: Option<std::time::Instant>,
    pub(in crate::browser_tools) configure: Option<Configure>,
    pub(in crate::browser_tools) lease: Option<Lease>,
    pub(in crate::browser_tools) handoff_relay_lease: Option<(Configure, Lease)>,
    pub(in crate::browser_tools) leased_target: Option<BrowserTarget>,
    pub(in crate::browser_tools) agent_target: Option<BrowserTarget>,
    pub(in crate::browser_tools) retarget_lease: Option<(Lease, BrowserTarget)>,
    pub(in crate::browser_tools) client: Option<PresentationClient>,
    pub(in crate::browser_tools) digest: Option<[u8; 32]>,
    pub(in crate::browser_tools) fenced: bool,
    pub(in crate::browser_tools) closed: bool,
    pub(in crate::browser_tools) retired: bool,
    #[cfg(any(
        windows,
        all(target_os = "macos", feature = "macos-browser-functional-preview")
    ))]
    pub(in crate::browser_tools) viewer_detached: bool,
    pub(in crate::browser_tools) agent_generation: Option<u64>,
}
pub(in crate::browser_tools) fn target(request: &BrowserDriverOpenRequest) -> BrowserTarget {
    BrowserTarget {
        tab_id: request.tab_id.clone(),
        document_id: request.document_id.clone(),
    }
}
pub(in crate::browser_tools) fn authority(
    service: &RuntimeBrowserTools,
    role: &RuntimeNativeBrowserAuthority,
) -> Result<(), RuntimeNativeBrowserError> {
    service
        .identity
        .revalidate()
        .map_err(|_| RuntimeNativeBrowserError::Denied)?;
    if role.runtime_id != service.runtime_id
        || role.application_id.is_empty()
        || role.instance.is_nil()
    {
        Err(RuntimeNativeBrowserError::Denied)
    } else {
        Ok(())
    }
}
