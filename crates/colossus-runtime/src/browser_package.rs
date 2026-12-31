//! Shared compiler-sealed publisher verification and native lifetime composition.
//!
//! CLI and managed sidecar embed independently sealed release bytes. Runtime YAML,
//! inherited application bootstrap, model arguments and ambient environment never
//! nominate a browser component, certificate store or publisher key.
#[cfg(target_os = "linux")]
pub mod files;
pub mod manifest;
#[cfg(all(windows, feature = "windows-browser-functional-preview"))]
mod windows_preview;
pub mod windows_preview_manifest;
#[cfg(any(test, all(windows, feature = "windows-browser-functional-preview")))]
mod windows_preview_slot;
#[cfg(all(windows, feature = "windows-browser-functional-preview"))]
pub use windows_preview::WindowsFunctionalPreviewBrowserOwner;

/// Compose only this sidecar's signed, compiler-sealed Windows functional preview.
/// The native component is installation-relative; state is allocated beneath the
/// authenticated instance root. This grants no production containment capability.
#[cfg(all(windows, feature = "windows-browser-functional-preview"))]
pub async fn windows_functional_preview_from_compiler_seal(
    seal: &'static [u8],
    instance_root: &std::path::Path,
) -> Result<Option<Arc<WindowsFunctionalPreviewBrowserOwner>>, BrowserPackageError> {
    windows_preview::install(seal, instance_root).await
}
#[cfg(all(windows, debug_assertions, feature = "windows-browser-development"))]
mod windows_development;
#[cfg(all(windows, debug_assertions, feature = "windows-browser-development"))]
pub use windows_development::WindowsDevelopmentBrowserOwner;

/// Compose the compiler-selected non-admin Windows development browser.
/// This explicit Debug path never promotes ordinary publisher discovery.
#[cfg(all(windows, debug_assertions, feature = "windows-browser-development"))]
pub async fn windows_development_from_compiler_selection(
    selection: &'static [u8],
) -> Result<Arc<WindowsDevelopmentBrowserOwner>, BrowserPackageError> {
    windows_development::install(selection).await
}

use crate::RuntimeBrowserHost;
use colossus_ports::BrowserDriverError;
#[cfg(any(
    target_os = "linux",
    all(
        target_os = "macos",
        any(
            feature = "macos-browser-functional-preview",
            all(debug_assertions, feature = "macos-browser-host-acceptance")
        )
    )
))]
use std::sync::atomic::{AtomicBool, Ordering};
use std::{path::Path, sync::Arc};

#[cfg(all(
    target_os = "macos",
    any(
        feature = "macos-browser-functional-preview",
        all(debug_assertions, feature = "macos-browser-host-acceptance")
    )
))]
mod macos_cleanup;
#[cfg(all(target_os = "macos", feature = "macos-browser-functional-preview"))]
mod macos_preview;

/// Cleanup contract for a retained macOS browser host.
///
/// This seam does not grant availability. A platform owner
/// must separately implement the host factory, private presenter, and this positive
/// shutdown receipt before managed Core can retain it.
#[cfg(all(
    target_os = "macos",
    any(
        feature = "macos-browser-functional-preview",
        all(debug_assertions, feature = "macos-browser-host-acceptance")
    )
))]
#[async_trait::async_trait]
pub trait MacosBrowserCleanupOwner: Send + Sync {
    /// Revoke the network envelope and reap the browser and every helper process.
    async fn shutdown(&self) -> Result<(), BrowserDriverError>;

    /// Synchronously transfer this exact owner to an independent cleanup keeper.
    ///
    /// This must retain the `Arc` before returning and must not depend on the caller's
    /// Tokio runtime. The keeper retries until full cleanup is positively acknowledged.
    fn retain_cleanup(self: Arc<Self>);
}

#[cfg(all(
    target_os = "macos",
    any(
        feature = "macos-browser-functional-preview",
        all(debug_assertions, feature = "macos-browser-host-acceptance")
    )
))]
struct MacosStartupOwner<F: MacosBrowserCleanupOwner + 'static>(Option<Arc<F>>);

#[cfg(all(
    target_os = "macos",
    any(
        feature = "macos-browser-functional-preview",
        all(debug_assertions, feature = "macos-browser-host-acceptance")
    )
))]
impl<F: MacosBrowserCleanupOwner + 'static> Drop for MacosStartupOwner<F> {
    fn drop(&mut self) {
        if let Some(owner) = self.0.take() {
            owner.retain_cleanup();
        }
    }
}

/// Categorical installation failure; component paths and credentials are unreleased.
#[derive(Debug, thiserror::Error)]
pub enum BrowserPackageError {
    /// Compiler-sealed package or owner-private state failed independent verification.
    #[error("installed browser package verification failed")]
    Invalid,
    /// Native cleanup remains unresolved; retain the exact owner and retry.
    #[error("installed browser cleanup outcome unknown")]
    CleanupUnknown,
}

/// Separately retained native lifetime owner; a runtime driver is not a shutdown receipt.
pub struct InstalledBrowserOwner {
    host: RuntimeBrowserHost,
    #[cfg(target_os = "linux")]
    supervisor: Arc<colossus_sandbox::OciBrowserSupervisor>,
    #[cfg(target_os = "linux")]
    shutdown_confirmed: AtomicBool,
    #[cfg(all(
        target_os = "macos",
        any(
            feature = "macos-browser-functional-preview",
            all(debug_assertions, feature = "macos-browser-host-acceptance")
        )
    ))]
    macos_owner: Option<Arc<dyn MacosBrowserCleanupOwner>>,
    #[cfg(all(
        target_os = "macos",
        any(
            feature = "macos-browser-functional-preview",
            all(debug_assertions, feature = "macos-browser-host-acceptance")
        )
    ))]
    shutdown_confirmed: AtomicBool,
}
impl InstalledBrowserOwner {
    /// Clone only the already verified worker/runtime driver binding.
    #[must_use]
    pub fn host(&self) -> RuntimeBrowserHost {
        self.host.clone()
    }

    /// Retain one accepted macOS owner across managed worker and Desktop lifetimes.
    ///
    /// The same object supplies Core allocation, the private native compositor, and
    /// full cleanup. The current fail-closed Mac supervisor deliberately cannot meet
    /// these bounds, so this constructor cannot enable it or installed discovery.
    #[cfg(all(
        target_os = "macos",
        debug_assertions,
        feature = "macos-browser-host-acceptance"
    ))]
    pub fn macos_for_acceptance<F>(supervisor: Arc<F>) -> Result<Arc<Self>, BrowserDriverError>
    where
        F: colossus_browser_bridge::BrowserHostFactory
            + crate::RuntimeBrowserPresenter
            + MacosBrowserCleanupOwner
            + 'static,
    {
        let mut startup_owner = MacosStartupOwner(Some(supervisor));
        let candidate = startup_owner
            .0
            .as_ref()
            .expect("startup owner is present")
            .clone();
        let (host, retained) = RuntimeBrowserHost::macos_supervised_for_acceptance(candidate)?;
        let _ = startup_owner.0.take();
        let macos_owner: Arc<dyn MacosBrowserCleanupOwner> = retained;
        Ok(Arc::new(Self {
            host,
            macos_owner: Some(macos_owner),
            shutdown_confirmed: AtomicBool::new(false),
        }))
    }
    /// Revoke and positively reap the exact process/profile/installation owner.
    pub async fn shutdown(&self) -> Result<(), BrowserDriverError> {
        #[cfg(target_os = "linux")]
        {
            self.supervisor.shutdown().await?;
            self.shutdown_confirmed.store(true, Ordering::Release);
            Ok(())
        }
        #[cfg(all(
            target_os = "macos",
            any(
                feature = "macos-browser-functional-preview",
                all(debug_assertions, feature = "macos-browser-host-acceptance")
            )
        ))]
        {
            if let Some(owner) = &self.macos_owner {
                owner.shutdown().await?;
                self.shutdown_confirmed.store(true, Ordering::Release);
            }
            Ok(())
        }
        #[cfg(not(any(
            target_os = "linux",
            all(
                target_os = "macos",
                any(
                    feature = "macos-browser-functional-preview",
                    all(debug_assertions, feature = "macos-browser-host-acceptance")
                )
            )
        )))]
        Ok(())
    }
}
impl Drop for InstalledBrowserOwner {
    fn drop(&mut self) {
        #[cfg(target_os = "linux")]
        if !self.shutdown_confirmed.load(Ordering::Acquire) {
            linux::retain_cleanup(Arc::clone(&self.supervisor));
        }
        #[cfg(all(
            target_os = "macos",
            any(
                feature = "macos-browser-functional-preview",
                all(debug_assertions, feature = "macos-browser-host-acceptance")
            )
        ))]
        if !self.shutdown_confirmed.load(Ordering::Acquire)
            && let Some(owner) = self.macos_owner.take()
        {
            owner.retain_cleanup();
        }
    }
}

/// Discover only the fixed adjacent payload sealed into the calling executable.
/// The caller supplies bytes embedded at compile time, never a runtime selector.
/// Unsealed and unsupported distributions remain unavailable.
pub async fn discover(
    compiler_manifest: &'static [u8],
    state_parent: &Path,
) -> Result<Option<Arc<InstalledBrowserOwner>>, BrowserPackageError> {
    #[cfg(target_os = "linux")]
    {
        linux::discover(compiler_manifest, state_parent).await
    }
    #[cfg(all(target_os = "macos", feature = "macos-browser-functional-preview"))]
    {
        let _ = state_parent;
        macos_preview::discover(compiler_manifest).await
    }
    #[cfg(not(any(
        target_os = "linux",
        all(target_os = "macos", feature = "macos-browser-functional-preview")
    )))]
    {
        let _ = (compiler_manifest, state_parent);
        Ok(None)
    }
}

/// A source-only Mac diagnostic owner. Its shutdown receipt covers the proxy and
/// direct host child, not the full helper tree or production browser acceptance.
#[cfg(all(
    target_os = "macos",
    debug_assertions,
    feature = "macos-browser-host-acceptance"
))]
pub use macos_diagnostic::MacosDiagnosticBrowserOwner;

/// Compose a compiler-embedded signed Debug fixture. The source binary supplies
/// the bytes at build time; ordinary macOS `discover` remains unavailable.
#[cfg(all(
    target_os = "macos",
    debug_assertions,
    feature = "macos-browser-host-acceptance"
))]
pub async fn macos_diagnostic_from_compiler_seal(
    seal: &'static [u8],
) -> Result<Arc<MacosDiagnosticBrowserOwner>, BrowserPackageError> {
    macos_diagnostic::install(seal).await
}

#[cfg(all(
    target_os = "macos",
    debug_assertions,
    feature = "macos-browser-host-acceptance"
))]
mod macos_diagnostic;

#[cfg(all(
    target_os = "macos",
    debug_assertions,
    feature = "macos-browser-host-acceptance"
))]
mod macos_owned;

#[cfg(target_os = "linux")]
mod linux {
    use super::*;
    use colossus_home::ConfinedRoot;
    use colossus_sandbox::{OciBrowserConfig, OciBrowserLimits, OciBrowserSupervisor};
    use std::{path::PathBuf, time::Duration};

    pub(super) fn retain_cleanup(supervisor: Arc<OciBrowserSupervisor>) {
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            // Keep exact native ownership across cancellation/unknown cleanup.
            // Drop never becomes an explicit successful shutdown receipt.
            runtime.spawn(async move {
                while supervisor.shutdown().await.is_err() {
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            });
        }
    }

    struct StartupOwner(Option<Arc<OciBrowserSupervisor>>);
    impl Drop for StartupOwner {
        fn drop(&mut self) {
            if let Some(supervisor) = self.0.take() {
                retain_cleanup(supervisor);
            }
        }
    }

    pub(super) async fn discover(
        compiler_manifest: &'static [u8],
        state_parent: &Path,
    ) -> Result<Option<Arc<InstalledBrowserOwner>>, BrowserPackageError> {
        if compiler_manifest.is_empty() || std::env::consts::ARCH != "x86_64" {
            return Ok(None);
        }
        let executable = std::env::current_exe()
            .and_then(|path| path.canonicalize())
            .map_err(|_| BrowserPackageError::Invalid)?;
        let root = executable
            .parent()
            .ok_or(BrowserPackageError::Invalid)?
            .join("browser");
        let (root, release) = tokio::task::spawn_blocking(move || {
            files::verify(&root, compiler_manifest).map(|release| (root, release))
        })
        .await
        .map_err(|_| BrowserPackageError::Invalid)?
        .map_err(|_| BrowserPackageError::Invalid)?;
        let state_root = ConfinedRoot::bind(state_parent)
            .and_then(|root| root.prepare_directory(Path::new("browser-owned")))
            .map_err(|_| BrowserPackageError::Invalid)?;
        let mut limits = OciBrowserLimits::default();
        limits.egress.lifetime =
            Duration::from_millis(u64::from(release.capabilities.limits.max_lease_ms));
        let manifest_sha256: [u8; 32] = hex::decode(&release.component_manifest_sha256)
            .map_err(|_| BrowserPackageError::Invalid)?
            .try_into()
            .map_err(|_| BrowserPackageError::Invalid)?;
        let factory = match OciBrowserSupervisor::install(OciBrowserConfig {
            docker: PathBuf::from("/usr/bin/docker"),
            image: release.image_id,
            component_root: root.join("component"),
            manifest_sha256,
            state_root,
            limits,
            capabilities: release.capabilities,
            pki: None,
            pki_enrollment: None,
            profile_store: None,
            presentation: false,
        })
        .await
        {
            Ok(factory) => Arc::new(factory),
            // No image loading, Docker installation or capability promotion.
            Err(BrowserDriverError::Unavailable) => return Ok(None),
            Err(BrowserDriverError::OutcomeUnknown) => {
                return Err(BrowserPackageError::CleanupUnknown);
            }
            Err(_) => return Err(BrowserPackageError::Invalid),
        };
        let mut startup_owner = StartupOwner(Some(Arc::clone(&factory)));
        let host = match RuntimeBrowserHost::from_supervised_factory(factory.clone()) {
            Ok(host) => host,
            Err(_) => {
                factory
                    .shutdown()
                    .await
                    .map_err(|_| BrowserPackageError::CleanupUnknown)?;
                startup_owner.0.take();
                return Err(BrowserPackageError::Invalid);
            }
        };
        startup_owner.0.take();
        Ok(Some(Arc::new(InstalledBrowserOwner {
            host,
            supervisor: factory,
            shutdown_confirmed: AtomicBool::new(false),
        })))
    }
}
