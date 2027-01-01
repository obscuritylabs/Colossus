use super::types::*;
use crate::Runtime;
use colossus_browser::BrowserError;
use colossus_contracts::BrowserSessionId;
use colossus_ports::BrowserDriverError;
use std::sync::Arc;

pub(super) struct WorkerGuard {
    browser: Arc<super::super::RuntimeBrowserTools>,
    entry: Arc<Entry>,
    armed: bool,
}
impl WorkerGuard {
    pub(super) fn new(browser: Arc<super::super::RuntimeBrowserTools>, entry: Arc<Entry>) -> Self {
        Self {
            browser,
            entry,
            armed: true,
        }
    }
    pub(super) fn finish(&mut self) {
        self.armed = false;
    }
}
impl Drop for WorkerGuard {
    fn drop(&mut self) {
        if self.armed {
            fence_entry(&self.entry);
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                let browser = self.browser.clone();
                let entry = self.entry.clone();
                handle.spawn(async move {
                    let _ = close_entry(&browser, &entry).await;
                });
            }
        }
    }
}

pub(in crate::browser_tools) fn entry(
    browser: &super::super::RuntimeBrowserTools,
    role: &RuntimeNativeBrowserAuthority,
    session: &BrowserSessionId,
) -> Result<Arc<Entry>, RuntimeNativeBrowserError> {
    authority(browser, role)?;
    let entries = browser
        .native
        .entries
        .lock()
        .map_err(|_| RuntimeNativeBrowserError::OutcomeUnknown)?;
    entries
        .values()
        .find(|entry| {
            entry.instance == role.instance
                && entry.binding.application_id == role.application_id
                && entry.request.lock().is_ok_and(|request| {
                    request
                        .as_ref()
                        .is_some_and(|request| &request.session_id == session)
                })
        })
        .cloned()
        .ok_or(RuntimeNativeBrowserError::Denied)
}

pub(in crate::browser_tools) fn fence_entry(entry: &Entry) {
    entry.control.cancel();
    let mut view = entry.view.lock().unwrap_or_else(|error| error.into_inner());
    view.fenced = true;
    view.closed = true;
    if let Some(client) = &view.client {
        client.disconnect();
    }
}

pub(in crate::browser_tools) async fn close_entry(
    browser: &super::super::RuntimeBrowserTools,
    entry: &Arc<Entry>,
) -> Result<(), RuntimeNativeBrowserError> {
    fence_entry(entry);
    let _operation = entry.operation.lock().await;
    let original = entry
        .request
        .lock()
        .map_err(|_| RuntimeNativeBrowserError::OutcomeUnknown)?
        .clone();
    {
        let mut view = entry
            .view
            .lock()
            .map_err(|_| RuntimeNativeBrowserError::OutcomeUnknown)?;
        view.fenced = true;
        view.closed = true;
        if let Some(client) = &view.client {
            client.disconnect();
        }
    }
    if let Some(original) = original {
        match browser
            .coordinator
            .close(&entry.binding, &original.session_id)
            .await
        {
            Ok(()) => {}
            Err(BrowserError::NotFound) => {
                browser
                    .native
                    .driver
                    .close_session(&original.session_id)
                    .await?
            }
            Err(error) => return Err(error.into()),
        }
    }
    entry
        .view
        .lock()
        .map_err(|_| RuntimeNativeBrowserError::OutcomeUnknown)?
        .retired = true;
    browser
        .native
        .entries
        .lock()
        .map_err(|_| RuntimeNativeBrowserError::OutcomeUnknown)?
        .remove(&entry.id);
    Ok(())
}

pub(in crate::browser_tools) async fn drain(browser: &super::super::RuntimeBrowserTools) {
    let entries = browser
        .native
        .entries
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .values()
        .cloned()
        .collect::<Vec<_>>();
    for entry in entries {
        let _ = close_entry(browser, &entry).await;
    }
}

/// Propagate only the driver's positive full-cleanup acknowledgment to the exact
/// retained viewers, before explicit tool close forgets the run's session.
pub(in crate::browser_tools) fn retire_closed_session(
    state: &NativeState,
    session: &BrowserSessionId,
) -> Result<(), BrowserDriverError> {
    let mut entries = state
        .entries
        .lock()
        .map_err(|_| BrowserDriverError::OutcomeUnknown)?;
    let mut retired = Vec::new();
    for (id, entry) in entries.iter() {
        if !entry
            .request
            .lock()
            .map_err(|_| BrowserDriverError::OutcomeUnknown)?
            .as_ref()
            .is_some_and(|request| {
                request.session_id == *session && request.binding == entry.binding
            })
        {
            continue;
        }
        let mut view = entry
            .view
            .lock()
            .map_err(|_| BrowserDriverError::OutcomeUnknown)?;
        entry.control.cancel();
        view.fenced = true;
        view.closed = true;
        view.retired = true;
        if let Some(client) = &view.client {
            client.disconnect();
        }
        retired.push(*id);
    }
    for id in retired {
        entries.remove(&id);
    }
    Ok(())
}

/// Retire native viewer metadata only after Core confirms every run-owned host
/// has closed. The SDK's retained session receives the same positive receipt;
/// a stale HWND cannot keep an idle runtime pinned or consume future admissions.
pub(in crate::browser_tools) fn retire_run(
    state: &NativeState,
    run: &super::super::service::BrowserRun,
) {
    let Ok(mut entries) = state.entries.lock() else {
        return;
    };
    entries.retain(|_, entry| {
        if entry.binding != run.actor.binding
            || !entry.request.lock().is_ok_and(|request| {
                request
                    .as_ref()
                    .is_some_and(|request| run.sessions.contains_key(&request.session_id))
            })
        {
            return true;
        }
        let Ok(mut view) = entry.view.lock() else {
            return true;
        };
        entry.control.cancel();
        view.fenced = true;
        view.closed = true;
        view.retired = true;
        if let Some(client) = &view.client {
            client.disconnect();
        }
        false
    });
}

/// Retain the frozen context independently of its completed run's Desktop relay.
pub(in crate::browser_tools) fn suspend_run(
    state: &NativeState,
    run: &super::super::service::BrowserRun,
) {
    let Ok(entries) = state.entries.lock() else {
        return;
    };
    for entry in entries.values() {
        if entry.binding != run.actor.binding
            || !entry.request.lock().is_ok_and(|request| {
                request
                    .as_ref()
                    .is_some_and(|request| run.sessions.contains_key(&request.session_id))
            })
        {
            continue;
        }
        if let Ok(mut view) = entry.view.lock() {
            view.fenced = true;
            #[cfg(any(
                windows,
                all(target_os = "macos", feature = "macos-browser-functional-preview")
            ))]
            {
                view.viewer_detached = true;
            }
        }
    }
}

impl Runtime {
    /// Explicit native user close reaps the entire owned browser context.
    /// The cleanup task survives loss of its caller and retains uncertain ownership.
    pub async fn close_native_browser(
        &self,
        role: &RuntimeNativeBrowserAuthority,
        session: &BrowserSessionId,
    ) -> Result<(), RuntimeNativeBrowserError> {
        let browser = self
            .browser
            .as_ref()
            .ok_or(RuntimeNativeBrowserError::Unavailable)?
            .clone();
        let owned = entry(&browser, role, session)?;
        fence_entry(&owned);
        let (sender, receiver) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let result = close_entry(&browser, &owned).await;
            let _ = sender.send(result);
        });
        receiver
            .await
            .map_err(|_| RuntimeNativeBrowserError::OutcomeUnknown)?
    }

    /// Native viewer loss closes a human context. After transfer it hides only the
    /// viewer lease, retaining the private host channel and active agent context.
    pub async fn detach_native_browser(
        &self,
        role: &RuntimeNativeBrowserAuthority,
        session: &BrowserSessionId,
    ) -> Result<(), RuntimeNativeBrowserError> {
        let browser = self
            .browser
            .as_ref()
            .ok_or(RuntimeNativeBrowserError::Unavailable)?
            .clone();
        let owned = entry(&browser, role, session)?;
        let session = session.clone();
        let (sender, receiver) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            let operation = owned.operation.lock().await;
            let state = owned
                .view
                .lock()
                .map_err(|_| RuntimeNativeBrowserError::OutcomeUnknown)
                .map(|view| {
                    (
                        view.agent_generation,
                        view.client.clone(),
                        view.lease,
                        view.closed,
                    )
                });
            let result =
                match state {
                    Ok((Some(_), Some(client), Some(lease), false)) => {
                        let paused = browser.coordinator.get(&owned.binding, &session).is_ok_and(
                            |summary| {
                                summary.control == colossus_contracts::BrowserControlState::Paused
                                    && summary.lifecycle
                                        == colossus_contracts::BrowserLifecycle::Ready
                            },
                        );
                        let result = if paused {
                            Ok(())
                        } else {
                            client
                                .hide(lease)
                                .await
                                .map_err(RuntimeNativeBrowserError::from)
                        };
                        #[cfg(any(
                            windows,
                            all(target_os = "macos", feature = "macos-browser-functional-preview")
                        ))]
                        let result = result.and_then(|()| {
                            owned
                                .view
                                .lock()
                                .map_err(|_| RuntimeNativeBrowserError::OutcomeUnknown)?
                                .viewer_detached = true;
                            Ok(())
                        });
                        result
                    }
                    Ok((Some(_), _, _, false)) => Err(RuntimeNativeBrowserError::Stale),
                    Ok(_) => {
                        drop(operation);
                        close_entry(&browser, &owned).await
                    }
                    Err(error) => Err(error),
                };
            let _ = sender.send(result);
        });
        receiver
            .await
            .map_err(|_| RuntimeNativeBrowserError::OutcomeUnknown)?
    }
}
