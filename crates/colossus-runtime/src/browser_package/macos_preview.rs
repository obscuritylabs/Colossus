//! Native Desktop functional browser. Only the signed managed worker includes
//! the binding, which is finalized after signing the nested application.
use super::{
    Arc, AtomicBool, BrowserDriverError, BrowserPackageError, InstalledBrowserOwner,
    MacosBrowserCleanupOwner, MacosStartupOwner, RuntimeBrowserHost, macos_cleanup,
};
use crate::RuntimeBrowserPresenter;
use async_trait::async_trait;
use colossus_browser_presentation::PresentationClient;
use colossus_ports::BrowserDriverOpenRequest;
use colossus_sandbox::MacosFunctionalBrowser;

#[async_trait]
impl RuntimeBrowserPresenter for MacosFunctionalBrowser {
    async fn expires_at(
        &self,
        request: &BrowserDriverOpenRequest,
    ) -> Result<Option<std::time::Instant>, BrowserDriverError> {
        self.expires_at(request).await.map(Some)
    }

    async fn acquire(
        &self,
        request: &BrowserDriverOpenRequest,
    ) -> Result<(PresentationClient, [u8; 32]), BrowserDriverError> {
        self.presentation(request).await
    }
}

#[async_trait]
impl MacosBrowserCleanupOwner for MacosFunctionalBrowser {
    async fn shutdown(&self) -> Result<(), BrowserDriverError> {
        MacosFunctionalBrowser::shutdown(self).await
    }
    fn retain_cleanup(self: Arc<Self>) {
        macos_cleanup::retain(self);
    }
}

fn decode<const N: usize>(value: &[u8]) -> Result<[u8; N], BrowserPackageError> {
    let mut bytes = [0; N];
    hex::decode_to_slice(value, &mut bytes).map_err(|_| BrowserPackageError::Invalid)?;
    if bytes == [0; N] {
        return Err(BrowserPackageError::Invalid);
    }
    Ok(bytes)
}

pub(super) async fn discover(
    seal: &'static [u8],
) -> Result<Option<Arc<InstalledBrowserOwner>>, BrowserPackageError> {
    if seal.is_empty() {
        return Ok(None);
    }
    let binding = seal
        .strip_prefix(b"COLOSSUS_MAC_BROWSER_V1=")
        .and_then(|value| value.strip_suffix(b":END_COLOSSUS_MAC_BROWSER"))
        .filter(|value| value.len() == 144)
        .ok_or(BrowserPackageError::Invalid)?;
    let manifest = decode(&binding[..64])?;
    let front = decode(&binding[64..104])?;
    let body = decode(&binding[104..])?;
    if !MacosFunctionalBrowser::supported() {
        return Ok(None);
    }
    let mut pending = tokio::task::spawn_blocking(move || {
        let exe = std::env::current_exe()
            .and_then(|p| p.canonicalize())
            .map_err(|_| BrowserPackageError::Invalid)?;
        if !exe.ends_with("Contents/MacOS/colossus-sidecar") {
            return Err(BrowserPackageError::Invalid);
        }
        let contents = exe.ancestors().nth(2).ok_or(BrowserPackageError::Invalid)?;
        let supervisor = MacosFunctionalBrowser::install(contents, manifest, front, body)
            .map_err(|_| BrowserPackageError::Invalid)?;
        Ok(MacosStartupOwner(Some(Arc::new(supervisor))))
    })
    .await
    .map_err(|_| BrowserPackageError::Invalid)??;
    let owner = pending.0.as_ref().ok_or(BrowserPackageError::Invalid)?;
    let host = RuntimeBrowserHost::from_supervised_factory(owner.clone())
        .map_err(|_| BrowserPackageError::Invalid)?
        .with_presenter(owner.clone())
        .with_native_profile_protection(vec![owner.protected_root()]);
    Ok(Some(Arc::new(InstalledBrowserOwner {
        host,
        macos_owner: pending
            .0
            .take()
            .map(|owner| owner as Arc<dyn MacosBrowserCleanupOwner>),
        shutdown_confirmed: AtomicBool::new(false),
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn unbound_and_incomplete_installations_cannot_select_a_host() {
        assert!(discover(b"").await.unwrap().is_none());
        assert!(
            discover(b"COLOSSUS_MAC_BROWSER_V1=00:END_COLOSSUS_MAC_BROWSER")
                .await
                .is_err()
        );
        assert!(decode::<32>(&[b'0'; 64]).is_err());
    }
}
