//! A short-lived, authenticated provider inventory request. No chat connection is
//! exported and no credential, raw response or worker address reaches the renderer.
use super::wire::Result;
use colossus_api::{ApiScope, scopes};
use colossus_contracts::ProviderModelInfo;
use colossus_sdk::{
    ManagedAccessProfile, ManagedExecutionBoundary, ManagedProviderConfig, ManagedProviderKind,
    ManagedRuntimeConfig, Secret, SidecarApplicationGrant, SidecarBootstrapConfig,
    validate_managed_model_identifier,
};
use colossus_worker_protocol::{WorkerControlClient, worker_ipc_endpoint};
use std::path::Path;
use zeroize::Zeroizing;

const PROFILE: &str = "setup-provider";

pub(super) fn configuration(mut provider: ManagedProviderConfig) -> Result<ManagedRuntimeConfig> {
    if provider.kind == ManagedProviderKind::Echo {
        return Err("offline provider has no catalog".into());
    }
    provider.profile = PROFILE.into();
    provider.timeout_ms = 30_000;
    let mut runtime = ManagedRuntimeConfig::echo(ManagedAccessProfile::Minimal)
        .with_execution_boundary(ManagedExecutionBoundary::OfflineIsolated);
    runtime.providers.push(provider);
    runtime.validate()?;
    Ok(runtime)
}

pub(super) fn grant() -> Result<SidecarApplicationGrant> {
    let scopes = [scopes::RUNS_EXECUTE, scopes::RUNS_READ]
        .into_iter()
        .map(ApiScope::new)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(SidecarApplicationGrant::new(
        "app:colossus-vscode-catalog",
        scopes,
        ["primary".into()],
        Vec::new(),
    )?)
}

pub(super) struct Probe {
    worker: WorkerControlClient,
    key: Zeroizing<[u8; 32]>,
}

// Match Desktop's 192-bit printable key. The SDK accepts exactly 32 visible
// ASCII bytes for worker IPC. Random binary bytes fail its Secret validation.
fn worker_key() -> Result<Zeroizing<[u8; 32]>> {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut key = Zeroizing::new([0; 32]);
    getrandom::fill(&mut *key).map_err(|_| "worker key unavailable")?;
    for byte in key.iter_mut() {
        *byte = ALPHABET[usize::from(*byte & 0x3f)];
    }
    Ok(key)
}

impl Probe {
    pub(super) fn new(instance: &Path) -> Result<Self> {
        let key = worker_key()?;
        let endpoint = worker_ipc_endpoint(&instance.canonicalize()?.join("state.redb"))?;
        Ok(Self {
            worker: WorkerControlClient::new(endpoint, key.clone())?,
            key,
        })
    }
    pub(super) fn bind(&self, bootstrap: SidecarBootstrapConfig) -> Result<SidecarBootstrapConfig> {
        Ok(bootstrap.with_worker_ipc_authentication(Secret::new(self.key.to_vec())?)?)
    }
    pub(super) async fn models(&self) -> Result<Vec<ProviderModelInfo>> {
        let mut models: Vec<ProviderModelInfo> =
            serde_json::from_value(self.worker.provider_models(PROFILE).await?)?;
        models.retain(|model| validate_managed_model_identifier(&model.id).is_ok());
        Ok(models)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_keys_meet_the_sdk_credential_contract() {
        let key = worker_key().expect("worker key");
        let secret = Secret::new(key.to_vec()).expect("printable ASCII key");
        assert_eq!(secret.expose().len(), 32);
    }

    #[test]
    fn catalog_is_isolated_and_has_no_tool_or_broker_grant() {
        let runtime = configuration(ManagedProviderConfig {
            profile: "primary".into(),
            kind: ManagedProviderKind::OpenAiCompatible,
            base_url: Some("http://localhost:11434/v1".into()),
            credential_id: None,
            timeout_ms: 90_000,
            chat_completions_output_token_parameter: None,
        })
        .expect("compatible server");
        assert_eq!(runtime.access_profile, ManagedAccessProfile::Minimal);
        assert_eq!(
            runtime.execution_boundary,
            ManagedExecutionBoundary::OfflineIsolated
        );
        assert_eq!(runtime.roles["primary"], "echo");
        assert_eq!(runtime.models.len(), 1);
        assert_eq!(runtime.providers[1].profile, PROFILE);
        let grant = format!("{:?}", grant().expect("catalog grant"));
        assert!(!grant.contains(scopes::PROMPTS_RESPOND));
        assert!(!grant.contains("echo"));
    }
}
