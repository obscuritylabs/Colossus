//! Installed, ordinary-user Desktop edition. The private worker supplies the
//! signed inventory binding. The browser never selects its executable or proxy.

use super::{
    BrowserCapabilities, BrowserDriver, BrowserDriverControl, BrowserDriverError,
    BrowserDriverOpenRequest, BrowserEgressLimits, BrowserMode, BrowserSessionId, Installation,
    MAX_MANIFEST, Manifest, PresentationClient, bounded_regular_bytes, host_files, launch,
    lifecycle::Resources, validate_inventory, verify_entries,
};
use async_trait::async_trait;
use colossus_browser_bridge::BrowserHostFactory;
use colossus_contracts::{BrowserActionKind, BrowserLimits};
use colossus_darwin_process::DarwinProcessIdentity;
use colossus_home::ConfinedRoot;
use sha2::{Digest as _, Sha256};
use std::{
    collections::BTreeMap,
    fs::{self, File, OpenOptions},
    io::Write as _,
    os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _},
    path::{Path, PathBuf},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::Mutex;

#[cfg(test)]
mod tests;

const HOST: &str = "Frameworks/Colossus Browser Host.app";
const INVENTORY: &str = "Resources/colossus-browser-manifest.json";
const CEF: &str = "154.0.34+g14c5a08+chromium-154.0.8037.98";
const ARCHIVE: &str = "b7efb24bcce34b94e836a9f545005aea210e08abdf4ee1483ea03b8daf93f080";
type Error = BrowserDriverError;
type Sessions = Arc<Mutex<BTreeMap<BrowserSessionId, Arc<Mutex<Resources>>>>>;

/// One sidecar's verified Embedded component and retained native sessions.
pub struct MacosFunctionalBrowser {
    contents: PathBuf,
    inventory: Manifest,
    digest: [u8; 32],
    front: [u8; 20],
    body: [u8; 20],
    state: ConfinedRoot,
    sessions: Sessions,
    stopped: Arc<AtomicBool>,
    retired: Mutex<bool>,
}

impl MacosFunctionalBrowser {
    /// The pinned helper Seatbelt policies require macOS 14 or newer.
    #[must_use]
    pub fn supported() -> bool {
        cfg!(target_arch = "aarch64")
            && sysinfo::System::os_version()
                .as_deref()
                .is_some_and(supported_version)
    }

    /// Bind the fixed layout relative to the authenticated managed worker.
    /// The three hashes come from its signed image, never from adjacent files.
    pub fn install(
        contents: &Path,
        digest: [u8; 32],
        front: [u8; 20],
        body: [u8; 20],
    ) -> Result<Self, Error> {
        if !Self::supported()
            || front == [0; 20]
            || body == [0; 20]
            || contents.canonicalize().map_err(|_| Error::Denied)? != contents
        {
            return Err(Error::Denied);
        }
        let app = contents.join(HOST);
        let file = contents.join(INVENTORY);
        for path in [&app, &file] {
            if path.canonicalize().map_err(|_| Error::Denied)? != *path {
                return Err(Error::Denied);
            }
        }
        let bytes = bounded_regular_bytes(&file, MAX_MANIFEST)?;
        if Sha256::digest(&bytes).as_slice() != digest {
            return Err(Error::Denied);
        }
        let inventory: Manifest = serde_json::from_slice(&bytes).map_err(|_| Error::Denied)?;
        let mut required = host_files(false);
        required.extend([
            "Contents/Resources/cef-notices/LICENSE.txt".into(),
            "Contents/Resources/cef-notices/CREDITS.html".into(),
        ]);
        validate_inventory(&inventory, false, required)?;
        if inventory.platform != "macosarm64"
            || inventory.cef_version != CEF
            || inventory.archive_sha256.as_deref() != Some(ARCHIVE)
            || inventory.files.iter().any(|entry| {
                entry.path.contains("diagnostic")
                    || entry.path.ends_with(".policy")
                    || entry.path.contains("profile_crypto")
                    || entry.path.ends_with("-development.json")
            })
        {
            return Err(Error::Denied);
        }
        verify_entries(&app, &inventory.files)?;
        let state = fresh(Path::new("/private/tmp"), "cb.")?;
        Ok(Self {
            contents: contents.into(),
            inventory,
            digest,
            front,
            body,
            state,
            sessions: Arc::default(),
            stopped: Arc::default(),
            retired: Mutex::new(false),
        })
    }

    /// Protect the entire per-worker hierarchy from model-visible file operations.
    #[must_use]
    pub fn protected_root(&self) -> ConfinedRoot {
        self.state.clone()
    }

    async fn resource(
        &self,
        request: &BrowserDriverOpenRequest,
    ) -> Result<Arc<Mutex<Resources>>, Error> {
        let resource = self
            .sessions
            .lock()
            .await
            .get(&request.session_id)
            .cloned()
            .ok_or(Error::Stale)?;
        let guard = resource.lock().await;
        if guard.request != *request || guard.closed || guard.fenced.load(Ordering::Acquire) {
            return Err(Error::Stale);
        }
        drop(guard);
        Ok(resource)
    }

    /// Only the enrolled native session can present its authenticated frames.
    pub async fn presentation(
        &self,
        request: &BrowserDriverOpenRequest,
    ) -> Result<(PresentationClient, [u8; 32]), Error> {
        self.resource(request)
            .await?
            .lock()
            .await
            .presentation
            .clone()
            .ok_or(Error::Unavailable)
    }

    /// A viewer cannot extend the session's original network authority.
    pub async fn expires_at(&self, request: &BrowserDriverOpenRequest) -> Result<Instant, Error> {
        Ok(self
            .resource(request)
            .await?
            .lock()
            .await
            .egress
            .as_ref()
            .ok_or(Error::Unavailable)?
            .expires_at())
    }

    /// Close all admitted sessions before removing the exact empty state directory.
    pub async fn shutdown(&self) -> Result<(), Error> {
        self.stopped.store(true, Ordering::Release);
        let mut retired = self.retired.lock().await;
        if *retired {
            return Ok(());
        }
        let resources: Vec<_> = self.sessions.lock().await.values().cloned().collect();
        let mut unknown = false;
        for entry in resources {
            if entry.lock().await.cleanup().await.is_err() {
                unknown = true;
            }
        }
        if unknown {
            return Err(Error::OutcomeUnknown);
        }
        self.state.revalidate().map_err(|_| Error::OutcomeUnknown)?;
        fs::remove_dir(self.state.path()).map_err(|_| Error::OutcomeUnknown)?;
        *retired = true;
        Ok(())
    }

    fn allocate(&self) -> Result<Installation, Error> {
        let identity =
            DarwinProcessIdentity::bind(std::process::id()).map_err(|_| Error::Unavailable)?;
        self.state.revalidate().map_err(|_| Error::Denied)?;
        let root = fresh(self.state.path(), "")?;
        let allocation = root.path().to_owned();
        let app = self.contents.join(HOST);
        let capabilities = self.capabilities();
        let lifetime = Duration::from_millis(u64::from(capabilities.limits.max_lease_ms));
        Ok(Installation {
            session: Some(Session::new(root)),
            executable: app.join(&self.inventory.executable),
            policy: allocation.join("session.policy"),
            allocation,
            app,
            manifest_digest: self.digest,
            front_cdhash: self.front,
            body_cdhash: self.body,
            manifest: self.contents.join(INVENTORY),
            manifest_entries: self.inventory.files.clone(),
            custody: self.state.clone(),
            capabilities,
            audit_session: identity.audit_session_id(),
            policy_sha256: [0; 32],
            proxy_port: 0,
            egress: BrowserEgressLimits {
                max_connections: 16,
                lifetime,
                connection_timeout: Duration::from_secs(15),
                max_connection_bytes: 16 * 1024 * 1024,
            },
            owned_process: None,
            tls_owner: None,
            tls_config: None,
            #[cfg(feature = "macos-browser-tls-development")]
            pki_registry: None,
        })
    }
}

fn supported_version(value: &str) -> bool {
    value
        .split('.')
        .next()
        .and_then(|major| major.parse::<u32>().ok())
        .is_some_and(|major| (14..=99).contains(&major))
}

fn fresh(parent: &Path, prefix: &str) -> Result<ConfinedRoot, Error> {
    let mut nonce = [0; 8];
    getrandom::fill(&mut nonce).map_err(|_| Error::Unavailable)?;
    let path = parent.join(format!(
        "{prefix}{}",
        hex::encode(&nonce[..if prefix.is_empty() { 3 } else { 5 }])
    ));
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&path)
        .map_err(|_| Error::Unavailable)?;
    ConfinedRoot::bind(path).map_err(|_| Error::Denied)
}

pub(super) struct Session {
    pub(super) root: ConfinedRoot,
    policy: OnceLock<File>,
    unlinked: AtomicBool,
}

impl Session {
    fn new(root: ConfinedRoot) -> Self {
        Self {
            root,
            policy: OnceLock::new(),
            unlinked: AtomicBool::new(false),
        }
    }

    pub(super) fn seal(&self, installation: &Installation, port: u16) -> Result<(), Error> {
        self.root.revalidate().map_err(|_| Error::Denied)?;
        let app = installation.app.to_str().ok_or(Error::Denied)?;
        let root = self.root.path().to_str().ok_or(Error::Denied)?;
        if !app.is_ascii() || app.contains(['\r', '\n', '"', '\\']) || port == 0 {
            return Err(Error::Denied);
        }
        let audit = installation.audit_session;
        let policy = format!(
            "COLOSSUS_MAC_NETWORK_ENVELOPE_V1\n{audit}\n{port}\n{root}\n{app}\ncom.obscuritylabs.colossus.native-browser-host.preview\n{root}/profile\n/Users\n/Users\n"
        );
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .read(true)
            .mode(0o400)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&installation.policy)
            .map_err(|_| Error::Denied)?;
        self.policy
            .set(file.try_clone().map_err(|_| Error::Unavailable)?)
            .map_err(|_| Error::Denied)?;
        file.write_all(policy.as_bytes())
            .map_err(|_| Error::Unavailable)
    }

    pub(super) async fn retire(&self) -> Result<(), Error> {
        let path = self.root.path();
        if let Some(file) = self.policy.get()
            && !self.unlinked.load(Ordering::Acquire)
        {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
            while file.try_lock().is_err() {
                if tokio::time::Instant::now() >= deadline {
                    return Err(Error::OutcomeUnknown);
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            self.root.revalidate().map_err(|_| Error::OutcomeUnknown)?;
            let policy = path.join("session.policy");
            let named = fs::symlink_metadata(&policy).map_err(|_| Error::OutcomeUnknown)?;
            let held = file.metadata().map_err(|_| Error::OutcomeUnknown)?;
            if (named.dev(), named.ino(), named.nlink()) != (held.dev(), held.ino(), 1) {
                return Err(Error::OutcomeUnknown);
            }
            fs::remove_file(policy).map_err(|_| Error::OutcomeUnknown)?;
            self.unlinked.store(true, Ordering::Release);
        }
        self.root.revalidate().map_err(|_| Error::OutcomeUnknown)?;
        fs::remove_dir_all(path).map_err(|_| Error::OutcomeUnknown)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // An unadmitted, never-started allocation owns only an empty directory.
        if self.policy.get().is_none() && self.root.revalidate().is_ok() {
            let _ = fs::remove_dir(self.root.path());
        }
    }
}

#[async_trait]
impl BrowserHostFactory for MacosFunctionalBrowser {
    fn supports_suspension(&self) -> bool {
        true
    }

    fn capabilities(&self) -> BrowserCapabilities {
        use BrowserActionKind::*;
        if self.stopped.load(Ordering::Acquire) {
            return BrowserCapabilities::unavailable();
        }
        BrowserCapabilities {
            available: true,
            engine_version: Some(CEF.into()),
            modes: vec![BrowserMode::Embedded],
            actions: vec![
                Navigate,
                Snapshot,
                Screenshot,
                Click,
                Evaluate,
                Cdp,
                Hover,
                DoubleClick,
                RightClick,
                Drag,
                ClickAt,
                DragAt,
                Annotate,
                AnnotationClear,
                AnnotatedScreenshot,
                Fill,
                Select,
                Press,
                Scroll,
                Wait,
                Back,
                Forward,
                Reload,
                Stop,
                TabOpen,
                TabSelect,
                TabClose,
                Upload,
                Download,
            ],
            private_ca_trust: false,
            client_identities: false,
            restrictive_egress: false,
            limits: BrowserLimits::default(),
        }
    }

    async fn launch(
        &self,
        request: &BrowserDriverOpenRequest,
        control: &BrowserDriverControl,
    ) -> Result<Arc<dyn BrowserDriver>, Error> {
        if self.stopped.load(Ordering::Acquire) || control.is_cancelled() {
            return Err(Error::Cancelled);
        }
        launch::owned(
            Arc::new(self.allocate()?),
            Arc::clone(&self.sessions),
            Arc::clone(&self.stopped),
            request.clone(),
            control.clone(),
        )
        .await
    }

    async fn reap_failed_launch(&self, request: &BrowserDriverOpenRequest) -> Result<(), Error> {
        let resource = self.sessions.lock().await.get(&request.session_id).cloned();
        if let Some(resource) = resource {
            let mut guard = resource.lock().await;
            if guard.request != *request {
                return Err(Error::Denied);
            }
            guard.cleanup().await?;
        }
        Ok(())
    }
}
