use crate::sidecar_agent_runs::AgentRunTransports;
use crate::{
    AgentRunClient, ApiResult, ArchiveThreadRequest, ArtifactClient, Backend, BackendKind,
    CancelRunRequest, CancelRunResponse, CreateRunRequest, CreateRunResponse, CredentialProvider,
    GetRunRequest, GetRunResponse, GrpcBackend, GrpcConnectOptions, ListRunsRequest,
    ListRunsResponse, ListSessionActivityRequest, ListSessionActivityResponse,
    NativeSidecarFailure, NativeSidecarStatus, RespondInteractionRequest,
    RespondInteractionResponse, RestoreThreadRequest, RunUpdateStream, SdkError, SdkResult, Secret,
    ServerCapabilities, SidecarBootstrapConfig, SidecarLifecycle, SidecarOptions, ThreadLifecycle,
    TlsFingerprint, WatchRunRequest,
};
use async_trait::async_trait;
use colossus_sidecar_protocol::{
    AckRequest, ActivatedResponse, ChildFrame, ConfigurationInspectionRequest,
    ConfigurationInspectionResponse, FailureCode, MAX_FRAME_BYTES, PROTOCOL_VERSION, ParentFrame,
    ReadyResponse, WorkspaceIdentity, decode_payload, encode_frame,
};
use colossus_windows_native::{BoundPath, FileIdentity, KillOnCloseJob};
use sha2::{Digest as _, Sha256};
use std::{
    ffi::OsString,
    fmt,
    fs::File,
    io::{Read as _, Seek as _, SeekFrom},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::windows::named_pipe::{NamedPipeServer, ServerOptions},
    process::{Child, Command},
    sync::{Mutex, watch},
    time::{Instant, sleep, timeout},
};
use url::Url;
use uuid::Uuid;
use zeroize::Zeroizing;

const BOOTSTRAP_TIMEOUT: Duration = Duration::from_secs(30);
const CONNECT_ATTEMPT_TIMEOUT: Duration = Duration::from_secs(2);
const CONNECT_DEADLINE: Duration = Duration::from_secs(10);
const GRACEFUL_CLOSE_TIMEOUT: Duration = Duration::from_secs(40);
const MAX_VERIFIED_EXECUTABLE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_PIPE_NAME_BYTES: usize = 256;
const PIPE_ENVIRONMENT: &str = "COLOSSUS_WINDOWS_BOOTSTRAP_PIPE_V1";
const PARENT_ENVIRONMENT: &str = "COLOSSUS_WINDOWS_BOOTSTRAP_PARENT_PID_V1";
const WINDOWS_SYSTEM_ROOT_ENVIRONMENT: &str = "SystemRoot";
const WINDOWS_WINDIR_ENVIRONMENT: &str = "WINDIR";
const WINDOWS_TEMP_ENVIRONMENT: &str = "TEMP";
const WINDOWS_TMP_ENVIRONMENT: &str = "TMP";
const WINDOWS_SYSTEM_ROOT_UNAVAILABLE: &str = "windows_system_root_unavailable";
const PIPE_PREFIX: &str = r"\\.\pipe\colossus-managed-";
const PUBLIC_API_DIRECTORY: &str = "public-api";
const DESCRIPTOR_FILENAME: &str = "endpoint.json";
const CERTIFICATE_FILENAME: &str = "certificate.pem";
const CONFIGURATION_INSPECTION_ARGUMENT: &str = "__managed-config-inspection-v1";

/// Inspect repository YAML with the exact verified sidecar and canonical Rust parser.
pub async fn inspect_sidecar_configuration(
    executable: &crate::VerifiedExecutable,
    yaml: String,
) -> SdkResult<ConfigurationInspectionResponse> {
    let request = ConfigurationInspectionRequest {
        protocol_version: PROTOCOL_VERSION,
        yaml,
    };
    request.validate().map_err(|_| {
        SdkError::InvalidConfiguration("configuration inspection request is invalid")
    })?;
    let verified = verify_executable(executable)?;
    let system_root = windows_system_root_environment()?;
    let mut command = Command::new(executable.path());
    command
        .arg(CONFIGURATION_INSPECTION_ARGUMENT)
        .env_clear()
        .env(WINDOWS_SYSTEM_ROOT_ENVIRONMENT, &system_root)
        .env(WINDOWS_WINDIR_ENVIRONMENT, &system_root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    colossus_windows_native::configure_suspended_process(command.as_std_mut());
    let mut child = command.spawn().map_err(|_| SdkError::SidecarFailed)?;
    let (job, _) =
        match KillOnCloseJob::assign_tokio_child_verify_and_resume(&child, verified.identity) {
            Ok(verified) => verified,
            Err(_) => {
                let _ = child.start_kill();
                return Err(SdkError::IdentityMismatch);
            }
        };
    let mut stdin = child.stdin.take().ok_or(SdkError::SidecarFailed)?;
    let mut stdout = child.stdout.take().ok_or(SdkError::SidecarFailed)?;
    let exchange = async {
        let frame = encode_frame(&request).map_err(|_| SdkError::SidecarFailed)?;
        stdin
            .write_all(&frame)
            .await
            .map_err(|_| SdkError::SidecarFailed)?;
        stdin
            .shutdown()
            .await
            .map_err(|_| SdkError::SidecarFailed)?;
        let mut length = [0_u8; 4];
        stdout
            .read_exact(&mut length)
            .await
            .map_err(|_| SdkError::SidecarFailed)?;
        let length = u32::from_be_bytes(length) as usize;
        if length == 0 || length > MAX_FRAME_BYTES {
            return Err(SdkError::SidecarFailed);
        }
        let mut payload = vec![0_u8; length];
        stdout
            .read_exact(&mut payload)
            .await
            .map_err(|_| SdkError::SidecarFailed)?;
        let response: ConfigurationInspectionResponse =
            decode_payload(&payload).map_err(|_| SdkError::SidecarFailed)?;
        response.validate().map_err(|_| SdkError::SidecarFailed)?;
        let status = child.wait().await.map_err(|_| SdkError::SidecarFailed)?;
        if !status.success() {
            return Err(SdkError::SidecarFailed);
        }
        Ok(response)
    };
    let result = timeout(BOOTSTRAP_TIMEOUT, exchange)
        .await
        .map_err(|_| SdkError::SidecarFailed)?;
    drop(job);
    result
}

/// Authenticated Windows lifecycle for one app-owned Managed Local runtime.
pub struct NativeSidecarLifecycle {
    pub(crate) bootstrap: Arc<SidecarBootstrapConfig>,
    status: watch::Sender<NativeSidecarStatus>,
}

impl NativeSidecarLifecycle {
    /// Create a native lifecycle for one app-owned runtime configuration.
    pub fn new(bootstrap: SidecarBootstrapConfig) -> Self {
        let (status, _) = watch::channel(NativeSidecarStatus::Starting);
        Self {
            bootstrap: Arc::new(bootstrap),
            status,
        }
    }

    /// Return the lifecycle's current secret-free supervision state.
    pub fn status(&self) -> NativeSidecarStatus {
        *self.status.borrow()
    }

    /// Subscribe to supervision state changes without exposing process or transport data.
    pub fn subscribe_status(&self) -> watch::Receiver<NativeSidecarStatus> {
        self.status.subscribe()
    }
}

impl fmt::Debug for NativeSidecarLifecycle {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("NativeSidecarLifecycle")
            .field("bootstrap", &self.bootstrap)
            .field("status", &self.status())
            .finish()
    }
}

#[async_trait]
impl SidecarLifecycle for NativeSidecarLifecycle {
    async fn start_verified(&self, options: &SidecarOptions) -> SdkResult<Arc<dyn Backend>> {
        self.status.send_replace(NativeSidecarStatus::Starting);
        match launch(options, &self.bootstrap, self.status.clone()).await {
            Ok(backend) => {
                self.status.send_replace(NativeSidecarStatus::Ready);
                Ok(Arc::new(backend))
            }
            Err(error) => {
                let failure = if matches!(error, SdkError::WorkspaceIdentityChanged) {
                    NativeSidecarFailure::WorkspaceIdentityChanged
                } else {
                    NativeSidecarFailure::SupervisionFailed
                };
                self.status
                    .send_replace(NativeSidecarStatus::Failed(failure));
                Err(error)
            }
        }
    }
}

struct BoundWorkspace {
    binding: BoundPath,
    identity: WorkspaceIdentity,
}

impl BoundWorkspace {
    fn open(path: &Path, expected: Option<&WorkspaceIdentity>) -> SdkResult<Self> {
        let binding =
            BoundPath::open_directory(path).map_err(|_| SdkError::WorkspaceIdentityChanged)?;
        let kernel = binding.identity();
        let identity =
            WorkspaceIdentity::from_windows_parts(kernel.volume_serial_number, kernel.file_id)
                .map_err(|_| SdkError::WorkspaceIdentityChanged)?;
        if expected.is_some_and(|expected| expected != &identity) {
            return Err(SdkError::WorkspaceIdentityChanged);
        }
        binding
            .revalidate()
            .map_err(|_| SdkError::WorkspaceIdentityChanged)?;
        Ok(Self { binding, identity })
    }

    fn revalidate(&self) -> SdkResult<()> {
        self.binding
            .revalidate()
            .map_err(|_| SdkError::WorkspaceIdentityChanged)
    }
}

struct VerifiedImage {
    identity: FileIdentity,
    _snapshot: File,
}

fn verify_executable(executable: &crate::VerifiedExecutable) -> SdkResult<VerifiedImage> {
    let binding =
        BoundPath::open_file(executable.path()).map_err(|_| SdkError::IdentityMismatch)?;
    let mut source = binding
        .try_clone_file()
        .map_err(|_| SdkError::IdentityMismatch)?;
    let metadata = source.metadata().map_err(|_| SdkError::IdentityMismatch)?;
    if metadata.len() == 0 || metadata.len() > MAX_VERIFIED_EXECUTABLE_BYTES {
        return Err(SdkError::IdentityMismatch);
    }
    let mut digest = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = source
            .read(&mut buffer)
            .map_err(|_| SdkError::IdentityMismatch)?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    if digest.finalize().as_slice() != executable.sha256().as_bytes() {
        return Err(SdkError::IdentityMismatch);
    }
    source
        .seek(SeekFrom::Start(0))
        .map_err(|_| SdkError::IdentityMismatch)?;
    binding
        .revalidate()
        .map_err(|_| SdkError::IdentityMismatch)?;
    Ok(VerifiedImage {
        identity: binding.identity(),
        _snapshot: source,
    })
}

async fn launch(
    options: &SidecarOptions,
    bootstrap: &SidecarBootstrapConfig,
    status: watch::Sender<NativeSidecarStatus>,
) -> SdkResult<WindowsSidecarBackend> {
    let instance = BoundPath::open_directory(options.instance_dir().as_path())
        .map_err(|_| SdkError::IdentityMismatch)?;
    instance
        .validate_private_owner_dacl()
        .map_err(|_| SdkError::IdentityMismatch)?;
    validate_bound_instance_path(&instance, options.instance_dir().as_path())?;
    let workspace = BoundWorkspace::open(
        bootstrap.workspace(),
        bootstrap.expected_workspace_identity(),
    )?;
    let bootstrap_frame = bootstrap.encoded_request(
        options,
        workspace.binding.canonical_path(),
        workspace.identity.clone(),
    )?;
    let executable = verify_executable(options.executable())?;
    let system_root = windows_system_root_environment()?;

    let pipe_name = format!("{PIPE_PREFIX}{}", Uuid::now_v7());
    if pipe_name.len() > MAX_PIPE_NAME_BYTES {
        return Err(SdkError::SidecarFailed);
    }
    let mut pipe = ServerOptions::new()
        .first_pipe_instance(true)
        .reject_remote_clients(true)
        .access_inbound(true)
        .access_outbound(true)
        .create(&pipe_name)
        .map_err(|_| SdkError::SidecarFailed)?;
    let mut command = Command::new(options.executable().path());
    command
        .arg("__managed-sidecar-v1")
        .env_clear()
        .env(PIPE_ENVIRONMENT, &pipe_name)
        .env(PARENT_ENVIRONMENT, std::process::id().to_string())
        // Winsock provider initialization consults the Windows system root while
        // loading its catalog. Preserve only these non-secret OS selectors, keeping
        // PATH, profile roots, and every user-supplied value out of the sidecar.
        .env(WINDOWS_SYSTEM_ROOT_ENVIRONMENT, &system_root)
        .env(WINDOWS_WINDIR_ENVIRONMENT, &system_root)
        // `std::env::temp_dir` on Windows derives its result from the process
        // environment. The managed child intentionally starts with `env_clear`, so
        // bind both Windows temp selectors to the already verified owner-private
        // instance instead of inheriting an ambient or system-wide temp directory.
        .env(WINDOWS_TEMP_ENVIRONMENT, instance.canonical_path())
        .env(WINDOWS_TMP_ENVIRONMENT, instance.canonical_path())
        .current_dir(instance.canonical_path())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .kill_on_drop(true);
    #[cfg(debug_assertions)]
    command.stderr(Stdio::inherit());
    #[cfg(not(debug_assertions))]
    command.stderr(Stdio::null());
    if let Some(path) = crate::development_selector::selector()? {
        command.env(crate::development_selector::VARIABLE, path);
    }
    if crate::logging_options::debug_enabled() {
        command.env("COLOSSUS_LOG_LEVEL", "debug");
    }
    colossus_windows_native::configure_suspended_process(command.as_std_mut());
    let mut child = command.spawn().map_err(|_| SdkError::SidecarFailed)?;
    let (job, process_id) =
        match KillOnCloseJob::assign_tokio_child_verify_and_resume(&child, executable.identity) {
            Ok(verified) => verified,
            Err(_) => {
                let _ = child.start_kill();
                return Err(SdkError::IdentityMismatch);
            }
        };
    timeout(BOOTSTRAP_TIMEOUT, pipe.connect())
        .await
        .map_err(|_| SdkError::SidecarFailed)?
        .map_err(|_| SdkError::SidecarFailed)?;
    colossus_windows_native::validate_named_pipe_client(&pipe, process_id)
        .map_err(|_| SdkError::IdentityMismatch)?;

    workspace.revalidate()?;
    pipe.write_all(bootstrap_frame.as_slice())
        .await
        .map_err(|_| SdkError::SidecarFailed)?;
    pipe.flush().await.map_err(|_| SdkError::SidecarFailed)?;
    drop(bootstrap_frame);
    let ready = match read_async_frame::<ChildFrame>(&mut pipe).await? {
        ChildFrame::Ready(ready) => ready,
        ChildFrame::Failed(failure) => return Err(map_child_failure(failure.code)),
        ChildFrame::Activated(_) => return Err(SdkError::IdentityMismatch),
    };
    validate_ready(options, &ready)?;
    validate_discovery_directory(instance.canonical_path())?;

    let endpoint = Url::parse(&ready.endpoint).map_err(|_| SdkError::IdentityMismatch)?;
    let fingerprint = TlsFingerprint::from_hex(&ready.certificate_sha256)
        .map_err(|_| SdkError::IdentityMismatch)?;
    let certificate_pem = ready.certificate_pem.as_bytes().to_vec();
    if ready.connector_bearer.is_some() != bootstrap.has_connector_grant() {
        return Err(SdkError::IdentityMismatch);
    }
    let connector_credential: Option<Arc<dyn CredentialProvider>> =
        ready.connector_bearer.as_ref().map(|bearer| {
            Arc::new(MemoryCredentialProvider {
                bearer: Zeroizing::new(bearer.expose().as_bytes().to_vec()),
            }) as Arc<dyn CredentialProvider>
        });
    let primary_credential: Arc<dyn CredentialProvider> = Arc::new(MemoryCredentialProvider {
        bearer: Zeroizing::new(ready.bearer.expose().as_bytes().to_vec()),
    });
    let approval_credential = ready.approval_broker_bearer.as_ref().map(|bearer| {
        Arc::new(MemoryCredentialProvider {
            bearer: Zeroizing::new(bearer.expose().as_bytes().to_vec()),
        }) as Arc<dyn CredentialProvider>
    });
    sidecar_connect_options(
        options,
        &endpoint,
        fingerprint,
        &certificate_pem,
        Arc::clone(&primary_credential),
    )?;
    write_async_frame(
        &mut pipe,
        &ParentFrame::Ack(AckRequest {
            protocol_version: PROTOCOL_VERSION,
            exchange_id: ready.exchange_id.clone(),
            credential_id: ready.credential_id.clone(),
            approval_broker_credential_id: ready.approval_broker_credential_id.clone(),
            connector_credential_id: ready.connector_credential_id.clone(),
        }),
    )
    .await?;
    let activated = match read_async_frame::<ChildFrame>(&mut pipe).await? {
        ChildFrame::Activated(activated) => activated,
        ChildFrame::Failed(failure) => return Err(map_child_failure(failure.code)),
        ChildFrame::Ready(_) => return Err(SdkError::IdentityMismatch),
    };
    if activated.connector_credential_id != ready.connector_credential_id {
        return Err(SdkError::IdentityMismatch);
    }
    validate_activated(
        &activated,
        &ready.exchange_id,
        &ready.credential_id,
        ready.approval_broker_credential_id.as_deref(),
    )?;

    let deadline = Instant::now() + CONNECT_DEADLINE;
    let primary = connect_sidecar(
        options,
        &endpoint,
        fingerprint,
        &certificate_pem,
        primary_credential,
        deadline,
    )
    .await?;
    let approval = if let Some(credential) = approval_credential {
        Some(
            connect_sidecar(
                options,
                &endpoint,
                fingerprint,
                &certificate_pem,
                credential,
                deadline,
            )
            .await?,
        )
    } else {
        None
    };
    let connector = match connector_credential {
        Some(credential) => Some(
            connect_sidecar(
                options,
                &endpoint,
                fingerprint,
                &certificate_pem,
                credential,
                deadline,
            )
            .await?,
        ),
        None => None,
    };
    let (agent_runs_closed, _) = watch::channel(false);
    bootstrap.notify_connection(&ready)?;
    let connector_runs = connector.as_ref().map(|transport| {
        Arc::new(WindowsAgentRuns {
            transports: AgentRunTransports {
                primary: transport.agent_runs(),
                approval_broker: None,
            },
            closed: agent_runs_closed.clone(),
        })
    });
    let agent_runs = Arc::new(WindowsAgentRuns {
        transports: AgentRunTransports {
            primary: primary.agent_runs(),
            approval_broker: approval.as_ref().map(|transport| transport.agent_runs()),
        },
        closed: agent_runs_closed,
    });
    bootstrap
        .native_browser_child
        .store(process_id, Ordering::Release);
    Ok(WindowsSidecarBackend {
        connector,
        connector_runs,
        primary,
        approval,
        agent_runs,
        child: Mutex::new(Some(child)),
        pipe: Mutex::new(Some(pipe)),
        job: Mutex::new(Some(job)),
        instance_root: instance.canonical_path().to_owned(),
        closed: AtomicBool::new(false),
        status,
    })
}

fn validate_bound_instance_path(instance: &BoundPath, requested: &Path) -> SdkResult<()> {
    // `std::fs::canonicalize` normally adds the verbatim `\\?\` prefix on Windows.
    // Desktop intentionally retains an ordinary absolute spelling for its private home,
    // so compare equivalent canonical spellings rather than rejecting the same retained
    // directory solely because the caller supplied `C:\\...`.
    let requested = std::fs::canonicalize(requested).map_err(|_| SdkError::IdentityMismatch)?;
    instance
        .revalidate()
        .map_err(|_| SdkError::IdentityMismatch)?;
    if instance.canonical_path() == requested {
        Ok(())
    } else {
        Err(SdkError::IdentityMismatch)
    }
}

fn windows_system_root_environment() -> SdkResult<OsString> {
    let root = std::env::var_os(WINDOWS_SYSTEM_ROOT_ENVIRONMENT)
        .or_else(|| std::env::var_os(WINDOWS_WINDIR_ENVIRONMENT))
        .ok_or_else(windows_system_root_error)?;
    validate_windows_system_root_environment(root)
}

fn validate_windows_system_root_environment(root: OsString) -> SdkResult<OsString> {
    let root_path = PathBuf::from(&root);
    let canonical = std::fs::canonicalize(&root_path).map_err(|_| windows_system_root_error())?;
    if !root_path.is_absolute()
        || !canonical.is_dir()
        || canonical
            .parent()
            .is_none_or(|parent| parent.parent().is_some())
    {
        return Err(windows_system_root_error());
    }
    let binding = BoundPath::open_directory(&canonical).map_err(|_| windows_system_root_error())?;
    binding
        .validate_namespace_authority()
        .map_err(|_| windows_system_root_error())?;
    Ok(root)
}

fn windows_system_root_error() -> SdkError {
    SdkError::PlatformEnvironment(WINDOWS_SYSTEM_ROOT_UNAVAILABLE)
}

struct MemoryCredentialProvider {
    bearer: Zeroizing<Vec<u8>>,
}

#[async_trait]
impl CredentialProvider for MemoryCredentialProvider {
    async fn load(&self) -> SdkResult<Secret> {
        Secret::new(self.bearer.to_vec())
    }
}

struct WindowsAgentRuns {
    transports: AgentRunTransports,
    closed: watch::Sender<bool>,
}

#[cfg(test)]
#[path = "native_sidecar_windows/prediction_tests.rs"]
mod prediction_tests;

#[async_trait]
impl AgentRunClient for WindowsAgentRuns {
    async fn predict_next_prompt(
        &self,
        request: crate::PredictNextPromptRequest,
    ) -> ApiResult<crate::NextPromptPrediction> {
        self.transports.primary.predict_next_prompt(request).await
    }
    async fn submit_agent_task_message(
        &self,
        request: crate::SubmitAgentTaskMessageRequest,
    ) -> ApiResult<crate::AgentTaskSnapshot> {
        self.transports
            .primary
            .submit_agent_task_message(request)
            .await
    }
    async fn get_agent_task(
        &self,
        request: crate::GetAgentTaskRequest,
    ) -> ApiResult<crate::AgentTaskSnapshot> {
        self.transports.primary.get_agent_task(request).await
    }
    async fn list_agent_tasks(
        &self,
        request: crate::ListAgentTasksRequest,
    ) -> ApiResult<crate::ListAgentTasksResponse> {
        self.transports.primary.list_agent_tasks(request).await
    }
    async fn list_agent_participants(
        &self,
        request: crate::ListAgentParticipantsRequest,
    ) -> ApiResult<Vec<crate::AgentParticipant>> {
        self.transports
            .primary
            .list_agent_participants(request)
            .await
    }
    async fn send_agent_message(
        &self,
        request: crate::SendAgentMessage,
    ) -> ApiResult<crate::AgentMessage> {
        self.transports.primary.send_agent_message(request).await
    }
    async fn get_agent_message(
        &self,
        request: crate::GetAgentMessageRequest,
    ) -> ApiResult<crate::AgentMessage> {
        self.transports.primary.get_agent_message(request).await
    }
    async fn list_agent_messages(
        &self,
        request: crate::ListAgentMessagesRequest,
    ) -> ApiResult<crate::AgentMessagePage> {
        self.transports.primary.list_agent_messages(request).await
    }
    async fn watch_agent_messages(
        &self,
        request: crate::WatchAgentMessagesRequest,
    ) -> ApiResult<crate::AgentCommunicationStream> {
        self.transports.primary.watch_agent_messages(request).await
    }

    async fn get_runtime_policy_posture(&self) -> ApiResult<crate::RuntimePolicyPosture> {
        self.transports.primary.get_runtime_policy_posture().await
    }
    async fn set_workspace_sharing(
        &self,
        request: crate::SetWorkspaceSharingRequest,
    ) -> ApiResult<crate::WorkspaceSharingState> {
        self.transports.primary.set_workspace_sharing(request).await
    }
    async fn list_visible_runs(
        &self,
        request: ListRunsRequest,
    ) -> ApiResult<crate::ListVisibleRunsResponse> {
        self.transports.primary.list_visible_runs(request).await
    }
    async fn human_terminal(
        &self,
        request: crate::HumanTerminalRequest,
    ) -> ApiResult<crate::HumanTerminalReply> {
        self.transports.primary.human_terminal(request).await
    }
    async fn list_process_sessions(
        &self,
        request: crate::ListProcessSessionsRequest,
    ) -> ApiResult<crate::ProcessSessionPage> {
        self.transports.primary.list_process_sessions(request).await
    }

    async fn read_process_session(
        &self,
        request: crate::ReadProcessSessionRequest,
    ) -> ApiResult<crate::ProcessSessionSnapshot> {
        self.transports.primary.read_process_session(request).await
    }

    async fn stop_process_session(
        &self,
        request: crate::StopProcessSessionRequest,
    ) -> ApiResult<crate::ProcessSessionSnapshot> {
        self.transports.primary.stop_process_session(request).await
    }

    async fn create_run(&self, request: CreateRunRequest) -> ApiResult<CreateRunResponse> {
        self.transports.primary.create_run(request).await
    }

    async fn get_run(&self, request: GetRunRequest) -> ApiResult<GetRunResponse> {
        self.transports.get_run(request).await
    }

    async fn list_runs(&self, request: ListRunsRequest) -> ApiResult<ListRunsResponse> {
        self.transports.primary.list_runs(request).await
    }

    async fn list_threads(
        &self,
        request: crate::ListThreadsRequest,
    ) -> ApiResult<crate::ListThreadsResponse> {
        self.transports.primary.list_threads(request).await
    }

    async fn get_activity_statistics(
        &self,
        request: crate::ActivityStatisticsRequest,
    ) -> ApiResult<crate::ActivityStatistics> {
        self.transports
            .primary
            .get_activity_statistics(request)
            .await
    }

    async fn list_session_activity(
        &self,
        request: ListSessionActivityRequest,
    ) -> ApiResult<ListSessionActivityResponse> {
        self.transports.primary.list_session_activity(request).await
    }

    async fn read_session_transcript(
        &self,
        request: crate::ReadSessionTranscriptRequest,
    ) -> ApiResult<crate::TranscriptPage> {
        self.transports
            .primary
            .read_session_transcript(request)
            .await
    }

    async fn watch_run(&self, request: WatchRunRequest) -> ApiResult<RunUpdateStream> {
        self.transports.watch_run(request).await
    }

    fn is_closed(&self) -> bool {
        *self.closed.borrow()
    }

    async fn wait_closed(&self) {
        let mut closed = self.closed.subscribe();
        if *closed.borrow() {
            return;
        }
        while closed.changed().await.is_ok() {
            if *closed.borrow() {
                return;
            }
        }
    }

    async fn cancel_run(&self, request: CancelRunRequest) -> ApiResult<CancelRunResponse> {
        self.transports.primary.cancel_run(request).await
    }

    async fn archive_thread(&self, request: ArchiveThreadRequest) -> ApiResult<ThreadLifecycle> {
        self.transports.primary.archive_thread(request).await
    }

    async fn restore_thread(&self, request: RestoreThreadRequest) -> ApiResult<ThreadLifecycle> {
        self.transports.primary.restore_thread(request).await
    }

    async fn respond_interaction(
        &self,
        request: RespondInteractionRequest,
    ) -> ApiResult<RespondInteractionResponse> {
        self.transports.respond_interaction(request).await
    }
}

struct WindowsSidecarBackend {
    connector: Option<Arc<GrpcBackend>>,
    connector_runs: Option<Arc<WindowsAgentRuns>>,
    primary: Arc<GrpcBackend>,
    approval: Option<Arc<GrpcBackend>>,
    agent_runs: Arc<WindowsAgentRuns>,
    child: Mutex<Option<Child>>,
    pipe: Mutex<Option<NamedPipeServer>>,
    job: Mutex<Option<KillOnCloseJob>>,
    instance_root: PathBuf,
    closed: AtomicBool,
    status: watch::Sender<NativeSidecarStatus>,
}

impl fmt::Debug for WindowsSidecarBackend {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WindowsSidecarBackend")
            .field("kind", &BackendKind::Sidecar)
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl Backend for WindowsSidecarBackend {
    fn kind(&self) -> BackendKind {
        BackendKind::Sidecar
    }

    fn agent_runs(&self) -> Arc<dyn AgentRunClient> {
        self.agent_runs.clone()
    }

    fn instance_id(&self) -> Option<crate::InstanceId> {
        self.primary.instance_id()
    }

    fn connector_runs(&self) -> Option<Arc<dyn AgentRunClient>> {
        self.connector_runs
            .as_ref()
            .map(|client| client.clone() as Arc<dyn AgentRunClient>)
    }
    fn connector_workflows(&self) -> Option<Arc<dyn crate::WorkflowClient>> {
        self.connector
            .as_ref()
            .and_then(|transport| transport.workflows())
    }
    fn connector_plugins(&self) -> Option<Arc<dyn crate::PluginClient>> {
        self.connector
            .as_ref()
            .and_then(|transport| transport.plugins())
    }
    fn connector_capabilities(&self) -> ServerCapabilities {
        self.connector
            .as_ref()
            .map_or_else(ServerCapabilities::default, |transport| {
                transport.capabilities()
            })
    }
    fn capabilities(&self) -> ServerCapabilities {
        self.primary.capabilities()
    }
    fn tool_interface_profiles(&self) -> Vec<crate::ToolInterfaceProfile> {
        self.primary.tool_interface_profiles()
    }
    fn connector_tool_interface_profiles(&self) -> Vec<crate::ToolInterfaceProfile> {
        self.connector
            .as_ref()
            .map_or_else(Vec::new, |transport| transport.tool_interface_profiles())
    }
    fn model_profiles(&self) -> Vec<crate::ConfiguredModelProfile> {
        self.primary.model_profiles()
    }
    fn connector_model_profiles(&self) -> Vec<crate::ConfiguredModelProfile> {
        self.connector
            .as_ref()
            .map_or_else(Vec::new, |transport| transport.model_profiles())
    }

    fn artifacts(&self) -> Option<Arc<dyn ArtifactClient>> {
        self.primary.artifacts()
    }

    fn workflows(&self) -> Option<Arc<dyn crate::WorkflowClient>> {
        self.primary.workflows()
    }

    async fn close(&self) -> SdkResult<()> {
        if self.closed.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        self.status.send_replace(NativeSidecarStatus::Stopping);
        self.agent_runs.closed.send_replace(true);
        let _ = self.primary.close().await;
        if let Some(connector) = &self.connector {
            let _ = connector.close().await;
        }
        if let Some(approval) = &self.approval {
            let _ = approval.close().await;
        }
        self.pipe.lock().await.take();
        let mut child = self.child.lock().await;
        if let Some(process) = child.as_mut()
            && timeout(GRACEFUL_CLOSE_TIMEOUT, process.wait())
                .await
                .is_err()
        {
            if let Some(job) = self.job.lock().await.as_ref() {
                let _ = job.terminate();
            }
            let _ = process.start_kill();
            let _ = process.wait().await;
        }
        child.take();
        self.job.lock().await.take();
        cleanup_discovery(&self.instance_root)?;
        Ok(())
    }
}

impl Drop for WindowsSidecarBackend {
    fn drop(&mut self) {
        self.status.send_replace(NativeSidecarStatus::Stopping);
        self.agent_runs.closed.send_replace(true);
        if let Ok(mut pipe) = self.pipe.try_lock() {
            pipe.take();
        }
        if let Ok(mut job) = self.job.try_lock()
            && let Some(job) = job.take()
        {
            let _ = job.terminate();
        }
    }
}

fn validate_discovery_directory(instance_root: &Path) -> SdkResult<()> {
    let directory = BoundPath::open_directory(&instance_root.join(PUBLIC_API_DIRECTORY))
        .map_err(|_| SdkError::IdentityMismatch)?;
    directory
        .validate_private_owner_dacl()
        .and_then(|()| directory.revalidate())
        .map_err(|_| SdkError::IdentityMismatch)?;
    if directory.canonical_path().parent() != Some(instance_root) {
        return Err(SdkError::IdentityMismatch);
    }
    Ok(())
}

fn cleanup_discovery(instance_root: &Path) -> SdkResult<()> {
    let directory = instance_root.join(PUBLIC_API_DIRECTORY);
    for name in [DESCRIPTOR_FILENAME, CERTIFICATE_FILENAME] {
        let path = directory.join(name);
        match BoundPath::open_file(&path) {
            Ok(binding) => {
                binding.revalidate().map_err(|_| SdkError::CloseFailed)?;
                std::fs::remove_file(path).map_err(|_| SdkError::CloseFailed)?;
            }
            Err(_) if !path.exists() => {}
            Err(_) => return Err(SdkError::CloseFailed),
        }
    }
    Ok(())
}

fn sidecar_connect_options(
    options: &SidecarOptions,
    endpoint: &Url,
    fingerprint: TlsFingerprint,
    certificate_pem: &[u8],
    credential: Arc<dyn CredentialProvider>,
) -> SdkResult<GrpcConnectOptions> {
    GrpcConnectOptions::new(
        BackendKind::Sidecar,
        options.instance_id(),
        options.api_major(),
        endpoint.clone(),
        fingerprint,
        certificate_pem.to_vec(),
        credential,
    )
}

async fn connect_sidecar(
    options: &SidecarOptions,
    endpoint: &Url,
    fingerprint: TlsFingerprint,
    certificate_pem: &[u8],
    credential: Arc<dyn CredentialProvider>,
    deadline: Instant,
) -> SdkResult<Arc<GrpcBackend>> {
    loop {
        let connect = GrpcBackend::connect(sidecar_connect_options(
            options,
            endpoint,
            fingerprint,
            certificate_pem,
            Arc::clone(&credential),
        )?);
        match timeout(CONNECT_ATTEMPT_TIMEOUT, connect).await {
            Ok(Ok(transport)) => return Ok(Arc::new(transport)),
            Ok(Err(SdkError::Transport)) | Err(_) if Instant::now() < deadline => {
                sleep(Duration::from_millis(50)).await;
            }
            Ok(Err(error)) => return Err(error),
            Err(_) => return Err(SdkError::Transport),
        }
    }
}

fn map_child_failure(code: FailureCode) -> SdkError {
    match code {
        FailureCode::InvalidBootstrap | FailureCode::InvalidInstanceDirectory => {
            SdkError::IdentityMismatch
        }
        FailureCode::InvalidWorkspace => SdkError::WorkspaceIdentityChanged,
        FailureCode::InvalidConfiguration => {
            SdkError::InvalidConfiguration("managed sidecar configuration was rejected")
        }
        FailureCode::WorkspaceBusy => SdkError::Busy,
        FailureCode::PublicApiSetup | FailureCode::CredentialActivation => SdkError::Authentication,
        FailureCode::RuntimeFailed => SdkError::SidecarFailed,
    }
}

fn validate_ready(options: &SidecarOptions, ready: &ReadyResponse) -> SdkResult<()> {
    ready.validate().map_err(|_| SdkError::IdentityMismatch)?;
    if ready.instance_id != options.instance_id().to_string()
        || ready.api_major != options.api_major().get()
    {
        return Err(SdkError::IdentityMismatch);
    }
    Ok(())
}

fn validate_activated(
    activated: &ActivatedResponse,
    exchange_id: &str,
    credential_id: &str,
    approval_broker_credential_id: Option<&str>,
) -> SdkResult<()> {
    if activated.protocol_version != PROTOCOL_VERSION
        || activated.exchange_id != exchange_id
        || activated.credential_id != credential_id
        || activated.approval_broker_credential_id.as_deref() != approval_broker_credential_id
    {
        return Err(SdkError::IdentityMismatch);
    }
    Ok(())
}

async fn write_async_frame<T: serde::Serialize>(
    pipe: &mut NamedPipeServer,
    value: &T,
) -> SdkResult<()> {
    let frame = encode_frame(value).map_err(|_| SdkError::SidecarFailed)?;
    pipe.write_all(frame.as_slice())
        .await
        .map_err(|_| SdkError::SidecarFailed)?;
    pipe.flush().await.map_err(|_| SdkError::SidecarFailed)
}

async fn read_async_frame<T: serde::de::DeserializeOwned>(
    pipe: &mut NamedPipeServer,
) -> SdkResult<T> {
    let mut length = [0_u8; 4];
    pipe.read_exact(&mut length)
        .await
        .map_err(|_| SdkError::SidecarFailed)?;
    let length =
        usize::try_from(u32::from_be_bytes(length)).map_err(|_| SdkError::SidecarFailed)?;
    if length == 0 || length > MAX_FRAME_BYTES {
        return Err(SdkError::SidecarFailed);
    }
    let mut payload = Zeroizing::new(vec![0_u8; length]);
    pipe.read_exact(payload.as_mut_slice())
        .await
        .map_err(|_| SdkError::SidecarFailed)?;
    decode_payload(payload.as_slice()).map_err(|_| SdkError::SidecarFailed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinary_windows_instance_path_matches_its_bound_canonical_identity() {
        let temporary = tempfile::tempdir().expect("temporary instance parent");
        let canonical = std::fs::canonicalize(temporary.path()).expect("canonical instance path");
        let canonical_text = canonical.to_string_lossy();
        let ordinary = canonical_text
            .strip_prefix(r"\\?\")
            .map(PathBuf::from)
            .expect("Windows canonical paths use the verbatim prefix");
        let binding = BoundPath::open_directory(&ordinary).expect("bind ordinary instance path");

        assert_ne!(binding.canonical_path(), ordinary);
        validate_bound_instance_path(&binding, &ordinary)
            .expect("ordinary and verbatim spellings identify the same retained directory");
    }

    #[test]
    fn windows_system_root_environment_is_validated_before_child_launch() {
        let root = windows_system_root_environment().expect("validated Windows system root");
        let path = PathBuf::from(root);
        assert!(path.is_absolute());
        assert!(
            std::fs::canonicalize(path)
                .expect("canonical Windows system root")
                .is_dir()
        );
    }

    #[test]
    fn windows_system_root_validation_reports_platform_environment_without_paths() {
        let error = validate_windows_system_root_environment(OsString::from("relative"))
            .expect_err("relative system root rejected");
        assert!(matches!(
            error,
            SdkError::PlatformEnvironment(WINDOWS_SYSTEM_ROOT_UNAVAILABLE)
        ));
        assert!(!format!("{error}").contains("relative"));
    }
}
