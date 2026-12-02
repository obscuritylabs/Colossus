use crate::Runtime;
use colossus_api::{
    ApiError, ApiResult, CallerContext, ListThreadsRequest, ListThreadsResponse,
    THREAD_CATALOG_PROJECTION, ThreadCatalog, ThreadCatalogReader, scopes,
};
use colossus_ports::{ProjectionStore, StoreError};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

// Only a small, freshly committed tail belongs on the first-page critical path.
const FOREGROUND_EVENTS: usize = 32;
const BACKGROUND_EVENTS: usize = 128;

pub(super) struct RuntimeThreadCatalog {
    index: Arc<ThreadCatalog>,
    store: Arc<dyn ProjectionStore>,
    rebuilding: AtomicBool,
    last_failure: Mutex<Option<CatchUpFailure>>,
}

struct CatchUpFailure {
    position: Option<u64>,
    error: StoreError,
}

impl RuntimeThreadCatalog {
    pub(super) fn new(index: Arc<ThreadCatalog>, store: Arc<dyn ProjectionStore>) -> Self {
        Self {
            index,
            store,
            rebuilding: AtomicBool::new(false),
            last_failure: Mutex::new(None),
        }
    }
}

impl Runtime {
    fn advance_thread_catalog(&self, limit: usize) -> Result<bool, StoreError> {
        if self.journal.is_recovery_mode() {
            return Err(StoreError::RecoveryMode);
        }
        let report = self
            .projections
            .drain_selected(limit, 1, |name| name == THREAD_CATALOG_PROJECTION)?;
        Ok(report.projections.iter().all(|projection| projection.ready))
    }

    /// Catch up a previously unopened thread index without delaying sidecar authentication.
    /// Each batch releases the projection worker and the runtime's writer lease can close
    /// between batches when the owning host has gone away.
    pub fn schedule_thread_catalog_catch_up(self: &Arc<Self>) {
        if self.thread_catalog.rebuilding.swap(true, Ordering::AcqRel) {
            return;
        }
        let runtime = Arc::downgrade(self);
        tokio::task::spawn_blocking(move || {
            while let Some(runtime) = runtime.upgrade() {
                match runtime.advance_thread_catalog(BACKGROUND_EVENTS) {
                    Ok(false) => {}
                    complete => {
                        let failure = complete.err().map(|error| {
                            tracing::warn!(%error, "thread catalog catch-up failed");
                            let position = runtime
                                .thread_catalog
                                .store
                                .position(THREAD_CATALOG_PROJECTION)
                                .ok();
                            CatchUpFailure { position, error }
                        });
                        *runtime
                            .thread_catalog
                            .last_failure
                            .lock()
                            .unwrap_or_else(|error| error.into_inner()) = failure;
                        runtime
                            .thread_catalog
                            .rebuilding
                            .store(false, Ordering::Release);
                        break;
                    }
                }
                drop(runtime);
                std::thread::yield_now();
            }
        });
    }
}

impl ThreadCatalogReader for Runtime {
    fn run_index_versions(
        &self,
        caller: &CallerContext,
        session: &str,
        before: Option<u64>,
        limit: usize,
    ) -> ApiResult<Option<Vec<u64>>> {
        caller.require_scope(scopes::RUNS_READ)?;
        self.projections
            .read_without_reset(|| {
                if self.journal.is_recovery_mode()
                    || self
                        .thread_catalog
                        .store
                        .position(THREAD_CATALOG_PROJECTION)?
                        < self.journal.head()?.0
                {
                    return Ok(None);
                }
                self.thread_catalog
                    .index
                    .member_versions(
                        self.thread_catalog.store.as_ref(),
                        caller.principal().application_id(),
                        session,
                        before,
                        limit,
                    )
                    .map(Some)
            })
            .map_err(|error| ApiError::from_store(&error, caller.request_id()))
    }

    fn list_threads(
        &self,
        caller: &CallerContext,
        request: &ListThreadsRequest,
    ) -> ApiResult<ListThreadsResponse> {
        caller.require_scope(scopes::RUNS_READ)?;
        request
            .validate()
            .map_err(|error| error.with_correlation_id(caller.request_id().clone()))?;
        let storage_error = |error: StoreError| ApiError::from_store(&error, caller.request_id());
        if self.journal.is_recovery_mode() {
            return Err(storage_error(StoreError::RecoveryMode));
        }
        let head = self.journal.head().map_err(storage_error)?.0;
        let position = self
            .thread_catalog
            .store
            .position(THREAD_CATALOG_PROJECTION)
            .map_err(storage_error)?;
        let rebuilding =
            || ApiError::thread_index_rebuilding().with_correlation_id(caller.request_id().clone());
        if position < head {
            if head - position > FOREGROUND_EVENTS as u64 {
                // Deliver the worker's error before another request attempts the same batch.
                if let Some(failure) = self
                    .thread_catalog
                    .last_failure
                    .lock()
                    .unwrap_or_else(|error| error.into_inner())
                    .take()
                    .filter(|failure| {
                        failure
                            .position
                            .is_none_or(|failed_at| failed_at == position)
                    })
                {
                    return Err(storage_error(failure.error));
                }
                return Err(rebuilding());
            }
            self.advance_thread_catalog(FOREGROUND_EVENTS)
                .map_err(storage_error)?;
        }
        self.projections
            .read_without_reset(|| {
                if self
                    .thread_catalog
                    .store
                    .position(THREAD_CATALOG_PROJECTION)?
                    < head
                {
                    return Ok(Err(rebuilding()));
                }
                Ok(self.thread_catalog.index.read_page(
                    self.thread_catalog.store.as_ref(),
                    caller,
                    request,
                ))
            })
            .map_err(storage_error)?
    }
}
