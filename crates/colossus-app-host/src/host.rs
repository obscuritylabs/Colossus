use crate::wire::{self, Result};
use colossus_api::{ApiScope, scopes};
use colossus_home::{ColossusHome, HomeSurface, detect_workspace_identity};
use colossus_sdk::{
    ApiMajor, AppPrivateInstanceDir, Colossus, HostSecret, InstanceId, ManagedAccessProfile,
    ManagedRuntimeConfig, NativeSidecarLifecycle, NativeSidecarStatus, SdkError, Sha256Digest,
    SidecarApplicationGrant, SidecarApprovalBrokerGrant, SidecarBootstrapConfig,
    SidecarConnectionObserver, SidecarHostCredential, SidecarOptions, VerifiedExecutable,
};
use colossus_sidecar_protocol::{ReadyResponse, SecretString, WorkspaceIdentity};
use serde::Deserialize;
use sha2::{Digest as _, Sha256};
use std::{path::PathBuf, sync::Arc, time::Duration};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    version: u8,
    workspace: PathBuf,
    home: PathBuf,
    executable: PathBuf,
    sha256: String,
    macos_developer_preview: bool,
    expected_workspace_identity: Option<WorkspaceBinding>,
    runtime: Option<ManagedRuntimeConfig>,
    discover: Option<colossus_sdk::ManagedProviderConfig>,
    credentials: Vec<Credential>,
    certificates: Option<crate::certificates::Certificates>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Credential {
    id: String,
    secret: SecretString,
}

#[derive(serde::Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkspaceBinding {
    version: u16,
    sha256: String,
}

struct EditorConnection {
    workspace_identity: WorkspaceBinding,
}
#[derive(serde::Serialize)]
struct ConnectionFrame<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    connection: &'a ReadyResponse,
    workspace_identity: &'a WorkspaceBinding,
}
impl SidecarConnectionObserver for EditorConnection {
    fn connected(&self, connection: &ReadyResponse) -> colossus_sdk::SdkResult<()> {
        // Exactly one trusted pipe consumer: the native extension host. No credential
        // is persisted, logged, or included in any webview projection.
        wire::write(&ConnectionFrame {
            kind: "connection",
            connection,
            workspace_identity: &self.workspace_identity,
        })
        .map_err(|_| SdkError::SidecarFailed)
    }
}

pub(crate) async fn run() -> Result<()> {
    if std::env::args().skip(1).collect::<Vec<_>>() != ["--managed-v1"] {
        return Err("private host invocation required".into());
    }
    let mut input = tokio::io::stdin();
    let frame = tokio::time::timeout(Duration::from_secs(30), wire::read(&mut input)).await??;
    let start: Start = serde_json::from_slice(&frame)?;
    drop(frame);
    if start.version != 1 || start.credentials.len() > 64 {
        return Err("invalid managed configuration".into());
    }
    let home = ColossusHome::ensure_at(&start.home)?;
    // Check the selected editor folder even when the operation will use the
    // isolated catalog workspace. A saved key stays bound to the original folder.
    let editor_identity = detect_workspace_identity(&start.workspace)?;
    if start
        .expected_workspace_identity
        .as_ref()
        .is_some_and(|expected| {
            expected.version != editor_identity.version()
                || expected.sha256 != editor_identity.sha256()
        })
    {
        return Err(SdkError::WorkspaceIdentityChanged.into());
    }
    // Discovery has its own private workspace and no access to an editor session.
    let (runtime, probe_workspace) = match (start.runtime, start.discover) {
        (Some(runtime), None) => (runtime, None),
        (None, Some(provider)) => (
            crate::catalog::configuration(provider)?,
            Some(
                home.confined_root()
                    .prepare_directory(std::path::Path::new("provider-catalog"))?,
            ),
        ),
        _ => return Err("invalid managed operation".into()),
    };
    runtime.validate()?;
    let catalog_identity = probe_workspace
        .as_deref()
        .map(detect_workspace_identity)
        .transpose()?;
    let discovery = catalog_identity.is_some();
    let identity = catalog_identity.as_ref().unwrap_or(&editor_identity);
    let instance = home.workspace_surface_dir(
        identity.canonical_path(),
        identity.as_ref(),
        HomeSurface::Vscode,
    )?;
    let mut instance_hash = Sha256::new();
    instance_hash.update(b"colossus-vscode-managed-instance-v1\0");
    instance_hash.update(instance.to_string_lossy().as_bytes());
    let digest = instance_hash.finalize();
    let mut instance_bytes = [0; 16];
    instance_bytes.copy_from_slice(&digest[..16]);
    let instance_id = InstanceId::from_uuid(Uuid::from_bytes(instance_bytes));
    let executable =
        VerifiedExecutable::new(start.executable, Sha256Digest::from_hex(&start.sha256)?)?;
    let executable = if cfg!(target_os = "macos") && start.macos_developer_preview {
        executable.with_macos_code_signing_requirement(
            colossus_sdk::MacosCodeSigningRequirement::AdHocDeveloperPreview,
        )
    } else {
        executable
    };
    let probe = if discovery {
        Some(crate::catalog::Probe::new(&instance)?)
    } else {
        None
    };
    let options = SidecarOptions::new(
        instance_id,
        AppPrivateInstanceDir::new(instance)?,
        executable,
        ApiMajor::new(1)?,
    )?;
    let grant = if discovery {
        crate::catalog::grant()?
    } else {
        application_grant(&runtime)?
    };
    let codex = runtime
        .providers
        .iter()
        .any(|provider| provider.kind == colossus_sdk::ManagedProviderKind::OpenAiCodex);
    let bootstrap = SidecarBootstrapConfig::new(identity.canonical_path(), runtime, grant)?
        .with_colossus_home(home.root())?
        .with_host_credentials(
            start
                .credentials
                .into_iter()
                .map(|credential| {
                    SidecarHostCredential::new(
                        credential.id,
                        HostSecret::new(credential.secret.expose().to_owned())
                            .map_err(|_| SdkError::SidecarFailed)?,
                    )
                })
                .collect::<colossus_sdk::SdkResult<Vec<_>>>()?,
        )?;
    let Ok((mut bootstrap, _ca_snapshot)) = start
        .certificates
        .unwrap_or_default()
        .apply(&home, bootstrap)
    else {
        return wire::write(&serde_json::json!({"type":"failed","code":"certificates"}));
    };
    if codex {
        let store = colossus_codex_auth::CodexAuthStore::from_environment()?;
        if store.load().is_err() {
            return wire::write(&serde_json::json!({"type":"failed","code":"codex_sign_in"}));
        }
        bootstrap = bootstrap.with_codex_auth_path(store.path())?;
    }
    if let Some(probe) = &probe {
        bootstrap = probe.bind(bootstrap)?;
    } else {
        bootstrap = bootstrap
            .with_approval_broker_grant(SidecarApprovalBrokerGrant::new(
                "app:colossus-vscode",
                ["primary".to_owned()],
            )?)?
            .with_connection_observer(Arc::new(EditorConnection {
                workspace_identity: WorkspaceBinding {
                    version: identity.version(),
                    sha256: identity.sha256().to_owned(),
                },
            }));
    }
    // Windows and macOS persist the same birthtime/file-ID authority as Desktop.
    // Linux's SDK independently retains its descriptor-lifetime identity on launch.
    if matches!(identity.version(), 2 | 3) {
        let expected: WorkspaceIdentity = serde_json::from_value(serde_json::json!({
            "version": identity.version(), "sha256": identity.sha256()
        }))?;
        bootstrap = bootstrap.with_expected_workspace_identity(expected)?;
    }
    #[cfg(target_os = "linux")]
    let workspace_directory = std::fs::File::open(identity.canonical_path())?;
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt as _;
        let captured = colossus_home::capture_linux_workspace_identity(&workspace_directory)?;
        // The current SDK bootstrap cannot represent NFS v5. Keep the existing
        // fail-closed boundary instead of assigning a new object to old state.
        if captured.version() != 4
            || captured.digest() != *Sha256Digest::from_hex(identity.sha256())?.as_bytes()
        {
            return Err("unsupported or changed workspace identity".into());
        }
        let metadata = workspace_directory.metadata()?;
        bootstrap = bootstrap.with_expected_workspace_identity(
            WorkspaceIdentity::from_unix_parts(metadata.dev(), metadata.ino()),
        )?;
    }
    editor_identity.revalidate()?;
    identity.revalidate()?;
    let lifecycle = NativeSidecarLifecycle::new(bootstrap);
    let mut status = lifecycle.subscribe_status();
    // EOF while bootstrapping cancels launch; SDK RAII closes its provisional child.
    let client = tokio::select! {
        result = Colossus::start_sidecar(&lifecycle, options) => result?,
        _ = wire::read(&mut input) => return Ok(()),
    };
    if let Some(probe) = probe {
        let models = tokio::select! {
            result = probe.models() => result,
            _ = wire::read(&mut input) => return client.close().await.map_err(Into::into),
        };
        client.close().await?;
        return wire::write(&serde_json::json!({"type":"models","models":models?}));
    }
    let mut health = tokio::time::interval(Duration::from_secs(3));
    let mut health_failures = 0;
    loop {
        tokio::select! {
            _ = wire::read(&mut input) => break,
            _ = health.tick() => {
                if lifecycle.status() != NativeSidecarStatus::Ready { health_failures = 0; continue; }
                let request = colossus_sdk::ListRunsRequest {
                    session_id: None, statuses: Vec::new(),
                    page: Some(colossus_sdk::PageRequest {page_size: 1, page_token: String::new()}),
                    include_archived: false,
                };
                if !matches!(tokio::time::timeout(Duration::from_secs(3), client.list_runs(request)).await, Ok(Ok(_))) {
                    if lifecycle.status() == NativeSidecarStatus::Ready { health_failures += 1; }
                    if health_failures >= 3 {
                        wire::write(&serde_json::json!({"type":"failed","code":"managed_runtime_stopped"}))?;
                        break;
                    }
                } else { health_failures = 0; }
            }
            changed = status.changed() => {
                if changed.is_err() { break; }
                let state = *status.borrow_and_update();
                if matches!(state, NativeSidecarStatus::Failed(_)) {
                    wire::write(&serde_json::json!({"type":"failed","code":"managed_runtime_stopped"}))?;
                    break;
                }
            }
        }
    }
    client.close().await?;
    wire::write(&serde_json::json!({"type":"stopped"}))?;
    Ok(())
}

fn application_grant(runtime: &ManagedRuntimeConfig) -> Result<SidecarApplicationGrant> {
    let minimal = runtime.access_profile == ManagedAccessProfile::Minimal;
    let mut tools: Vec<String> = if minimal {
        vec!["echo".to_owned()]
    } else {
        [
            "code.exec",
            "echo",
            "filesystem.list",
            "filesystem.read",
            "filesystem.search",
            "git.status",
            "git.diff",
            "patch.preview",
            "patch.apply",
            "shell.run",
            "user.ask",
            "plan.create",
            "plan.update",
            "plan.show",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect()
    };
    // Only explicitly configured services receive a matching grant, and never in Minimal.
    if runtime.access_profile == ManagedAccessProfile::Development {
        if !runtime.search_roles.is_empty() {
            tools.push("web.search".into());
        }
        if !runtime.mcp_servers.is_empty() {
            tools.extend(["mcp.call", "mcp.servers", "mcp.tools", "mcp.search"].map(str::to_owned));
        }
    }
    let grant = SidecarApplicationGrant::new(
        "app:colossus-vscode",
        [
            scopes::RUNS_EXECUTE,
            scopes::RUNS_READ,
            scopes::RUNS_CONTROL,
            scopes::PROMPTS_RESPOND,
        ]
        .into_iter()
        .map(ApiScope::new)
        .collect::<std::result::Result<Vec<_>, _>>()?,
        ["primary".to_owned()],
        tools,
    )?;

    Ok(grant)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn service_tools_require_development_and_configured_routes() {
        let mut runtime = ManagedRuntimeConfig::echo(ManagedAccessProfile::Development);
        let grant = |runtime: &ManagedRuntimeConfig| {
            format!("{:?}", application_grant(runtime).expect("valid grant"))
        };
        assert!(!grant(&runtime).contains("web.search"));
        assert!(!grant(&runtime).contains("mcp."));
        runtime.search_roles.insert("agent".into(), "local".into());
        runtime.mcp_servers.push(
            serde_json::from_value(serde_json::json!({
                "name": "docs", "transport": "streamable_http",
                "url": "https://docs.example/mcp", "args": [], "environment_credentials": {},
                "headers": {}, "credential_headers": {}, "allowed_tools": ["read"],
                "allow_stateless": false, "research_tools": []
            }))
            .expect("managed HTTP server"),
        );
        assert!(grant(&runtime).contains("web.search"));
        assert!(grant(&runtime).contains("mcp.call"));
        runtime.access_profile = ManagedAccessProfile::Minimal;
        assert!(!grant(&runtime).contains("web.search"));
        assert!(!grant(&runtime).contains("mcp."));
    }
}
