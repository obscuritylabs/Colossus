//! Minimal managed-sidecar composition executable.

use colossus_access::AccessProfile;
use colossus_api::{ApiScope, ApplicationKind};
use colossus_grpc::{TlsIdentity, TlsKeySeed};
use colossus_home::{ColossusHome, ConfinedRoot};
use colossus_mcp::{
    McpCredentialHeaderConfig, McpOAuthConfig, McpResearchToolConfig, McpServerConfig,
    McpTransportKind,
};
use colossus_ports::StoreError;
use colossus_provider::{
    CODEX_AUTH_ORIGIN, CODEX_CREDENTIAL_REFERENCE, ChatCompletionsOutputTokenParameter,
    CodexAuthStore, ProviderKind,
};
use colossus_runtime::{
    HostCredentialResolver, JournalPayloadMode, KeyConfig, LogSignalConfig, MetricSignalConfig,
    ModelProfileConfig, ModelsConfig, ObservabilityConfig, OtlpConfig, OtlpProtocol,
    ProviderProfileConfig, ProvidersConfig, ReasoningEffort, RuntimeConfig, RuntimeError,
    RuntimeOpenOptions, SearchConfig, SearchProfileConfig, StorageLocation, TraceSignalConfig,
    WorkspaceIdentityToken,
};
use colossus_sidecar_protocol::{
    AckRequest, ActivatedResponse, BootstrapGrant, BootstrapRequest, ChildFrame,
    ConfigurationInspectionRequest, ConfigurationInspectionResponse, FailureCode, FailureResponse,
    MANAGED_EDITABLE_FIELD_IDS, ManagedAccessProfile, ManagedChatCompletionsOutputTokenParameter,
    ManagedExecutionBoundary, ManagedFieldOverride, ManagedJournalPayloadMode, ManagedMcpTransport,
    ManagedOtlpProtocol, ManagedProviderKind, ManagedReasoningEffort, ManagedRuntimeConfig,
    ManagedSearchKind, PROTOCOL_VERSION, ParentFrame, ReadyResponse, SecretString,
    WorkspaceIdentity as BootstrapWorkspaceIdentity, decode_worker_authentication, read_frame,
    write_frame,
};
use colossus_worker::{
    ApplicationGrant, PublicApiAuthenticationKey, PublicApiDeploymentMode, PublicApiHostOptions,
    WorkerApprovalMode, WorkerAuthenticationKey, WorkerServer,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{File, OpenOptions},
    io::{Read as _, Write as _},
    net::{Ipv4Addr, SocketAddr},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
};
use uuid::Uuid;
use zeroize::Zeroizing;

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _};

mod logging;
#[cfg(all(
    target_os = "macos",
    any(
        feature = "macos-browser-functional-preview",
        all(debug_assertions, feature = "macos-browser-host-acceptance")
    )
))]
mod macos_profile_budget;
#[cfg(all(
    target_os = "macos",
    debug_assertions,
    feature = "macos-browser-host-acceptance"
))]
mod macos_startup_diagnostic;
mod native_browser;
#[cfg(windows)]
mod native_computer;

const MANAGED_SIDECAR_ARGUMENT: &str = "__managed-sidecar-v1";
const CONFIGURATION_INSPECTION_ARGUMENT: &str = "__managed-config-inspection-v1";
const SANDBOX_HELPER_ARGUMENT: &str = "__sandbox-helper";
const SANDBOX_PROBE_ARGUMENT: &str = "__sandbox-protection-probe";
const PUBLIC_API_DIRECTORY: &str = "public-api";
const DESCRIPTOR_FILENAME: &str = "endpoint.json";
const CERTIFICATE_FILENAME: &str = "certificate.pem";
const MANAGED_CONFIG_FILENAME: &str = "managed-config.yaml";
const MANAGED_CA_BUNDLE_FILENAME: &str = "additional-ca-bundle.pem";
const MANAGED_KEYRING_SERVICE: &str = "com.obscuritylabs.colossus.managed-runtime";
const MAX_CA_BUNDLE_BYTES: u64 = 4 * 1024 * 1024;
// The composed agent and effect-gateway futures exceed Tokio's default 2 MiB
// worker stack in debug Desktop builds. Keep the managed runtime's worker
// stack explicit and bounded so ordinary repository effects cannot abort the
// sidecar while their deeply nested futures are polled.
const MANAGED_RUNTIME_THREAD_STACK_BYTES: usize = 8 * 1024 * 1024;

fn build_managed_runtime() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(MANAGED_RUNTIME_THREAD_STACK_BYTES)
        .build()
}

pub(crate) fn main_entry() -> ExitCode {
    if let Some(code) = colossus_code_mode::worker_entry() {
        return code;
    }
    #[cfg(windows)]
    if let Some(code) = colossus_native_computer::run_if_requested() {
        return code;
    }
    let argument = std::env::args_os().nth(1);
    if argument.as_deref() == Some(std::ffi::OsStr::new(CONFIGURATION_INSPECTION_ARGUMENT))
        && std::env::args_os().nth(2).is_none()
    {
        return configuration_inspection_entry();
    }
    if argument.as_deref() == Some(std::ffi::OsStr::new(SANDBOX_HELPER_ARGUMENT)) {
        return match colossus_sandbox::run_helper_stdio() {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::FAILURE,
        };
    }
    if argument.as_deref() == Some(std::ffi::OsStr::new(SANDBOX_PROBE_ARGUMENT)) {
        return match colossus_sandbox::run_native_protection_probe() {
            Ok(()) => ExitCode::SUCCESS,
            Err(_) => ExitCode::FAILURE,
        };
    }
    if argument.as_deref() != Some(std::ffi::OsStr::new(MANAGED_SIDECAR_ARGUMENT))
        || std::env::args_os().nth(2).is_some()
    {
        return ExitCode::FAILURE;
    }
    #[cfg(unix)]
    if !managed_session_is_established() && rustix::process::setsid().is_err() {
        send_failure(None, FailureCode::RuntimeFailed);
        return ExitCode::FAILURE;
    }
    #[cfg(not(any(unix, windows)))]
    {
        send_failure(None, FailureCode::RuntimeFailed);
        return ExitCode::FAILURE;
    }
    #[cfg(windows)]
    let _bootstrap_pipe = match connect_windows_bootstrap_pipe() {
        Ok(pipe) => pipe,
        Err(()) => return ExitCode::FAILURE,
    };

    let mut input = std::io::stdin();
    let request = match read_frame::<_, ParentFrame>(&mut input) {
        Ok(ParentFrame::Bootstrap(request)) if request.validate().is_ok() => *request,
        _ => {
            send_failure(None, FailureCode::InvalidBootstrap);
            return ExitCode::FAILURE;
        }
    };
    let exchange_id = request.exchange_id.clone();
    let runtime = match build_managed_runtime() {
        Ok(runtime) => runtime,
        Err(_) => {
            send_failure(Some(exchange_id), FailureCode::RuntimeFailed);
            return ExitCode::FAILURE;
        }
    };
    match runtime.block_on(run(request, &mut input)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(failure) => {
            send_failure(Some(exchange_id), failure);
            ExitCode::FAILURE
        }
    }
}

fn configuration_inspection_entry() -> ExitCode {
    let request = match read_frame::<_, ConfigurationInspectionRequest>(&mut std::io::stdin()) {
        Ok(request) if request.validate().is_ok() => request,
        _ => return ExitCode::FAILURE,
    };
    let response = inspect_configuration(&request.yaml);
    if response.validate().is_err() || write_frame(&mut std::io::stdout(), &response).is_err() {
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

fn inspect_configuration(yaml: &str) -> ConfigurationInspectionResponse {
    let parsed = serde_saphyr::from_str::<serde_json::Value>(yaml);
    let config = RuntimeConfig::from_yaml(yaml);
    match (parsed, config) {
        (Ok(document), Ok(config)) => {
            let Ok(canonical_config) = serde_json::to_value(config) else {
                return invalid_configuration_inspection();
            };
            let mut explicit_field_ids = Vec::new();
            collect_explicit_field_ids(&document, "", &mut explicit_field_ids);
            explicit_field_ids.sort();
            explicit_field_ids.dedup();
            ConfigurationInspectionResponse {
                protocol_version: PROTOCOL_VERSION,
                canonical_config: Some(canonical_config),
                explicit_field_ids,
                error_code: None,
            }
        }
        _ => invalid_configuration_inspection(),
    }
}

fn invalid_configuration_inspection() -> ConfigurationInspectionResponse {
    ConfigurationInspectionResponse {
        protocol_version: PROTOCOL_VERSION,
        canonical_config: None,
        explicit_field_ids: Vec::new(),
        error_code: Some("invalid_configuration".into()),
    }
}

fn collect_explicit_field_ids(value: &serde_json::Value, prefix: &str, output: &mut Vec<String>) {
    if output.len() >= 4096 {
        return;
    }
    match value {
        serde_json::Value::Object(object)
            if !object.is_empty() && prefix != "agent.roleToolInterfaces" =>
        {
            for (key, child) in object {
                let field = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                collect_explicit_field_ids(child, &field, output);
            }
        }
        _ if !prefix.is_empty() && prefix.len() <= 256 => output.push(prefix.to_owned()),
        _ => {}
    }
}

#[cfg(unix)]
fn managed_session_is_established() -> bool {
    let process = rustix::process::getpid();
    rustix::process::getsid(None).ok() == Some(process)
        && rustix::process::getpgid(None).ok() == Some(process)
}

async fn run(request: BootstrapRequest, input: &mut std::io::Stdin) -> Result<(), FailureCode> {
    let mut browser = None;
    #[cfg(all(windows, debug_assertions, feature = "windows-browser-development"))]
    let mut windows_browser = None;
    #[cfg(all(windows, feature = "windows-browser-functional-preview"))]
    let mut windows_preview = None;
    #[cfg(all(
        target_os = "macos",
        debug_assertions,
        feature = "macos-browser-host-acceptance"
    ))]
    let mut diagnostic = None;
    let result = run_with_browser_owner(
        request,
        input,
        &mut browser,
        #[cfg(all(windows, debug_assertions, feature = "windows-browser-development"))]
        &mut windows_browser,
        #[cfg(all(windows, feature = "windows-browser-functional-preview"))]
        &mut windows_preview,
        #[cfg(all(
            target_os = "macos",
            debug_assertions,
            feature = "macos-browser-host-acceptance"
        ))]
        &mut diagnostic,
    )
    .await;
    if let Some(owner) = browser {
        owner
            .shutdown()
            .await
            .map_err(|_| FailureCode::RuntimeFailed)?;
    }
    #[cfg(all(windows, debug_assertions, feature = "windows-browser-development"))]
    if let Some(owner) = windows_browser {
        owner
            .shutdown()
            .await
            .map_err(|_| FailureCode::RuntimeFailed)?;
    }
    #[cfg(all(windows, feature = "windows-browser-functional-preview"))]
    if let Some(owner) = windows_preview {
        owner
            .shutdown()
            .await
            .map_err(|_| FailureCode::RuntimeFailed)?;
    }
    #[cfg(all(
        target_os = "macos",
        debug_assertions,
        feature = "macos-browser-host-acceptance"
    ))]
    if let Some(owner) = diagnostic {
        // This acknowledges only proxy revocation and direct-child exit.
        // The staged allocation stays on disk because helper clearance is unproven.
        let receipts = owner
            .shutdown_direct_child()
            .await
            .map_err(|_| FailureCode::RuntimeFailed)?;
        let graceful = if owner.is_owned_process_diagnostic() {
            matches!(
                receipts.as_slice(),
                [(
                    _,
                    Some(colossus_sandbox::MacosBrowserShutdownReceipt::GracefulKnownChildrenExit)
                )]
            )
        } else {
            mac_diagnostic_graceful_direct_child(&receipts)
        };
        if result.is_ok() && !graceful {
            return Err(FailureCode::RuntimeFailed);
        }
    }
    result
}

#[cfg(all(
    target_os = "macos",
    debug_assertions,
    feature = "macos-browser-host-acceptance"
))]
fn mac_diagnostic_graceful_direct_child<Session>(
    receipts: &[(
        Session,
        Option<colossus_sandbox::MacosBrowserShutdownReceipt>,
    )],
) -> bool {
    matches!(
        receipts,
        [(
            _,
            Some(colossus_sandbox::MacosBrowserShutdownReceipt::GracefulDirectChildExit)
        )]
    )
}

async fn run_with_browser_owner(
    request: BootstrapRequest,
    input: &mut std::io::Stdin,
    browser: &mut Option<Arc<colossus_runtime::browser_package::InstalledBrowserOwner>>,
    #[cfg(all(windows, debug_assertions, feature = "windows-browser-development"))]
    windows_browser: &mut Option<Arc<colossus_runtime::browser_package::WindowsDevelopmentBrowserOwner>>,
    #[cfg(all(windows, feature = "windows-browser-functional-preview"))]
    windows_preview: &mut Option<
        Arc<colossus_runtime::browser_package::WindowsFunctionalPreviewBrowserOwner>,
    >,
    #[cfg(all(
        target_os = "macos",
        debug_assertions,
        feature = "macos-browser-host-acceptance"
    ))]
    diagnostic: &mut Option<
        Arc<colossus_runtime::browser_package::MacosDiagnosticBrowserOwner>,
    >,
) -> Result<(), FailureCode> {
    let instance_id =
        Uuid::parse_str(&request.instance_id).map_err(|_| FailureCode::InvalidBootstrap)?;
    let instance_dir = private_directory(Path::new(&request.instance_dir))?;
    let instance_root =
        ConfinedRoot::bind(&instance_dir).map_err(|_| FailureCode::InvalidBootstrap)?;
    let colossus_home = request
        .colossus_home
        .as_deref()
        .map(ColossusHome::ensure_at)
        .transpose()
        .map_err(|_| FailureCode::InvalidBootstrap)?;
    let workspace =
        BoundWorkspace::open(Path::new(&request.workspace), &request.workspace_identity)?;
    // Bind process-relative operations to the descriptor that reproduced the native
    // parent's opaque identity. The runtime separately reopens the pathname and checks
    // the same device/inode token as part of workspace lease acquisition.
    #[cfg(unix)]
    rustix::process::fchdir(&workspace.directory).map_err(|_| FailureCode::InvalidWorkspace)?;
    #[cfg(windows)]
    {
        workspace
            .binding
            .revalidate()
            .map_err(|_| FailureCode::InvalidWorkspace)?;
        std::env::set_current_dir(&workspace.canonical_path)
            .map_err(|_| FailureCode::InvalidWorkspace)?;
    }
    let ca_bundle_path = request
        .ca_bundle_path
        .as_deref()
        .map(|path| install_private_ca_bundle(Path::new(path), &instance_dir))
        .transpose()?;
    let source_config = managed_runtime_config(
        &request.runtime,
        instance_id,
        &instance_dir,
        ca_bundle_path.as_deref(),
        request.plaintext_journal_for_development,
    )?;
    let config = source_config
        .resolve_storage_paths(&workspace.canonical_path, instance_root.path())
        .map_err(|_| FailureCode::InvalidConfiguration)?;
    let local_logs = match colossus_observability::LocalLogSink::open(
        &instance_root,
        "sidecar",
        colossus_observability::LocalLogLevel::from_environment(),
    ) {
        Ok(logs) => Some(logs),
        Err(_) => {
            eprintln!("Colossus sidecar operational log storage is unavailable.");
            None
        }
    };
    let observability = colossus_observability::ObservabilityGuard::install_native(
        &config.observability,
        local_logs,
    )
    .map_err(|_| FailureCode::RuntimeFailed)?;
    let mut startup_log = logging::StartupLog::default();
    tracing::info!(target: "colossus.lifecycle", event_name = "sidecar.starting", process_id = std::process::id());
    persist_managed_config(&instance_dir, &config)?;
    if config.browser.enabled {
        // Independent executable seal and fixed adjacent inventory; inherited app
        // configuration cannot select a browser, image, transport or private profile.
        #[cfg(feature = "macos-browser-functional-preview")]
        #[used]
        static MAC_BROWSER: &str = concat!(
            "COLOSSUS_MAC_BROWSER_V1=",
            "0000000000000000000000000000000000000000000000000000000000000000",
            "0000000000000000000000000000000000000000",
            "0000000000000000000000000000000000000000",
            ":END_COLOSSUS_MAC_BROWSER"
        );
        #[cfg(feature = "macos-browser-functional-preview")]
        let manifest = std::hint::black_box(&MAC_BROWSER).as_bytes();
        #[cfg(not(feature = "macos-browser-functional-preview"))]
        let manifest = include_bytes!(concat!(env!("OUT_DIR"), "/browser-manifest.json"));
        *browser = colossus_runtime::browser_package::discover(manifest, &instance_dir)
            .await
            .map_err(|_| FailureCode::InvalidConfiguration)?;
        #[cfg(all(target_os = "macos", feature = "macos-browser-functional-preview"))]
        if browser.is_some() {
            macos_profile_budget::prepare().map_err(|_| FailureCode::InvalidConfiguration)?;
        }
        #[cfg(all(windows, feature = "windows-browser-functional-preview"))]
        {
            if browser.is_some() {
                return Err(FailureCode::InvalidConfiguration);
            }
            *windows_preview =
                colossus_runtime::browser_package::windows_functional_preview_from_compiler_seal(
                    include_bytes!(concat!(
                        env!("OUT_DIR"),
                        "/windows-browser-functional-preview.json"
                    )),
                    &instance_dir,
                )
                .await
                .map_err(|_| FailureCode::InvalidConfiguration)?;
        }
        #[cfg(all(windows, debug_assertions, feature = "windows-browser-development"))]
        {
            if browser.is_some() {
                return Err(FailureCode::InvalidConfiguration);
            }
            *windows_browser = Some(
                colossus_runtime::browser_package::windows_development_from_compiler_selection(
                    include_bytes!(concat!(
                        env!("OUT_DIR"),
                        "/windows-browser-development.json"
                    )),
                )
                .await
                .map_err(|_| FailureCode::InvalidConfiguration)?,
            );
        }
        #[cfg(all(
            target_os = "macos",
            debug_assertions,
            feature = "macos-browser-host-acceptance"
        ))]
        {
            if browser.is_some() {
                return Err(FailureCode::InvalidConfiguration);
            }
            *diagnostic = Some(
                colossus_runtime::browser_package::macos_diagnostic_from_compiler_seal(
                    include_bytes!(concat!(
                        env!("OUT_DIR"),
                        "/mac-browser-acceptance-seal.json"
                    )),
                )
                .await
                .map_err(|_| FailureCode::InvalidConfiguration)?,
            );
            // LaunchServices can start this sealed Debug sidecar with a 256-FD soft
            // limit. The native profile guard retains descriptors for every regular
            // file and directory in the signed allocation to prove inode identity.
            // Raise only this process's soft limit before Runtime snapshots it.
            macos_startup_diagnostic::prepare_native_profile_fd_budget(&instance_root)
                .map_err(|_| FailureCode::InvalidConfiguration)?;
        }
    }

    let mut runtime_options = RuntimeOpenOptions::for_workspace(&workspace.canonical_path)
        .map_err(|_| FailureCode::InvalidWorkspace)?
        .with_expected_workspace_identity(workspace.runtime_identity()?);
    #[cfg(windows)]
    if config.computer.enabled
        && let Some(host) = native_computer::host()?
    {
        runtime_options = runtime_options.with_computer_host(host);
    }
    runtime_options =
        apply_execution_boundary_tool_mode(runtime_options, request.runtime.execution_boundary);
    if let Some(home) = &colossus_home {
        runtime_options = runtime_options
            .with_colossus_home(home.root())
            .map_err(|_| FailureCode::InvalidConfiguration)?;
    }
    runtime_options = apply_instruction_loading_mode(
        runtime_options,
        request.suppress_automatic_agent_instructions,
    );
    #[cfg(all(windows, debug_assertions, feature = "windows-browser-development"))]
    if let Some(owner) = windows_browser.as_ref() {
        runtime_options = runtime_options.with_browser_host(owner.host());
    }
    #[cfg(all(windows, feature = "windows-browser-functional-preview"))]
    if let Some(owner) = windows_preview.as_ref() {
        runtime_options = runtime_options.with_browser_host(owner.host());
    }
    #[cfg(all(
        target_os = "macos",
        debug_assertions,
        feature = "macos-browser-host-acceptance"
    ))]
    if let Some(owner) = diagnostic.as_ref() {
        runtime_options = runtime_options.with_browser_host(owner.host());
    }
    if let (Some(certificate), Some(key)) = (
        request.client_certificate_pem.as_ref(),
        request.client_key_pem.as_ref(),
    ) {
        let identity = colossus_network::ClientIdentity::from_pem_pair(
            certificate.expose().as_bytes(),
            key.expose().as_bytes(),
        )
        .map_err(|_| FailureCode::InvalidConfiguration)?;
        runtime_options = runtime_options.with_client_identity(identity);
    }

    let codex_auth = request
        .codex_auth_path
        .as_deref()
        .map(|path| CodexAuthStore::at_path(PathBuf::from(path)));
    let provider_credentials = HostCredentialResolver::new(
        request
            .host_credentials
            .into_iter()
            .map(|credential| (credential.id, credential.secret.expose().to_owned())),
    )
    .map_err(|_| FailureCode::InvalidConfiguration)?;
    let worker_authentication = request
        .worker_ipc_authentication
        .as_ref()
        .map(decode_worker_authentication)
        .transpose()
        .map_err(|_| FailureCode::InvalidBootstrap)?;
    let provider_credentials = std::sync::Arc::new(provider_credentials);
    // Keep the independently opened child descriptor alive across Runtime::open and
    // for the complete worker lifetime. This prevents inode reuse while the runtime's
    // own retained descriptor and per-effect identity checks are active.
    let _workspace_binding = workspace;
    let approval_mode = if request.risk_auto_approvals {
        WorkerApprovalMode::RiskAuto
    } else {
        WorkerApprovalMode::Ask
    };
    let server = WorkerServer::open_with_verified_browser(
        &config,
        approval_mode,
        runtime_options,
        provider_credentials,
        codex_auth,
        worker_authentication.map(WorkerAuthenticationKey::from_zeroizing),
        browser.clone(),
    )
    .map_err(|error| {
        #[cfg(all(
            target_os = "macos",
            debug_assertions,
            feature = "macos-browser-host-acceptance"
        ))]
        macos_startup_diagnostic::record(&instance_root, &error);
        map_worker_open_failure(error)
    })?
    .prepare_worker_ipc()
    .await
    .map_err(|error| {
        #[cfg(all(
            target_os = "macos",
            debug_assertions,
            feature = "macos-browser-host-acceptance"
        ))]
        macos_startup_diagnostic::record(&instance_root, &error);
        map_worker_open_failure(error)
    })?;

    let mut authentication_root = Zeroizing::new([0_u8; 32]);
    getrandom::fill(authentication_root.as_mut()).map_err(|_| FailureCode::PublicApiSetup)?;
    let credentials = Arc::new(
        server.public_api_credential_manager(PublicApiAuthenticationKey::new(*authentication_root)),
    );
    let primary_grant = application_grant(request.grant.clone())?;
    let approval_broker_grant = request
        .approval_broker_grant
        .clone()
        .map(|grant| approval_broker_grant(&request.grant, grant))
        .transpose()?;
    let connector_grant = request
        .connector_grant
        .clone()
        .map(|grant| {
            connector_application_grant(
                &request.grant,
                request.approval_broker_grant.is_some(),
                grant,
            )
        })
        .transpose()?;
    let public_directory = prepare_public_directory(&instance_dir)?;
    let tls =
        TlsIdentity::from_seed(TlsKeySeed::random().map_err(|_| FailureCode::PublicApiSetup)?)
            .map_err(|_| FailureCode::PublicApiSetup)?;
    let options = PublicApiHostOptions::new(
        SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
        instance_id,
        public_directory.join(DESCRIPTOR_FILENAME),
        public_directory.join(CERTIFICATE_FILENAME),
        tls,
        credentials.as_ref(),
    )
    .map_err(|_| FailureCode::PublicApiSetup)?
    .with_deployment_mode(PublicApiDeploymentMode::Sidecar);
    let server = server
        .enable_public_api(options)
        .await
        .map_err(|_| FailureCode::PublicApiSetup)?;
    let metadata = server
        .public_api_ready_metadata()
        .cloned()
        .ok_or(FailureCode::PublicApiSetup)?;
    let certificate_pem = std::str::from_utf8(metadata.certificate_pem())
        .map_err(|_| FailureCode::PublicApiSetup)?
        .to_owned();
    let grants = std::iter::once(primary_grant)
        .chain(approval_broker_grant.clone())
        .chain(connector_grant)
        .collect::<Vec<_>>();
    let mut issued = credentials
        .issue_pending_batch(&grants)
        .map_err(|_| FailureCode::PublicApiSetup)?;
    let primary_issued = issued.remove(0);
    let approval_broker_issued = if approval_broker_grant.is_some() {
        Some(issued.remove(0))
    } else {
        None
    };
    let connector_issued = issued.pop();
    let connector_credential_id = connector_issued
        .as_ref()
        .map(|credential| credential.credential_id().to_owned());
    let connector_bearer = connector_issued
        .as_ref()
        .map(|credential| SecretString::new(credential.expose_token().to_owned()))
        .transpose()
        .map_err(|_| FailureCode::PublicApiSetup)?;
    let credential_id = primary_issued.credential_id().to_owned();
    let approval_broker_credential_id = approval_broker_issued
        .as_ref()
        .map(|credential| credential.credential_id().to_owned());
    let credential_ids = std::iter::once(credential_id.clone())
        .chain(approval_broker_credential_id.clone())
        .chain(connector_credential_id.clone())
        .collect::<Vec<_>>();
    let bearer = match SecretString::new(primary_issued.expose_token().to_owned()) {
        Ok(bearer) => bearer,
        Err(_) => {
            let _ = credentials.revoke_batch(&credential_ids);
            return Err(FailureCode::PublicApiSetup);
        }
    };
    let approval_broker_bearer = match approval_broker_issued
        .as_ref()
        .map(|credential| SecretString::new(credential.expose_token().to_owned()))
        .transpose()
    {
        Ok(bearer) => bearer,
        Err(_) => {
            let _ = credentials.revoke_batch(&credential_ids);
            return Err(FailureCode::PublicApiSetup);
        }
    };
    let server = match native_browser::prepare(
        server,
        request.native_browser.as_ref(),
        &request.grant.application_id,
        &request.workspace_identity,
        (&instance_dir, instance_id),
        &credential_id,
        &credentials,
    )
    .await
    {
        Ok(server) => server,
        Err(error) => {
            let _ = credentials.revoke_batch(&credential_ids);
            return Err(error);
        }
    };
    let ready = ReadyResponse {
        protocol_version: PROTOCOL_VERSION,
        exchange_id: request.exchange_id.clone(),
        instance_id: metadata.instance_id().to_string(),
        api_major: request.api_major,
        deployment_mode: "sidecar".into(),
        endpoint: metadata.endpoint().to_owned(),
        certificate_pem,
        certificate_sha256: metadata.certificate_sha256().to_owned(),
        credential_id: credential_id.clone(),
        bearer,
        approval_broker_credential_id: approval_broker_credential_id.clone(),
        connector_credential_id: connector_credential_id.clone(),
        approval_broker_bearer,
        connector_bearer,
    };
    if ready.validate().is_err() {
        let _ = credentials.revoke_batch(&credential_ids);
        return Err(FailureCode::PublicApiSetup);
    }
    let ready_result = {
        let mut output = std::io::stdout().lock();
        write_frame(&mut output, &ChildFrame::Ready(ready))
    };
    if ready_result.is_err() {
        let _ = credentials.revoke_batch(&credential_ids);
        return Err(FailureCode::PublicApiSetup);
    }
    drop(primary_issued);
    drop(approval_broker_issued);
    drop(connector_issued);

    let ack = match read_frame::<_, ParentFrame>(input) {
        Ok(ParentFrame::Ack(ack)) => ack,
        _ => {
            let _ = credentials.revoke_batch(&credential_ids);
            return Err(FailureCode::CredentialActivation);
        }
    };
    if ack.connector_credential_id != connector_credential_id {
        let _ = credentials.revoke_batch(&credential_ids);
        return Err(FailureCode::CredentialActivation);
    }
    if let Err(error) = validate_ack(
        &ack,
        &request.exchange_id,
        &credential_id,
        approval_broker_credential_id.as_deref(),
    ) {
        let _ = credentials.revoke_batch(&credential_ids);
        return Err(error);
    }
    match credentials.activate_batch(&credential_ids) {
        Ok(true) => {}
        Ok(false) | Err(_) => {
            let _ = credentials.revoke_batch(&credential_ids);
            return Err(FailureCode::CredentialActivation);
        }
    }
    let observability_diagnostics = observability
        .as_ref()
        .map(colossus_observability::ObservabilityGuard::diagnostics)
        .unwrap_or_default();
    let server = server
        .with_managed_always_on_credential(credential_id.clone())
        .with_observability_diagnostics(move || {
            serde_json::to_value(observability_diagnostics.force_flush()).unwrap_or_else(|_| {
                serde_json::json!({
                    "ready": false,
                    "checks": [{
                        "name": "host",
                        "status": "fail",
                        "detail": "The exporter diagnostic failed safely."
                    }]
                })
            })
        });
    let activated_result = {
        let mut output = std::io::stdout().lock();
        write_frame(
            &mut output,
            &ChildFrame::Activated(ActivatedResponse {
                protocol_version: PROTOCOL_VERSION,
                exchange_id: request.exchange_id,
                credential_id: credential_id.clone(),
                approval_broker_credential_id: approval_broker_credential_id.clone(),
                connector_credential_id: connector_credential_id.clone(),
            }),
        )
    };
    if activated_result.is_err() {
        let _ = credentials.revoke_batch(&credential_ids);
        return Err(FailureCode::CredentialActivation);
    }

    let (guardian_tx, guardian_rx) = tokio::sync::oneshot::channel();
    if std::thread::Builder::new()
        .name("colossus-sidecar-guardian".into())
        .spawn(move || {
            let mut input = std::io::stdin().lock();
            let mut byte = [0_u8; 1];
            let _ = input.read(&mut byte);
            let _ = guardian_tx.send(());
        })
        .is_err()
    {
        let _ = credentials.revoke_batch(&credential_ids);
        return Err(FailureCode::RuntimeFailed);
    }
    let shutdown_credentials = Arc::clone(&credentials);
    let guardian_credential_ids = credential_ids.clone();
    startup_log.ready();
    let serve_result = server
        .serve_until(async move {
            let _ = guardian_rx.await;
            let _ = shutdown_credentials.revoke_batch(&guardian_credential_ids);
        })
        .await;
    // `serve_until` may return before guardian EOF (for example after a transport or
    // runtime failure). Revoke idempotently on every exit path so neither active
    // bootstrap credential survives the supervised sidecar process.
    let _ = credentials.revoke_batch(&credential_ids);
    if serve_result.is_ok() {
        tracing::info!(target: "colossus.lifecycle", event_name = "sidecar.stopped");
    } else {
        tracing::error!(target: "colossus.lifecycle", event_name = "sidecar.failed", error_type = "runtime_failed");
    }
    if let Some(observability) = observability {
        observability.shutdown();
    }
    serve_result.map_err(|_| FailureCode::RuntimeFailed)
}

fn apply_instruction_loading_mode(
    options: RuntimeOpenOptions,
    suppress_automatic_agent_instructions: bool,
) -> RuntimeOpenOptions {
    if suppress_automatic_agent_instructions {
        options.without_automatic_agent_instructions_for_diagnostics()
    } else {
        options
    }
}

fn apply_execution_boundary_tool_mode(
    options: RuntimeOpenOptions,
    boundary: ManagedExecutionBoundary,
) -> RuntimeOpenOptions {
    if boundary == ManagedExecutionBoundary::OfflineIsolated {
        options.without_model_network_tools()
    } else {
        options
    }
}

const fn chat_completions_output_token_parameter(
    parameter: ManagedChatCompletionsOutputTokenParameter,
) -> ChatCompletionsOutputTokenParameter {
    match parameter {
        ManagedChatCompletionsOutputTokenParameter::MaxTokens => {
            ChatCompletionsOutputTokenParameter::MaxTokens
        }
        ManagedChatCompletionsOutputTokenParameter::MaxCompletionTokens => {
            ChatCompletionsOutputTokenParameter::MaxCompletionTokens
        }
        ManagedChatCompletionsOutputTokenParameter::Omit => {
            ChatCompletionsOutputTokenParameter::Omit
        }
    }
}

fn managed_runtime_config(
    managed: &ManagedRuntimeConfig,
    instance_id: Uuid,
    instance_dir: &Path,
    ca_bundle_path: Option<&Path>,
    plaintext_journal_for_development: bool,
) -> Result<RuntimeConfig, FailureCode> {
    managed
        .validate()
        .map_err(|_| FailureCode::InvalidConfiguration)?;
    let mut config = RuntimeConfig::offline_template("state.redb");
    config.storage.location = StorageLocation::HomeWorkspace;
    config.storage.keys = if plaintext_journal_for_development {
        KeyConfig::None
    } else {
        KeyConfig::Platform {
            service: MANAGED_KEYRING_SERVICE.into(),
            journal_key_id: format!("journal-{instance_id}"),
            signing_key_id: format!("checkpoint-{instance_id}"),
        }
    };
    let access_profile = match managed.access_profile {
        ManagedAccessProfile::Minimal => AccessProfile::Minimal,
        ManagedAccessProfile::Development => AccessProfile::Development,
        ManagedAccessProfile::AllowAll => AccessProfile::AllowAll,
        ManagedAccessProfile::Pinned => AccessProfile::Pinned,
    };
    config.set_access_profile(access_profile);
    config.network.ca_bundle_path = ca_bundle_path.map(Path::to_path_buf);
    match managed.execution_boundary {
        ManagedExecutionBoundary::FullAccess => {
            config.sandbox.backend = "danger_full_access".into();
            config.sandbox.profile = "offline-default".into();
            config.sandbox.allow_broker_fallback = false;
            config.sandbox.acknowledge_external_boundary = false;
            config.sandbox.acknowledge_danger_full_access = true;
        }
        ManagedExecutionBoundary::WorkspaceIsolated => {
            config.use_platform_isolating_sandbox("workspace-development");
        }
        ManagedExecutionBoundary::OfflineIsolated => {
            config.use_platform_isolating_sandbox("offline-default");
        }
    }
    config.providers = ProvidersConfig {
        profiles: managed
            .providers
            .iter()
            .map(|provider| {
                let kind = match provider.kind {
                    ManagedProviderKind::Echo => ProviderKind::Echo,
                    ManagedProviderKind::OpenAiResponses => ProviderKind::OpenAiResponses,
                    ManagedProviderKind::OpenAiCompatible => ProviderKind::OpenAiCompatible,
                    ManagedProviderKind::AnthropicMessages => ProviderKind::AnthropicMessages,
                    ManagedProviderKind::OpenAiCodex => ProviderKind::OpenAiCodex,
                };
                (
                    provider.profile.clone(),
                    ProviderProfileConfig {
                        kind,
                        base_url: provider.base_url.clone(),
                        credential_reference: if provider.kind == ManagedProviderKind::OpenAiCodex {
                            Some(CODEX_CREDENTIAL_REFERENCE.into())
                        } else {
                            provider
                                .credential_id
                                .as_ref()
                                .map(|identifier| format!("host:{identifier}"))
                        },
                        timeout_ms: Some(provider.timeout_ms),
                        generation_timeout_ms: None,
                        chat_completions_output_token_parameter: provider
                            .chat_completions_output_token_parameter
                            .map(chat_completions_output_token_parameter),
                    },
                )
            })
            .collect(),
    };
    config.models = ModelsConfig {
        profiles: managed
            .models
            .iter()
            .map(|model| {
                (
                    model.profile.clone(),
                    ModelProfileConfig {
                        provider_profile: model.provider_profile.clone(),
                        model: model.model.clone(),
                        context_window_tokens: model.context_window_tokens,
                        max_output_tokens: model.max_output_tokens,
                        capabilities: model.capabilities.into(),
                        reasoning_effort: model.reasoning_effort.map(reasoning_effort),
                    },
                )
            })
            .collect(),
        roles: managed.roles.clone(),
    };
    config.search = SearchConfig {
        profiles: managed
            .search_profiles
            .iter()
            .map(|profile| {
                let credential_reference = profile
                    .credential_id
                    .as_ref()
                    .map(|credential| format!("host:{credential}"));
                let value = match profile.kind {
                    ManagedSearchKind::Searxng => SearchProfileConfig::Searxng {
                        endpoint: profile.endpoint.clone(),
                        credential_reference,
                        auth_header: profile
                            .auth_header
                            .clone()
                            .unwrap_or_else(|| "X-Searxng-Key".into()),
                        user_agent: "colossus-desktop/0.10".into(),
                        timeout_ms: profile.timeout_ms,
                    },
                    ManagedSearchKind::SerpApi => SearchProfileConfig::SerpApi {
                        endpoint: profile.endpoint.clone(),
                        credential_reference: credential_reference
                            .expect("validated managed SerpAPI credential"),
                        user_agent: "colossus-desktop/0.10".into(),
                        timeout_ms: profile.timeout_ms,
                    },
                };
                (profile.profile.clone(), value)
            })
            .collect(),
        roles: managed.search_roles.clone(),
    };
    config.mcp.servers = managed
        .mcp_servers
        .iter()
        .map(|server| {
            (
                server.name.clone(),
                McpServerConfig {
                    transport: match server.transport {
                        ManagedMcpTransport::Stdio => McpTransportKind::Stdio,
                        ManagedMcpTransport::StreamableHttp => McpTransportKind::StreamableHttp,
                    },
                    command: server
                        .command
                        .as_deref()
                        .map_or_else(PathBuf::new, PathBuf::from),
                    args: server.args.clone(),
                    working_directory: server.working_directory.as_deref().map(PathBuf::from),
                    environment: server
                        .environment_credentials
                        .iter()
                        .map(|(name, credential)| (name.clone(), format!("host:{credential}")))
                        .collect(),
                    literal_environment: BTreeMap::new(),
                    url: server.url.clone(),
                    headers: server.headers.clone(),
                    credential_headers: server
                        .credential_headers
                        .iter()
                        .map(|(name, credential)| {
                            (
                                name.clone(),
                                McpCredentialHeaderConfig {
                                    scheme: credential.scheme.clone(),
                                    reference: format!("host:{}", credential.credential_id),
                                },
                            )
                        })
                        .collect(),
                    allow_stateless: server.allow_stateless,
                    protocol_version: server.protocol_version,
                    enable_tasks: false,
                    oauth: server.oauth.as_ref().map(|oauth| McpOAuthConfig {
                        client_id: oauth.client_id.clone(),
                        client_secret_reference: oauth
                            .client_secret_credential_id
                            .as_ref()
                            .map(|credential| format!("host:{credential}")),
                        callback_port: oauth.callback_port,
                        scopes: oauth.scopes.clone(),
                    }),
                    allowed_tools: server.allowed_tools.clone(),
                    research_tools: server
                        .research_tools
                        .iter()
                        .map(|tool| McpResearchToolConfig {
                            tool: tool.tool.clone(),
                            title: tool.title.clone(),
                            arguments: tool.arguments.clone(),
                        })
                        .collect(),
                    timeout_ms: server.timeout_ms,
                    max_output_bytes: server.max_output_bytes,
                    effect_action_prefix: None,
                    provenance: None,
                },
            )
        })
        .collect();
    if let Some(telemetry) = &managed.telemetry {
        config.observability = ObservabilityConfig {
            enabled: telemetry.traces_enabled
                || telemetry.metrics_enabled
                || telemetry.logs_otlp
                || telemetry.logs_stdout_json
                || telemetry.journal_payloads != ManagedJournalPayloadMode::Disabled,
            service_name: telemetry.name.clone(),
            resource_attributes: telemetry.resource_attributes.clone(),
            traces: TraceSignalConfig {
                enabled: telemetry.traces_enabled,
                sample_ratio: f64::from(telemetry.trace_sample_ratio_millionths) / 1_000_000.0,
            },
            metrics: MetricSignalConfig {
                enabled: telemetry.metrics_enabled,
                export_interval_ms: telemetry.metric_export_interval_ms,
            },
            logs: LogSignalConfig {
                otlp: telemetry.logs_otlp,
                stdout_json: telemetry.logs_stdout_json,
                journal_payloads: match telemetry.journal_payloads {
                    ManagedJournalPayloadMode::Disabled => JournalPayloadMode::Disabled,
                    ManagedJournalPayloadMode::Metadata => JournalPayloadMode::Metadata,
                    ManagedJournalPayloadMode::Full => JournalPayloadMode::Full,
                },
                acknowledge_sensitive_content: telemetry.acknowledge_sensitive_content,
            },
            otlp: OtlpConfig {
                endpoint: telemetry.endpoint.clone(),
                protocol: match telemetry.protocol {
                    ManagedOtlpProtocol::Grpc => OtlpProtocol::Grpc,
                    ManagedOtlpProtocol::HttpProtobuf => OtlpProtocol::HttpProtobuf,
                },
                timeout_ms: telemetry.timeout_ms,
                acknowledge_insecure_transport: telemetry.acknowledge_insecure_transport,
            },
        };
    }
    apply_managed_field_overrides(&mut config, &managed.field_overrides)?;
    config.sandbox.executables.extend(
        managed
            .mcp_servers
            .iter()
            .filter_map(|server| server.command.as_deref())
            .map(PathBuf::from),
    );
    config.sandbox.environment.extend(
        managed
            .mcp_servers
            .iter()
            .flat_map(|server| server.environment_credentials.keys().cloned()),
    );
    let mut network_destinations = config
        .sandbox
        .network_destinations
        .iter()
        .cloned()
        .collect::<BTreeSet<_>>();
    network_destinations.extend(
        managed
            .providers
            .iter()
            .filter_map(|provider| provider.base_url.as_deref())
            .map(|base_url| {
                url::Url::parse(base_url)
                    .map_err(|_| FailureCode::InvalidConfiguration)
                    .map(|url| url.origin().ascii_serialization())
            })
            .collect::<Result<BTreeSet<_>, _>>()?,
    );
    for endpoint in managed
        .search_profiles
        .iter()
        .map(|profile| profile.endpoint.as_str())
    {
        let origin = url::Url::parse(endpoint)
            .map_err(|_| FailureCode::InvalidConfiguration)?
            .origin()
            .ascii_serialization();
        network_destinations.insert(origin);
    }
    if let Some(endpoint) = managed
        .telemetry
        .as_ref()
        .and_then(|telemetry| telemetry.endpoint.as_deref())
    {
        let origin = url::Url::parse(endpoint)
            .map_err(|_| FailureCode::InvalidConfiguration)?
            .origin()
            .ascii_serialization();
        network_destinations.insert(origin);
    }
    for endpoint in managed
        .mcp_servers
        .iter()
        .filter_map(|server| server.url.as_deref())
    {
        let origin = url::Url::parse(endpoint)
            .map_err(|_| FailureCode::InvalidConfiguration)?
            .origin()
            .ascii_serialization();
        network_destinations.insert(origin);
    }
    if managed
        .providers
        .iter()
        .any(|provider| provider.kind == ManagedProviderKind::OpenAiCodex)
    {
        network_destinations.insert("https://chatgpt.com".into());
        network_destinations.insert(CODEX_AUTH_ORIGIN.into());
    }
    config.sandbox.network_destinations = network_destinations.into_iter().collect();
    config.memory.index_path = Some(PathBuf::from("memory-index"));
    config.workflows.user = instance_dir.join("workflows");
    let yaml = config
        .to_yaml()
        .map_err(|_| FailureCode::InvalidConfiguration)?;
    RuntimeConfig::from_yaml(&yaml).map_err(|_| FailureCode::InvalidConfiguration)
}

fn apply_managed_field_overrides(
    config: &mut RuntimeConfig,
    overrides: &[ManagedFieldOverride],
) -> Result<(), FailureCode> {
    const LOCKED_FIELDS: [&str; 15] = [
        "schemaVersion",
        "storage",
        "network.caBundlePath",
        "network.clientCertificatePath",
        "network.clientKeyPath",
        "providers",
        "models",
        "search",
        "mcp",
        "observability",
        "sandbox.backend",
        "memory.indexPath",
        "plugins.trustProfiles",
        "plugins.registries",
        "workflows.user",
    ];
    let agent =
        serde_json::to_value(&config.agent).map_err(|_| FailureCode::InvalidConfiguration)?;
    let subagents =
        serde_json::to_value(&config.subagents).map_err(|_| FailureCode::InvalidConfiguration)?;
    let mut value =
        serde_json::to_value(&*config).map_err(|_| FailureCode::InvalidConfiguration)?;
    let root = value
        .as_object_mut()
        .ok_or(FailureCode::InvalidConfiguration)?;
    root.entry("agent").or_insert(agent);
    root.entry("subagents").or_insert(subagents);
    for field in overrides {
        if !MANAGED_EDITABLE_FIELD_IDS.contains(&field.field_id.as_str())
            || LOCKED_FIELDS.iter().any(|locked| {
                field.field_id == *locked
                    || field
                        .field_id
                        .strip_prefix(locked)
                        .is_some_and(|suffix| suffix.starts_with('.'))
            })
        {
            return Err(FailureCode::InvalidConfiguration);
        }
        replace_existing_configuration_field(&mut value, &field.field_id, field.value.clone())?;
    }
    *config = serde_json::from_value(value).map_err(|_| FailureCode::InvalidConfiguration)?;
    Ok(())
}

fn replace_existing_configuration_field(
    root: &mut serde_json::Value,
    field_id: &str,
    replacement: serde_json::Value,
) -> Result<(), FailureCode> {
    let mut segments = field_id.split('.').peekable();
    let mut current = root;
    while let Some(segment) = segments.next() {
        let object = current
            .as_object_mut()
            .ok_or(FailureCode::InvalidConfiguration)?;
        if segments.peek().is_none() {
            let field = object
                .get_mut(segment)
                .ok_or(FailureCode::InvalidConfiguration)?;
            *field = replacement;
            return Ok(());
        }
        current = object
            .get_mut(segment)
            .ok_or(FailureCode::InvalidConfiguration)?;
    }
    Err(FailureCode::InvalidConfiguration)
}

const fn reasoning_effort(effort: ManagedReasoningEffort) -> ReasoningEffort {
    match effort {
        ManagedReasoningEffort::None => ReasoningEffort::None,
        ManagedReasoningEffort::Minimal => ReasoningEffort::Minimal,
        ManagedReasoningEffort::Low => ReasoningEffort::Low,
        ManagedReasoningEffort::Medium => ReasoningEffort::Medium,
        ManagedReasoningEffort::High => ReasoningEffort::High,
        ManagedReasoningEffort::XHigh => ReasoningEffort::XHigh,
        ManagedReasoningEffort::Max => ReasoningEffort::Max,
        ManagedReasoningEffort::Ultra => ReasoningEffort::Ultra,
    }
}

fn install_private_ca_bundle(
    source_path: &Path,
    instance_dir: &Path,
) -> Result<PathBuf, FailureCode> {
    let bytes = read_private_ca_bundle(source_path)?;
    colossus_network::AdditionalRootCertificates::from_pem_bundle(&bytes)
        .map_err(|_| FailureCode::InvalidConfiguration)?;
    let destination = instance_dir.join(MANAGED_CA_BUNDLE_FILENAME);
    persist_private_bytes(instance_dir, &destination, &bytes)?;
    Ok(destination)
}

#[cfg(unix)]
fn read_private_ca_bundle(path: &Path) -> Result<Vec<u8>, FailureCode> {
    let canonical = std::fs::canonicalize(path).map_err(|_| FailureCode::InvalidConfiguration)?;
    let before = std::fs::symlink_metadata(path).map_err(|_| FailureCode::InvalidConfiguration)?;
    if canonical != path
        || !before.file_type().is_file()
        || before.uid() != rustix::process::getuid().as_raw()
        || before.mode() & 0o077 != 0
        || before.len() > MAX_CA_BUNDLE_BYTES
    {
        return Err(FailureCode::InvalidConfiguration);
    }
    let mut source = File::open(path).map_err(|_| FailureCode::InvalidConfiguration)?;
    let opened = source
        .metadata()
        .map_err(|_| FailureCode::InvalidConfiguration)?;
    if opened.dev() != before.dev() || opened.ino() != before.ino() {
        return Err(FailureCode::InvalidConfiguration);
    }
    let mut bytes = Vec::with_capacity(usize::try_from(before.len()).unwrap_or(0));
    std::io::Read::by_ref(&mut source)
        .take(MAX_CA_BUNDLE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| FailureCode::InvalidConfiguration)?;
    if bytes.len() as u64 > MAX_CA_BUNDLE_BYTES {
        return Err(FailureCode::InvalidConfiguration);
    }
    Ok(bytes)
}

#[cfg(windows)]
fn read_private_ca_bundle(path: &Path) -> Result<Vec<u8>, FailureCode> {
    let binding = colossus_windows_native::BoundPath::open_file(path)
        .map_err(|_| FailureCode::InvalidConfiguration)?;
    binding
        .validate_private_owner_dacl()
        .and_then(|()| binding.revalidate())
        .map_err(|_| FailureCode::InvalidConfiguration)?;
    let mut source = binding
        .try_clone_file()
        .map_err(|_| FailureCode::InvalidConfiguration)?;
    let mut bytes = Vec::new();
    std::io::Read::by_ref(&mut source)
        .take(MAX_CA_BUNDLE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| FailureCode::InvalidConfiguration)?;
    if bytes.len() as u64 > MAX_CA_BUNDLE_BYTES {
        return Err(FailureCode::InvalidConfiguration);
    }
    binding
        .revalidate()
        .map_err(|_| FailureCode::InvalidConfiguration)?;
    Ok(bytes)
}

#[cfg(not(any(unix, windows)))]
fn read_private_ca_bundle(_path: &Path) -> Result<Vec<u8>, FailureCode> {
    Err(FailureCode::InvalidConfiguration)
}

#[cfg(unix)]
fn persist_private_bytes(
    instance_dir: &Path,
    destination: &Path,
    bytes: &[u8],
) -> Result<(), FailureCode> {
    let temporary = instance_dir.join(format!(".ca-bundle.{}.tmp", Uuid::now_v7()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)
        .map_err(|_| FailureCode::InvalidInstanceDirectory)?;
    if file.write_all(bytes).is_err() || file.sync_all().is_err() {
        let _ = std::fs::remove_file(&temporary);
        return Err(FailureCode::InvalidInstanceDirectory);
    }
    drop(file);
    if std::fs::rename(&temporary, destination).is_err() {
        let _ = std::fs::remove_file(&temporary);
        return Err(FailureCode::InvalidInstanceDirectory);
    }
    std::fs::File::open(instance_dir)
        .and_then(|directory| directory.sync_all())
        .map_err(|_| FailureCode::InvalidInstanceDirectory)
}

#[cfg(windows)]
fn persist_private_bytes(
    instance_dir: &Path,
    destination: &Path,
    bytes: &[u8],
) -> Result<(), FailureCode> {
    let temporary = instance_dir.join(format!(".ca-bundle.{}.tmp", Uuid::now_v7()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(|_| FailureCode::InvalidInstanceDirectory)?;
    if file.write_all(bytes).is_err() || file.sync_all().is_err() {
        let _ = std::fs::remove_file(&temporary);
        return Err(FailureCode::InvalidInstanceDirectory);
    }
    drop(file);
    if std::fs::rename(&temporary, destination).is_err() {
        let _ = std::fs::remove_file(&temporary);
        return Err(FailureCode::InvalidInstanceDirectory);
    }
    let binding = colossus_windows_native::BoundPath::open_file(destination)
        .map_err(|_| FailureCode::InvalidInstanceDirectory)?;
    binding
        .validate_private_owner_dacl()
        .and_then(|()| binding.revalidate())
        .map_err(|_| FailureCode::InvalidInstanceDirectory)
}

#[cfg(not(any(unix, windows)))]
fn persist_private_bytes(
    _instance_dir: &Path,
    _destination: &Path,
    _bytes: &[u8],
) -> Result<(), FailureCode> {
    Err(FailureCode::InvalidInstanceDirectory)
}

#[cfg(unix)]
fn persist_managed_config(instance_dir: &Path, config: &RuntimeConfig) -> Result<(), FailureCode> {
    let yaml = config
        .to_yaml()
        .map_err(|_| FailureCode::InvalidConfiguration)?;
    let destination = instance_dir.join(MANAGED_CONFIG_FILENAME);
    let temporary = instance_dir.join(format!(".{MANAGED_CONFIG_FILENAME}.{}.tmp", Uuid::now_v7()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temporary)
        .map_err(|_| FailureCode::InvalidInstanceDirectory)?;
    if file.write_all(yaml.as_bytes()).is_err() || file.sync_all().is_err() {
        let _ = std::fs::remove_file(&temporary);
        return Err(FailureCode::InvalidInstanceDirectory);
    }
    drop(file);
    if std::fs::rename(&temporary, &destination).is_err() {
        let _ = std::fs::remove_file(&temporary);
        return Err(FailureCode::InvalidInstanceDirectory);
    }
    std::fs::File::open(instance_dir)
        .and_then(|directory| directory.sync_all())
        .map_err(|_| FailureCode::InvalidInstanceDirectory)
}

#[cfg(windows)]
fn persist_managed_config(instance_dir: &Path, config: &RuntimeConfig) -> Result<(), FailureCode> {
    let yaml = config
        .to_yaml()
        .map_err(|_| FailureCode::InvalidConfiguration)?;
    let destination = instance_dir.join(MANAGED_CONFIG_FILENAME);
    let temporary = instance_dir.join(format!(".{MANAGED_CONFIG_FILENAME}.{}.tmp", Uuid::now_v7()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(|_| FailureCode::InvalidInstanceDirectory)?;
    if file.write_all(yaml.as_bytes()).is_err() || file.sync_all().is_err() {
        let _ = std::fs::remove_file(&temporary);
        return Err(FailureCode::InvalidInstanceDirectory);
    }
    drop(file);
    if std::fs::rename(&temporary, &destination).is_err() {
        let _ = std::fs::remove_file(&temporary);
        return Err(FailureCode::InvalidInstanceDirectory);
    }
    let binding = colossus_windows_native::BoundPath::open_file(&destination)
        .map_err(|_| FailureCode::InvalidInstanceDirectory)?;
    binding
        .validate_private_owner_dacl()
        .and_then(|()| binding.revalidate())
        .map_err(|_| FailureCode::InvalidInstanceDirectory)
}

fn application_grant(
    grant: colossus_sidecar_protocol::BootstrapGrant,
) -> Result<ApplicationGrant, FailureCode> {
    let scopes = grant
        .scopes
        .into_iter()
        .map(ApiScope::new)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| FailureCode::InvalidBootstrap)?;
    ApplicationGrant::new(
        grant.application_id,
        ApplicationKind::Sidecar,
        scopes,
        grant.allowed_roles,
        grant.allowed_tools,
    )
    .map_err(|_| FailureCode::InvalidBootstrap)
}

fn approval_broker_grant(
    primary: &BootstrapGrant,
    broker: BootstrapGrant,
) -> Result<ApplicationGrant, FailureCode> {
    let primary_roles = primary
        .allowed_roles
        .iter()
        .collect::<std::collections::BTreeSet<_>>();
    if broker.application_id != primary.application_id
        || broker.scopes.as_slice() != [colossus_api::scopes::APPROVALS_RESPOND]
        || !broker.allowed_tools.is_empty()
        || primary
            .scopes
            .iter()
            .any(|scope| scope == colossus_api::scopes::APPROVALS_RESPOND)
        || broker
            .allowed_roles
            .iter()
            .any(|role| !primary_roles.contains(role))
    {
        return Err(FailureCode::InvalidBootstrap);
    }
    application_grant(broker)
}

fn connector_application_grant(
    primary: &BootstrapGrant,
    has_broker: bool,
    connector: BootstrapGrant,
) -> Result<ApplicationGrant, FailureCode> {
    if connector.application_id == primary.application_id
        || connector
            .allowed_roles
            .iter()
            .any(|role| !primary.allowed_roles.contains(role))
        || connector
            .allowed_tools
            .iter()
            .any(|tool| !primary.allowed_tools.contains(tool))
        || connector.scopes.iter().any(|scope| {
            scope == colossus_api::scopes::WORKSPACE_ACTIVITY_READ
                || !(primary.scopes.contains(scope)
                    || scope == colossus_api::scopes::APPROVALS_RESPOND && has_broker)
        })
    {
        return Err(FailureCode::InvalidBootstrap);
    }
    application_grant(connector)
}

fn validate_ack(
    ack: &AckRequest,
    exchange_id: &str,
    credential_id: &str,
    approval_broker_credential_id: Option<&str>,
) -> Result<(), FailureCode> {
    if ack.protocol_version != PROTOCOL_VERSION
        || ack.exchange_id != exchange_id
        || ack.credential_id != credential_id
        || ack.approval_broker_credential_id.as_deref() != approval_broker_credential_id
    {
        return Err(FailureCode::CredentialActivation);
    }
    Ok(())
}

fn send_failure(exchange_id: Option<String>, code: FailureCode) {
    let mut output = std::io::stdout().lock();
    let _ = write_frame(
        &mut output,
        &ChildFrame::Failed(FailureResponse {
            protocol_version: PROTOCOL_VERSION,
            exchange_id,
            code,
        }),
    );
    let _ = output.flush();
}

fn map_worker_open_failure(error: colossus_worker::WorkerError) -> FailureCode {
    match error {
        colossus_worker::WorkerError::Runtime(RuntimeError::Store(StoreError::WriterLeaseHeld))
        | colossus_worker::WorkerError::Store(StoreError::WriterLeaseHeld) => {
            FailureCode::WorkspaceBusy
        }
        colossus_worker::WorkerError::Runtime(RuntimeError::Store(
            StoreError::WorkspaceIdentityChanged,
        ))
        | colossus_worker::WorkerError::Store(StoreError::WorkspaceIdentityChanged) => {
            FailureCode::InvalidWorkspace
        }
        colossus_worker::WorkerError::Runtime(RuntimeError::Config(_)) => {
            FailureCode::InvalidConfiguration
        }
        _ => FailureCode::RuntimeFailed,
    }
}

/// Child-side binding of the workspace named by the private bootstrap request.
///
/// This descriptor is independent of the parent's descriptor. Reproducing the opaque
/// identity proves both processes opened the same Unix kernel object; retaining it also
/// lets `fchdir` avoid a second path lookup. Runtime lease acquisition performs the
/// final path reopen with the derived expected token before any adapter is composed.
#[cfg(unix)]
struct BoundWorkspace {
    directory: File,
    canonical_path: PathBuf,
    device: u64,
    inode: u64,
    #[cfg(target_os = "macos")]
    birth_seconds: i64,
    #[cfg(target_os = "macos")]
    birth_nanoseconds: i64,
}

#[cfg(windows)]
struct BoundWorkspace {
    binding: colossus_windows_native::BoundPath,
    canonical_path: PathBuf,
}

#[cfg(unix)]
impl BoundWorkspace {
    fn open(path: &Path, expected: &BootstrapWorkspaceIdentity) -> Result<Self, FailureCode> {
        use rustix::fs::{Mode, OFlags, open};

        expected
            .validate()
            .map_err(|_| FailureCode::InvalidWorkspace)?;
        let canonical_path =
            std::fs::canonicalize(path).map_err(|_| FailureCode::InvalidWorkspace)?;
        if canonical_path.as_os_str() != path.as_os_str() {
            return Err(FailureCode::InvalidWorkspace);
        }
        let before = std::fs::symlink_metadata(&canonical_path)
            .map_err(|_| FailureCode::InvalidWorkspace)?;
        if before.file_type().is_symlink() || !before.is_dir() {
            return Err(FailureCode::InvalidWorkspace);
        }
        let directory = File::from(
            open(
                &canonical_path,
                OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::NOFOLLOW,
                Mode::empty(),
            )
            .map_err(|_| FailureCode::InvalidWorkspace)?,
        );
        let opened = directory
            .metadata()
            .map_err(|_| FailureCode::InvalidWorkspace)?;
        let after = std::fs::symlink_metadata(&canonical_path)
            .map_err(|_| FailureCode::InvalidWorkspace)?;
        if !opened.is_dir()
            || after.file_type().is_symlink()
            || !after.is_dir()
            || before.dev() != opened.dev()
            || before.ino() != opened.ino()
            || after.dev() != opened.dev()
            || after.ino() != opened.ino()
        {
            return Err(FailureCode::InvalidWorkspace);
        }
        #[cfg(target_os = "macos")]
        {
            use std::os::macos::fs::MetadataExt as _;

            if opened.st_birthtime() <= 0
                || !(0..1_000_000_000).contains(&opened.st_birthtime_nsec())
                || before.st_birthtime() != opened.st_birthtime()
                || before.st_birthtime_nsec() != opened.st_birthtime_nsec()
                || after.st_birthtime() != opened.st_birthtime()
                || after.st_birthtime_nsec() != opened.st_birthtime_nsec()
            {
                return Err(FailureCode::InvalidWorkspace);
            }
        }
        let device = opened.dev();
        let inode = opened.ino();
        #[cfg(target_os = "macos")]
        let actual = BootstrapWorkspaceIdentity::from_macos_parts(
            device,
            inode,
            {
                use std::os::macos::fs::MetadataExt as _;
                opened.st_birthtime()
            },
            {
                use std::os::macos::fs::MetadataExt as _;
                opened.st_birthtime_nsec()
            },
        )
        .map_err(|_| FailureCode::InvalidWorkspace)?;
        #[cfg(not(target_os = "macos"))]
        let actual = BootstrapWorkspaceIdentity::from_unix_parts(device, inode);
        if actual != *expected {
            return Err(FailureCode::InvalidWorkspace);
        }
        Ok(Self {
            directory,
            canonical_path,
            device,
            inode,
            #[cfg(target_os = "macos")]
            birth_seconds: {
                use std::os::macos::fs::MetadataExt as _;
                opened.st_birthtime()
            },
            #[cfg(target_os = "macos")]
            birth_nanoseconds: {
                use std::os::macos::fs::MetadataExt as _;
                opened.st_birthtime_nsec()
            },
        })
    }

    fn runtime_identity(&self) -> Result<WorkspaceIdentityToken, FailureCode> {
        #[cfg(target_os = "macos")]
        {
            WorkspaceIdentityToken::from_macos_parts(
                self.device,
                self.inode,
                self.birth_seconds,
                self.birth_nanoseconds,
            )
            .ok_or(FailureCode::InvalidWorkspace)
        }
        #[cfg(not(target_os = "macos"))]
        {
            Ok(WorkspaceIdentityToken::from_unix_parts(
                self.device,
                self.inode,
            ))
        }
    }
}

#[cfg(windows)]
impl BoundWorkspace {
    fn open(path: &Path, expected: &BootstrapWorkspaceIdentity) -> Result<Self, FailureCode> {
        expected
            .validate_current()
            .map_err(|_| FailureCode::InvalidWorkspace)?;
        let binding = colossus_windows_native::BoundPath::open_directory(path)
            .map_err(|_| FailureCode::InvalidWorkspace)?;
        let identity = binding.identity();
        let actual = BootstrapWorkspaceIdentity::from_windows_parts(
            identity.volume_serial_number,
            identity.file_id,
        )
        .map_err(|_| FailureCode::InvalidWorkspace)?;
        if actual != *expected {
            return Err(FailureCode::InvalidWorkspace);
        }
        let canonical_path = binding.canonical_path().to_owned();
        Ok(Self {
            binding,
            canonical_path,
        })
    }

    fn runtime_identity(&self) -> Result<WorkspaceIdentityToken, FailureCode> {
        self.binding
            .revalidate()
            .map_err(|_| FailureCode::InvalidWorkspace)?;
        let identity = self.binding.identity();
        WorkspaceIdentityToken::from_windows_parts(identity.volume_serial_number, identity.file_id)
            .ok_or(FailureCode::InvalidWorkspace)
    }
}

#[cfg(unix)]
fn private_directory(path: &Path) -> Result<PathBuf, FailureCode> {
    let canonical =
        std::fs::canonicalize(path).map_err(|_| FailureCode::InvalidInstanceDirectory)?;
    let metadata =
        std::fs::symlink_metadata(path).map_err(|_| FailureCode::InvalidInstanceDirectory)?;
    if canonical != path
        || !metadata.file_type().is_dir()
        || metadata.uid() != rustix::process::getuid().as_raw()
        || metadata.mode() & 0o077 != 0
    {
        return Err(FailureCode::InvalidInstanceDirectory);
    }
    Ok(canonical)
}

#[cfg(windows)]
fn private_directory(path: &Path) -> Result<PathBuf, FailureCode> {
    let binding = colossus_windows_native::BoundPath::open_directory(path)
        .map_err(|_| FailureCode::InvalidInstanceDirectory)?;
    binding
        .validate_private_owner_dacl()
        .and_then(|()| binding.revalidate())
        .map_err(|_| FailureCode::InvalidInstanceDirectory)?;
    Ok(binding.canonical_path().to_owned())
}

#[cfg(not(any(unix, windows)))]
fn private_directory(_path: &Path) -> Result<PathBuf, FailureCode> {
    Err(FailureCode::InvalidInstanceDirectory)
}

#[cfg(unix)]
fn prepare_public_directory(instance_dir: &Path) -> Result<PathBuf, FailureCode> {
    let path = instance_dir.join(PUBLIC_API_DIRECTORY);
    match std::fs::symlink_metadata(&path) {
        Ok(metadata) => {
            if !metadata.file_type().is_dir()
                || metadata.uid() != rustix::process::getuid().as_raw()
                || metadata.mode() & 0o077 != 0
            {
                return Err(FailureCode::InvalidInstanceDirectory);
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(&path)
                .map_err(|_| FailureCode::InvalidInstanceDirectory)?;
        }
        Err(_) => return Err(FailureCode::InvalidInstanceDirectory),
    }
    let canonical =
        std::fs::canonicalize(&path).map_err(|_| FailureCode::InvalidInstanceDirectory)?;
    if canonical.parent() != Some(instance_dir) {
        return Err(FailureCode::InvalidInstanceDirectory);
    }
    Ok(canonical)
}

#[cfg(windows)]
fn prepare_public_directory(instance_dir: &Path) -> Result<PathBuf, FailureCode> {
    let path = instance_dir.join(PUBLIC_API_DIRECTORY);
    match std::fs::create_dir(&path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(_) => return Err(FailureCode::InvalidInstanceDirectory),
    }
    let binding = colossus_windows_native::BoundPath::open_directory(&path)
        .map_err(|_| FailureCode::InvalidInstanceDirectory)?;
    binding
        .validate_private_owner_dacl()
        .and_then(|()| binding.revalidate())
        .map_err(|_| FailureCode::InvalidInstanceDirectory)?;
    if binding.canonical_path().parent() != Some(instance_dir) {
        return Err(FailureCode::InvalidInstanceDirectory);
    }
    Ok(binding.canonical_path().to_owned())
}

#[cfg(not(any(unix, windows)))]
fn persist_managed_config(
    _instance_dir: &Path,
    _config: &RuntimeConfig,
) -> Result<(), FailureCode> {
    Err(FailureCode::InvalidInstanceDirectory)
}

#[cfg(not(any(unix, windows)))]
fn prepare_public_directory(_instance_dir: &Path) -> Result<PathBuf, FailureCode> {
    Err(FailureCode::InvalidInstanceDirectory)
}

#[cfg(windows)]
fn connect_windows_bootstrap_pipe() -> Result<File, ()> {
    const PIPE_ENVIRONMENT: &str = "COLOSSUS_WINDOWS_BOOTSTRAP_PIPE_V1";
    const PARENT_ENVIRONMENT: &str = "COLOSSUS_WINDOWS_BOOTSTRAP_PARENT_PID_V1";
    const PIPE_PREFIX: &str = r"\\.\pipe\colossus-managed-";

    let pipe_name = std::env::var(PIPE_ENVIRONMENT).map_err(|_| ())?;
    let parent_process = std::env::var(PARENT_ENVIRONMENT)
        .ok()
        .and_then(|value| value.parse::<u32>().ok())
        .filter(|value| *value != 0)
        .ok_or(())?;
    if pipe_name.len() > 256
        || !pipe_name.starts_with(PIPE_PREFIX)
        || !pipe_name[PIPE_PREFIX.len()..]
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
    {
        return Err(());
    }
    let pipe = OpenOptions::new()
        .read(true)
        .write(true)
        .open(pipe_name)
        .map_err(|_| ())?;
    colossus_windows_native::validate_named_pipe_server(&pipe, parent_process).map_err(|_| ())?;
    native_computer::protect_controller(parent_process)?;
    colossus_windows_native::install_bootstrap_pipe_as_standard_io(&pipe).map_err(|_| ())?;
    Ok(pipe)
}

#[cfg(test)]
mod tests {
    use super::*;
    use colossus_sidecar_protocol::{ManagedMcpServerConfig, ManagedProviderConfig};

    #[cfg(all(
        target_os = "macos",
        debug_assertions,
        feature = "macos-browser-host-acceptance"
    ))]
    #[test]
    fn mac_diagnostic_exit_requires_one_graceful_direct_child_receipt() {
        use colossus_sandbox::MacosBrowserShutdownReceipt as Receipt;

        let session = "session".to_owned();
        assert!(!mac_diagnostic_graceful_direct_child::<String>(&[]));
        assert!(mac_diagnostic_graceful_direct_child(&[(
            session.clone(),
            Some(Receipt::GracefulDirectChildExit,)
        )]));
        for receipt in [
            None,
            Some(Receipt::NoDirectChildAllocated),
            Some(Receipt::TerminatedDirectChildExit),
        ] {
            assert!(!mac_diagnostic_graceful_direct_child(&[(
                session.clone(),
                receipt,
            )]));
        }
        assert!(!mac_diagnostic_graceful_direct_child(&[
            (session.clone(), Some(Receipt::GracefulDirectChildExit)),
            (session, Some(Receipt::GracefulDirectChildExit)),
        ]));
    }

    #[inline(never)]
    fn managed_runtime_stack_probe(depth: usize) -> usize {
        let block = [depth as u8; 16 * 1024];
        let _ = std::hint::black_box(&block);
        if depth == 0 {
            usize::from(block[0])
        } else {
            let nested = managed_runtime_stack_probe(depth - 1);
            let _ = std::hint::black_box(&block);
            nested.wrapping_add(usize::from(block[depth % block.len()]))
        }
    }

    #[test]
    fn managed_runtime_workers_have_stack_for_composed_effect_futures() {
        let runtime = build_managed_runtime().expect("managed runtime");
        let result = runtime.block_on(async {
            tokio::spawn(async { managed_runtime_stack_probe(160) })
                .await
                .expect("stack probe worker")
        });
        assert!(result > 0);
    }

    fn test_managed_runtime() -> ManagedRuntimeConfig {
        ManagedRuntimeConfig {
            access_profile: ManagedAccessProfile::Development,
            execution_boundary: ManagedExecutionBoundary::WorkspaceIsolated,
            providers: vec![ManagedProviderConfig {
                profile: "echo".into(),
                kind: ManagedProviderKind::Echo,
                base_url: None,
                credential_id: None,
                timeout_ms: 120_000,
                chat_completions_output_token_parameter: None,
            }],
            models: vec![colossus_sidecar_protocol::ManagedModelConfig {
                profile: "primary".into(),
                provider_profile: "echo".into(),
                model: "echo".into(),
                context_window_tokens: 32_768,
                max_output_tokens: 4_096,
                capabilities: colossus_sidecar_protocol::ManagedModelCapabilities {
                    tool_calls: true.into(),
                    streaming: true.into(),
                    image_inputs: false.into(),
                    ..Default::default()
                },
                reasoning_effort: None,
            }],
            roles: BTreeMap::from([("primary".into(), "primary".into())]),
            search_profiles: Vec::new(),
            search_roles: BTreeMap::new(),
            mcp_servers: Vec::new(),
            telemetry: None,
            field_overrides: Vec::new(),
        }
    }

    #[cfg(all(
        target_os = "macos",
        debug_assertions,
        feature = "macos-browser-host-acceptance"
    ))]
    #[test]
    fn contained_browser_diagnostic_managed_config_compiles() {
        let instance = tempfile::tempdir().expect("instance");
        let origin = "http://127.0.0.1:51813";
        let mut managed = ManagedRuntimeConfig::echo(ManagedAccessProfile::Pinned)
            .with_execution_boundary(ManagedExecutionBoundary::OfflineIsolated);
        managed.providers[0].kind = ManagedProviderKind::OpenAiCompatible;
        managed.providers[0].base_url = Some(format!("{origin}/v1"));
        managed.providers[0].timeout_ms = 30_000;
        managed.models[0].model = "mac-browser-fixture".into();
        managed.models[0].capabilities.streaming = false.into();
        managed.field_overrides = vec![
            ManagedFieldOverride {
                field_id: "access.tools.include".into(),
                value: serde_json::json!([
                    "browser.open",
                    "browser.status",
                    "browser.snapshot",
                    "browser.click",
                    "browser.navigate",
                    "browser.screenshot",
                    "browser.close"
                ]),
            },
            ManagedFieldOverride {
                field_id: "access.actions.allow".into(),
                value: serde_json::json!([
                    "provider.call",
                    "provider.openai.chat",
                    "browser.open",
                    "browser.status",
                    "browser.snapshot",
                    "browser.click",
                    "browser.navigate",
                    "browser.screenshot",
                    "browser.close"
                ]),
            },
            ManagedFieldOverride {
                field_id: "sandbox.networkDestinations".into(),
                value: serde_json::json!([origin]),
            },
        ];
        managed
            .validate()
            .expect("diagnostic protocol configuration");
        let config = managed_runtime_config(&managed, Uuid::now_v7(), instance.path(), None, true)
            .expect("diagnostic canonical runtime configuration");
        assert_eq!(config.sandbox.network_destinations, [origin.to_owned()]);
    }

    #[cfg(all(
        target_os = "macos",
        debug_assertions,
        feature = "macos-browser-host-acceptance"
    ))]
    #[tokio::test]
    async fn contained_browser_diagnostic_compiler_seal_binds_without_launch() {
        let owner =
            colossus_runtime::browser_package::macos_diagnostic_from_compiler_seal(include_bytes!(
                concat!(env!("OUT_DIR"), "/mac-browser-acceptance-seal.json")
            ))
            .await
            .expect("sealed native browser package admission");
        assert!(
            owner
                .shutdown_direct_child()
                .await
                .expect("empty owner cleanup")
                .is_empty()
        );
    }

    #[test]
    fn managed_execution_boundary_maps_independently_from_access_profile() {
        let instance = tempfile::tempdir().expect("instance");
        let mut managed = test_managed_runtime();
        managed.access_profile = ManagedAccessProfile::Minimal;
        managed.execution_boundary = ManagedExecutionBoundary::FullAccess;
        let full = managed_runtime_config(&managed, Uuid::now_v7(), instance.path(), None, false)
            .expect("full access config");
        assert_eq!(full.access.profile, AccessProfile::Minimal);
        assert_eq!(full.sandbox.backend, "danger_full_access");
        assert_eq!(full.sandbox.profile, "offline-default");
        assert!(full.sandbox.acknowledge_danger_full_access);

        managed.access_profile = ManagedAccessProfile::AllowAll;
        managed.execution_boundary = ManagedExecutionBoundary::WorkspaceIsolated;
        let workspace =
            managed_runtime_config(&managed, Uuid::now_v7(), instance.path(), None, false)
                .expect("workspace isolated config");
        assert_eq!(workspace.access.profile, AccessProfile::AllowAll);
        assert_ne!(workspace.sandbox.backend, "danger_full_access");
        assert_eq!(workspace.sandbox.profile, "workspace-development");
        assert!(!workspace.sandbox.acknowledge_danger_full_access);

        managed.execution_boundary = ManagedExecutionBoundary::OfflineIsolated;
        let offline =
            managed_runtime_config(&managed, Uuid::now_v7(), instance.path(), None, false)
                .expect("offline isolated config");
        assert_ne!(offline.sandbox.backend, "danger_full_access");
        assert_eq!(offline.sandbox.profile, "offline-default");
        assert!(!offline.sandbox.acknowledge_danger_full_access);
    }

    #[test]
    fn managed_redirect_limit_reaches_canonical_runtime_with_its_bounds() {
        let instance = tempfile::tempdir().expect("instance");
        let mut managed = test_managed_runtime();
        let config = managed_runtime_config(&managed, Uuid::now_v7(), instance.path(), None, false)
            .expect("default config");
        assert_eq!(config.network.max_redirects, 10);

        for limit in [0, 1, 10, 20] {
            managed.field_overrides = vec![ManagedFieldOverride {
                field_id: "network.maxRedirects".into(),
                value: serde_json::json!(limit),
            }];
            managed.validate().expect("valid managed override");
            let config =
                managed_runtime_config(&managed, Uuid::now_v7(), instance.path(), None, false)
                    .expect("overridden redirect limit");
            assert_eq!(config.network.max_redirects, limit);
        }

        for value in [
            serde_json::json!(21),
            serde_json::json!(-1),
            serde_json::json!(1.5),
            serde_json::json!("10"),
            serde_json::Value::Null,
        ] {
            managed.field_overrides[0].value = value;
            assert_eq!(
                managed_runtime_config(&managed, Uuid::now_v7(), instance.path(), None, false)
                    .expect_err("invalid redirect limit"),
                FailureCode::InvalidConfiguration,
            );
        }
    }

    #[test]
    fn managed_documentation_policy_overrides_reach_canonical_runtime_with_validation() {
        let instance = tempfile::tempdir().expect("instance");
        let instance_id = Uuid::now_v7();
        let mut managed = test_managed_runtime();
        let config = managed_runtime_config(&managed, instance_id, instance.path(), None, false)
            .expect("default documentation policy");
        assert!(config.plugins.documentation.auto_activate);
        assert_eq!(config.plugins.documentation.skill, "colossus/documentation");

        managed.field_overrides = vec![
            ManagedFieldOverride {
                field_id: "plugins.documentation.autoActivate".into(),
                value: serde_json::json!(false),
            },
            ManagedFieldOverride {
                field_id: "plugins.documentation.skill".into(),
                value: serde_json::json!("team/documentation"),
            },
        ];
        let config = managed_runtime_config(&managed, instance_id, instance.path(), None, false)
            .expect("custom documentation policy");
        assert!(!config.plugins.documentation.auto_activate);
        assert_eq!(config.plugins.documentation.skill, "team/documentation");

        for (field_id, value) in [
            (
                "plugins.documentation.autoActivate",
                serde_json::json!("false"),
            ),
            ("plugins.documentation.skill", serde_json::json!(false)),
            ("plugins.documentation.skill", serde_json::Value::Null),
            (
                "plugins.documentation.skill",
                serde_json::json!("documentation"),
            ),
            ("plugins.documentation.skill", serde_json::json!("team/")),
            (
                "plugins.documentation.skill",
                serde_json::json!("team/docs/extra"),
            ),
            (
                "plugins.documentation.skill",
                serde_json::json!("team/docs\nInjected"),
            ),
            (
                "plugins.documentation",
                serde_json::json!({"autoActivate": false, "skill": "team/documentation"}),
            ),
        ] {
            managed.field_overrides = vec![ManagedFieldOverride {
                field_id: field_id.into(),
                value,
            }];
            assert_eq!(
                managed_runtime_config(&managed, instance_id, instance.path(), None, false)
                    .expect_err("invalid documentation policy override"),
                FailureCode::InvalidConfiguration,
                "{field_id}"
            );
        }
    }

    #[test]
    fn managed_policy_accepts_builtin_review_and_rejects_the_removed_engine() {
        let instance = tempfile::tempdir().expect("instance");
        let mut managed = test_managed_runtime();
        managed.field_overrides = vec![ManagedFieldOverride {
            field_id: "policy".into(),
            value: serde_json::json!({"kind": "built_in", "require_post_effect": true}),
        }];
        let config = managed_runtime_config(&managed, Uuid::now_v7(), instance.path(), None, false)
            .expect("built-in policy override");
        assert!(matches!(
            config.policy,
            colossus_runtime::PolicyConfig::BuiltIn {
                require_post_effect: true
            }
        ));

        managed.field_overrides[0].value = serde_json::json!({
            "kind": "opa",
            "base_url": "https://policy.example.test",
            "decision_path": "colossus/effect",
            "full_content_disclosure_acknowledged": true,
            "decision_log_masking_verified": true,
            "timeout_ms": 5000,
        });
        assert_eq!(
            managed_runtime_config(&managed, Uuid::now_v7(), instance.path(), None, false)
                .expect_err("removed policy must not fall back"),
            FailureCode::InvalidConfiguration
        );
    }

    #[test]
    fn managed_field_overrides_reach_runtime_without_crossing_locked_boundaries() {
        let instance = tempfile::tempdir().expect("instance");
        let mut managed = test_managed_runtime();
        managed.field_overrides = vec![ManagedFieldOverride {
            field_id: "research.maxSources".into(),
            value: serde_json::Value::from(7),
        }];
        let config = managed_runtime_config(&managed, Uuid::now_v7(), instance.path(), None, false)
            .expect("overridden config");
        assert_eq!(config.research.max_sources, 7);

        managed.field_overrides[0] = ManagedFieldOverride {
            field_id: "plugins.workspaceDiscovery".into(),
            value: serde_json::json!(false),
        };
        let config = managed_runtime_config(&managed, Uuid::now_v7(), instance.path(), None, false)
            .expect("workspace discovery override");
        assert!(!config.plugins.workspace_discovery);

        managed.providers[0].kind = ManagedProviderKind::OpenAiCompatible;
        managed.providers[0].base_url = Some("https://example.test/v1".into());
        managed.providers[0].credential_id = Some("provider-key".into());
        managed.field_overrides[0] = ManagedFieldOverride {
            field_id: "sandbox.networkDestinations".into(),
            value: serde_json::json!(["https://additional.example.test"]),
        };
        let config = managed_runtime_config(&managed, Uuid::now_v7(), instance.path(), None, false)
            .expect("sandbox origin override");
        assert!(
            config
                .sandbox
                .network_destinations
                .contains(&"https://additional.example.test".into())
        );
        assert!(
            config
                .sandbox
                .network_destinations
                .contains(&"https://example.test".into())
        );

        managed.field_overrides[0] = ManagedFieldOverride {
            field_id: "storage.path".into(),
            value: serde_json::Value::String("outside.redb".into()),
        };
        assert_eq!(
            managed_runtime_config(&managed, Uuid::now_v7(), instance.path(), None, false,)
                .expect_err("locked storage override"),
            FailureCode::InvalidConfiguration
        );

        managed.field_overrides[0] = ManagedFieldOverride {
            field_id: "access.profile".into(),
            value: serde_json::json!("allow_all"),
        };
        assert_eq!(
            managed_runtime_config(&managed, Uuid::now_v7(), instance.path(), None, false,)
                .expect_err("unmanaged access override"),
            FailureCode::InvalidConfiguration
        );
    }

    #[test]
    fn imported_pinned_desktop_configuration_compiles() {
        let instance = tempfile::tempdir().expect("instance");
        let mut managed = test_managed_runtime();
        managed.access_profile = ManagedAccessProfile::Pinned;
        let overrides = [
            ("access.tools.include", serde_json::json!(["echo"])),
            ("access.tools.exclude", serde_json::json!([])),
            ("access.actions.allow", serde_json::json!([])),
            ("access.actions.requireApproval", serde_json::json!([])),
            ("access.actions.deny", serde_json::json!([])),
            ("workflows.repository", serde_json::json!("workflows")),
            (
                "sandbox.profile",
                serde_json::json!("workspace-development"),
            ),
            ("sandbox.allowBrokerFallback", serde_json::json!(false)),
            ("sandbox.helperPath", serde_json::Value::Null),
            ("sandbox.ociRuntime", serde_json::Value::Null),
            ("sandbox.ociImage", serde_json::Value::Null),
            ("sandbox.ociProxyImage", serde_json::Value::Null),
            ("sandbox.filesystem", serde_json::json!([])),
            ("sandbox.executables", serde_json::json!([])),
            ("sandbox.environment", serde_json::json!([])),
            (
                "sandbox.networkDestinations",
                serde_json::json!(["https://mcp.example.test"]),
            ),
            ("sandbox.timeoutMs", serde_json::json!(30_000)),
            ("sandbox.maxOutputBytes", serde_json::json!(1_048_576)),
            ("sandbox.maxProcesses", serde_json::json!(4)),
            ("sandbox.maxMemoryBytes", serde_json::json!(134_217_728)),
            ("sandbox.maxConcurrency", serde_json::json!(1)),
            ("agent.maxTurns", serde_json::json!(4)),
            (
                "agent.allowedToolInterfaces",
                serde_json::json!(["direct", "hybrid", "code_only"]),
            ),
            ("agent.toolInterface", serde_json::json!("hybrid")),
            (
                "agent.roleToolInterfaces",
                serde_json::json!({"primary": "code_only"}),
            ),
            ("browser.enabled", serde_json::json!(false)),
            ("browser.maxSessions", serde_json::json!(1)),
            ("browser.maxTabs", serde_json::json!(2)),
            ("browser.maxSnapshotNodes", serde_json::json!(64)),
            ("computer.enabled", serde_json::json!(true)),
            ("computer.maxWindows", serde_json::json!(32)),
            ("computer.maxSnapshotNodes", serde_json::json!(64)),
            ("computer.maxScreenshotBytes", serde_json::json!(1_048_576)),
            ("computer.maxScreenshotPixels", serde_json::json!(1_048_576)),
            ("computer.actionTimeoutMs", serde_json::json!(2_000)),
            ("computer.sessionTimeoutMs", serde_json::json!(60_000)),
            ("computer.observationMaxAgeMs", serde_json::json!(5_000)),
            ("subagents.maxConcurrent", serde_json::json!(2)),
        ];
        for (field_id, value) in overrides {
            managed.field_overrides.push(ManagedFieldOverride {
                field_id: field_id.into(),
                value,
            });
            managed_runtime_config(&managed, Uuid::now_v7(), instance.path(), None, false)
                .unwrap_or_else(|_| panic!("managed field override failed: {field_id}"));
        }
        managed.mcp_servers.push(ManagedMcpServerConfig {
            name: "docs".into(),
            transport: ManagedMcpTransport::StreamableHttp,
            command: None,
            args: Vec::new(),
            working_directory: None,
            environment_credentials: BTreeMap::new(),
            url: Some("https://mcp.example.test/services/mcp".into()),
            headers: BTreeMap::new(),
            credential_headers: BTreeMap::new(),
            allow_stateless: true,
            protocol_version: colossus_mcp::McpProtocolVersion::V2026,
            oauth: None,
            allowed_tools: vec!["*".into()],
            research_tools: Vec::new(),
            timeout_ms: Some(5_000),
            max_output_bytes: Some(1_048_576),
        });
        let compiled =
            managed_runtime_config(&managed, Uuid::now_v7(), instance.path(), None, false)
                .expect("managed MCP configuration");
        assert_eq!(
            compiled.mcp.servers["docs"].protocol_version,
            colossus_mcp::McpProtocolVersion::V2026
        );
    }

    #[test]
    fn full_access_desktop_runtime_opens_loopback_wildcard_mcp_servers() {
        #[cfg(windows)]
        let temporary_root = std::env::var_os("COLOSSUS_NATIVE_TEST_ROOT")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .expect("absolute Windows user profile")
            .canonicalize()
            .expect("canonical Windows user profile");
        #[cfg(not(windows))]
        let temporary_root = std::env::temp_dir()
            .canonicalize()
            .expect("canonical temporary root");
        let instance = tempfile::tempdir_in(&temporary_root).expect("instance");
        let workspace = tempfile::tempdir_in(&temporary_root).expect("workspace");
        #[cfg(windows)]
        let instance_path = {
            // Runtime homes require private state beneath a trusted namespace;
            // the Windows temporary directory can grant access to other users.
            let path = instance.path().join("private-instance");
            colossus_windows_native::create_private_directory(&path)
                .expect("private instance directory");
            path
        };
        #[cfg(not(windows))]
        let instance_path = instance.path().to_owned();
        #[cfg(unix)]
        std::fs::set_permissions(
            &instance_path,
            <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o700),
        )
        .expect("private instance permissions");
        let mut managed = test_managed_runtime();
        managed.access_profile = ManagedAccessProfile::AllowAll;
        managed.execution_boundary = ManagedExecutionBoundary::FullAccess;
        managed.providers[0] = ManagedProviderConfig {
            profile: "primary-provider".into(),
            kind: ManagedProviderKind::OpenAiCodex,
            base_url: None,
            credential_id: None,
            timeout_ms: 300_000,
            chat_completions_output_token_parameter: None,
        };
        managed.models[0].provider_profile = "primary-provider".into();
        managed.models[0].model = "gpt-5.6-sol".into();
        managed.models[0].context_window_tokens = 128_000;
        managed.models[0].max_output_tokens = 16_000;
        let instance_id = Uuid::now_v7();
        let baseline_config =
            managed_runtime_config(&managed, instance_id, &instance_path, None, true)
                .expect("baseline managed configuration")
                .resolve_storage_paths(workspace.path(), &instance_path)
                .expect("baseline managed storage paths");
        let home = ColossusHome::ensure_at(instance_path.join("home")).expect("Colossus home");
        {
            let options = RuntimeOpenOptions::for_workspace(workspace.path())
                .expect("baseline runtime options")
                .with_colossus_home(home.root())
                .expect("baseline Colossus home binding");
            let credentials = Arc::new(
                HostCredentialResolver::new(std::iter::empty::<(String, String)>())
                    .expect("empty baseline host credentials"),
            );
            WorkerServer::open_with_mode_at_workspace_provider_credentials_codex_auth_and_authentication(
                &baseline_config,
                WorkerApprovalMode::Ask,
                options,
                credentials,
                None,
                WorkerAuthenticationKey::new([0x4a; 32]),
            )
            .expect("baseline managed worker");
        }
        managed.mcp_servers = [("jira", 19_001), ("confluence", 19_002)]
            .into_iter()
            .map(|(name, port)| ManagedMcpServerConfig {
                name: name.into(),
                transport: ManagedMcpTransport::StreamableHttp,
                command: None,
                args: Vec::new(),
                working_directory: None,
                environment_credentials: BTreeMap::new(),
                url: Some(format!("http://127.0.0.1:{port}/mcp")),
                headers: BTreeMap::new(),
                credential_headers: BTreeMap::new(),
                allow_stateless: true,
                protocol_version: Default::default(),
                oauth: None,
                allowed_tools: vec!["*".into()],
                research_tools: Vec::new(),
                timeout_ms: None,
                max_output_bytes: None,
            })
            .collect();

        let config = managed_runtime_config(&managed, instance_id, &instance_path, None, true)
            .expect("managed loopback wildcard MCP configuration");

        assert_eq!(config.mcp.servers.len(), 2);
        assert_eq!(
            config.sandbox.network_destinations,
            [
                "http://127.0.0.1:19001".to_owned(),
                "http://127.0.0.1:19002".to_owned(),
                "https://auth.openai.com".to_owned(),
                "https://chatgpt.com".to_owned()
            ]
        );

        let config = config
            .resolve_storage_paths(workspace.path(), &instance_path)
            .expect("resolved managed storage paths");
        let options = RuntimeOpenOptions::for_workspace(workspace.path())
            .expect("runtime options")
            .with_colossus_home(home.root())
            .expect("Colossus home binding");
        let credentials = Arc::new(
            HostCredentialResolver::new(std::iter::empty::<(String, String)>())
                .expect("empty host credentials"),
        );
        WorkerServer::open_with_mode_at_workspace_provider_credentials_codex_auth_and_authentication(
            &config,
            WorkerApprovalMode::Ask,
            options,
            credentials,
            None,
            WorkerAuthenticationKey::new([0x5a; 32]),
        )
        .expect("managed loopback wildcard MCP worker");
    }

    #[test]
    fn every_serialized_runtime_field_has_managed_configuration_ownership() {
        let instance = tempfile::tempdir().expect("instance");
        let config = managed_runtime_config(
            &test_managed_runtime(),
            Uuid::now_v7(),
            instance.path(),
            None,
            false,
        )
        .expect("managed config");
        let value = serde_json::to_value(config).expect("serialized RuntimeConfig");
        let mut fields = BTreeSet::new();
        collect_configuration_fields(&value, "", &mut fields);
        let unclassified = fields
            .into_iter()
            .filter(|field| !managed_configuration_field_is_classified(field))
            .collect::<Vec<_>>();
        assert!(
            unclassified.is_empty(),
            "unclassified RuntimeConfig fields: {unclassified:?}"
        );
    }

    #[test]
    fn repository_import_keeps_the_complete_explicit_tool_interface_policy() {
        let mut ids = Vec::new();
        collect_explicit_field_ids(
            &serde_json::json!({"agent": {
                "toolInterface": "hybrid", "allowedToolInterfaces": ["hybrid", "code_only"],
                "roleToolInterfaces": {"primary": "code_only", "research_worker": "hybrid"}
            }}),
            "",
            &mut ids,
        );
        ids.sort();
        assert_eq!(
            ids,
            [
                "agent.allowedToolInterfaces",
                "agent.roleToolInterfaces",
                "agent.toolInterface"
            ]
        );
    }

    fn collect_configuration_fields(
        value: &serde_json::Value,
        prefix: &str,
        output: &mut BTreeSet<String>,
    ) {
        match value {
            serde_json::Value::Object(values) if !values.is_empty() => {
                for (key, value) in values {
                    let field = if prefix.is_empty() {
                        key.clone()
                    } else {
                        format!("{prefix}.{key}")
                    };
                    collect_configuration_fields(value, &field, output);
                }
            }
            _ if !prefix.is_empty() => {
                output.insert(prefix.into());
            }
            _ => {}
        }
    }

    fn managed_configuration_field_is_classified(field: &str) -> bool {
        const TYPED_CATALOGS: [&str; 5] = ["providers", "models", "search", "mcp", "observability"];
        const LOCKED_INVARIANTS: [&str; 11] = [
            "schemaVersion",
            "storage",
            "bundles.trustedPublishers",
            "network.caBundlePath",
            "network.clientCertificatePath",
            "network.clientKeyPath",
            "memory.indexPath",
            "plugins.trustProfiles",
            "plugins.registries",
            "workflows.user",
            "sandbox.backend",
        ];
        const HOST_DERIVED: [&str; 4] = [
            "access.profile",
            "research.search",
            "sandbox.acknowledgeExternalBoundary",
            "sandbox.acknowledgeDangerFullAccess",
        ];
        colossus_sidecar_protocol::MANAGED_EDITABLE_FIELD_IDS
            .iter()
            .chain(TYPED_CATALOGS.iter())
            .chain(LOCKED_INVARIANTS.iter())
            .chain(HOST_DERIVED.iter())
            .any(|classified| {
                field == *classified
                    || field
                        .strip_prefix(classified)
                        .is_some_and(|suffix| suffix.starts_with('.'))
            })
    }

    #[test]
    fn managed_mcp_credentials_remain_opaque_host_references_in_runtime_config() {
        use colossus_sidecar_protocol::{
            ManagedMcpCredentialHeader, ManagedMcpServerConfig, ManagedMcpTransport,
        };

        let instance = tempfile::tempdir().expect("instance");
        let mut managed = ManagedRuntimeConfig::echo(ManagedAccessProfile::Development);
        managed.mcp_servers = vec![ManagedMcpServerConfig {
            name: "research".into(),
            transport: ManagedMcpTransport::StreamableHttp,
            command: None,
            args: Vec::new(),
            working_directory: None,
            environment_credentials: BTreeMap::new(),
            url: Some("https://mcp.example.test/service".into()),
            headers: BTreeMap::new(),
            credential_headers: BTreeMap::from([(
                "Authorization".into(),
                ManagedMcpCredentialHeader {
                    scheme: Some("Bearer".into()),
                    credential_id: "native-record".into(),
                },
            )]),
            allow_stateless: false,
            protocol_version: Default::default(),
            oauth: None,
            allowed_tools: vec!["search".into()],
            research_tools: Vec::new(),
            timeout_ms: Some(30_000),
            max_output_bytes: Some(1024 * 1024),
        }];

        let config = managed_runtime_config(&managed, Uuid::now_v7(), instance.path(), None, false)
            .expect("managed MCP config");
        let header = &config.mcp.servers["research"].credential_headers["Authorization"];

        assert_eq!(header.reference, "host:native-record");
        assert_eq!(
            config.sandbox.network_destinations,
            ["https://mcp.example.test".to_owned()]
        );
    }

    #[test]
    fn managed_search_reaches_the_explicit_route_and_network_allowlist() {
        let instance = tempfile::tempdir().expect("instance");
        let mut managed = test_managed_runtime();
        managed.search_profiles = vec![colossus_sidecar_protocol::ManagedSearchConfig {
            profile: "local-dev-searxng".into(),
            kind: colossus_sidecar_protocol::ManagedSearchKind::Searxng,
            endpoint: "http://127.0.0.1:8888/search".into(),
            credential_id: None,
            auth_header: None,
            timeout_ms: 30_000,
        }];
        managed.search_roles = BTreeMap::from([
            ("agent".into(), "local-dev-searxng".into()),
            ("research".into(), "local-dev-searxng".into()),
        ]);

        let config = managed_runtime_config(&managed, Uuid::now_v7(), instance.path(), None, false)
            .expect("managed search config");
        assert!(config.search.profiles.contains_key("local-dev-searxng"));
        assert_eq!(config.search.roles["research"], "local-dev-searxng");
        assert!(
            config
                .sandbox
                .network_destinations
                .contains(&"http://127.0.0.1:8888".into())
        );
    }

    #[test]
    fn managed_telemetry_reaches_runtime_and_network_allowlist() {
        let instance = tempfile::tempdir().expect("instance");
        let mut managed = test_managed_runtime();
        managed.telemetry = Some(colossus_sidecar_protocol::ManagedTelemetryConfig {
            name: "colossus-desktop".into(),
            endpoint: Some("https://collector.example.test:4317".into()),
            protocol: ManagedOtlpProtocol::Grpc,
            timeout_ms: 10_000,
            traces_enabled: true,
            trace_sample_ratio_millionths: 250_000,
            metrics_enabled: true,
            metric_export_interval_ms: 30_000,
            logs_otlp: true,
            logs_stdout_json: false,
            journal_payloads: ManagedJournalPayloadMode::Metadata,
            acknowledge_sensitive_content: false,
            acknowledge_insecure_transport: false,
            resource_attributes: BTreeMap::from([("service.namespace".into(), "colossus".into())]),
        });

        let config = managed_runtime_config(&managed, Uuid::now_v7(), instance.path(), None, false)
            .expect("managed telemetry config");
        assert!(config.observability.enabled);
        assert_eq!(config.observability.traces.sample_ratio, 0.25);
        assert_eq!(
            config.observability.logs.journal_payloads,
            JournalPayloadMode::Metadata
        );
        assert!(
            config
                .sandbox
                .network_destinations
                .contains(&"https://collector.example.test:4317".into())
        );
    }

    #[test]
    fn plaintext_development_journal_must_be_explicit() {
        let instance = tempfile::tempdir().expect("instance");
        let managed = test_managed_runtime();
        let instance_id = Uuid::now_v7();

        let protected = managed_runtime_config(&managed, instance_id, instance.path(), None, false)
            .expect("protected config");
        assert!(matches!(protected.storage.keys, KeyConfig::Platform { .. }));

        let plaintext = managed_runtime_config(&managed, instance_id, instance.path(), None, true)
            .expect("plaintext config");
        assert!(matches!(plaintext.storage.keys, KeyConfig::None));
    }

    #[test]
    fn offline_isolated_retains_provider_origins_without_enabling_model_network_tools() {
        let instance = tempfile::tempdir().expect("instance");
        let workspace = tempfile::tempdir().expect("workspace");
        let mut managed = test_managed_runtime();
        managed.access_profile = ManagedAccessProfile::AllowAll;
        managed.execution_boundary = ManagedExecutionBoundary::OfflineIsolated;
        managed.providers[0] = ManagedProviderConfig {
            profile: "private-provider".into(),
            kind: ManagedProviderKind::OpenAiCompatible,
            base_url: Some("https://provider.example/v1".into()),
            credential_id: Some("provider-main".into()),
            timeout_ms: 120_000,
            chat_completions_output_token_parameter: None,
        };
        managed.models[0].provider_profile = "private-provider".into();

        let config = managed_runtime_config(&managed, Uuid::now_v7(), instance.path(), None, false)
            .expect("offline managed config");
        assert!(
            config
                .sandbox
                .network_destinations
                .contains(&"https://provider.example".into()),
            "provider transport authority remains configured"
        );
        let options = apply_execution_boundary_tool_mode(
            RuntimeOpenOptions::for_workspace(workspace.path()).expect("runtime options"),
            managed.execution_boundary,
        );
        assert!(!options.model_network_tools_enabled());

        let ordinary = apply_execution_boundary_tool_mode(
            RuntimeOpenOptions::for_workspace(workspace.path()).expect("ordinary options"),
            ManagedExecutionBoundary::WorkspaceIsolated,
        );
        assert!(ordinary.model_network_tools_enabled());
    }

    #[cfg(unix)]
    #[test]
    fn managed_instance_rejects_state_symlink_and_hard_link_aliases() {
        use std::os::unix::fs::{PermissionsExt as _, symlink};

        let temporary = tempfile::tempdir().expect("temporary root");
        let root = temporary.path().canonicalize().expect("canonical root");
        let workspace = root.join("workspace");
        let instance = root.join("desktop-instance");
        let cli_state = root.join("cli-state.redb");
        std::fs::create_dir(&workspace).expect("workspace");
        std::fs::create_dir(&instance).expect("instance");
        std::fs::set_permissions(&instance, std::fs::Permissions::from_mode(0o700))
            .expect("private instance permissions");
        std::fs::write(&cli_state, []).expect("CLI state");
        std::fs::set_permissions(&cli_state, std::fs::Permissions::from_mode(0o600))
            .expect("CLI state permissions");
        let config = managed_runtime_config(
            &test_managed_runtime(),
            Uuid::now_v7(),
            &instance,
            None,
            false,
        )
        .expect("managed config");

        symlink(&cli_state, instance.join("state.redb")).expect("state symlink");
        assert!(config.resolve_storage_paths(&workspace, &instance).is_err());
        std::fs::remove_file(instance.join("state.redb")).expect("remove symlink");

        std::fs::hard_link(&cli_state, instance.join("state.redb")).expect("state hard link");
        assert!(config.resolve_storage_paths(&workspace, &instance).is_err());
    }

    #[cfg(unix)]
    fn bootstrap_workspace_identity(
        metadata: &std::fs::Metadata,
        inode: u64,
    ) -> BootstrapWorkspaceIdentity {
        #[cfg(target_os = "macos")]
        {
            use std::os::macos::fs::MetadataExt as _;

            BootstrapWorkspaceIdentity::from_macos_parts(
                metadata.dev(),
                inode,
                metadata.st_birthtime(),
                metadata.st_birthtime_nsec(),
            )
            .expect("current workspace identity")
        }
        #[cfg(not(target_os = "macos"))]
        {
            BootstrapWorkspaceIdentity::from_unix_parts(metadata.dev(), inode)
        }
    }

    #[test]
    fn ack_must_bind_exact_exchange_and_credential() {
        let exchange = Uuid::now_v7().to_string();
        let credential = Uuid::now_v7().to_string();
        let broker = Uuid::now_v7().to_string();
        let ack = AckRequest {
            protocol_version: PROTOCOL_VERSION,
            exchange_id: exchange.clone(),
            credential_id: credential.clone(),
            approval_broker_credential_id: Some(broker.clone()),
            connector_credential_id: None,
        };
        assert_eq!(
            validate_ack(&ack, &exchange, &credential, Some(&broker)),
            Ok(())
        );
        assert_eq!(
            validate_ack(
                &ack,
                &Uuid::now_v7().to_string(),
                &credential,
                Some(&broker)
            ),
            Err(FailureCode::CredentialActivation)
        );
        assert_eq!(
            validate_ack(&ack, &exchange, &credential, None),
            Err(FailureCode::CredentialActivation)
        );
    }

    #[test]
    fn approval_broker_grant_cannot_widen_primary_authority() {
        let primary = BootstrapGrant {
            application_id: "app:desktop".into(),
            scopes: vec![
                colossus_api::scopes::RUNS_EXECUTE.into(),
                colossus_api::scopes::RUNS_READ.into(),
                colossus_api::scopes::RUNS_CONTROL.into(),
                colossus_api::scopes::PROMPTS_RESPOND.into(),
            ],
            allowed_roles: vec!["primary".into()],
            allowed_tools: vec!["shell.run".into()],
        };
        let broker = BootstrapGrant {
            application_id: primary.application_id.clone(),
            scopes: vec![colossus_api::scopes::APPROVALS_RESPOND.into()],
            allowed_roles: primary.allowed_roles.clone(),
            allowed_tools: Vec::new(),
        };
        approval_broker_grant(&primary, broker.clone()).expect("bounded broker");

        let mut widened = broker.clone();
        widened
            .scopes
            .push(colossus_api::scopes::RUNS_CONTROL.into());
        assert_eq!(
            approval_broker_grant(&primary, widened).err(),
            Some(FailureCode::InvalidBootstrap)
        );
        let mut tooled = broker.clone();
        tooled.allowed_tools.push("shell.run".into());
        assert_eq!(
            approval_broker_grant(&primary, tooled).err(),
            Some(FailureCode::InvalidBootstrap)
        );
        let mut other_app = broker;
        other_app.application_id = "app:other".into();
        assert_eq!(
            approval_broker_grant(&primary, other_app).err(),
            Some(FailureCode::InvalidBootstrap)
        );
    }

    #[test]
    fn writer_lease_conflict_maps_to_sanitized_busy_code() {
        let error =
            colossus_worker::WorkerError::Runtime(RuntimeError::Store(StoreError::WriterLeaseHeld));
        assert_eq!(map_worker_open_failure(error), FailureCode::WorkspaceBusy);
        assert_eq!(
            map_worker_open_failure(colossus_worker::WorkerError::Store(
                StoreError::WriterLeaseHeld
            )),
            FailureCode::WorkspaceBusy
        );
    }

    #[test]
    fn runtime_workspace_identity_drift_maps_to_sanitized_workspace_code() {
        let error = colossus_worker::WorkerError::Runtime(RuntimeError::Store(
            StoreError::WorkspaceIdentityChanged,
        ));
        assert_eq!(
            map_worker_open_failure(error),
            FailureCode::InvalidWorkspace
        );
        assert_eq!(
            map_worker_open_failure(colossus_worker::WorkerError::Store(
                StoreError::WorkspaceIdentityChanged
            )),
            FailureCode::InvalidWorkspace
        );
    }

    #[test]
    fn runtime_configuration_failure_maps_to_sanitized_configuration_code() {
        let error = colossus_worker::WorkerError::Runtime(RuntimeError::Config(
            "private diagnostic".into(),
        ));
        assert_eq!(
            map_worker_open_failure(error),
            FailureCode::InvalidConfiguration
        );
    }

    #[cfg(unix)]
    #[test]
    fn child_workspace_binding_rejects_wrong_parent_identity() {
        let workspace = tempfile::tempdir().expect("workspace");
        let canonical = std::fs::canonicalize(workspace.path()).expect("canonical workspace");
        let metadata = std::fs::symlink_metadata(&canonical).expect("workspace metadata");
        let wrong = bootstrap_workspace_identity(&metadata, metadata.ino().wrapping_add(1));
        assert!(matches!(
            BoundWorkspace::open(&canonical, &wrong),
            Err(FailureCode::InvalidWorkspace)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn child_workspace_binding_rejects_renamed_workspace_replacement() {
        let root = tempfile::tempdir().expect("root");
        let workspace = root.path().join("workspace");
        let moved = root.path().join("workspace-moved");
        std::fs::create_dir(&workspace).expect("workspace");
        let canonical = std::fs::canonicalize(&workspace).expect("canonical workspace");
        let metadata = std::fs::symlink_metadata(&canonical).expect("workspace metadata");
        let expected = bootstrap_workspace_identity(&metadata, metadata.ino());
        let retained = BoundWorkspace::open(&canonical, &expected).expect("initial binding");

        std::fs::rename(&workspace, &moved).expect("move workspace");
        std::fs::create_dir(&workspace).expect("replacement workspace");

        let retained_metadata = retained
            .directory
            .metadata()
            .expect("retained workspace metadata");
        assert_eq!(retained_metadata.dev(), metadata.dev());
        assert_eq!(retained_metadata.ino(), metadata.ino());
        assert!(matches!(
            BoundWorkspace::open(&canonical, &expected),
            Err(FailureCode::InvalidWorkspace)
        ));
    }

    #[test]
    fn managed_chat_completions_output_token_parameter_reaches_the_provider_profile() {
        let instance = tempfile::tempdir().expect("instance");
        let mut managed = ManagedRuntimeConfig {
            access_profile: ManagedAccessProfile::Development,
            execution_boundary: ManagedExecutionBoundary::WorkspaceIsolated,
            providers: vec![ManagedProviderConfig {
                profile: "openrouter".into(),
                kind: ManagedProviderKind::OpenAiCompatible,
                base_url: Some("https://openrouter.ai/api/v1".into()),
                credential_id: Some("provider-main".into()),
                timeout_ms: 120_000,
                chat_completions_output_token_parameter: Some(
                    ManagedChatCompletionsOutputTokenParameter::MaxCompletionTokens,
                ),
            }],
            models: vec![colossus_sidecar_protocol::ManagedModelConfig {
                profile: "main".into(),
                provider_profile: "openrouter".into(),
                model: "deepseek/deepseek-v4-flash".into(),
                context_window_tokens: 64_000,
                max_output_tokens: 8_000,
                capabilities: colossus_sidecar_protocol::ManagedModelCapabilities {
                    tool_calls: true.into(),
                    streaming: true.into(),
                    image_inputs: false.into(),
                    ..Default::default()
                },
                reasoning_effort: None,
            }],
            roles: BTreeMap::from([("primary".into(), "main".into())]),
            search_profiles: Vec::new(),
            search_roles: BTreeMap::new(),
            mcp_servers: Vec::new(),
            telemetry: None,
            field_overrides: Vec::new(),
        };

        let config = managed_runtime_config(&managed, Uuid::now_v7(), instance.path(), None, false)
            .expect("managed config");
        assert_eq!(
            config.providers.profiles["openrouter"].chat_completions_output_token_parameter,
            Some(ChatCompletionsOutputTokenParameter::MaxCompletionTokens)
        );

        managed.providers[0].chat_completions_output_token_parameter =
            Some(ManagedChatCompletionsOutputTokenParameter::Omit);
        let config = managed_runtime_config(&managed, Uuid::now_v7(), instance.path(), None, false)
            .expect("managed config");
        assert_eq!(
            config.providers.profiles["openrouter"].chat_completions_output_token_parameter,
            Some(ChatCompletionsOutputTokenParameter::Omit)
        );

        managed.providers[0].chat_completions_output_token_parameter = None;
        let config = managed_runtime_config(&managed, Uuid::now_v7(), instance.path(), None, false)
            .expect("managed config");
        assert_eq!(
            config.providers.profiles["openrouter"].chat_completions_output_token_parameter, None,
            "omission keeps the migration-safe max_tokens default"
        );
    }

    #[cfg(unix)]
    #[test]
    fn generated_config_is_owner_private_and_contains_only_host_reference() {
        let instance = tempfile::tempdir().expect("instance");
        let managed = ManagedRuntimeConfig {
            access_profile: ManagedAccessProfile::Development,
            execution_boundary: ManagedExecutionBoundary::WorkspaceIsolated,
            providers: vec![ManagedProviderConfig {
                profile: "openrouter".into(),
                kind: ManagedProviderKind::OpenAiCompatible,
                base_url: Some("https://openrouter.ai/api/v1".into()),
                credential_id: Some("provider-main".into()),
                timeout_ms: 120_000,
                chat_completions_output_token_parameter: None,
            }],
            models: vec![colossus_sidecar_protocol::ManagedModelConfig {
                profile: "main".into(),
                provider_profile: "openrouter".into(),
                model: "deepseek/deepseek-v4-flash".into(),
                context_window_tokens: 64_000,
                max_output_tokens: 8_000,
                capabilities: colossus_sidecar_protocol::ManagedModelCapabilities {
                    tool_calls: true.into(),
                    streaming: true.into(),
                    image_inputs: false.into(),
                    ..Default::default()
                },
                reasoning_effort: None,
            }],
            roles: BTreeMap::from([("primary".into(), "main".into())]),
            search_profiles: Vec::new(),
            search_roles: BTreeMap::new(),
            mcp_servers: Vec::new(),
            telemetry: None,
            field_overrides: Vec::new(),
        };
        let config = managed_runtime_config(&managed, Uuid::now_v7(), instance.path(), None, false)
            .expect("managed config");
        persist_managed_config(instance.path(), &config).expect("persist config");
        let path = instance.path().join(MANAGED_CONFIG_FILENAME);
        let contents = std::fs::read_to_string(&path).expect("read config");
        assert!(contents.contains("host:provider-main"));
        assert!(!contents.contains("provider-secret-value"));
        assert_eq!(
            std::fs::symlink_metadata(path).expect("metadata").mode() & 0o077,
            0
        );
    }

    #[test]
    fn managed_codex_configuration_uses_fixed_auth_and_reasoning_contracts() {
        let instance = tempfile::tempdir().expect("instance");
        let managed = ManagedRuntimeConfig {
            access_profile: ManagedAccessProfile::Development,
            execution_boundary: ManagedExecutionBoundary::WorkspaceIsolated,
            providers: vec![ManagedProviderConfig {
                profile: "codex".into(),
                kind: ManagedProviderKind::OpenAiCodex,
                base_url: None,
                credential_id: None,
                timeout_ms: 120_000,
                chat_completions_output_token_parameter: None,
            }],
            models: vec![colossus_sidecar_protocol::ManagedModelConfig {
                profile: "primary".into(),
                provider_profile: "codex".into(),
                model: "gpt-5-codex".into(),
                context_window_tokens: 128_000,
                max_output_tokens: 16_000,
                capabilities: colossus_sidecar_protocol::ManagedModelCapabilities {
                    tool_calls: true.into(),
                    streaming: true.into(),
                    image_inputs: false.into(),
                    ..Default::default()
                },
                reasoning_effort: Some(ManagedReasoningEffort::High),
            }],
            roles: BTreeMap::from([("primary".into(), "primary".into())]),
            search_profiles: Vec::new(),
            search_roles: BTreeMap::new(),
            mcp_servers: Vec::new(),
            telemetry: None,
            field_overrides: Vec::new(),
        };

        let config = managed_runtime_config(&managed, Uuid::now_v7(), instance.path(), None, false)
            .expect("managed Codex config");
        let provider = &config.providers.profiles["codex"];
        assert_eq!(provider.kind, ProviderKind::OpenAiCodex);
        assert_eq!(provider.base_url, None);
        assert_eq!(
            provider.credential_reference.as_deref(),
            Some(CODEX_CREDENTIAL_REFERENCE)
        );
        assert_eq!(
            config.models.profiles["primary"].reasoning_effort,
            Some(ReasoningEffort::High)
        );
        assert!(
            config
                .sandbox
                .network_destinations
                .contains(&"https://chatgpt.com".into())
        );
        assert!(
            config
                .sandbox
                .network_destinations
                .contains(&CODEX_AUTH_ORIGIN.into())
        );
    }

    #[test]
    fn private_diagnostic_bootstrap_is_the_only_sidecar_suppression_path() {
        let workspace = tempfile::tempdir().expect("workspace");
        let normal = apply_instruction_loading_mode(
            RuntimeOpenOptions::for_workspace(workspace.path()).expect("normal options"),
            false,
        );
        let diagnostic = apply_instruction_loading_mode(
            RuntimeOpenOptions::for_workspace(workspace.path()).expect("diagnostic options"),
            true,
        );

        assert!(format!("{normal:?}").contains("automatic_agent_instructions: true"));
        assert!(format!("{diagnostic:?}").contains("automatic_agent_instructions: false"));
    }
}
