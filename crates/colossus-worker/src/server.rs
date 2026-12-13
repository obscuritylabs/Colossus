use super::*;
use crate::always_on::AlwaysOnHost;
use crate::operation_names::operation_accepts_tool_interface;

const PUBLIC_RUN_SHUTDOWN_GRACE: Duration = Duration::from_secs(30);
const PUBLIC_TRANSPORT_FORCE_CLOSE_TIMEOUT: Duration = Duration::from_secs(5);

/// Long-running single-writer runtime owner and authenticated IPC server.
pub struct WorkerServer {
    endpoint: String,
    listener: Option<platform::Listener>,
    pub(super) authentication_key: WorkerAuthenticationKey,
    approval_mode: WorkerApprovalModeState,
    pub(super) runtime: Arc<Runtime>,
    replay: Arc<Mutex<ReplayGuard>>,
    maintenance: Arc<tokio::sync::Mutex<()>>,
    observability_diagnostics: Option<Arc<dyn Fn() -> Value + Send + Sync>>,
    managed_configuration_identity: Option<String>,
    public_interactions: Arc<colossus_api_runtime::PublicInteractionRouter>,
    public_api: Option<public_api::PreparedPublicApi>,
    always_on_primary_credential: Option<String>,
    browser_owner: Option<Arc<colossus_runtime::browser_package::InstalledBrowserOwner>>,
    pub(super) native_browser: Option<super::native_browser::PreparedNativeBrowser>,
}

impl WorkerServer {
    /// Bind the activated bootstrap identity for local managed Always On wakes.
    ///
    /// Only trusted sidecar composition may supply this ID. The worker rechecks
    /// the live journal grant before every command and wake.
    pub fn with_managed_always_on_credential(mut self, credential_id: String) -> Self {
        self.always_on_primary_credential = Some(credential_id);
        self
    }

    /// Bind a trusted managed host's configuration digest to authenticated Ping metadata.
    /// Ordinary workers omit this marker and cannot be adopted as managed CLI hosts.
    pub fn with_managed_configuration_identity(
        mut self,
        identity: String,
    ) -> Result<Self, WorkerError> {
        if identity.len() != 64
            || !identity
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            return Err(WorkerError::Protocol(
                "invalid managed configuration identity".into(),
            ));
        }
        self.managed_configuration_identity = Some(identity);
        Ok(self)
    }
    /// Tool IDs in the resolved runtime ceiling, for a separately enrolled application grant.
    pub fn active_tool_names(&self) -> Vec<String> {
        self.runtime.access_resolution().active_tool_names()
    }

    /// Open the runtime (and therefore acquire the writer lease) before binding IPC.
    pub fn open(
        config: &RuntimeConfig,
        approvals: Arc<dyn colossus_ports::ApprovalProvider>,
    ) -> Result<Self, WorkerError> {
        Self::open_at_workspace(
            config,
            approvals,
            RuntimeOpenOptions::for_workspace(std::env::current_dir()?)?,
        )
    }

    /// Open the runtime for one explicit workspace.
    pub fn open_at_workspace(
        config: &RuntimeConfig,
        approvals: Arc<dyn colossus_ports::ApprovalProvider>,
        options: RuntimeOpenOptions,
    ) -> Result<Self, WorkerError> {
        let options = options.canonicalized()?;
        let endpoint = config.worker_ipc_endpoint_at(&options.workspace)?;
        let authentication_key = open_authentication_key(config, &options.workspace)?;
        let interactions = Arc::new(colossus_api_runtime::PublicInteractionRouter::new(
            approvals, None,
        ));
        let approval_interface: Arc<dyn ApprovalProvider> = interactions.clone();
        let prompt_interface: Arc<dyn UserPromptProvider> = interactions.clone();
        let runtime = Arc::new(Runtime::open_with_options(
            config,
            approval_interface,
            Some(prompt_interface),
            options
                .with_browser_artifact_publisher(Arc::new(
                    colossus_api::ReleasedBrowserArtifactPublisher,
                ))
                .with_computer_artifact_publisher(Arc::new(
                    colossus_api::ReleasedComputerArtifactPublisher,
                )),
        )?);
        Ok(Self {
            endpoint,
            listener: None,
            authentication_key,
            approval_mode: WorkerApprovalModeState::new(None),
            runtime,
            replay: Arc::new(Mutex::new(ReplayGuard::default())),
            maintenance: Arc::new(tokio::sync::Mutex::new(())),
            observability_diagnostics: None,
            managed_configuration_identity: None,
            public_interactions: interactions,
            public_api: None,
            always_on_primary_credential: None,
            browser_owner: None,
            native_browser: None,
        })
    }

    /// Open a worker whose current-protocol clients own prompts, notices, and cancellation.
    pub fn open_with_mode(
        config: &RuntimeConfig,
        approval_mode: WorkerApprovalMode,
    ) -> Result<Self, WorkerError> {
        Self::open_with_mode_at_workspace(
            config,
            approval_mode,
            RuntimeOpenOptions::for_workspace(std::env::current_dir()?)?,
        )
    }

    /// Open an interactive worker for one explicit workspace.
    pub fn open_with_mode_at_workspace(
        config: &RuntimeConfig,
        approval_mode: WorkerApprovalMode,
        options: RuntimeOpenOptions,
    ) -> Result<Self, WorkerError> {
        Self::open_with_mode_at_workspace_and_provider_credentials(
            config,
            approval_mode,
            options,
            Arc::new(EnvironmentCredentialResolver),
        )
    }

    /// Open an interactive worker with a host-provided late-bound provider credential
    /// resolver. Credential values remain behind the permit-bearing provider adapter.
    pub fn open_with_mode_at_workspace_and_provider_credentials(
        config: &RuntimeConfig,
        approval_mode: WorkerApprovalMode,
        options: RuntimeOpenOptions,
        provider_credentials: Arc<dyn CredentialResolver>,
    ) -> Result<Self, WorkerError> {
        Self::open_with_mode_at_workspace_and_provider_credentials_and_codex_auth(
            config,
            approval_mode,
            options,
            provider_credentials,
            None,
        )
    }

    /// Open an interactive worker with explicit API-key and Codex credential sources.
    pub fn open_with_mode_at_workspace_and_provider_credentials_and_codex_auth(
        config: &RuntimeConfig,
        approval_mode: WorkerApprovalMode,
        options: RuntimeOpenOptions,
        provider_credentials: Arc<dyn CredentialResolver>,
        codex_auth: Option<CodexAuthStore>,
    ) -> Result<Self, WorkerError> {
        let options = options.canonicalized()?;
        let authentication_key = open_authentication_key(config, &options.workspace)?;
        Self::open_with_mode_at_workspace_provider_credentials_codex_auth_and_authentication(
            config,
            approval_mode,
            options,
            provider_credentials,
            codex_auth,
            authentication_key,
        )
    }

    /// Open an interactive worker with host-provided provider credentials and an
    /// independent worker key delivered through inherited native bootstrap memory.
    pub fn open_with_mode_at_workspace_provider_credentials_and_authentication(
        config: &RuntimeConfig,
        approval_mode: WorkerApprovalMode,
        options: RuntimeOpenOptions,
        provider_credentials: Arc<dyn CredentialResolver>,
        authentication_key: WorkerAuthenticationKey,
    ) -> Result<Self, WorkerError> {
        Self::open_with_mode_at_workspace_provider_credentials_codex_auth_and_authentication(
            config,
            approval_mode,
            options,
            provider_credentials,
            None,
            authentication_key,
        )
    }

    /// Open an inherited-bootstrap worker with explicit API-key and Codex credential
    /// resolvers selected by trusted native composition.
    pub fn open_with_mode_at_workspace_provider_credentials_codex_auth_and_authentication(
        config: &RuntimeConfig,
        approval_mode: WorkerApprovalMode,
        options: RuntimeOpenOptions,
        provider_credentials: Arc<dyn CredentialResolver>,
        codex_auth: Option<CodexAuthStore>,
        authentication_key: WorkerAuthenticationKey,
    ) -> Result<Self, WorkerError> {
        let options = options.canonicalized()?;
        let approval_mode = WorkerApprovalModeState::new(Some(approval_mode));
        let approvals: Arc<dyn ApprovalProvider> =
            Arc::new(WorkerInteractiveApproval::new(approval_mode.clone()));
        let user_prompts: Arc<dyn UserPromptProvider> = Arc::new(WorkerInteractiveUserPrompt);
        let endpoint = config.worker_ipc_endpoint_at(&options.workspace)?;
        let interactions = Arc::new(
            colossus_api_runtime::PublicInteractionRouter::new(approvals, Some(user_prompts))
                .with_public_approval_mode(Arc::new(approval_mode.clone())),
        );
        let approval_interface: Arc<dyn ApprovalProvider> = interactions.clone();
        let prompt_interface: Arc<dyn UserPromptProvider> = interactions.clone();
        let runtime = Arc::new(Runtime::open_with_provider_credentials_and_codex_auth(
            config,
            approval_interface,
            Some(prompt_interface),
            options
                .with_browser_artifact_publisher(Arc::new(
                    colossus_api::ReleasedBrowserArtifactPublisher,
                ))
                .with_computer_artifact_publisher(Arc::new(
                    colossus_api::ReleasedComputerArtifactPublisher,
                )),
            provider_credentials,
            codex_auth,
        )?);
        Ok(Self {
            endpoint,
            listener: None,
            authentication_key,
            approval_mode,
            runtime,
            replay: Arc::new(Mutex::new(ReplayGuard::default())),
            maintenance: Arc::new(tokio::sync::Mutex::new(())),
            observability_diagnostics: None,
            managed_configuration_identity: None,
            public_interactions: interactions,
            public_api: None,
            always_on_primary_credential: None,
            browser_owner: None,
            native_browser: None,
        })
    }

    /// Compose one verified installed browser before the worker acquires its runtime.
    /// Native composition keeps a startup guard until this call succeeds. The worker
    /// then retains the independent owner across setup, serving and every error exit.
    pub fn open_with_verified_browser(
        config: &RuntimeConfig,
        approval_mode: WorkerApprovalMode,
        options: RuntimeOpenOptions,
        provider_credentials: Arc<dyn CredentialResolver>,
        codex_auth: Option<CodexAuthStore>,
        authentication_key: Option<WorkerAuthenticationKey>,
        browser_owner: Option<Arc<colossus_runtime::browser_package::InstalledBrowserOwner>>,
    ) -> Result<Self, WorkerError> {
        let options = match &browser_owner {
            Some(owner) => options.with_browser_host(owner.host()),
            None => options,
        };
        let mut server = match authentication_key {
            Some(key) => {
                Self::open_with_mode_at_workspace_provider_credentials_codex_auth_and_authentication(
                    config,
                    approval_mode,
                    options,
                    provider_credentials,
                    codex_auth,
                    key,
                )
            }
            None => Self::open_with_mode_at_workspace_and_provider_credentials_and_codex_auth(
                config,
                approval_mode,
                options,
                provider_credentials,
                codex_auth,
            ),
        }?;
        server.browser_owner = browser_owner;
        Ok(server)
    }

    /// Bind the host-owned, secret-free exporter diagnostic to authenticated IPC.
    pub fn with_observability_diagnostics(
        mut self,
        diagnostics: impl Fn() -> Value + Send + Sync + 'static,
    ) -> Self {
        self.observability_diagnostics = Some(Arc::new(diagnostics));
        self
    }

    /// Bind a credential manager to this worker's authoritative journal.
    ///
    /// The key must come from a stable, API-specific platform secret and must not be
    /// derived from or reused as any worker IPC, journal, signing, TLS, or provider
    /// secret. The returned manager issues bearer material exactly once and journals
    /// only a verifier plus the bounded application grant. Trusted composition code
    /// must deliver the bearer directly to an inherited bootstrap channel or OS
    /// credential store; it must never use files, descriptors, argv, environment
    /// variables, logs, error messages, or renderer state.
    ///
    /// Use the same manager when constructing [`PublicApiHostOptions`]. The worker
    /// rejects options bound to any other journal.
    pub fn public_api_credential_manager(
        &self,
        authentication_key: PublicApiAuthenticationKey,
    ) -> PublicApiCredentialManager {
        PublicApiCredentialManager::bind(self.runtime.journal(), authentication_key)
    }

    /// Bind and securely publish the independently keyed public application API.
    pub async fn enable_public_api(
        mut self,
        options: PublicApiHostOptions,
    ) -> Result<Self, WorkerError> {
        if self.public_api.is_some() {
            return Err(WorkerError::PublicApi(
                "public API is already enabled".into(),
            ));
        }
        if !options.is_bound_to(&self.runtime.journal()) {
            return Err(WorkerError::PublicApi(
                "public API credentials are bound to another worker journal".into(),
            ));
        }
        self.public_api = Some(
            public_api::PreparedPublicApi::prepare(
                options,
                Arc::clone(&self.runtime),
                Arc::clone(&self.public_interactions),
            )
            .await?,
        );
        Ok(self)
    }

    /// Exact bound endpoint.
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    /// Bind private worker IPC before advertising any dependent public transport.
    ///
    /// Managed sidecars call this during bootstrap so a local endpoint failure is
    /// reported on the inherited channel instead of being masked as a later gRPC
    /// connection failure. Ordinary workers may continue to bind inside `serve`.
    pub async fn prepare_worker_ipc(mut self) -> Result<Self, WorkerError> {
        if self.listener.is_none() {
            self.listener = Some(platform::Listener::bind(&self.endpoint).await?);
        }
        Ok(self)
    }

    /// Sanitized bound public API identity available before service begins.
    pub fn public_api_ready_metadata(&self) -> Option<&PublicApiReadyMetadata> {
        self.public_api.as_ref().map(|api| &api.metadata)
    }

    /// Serve until Ctrl-C or an authenticated shutdown request, then checkpoint cleanly.
    pub async fn serve(self) -> Result<(), WorkerError> {
        self.serve_with_signal(tokio::signal::ctrl_c()).await
    }

    /// Serve until an external guardian resolves or an authenticated shutdown request
    /// arrives, preserving the normal public-run drain, transport force-close, and
    /// checkpoint sequence.
    pub async fn serve_until(
        self,
        shutdown: impl std::future::Future<Output = ()> + Send,
    ) -> Result<(), WorkerError> {
        self.serve_with_signal(async move {
            shutdown.await;
            Ok(())
        })
        .await
    }

    async fn serve_with_signal(
        mut self,
        signal: impl std::future::Future<Output = std::io::Result<()>> + Send,
    ) -> Result<(), WorkerError> {
        let computer_owner = Arc::clone(&self.runtime);
        let browser_owner = self.browser_owner.take();
        let mut native_browser = self
            .native_browser
            .take()
            .map(super::native_browser::PreparedNativeBrowser::start);
        let result = self.serve_bound_with_signal(signal).await;
        computer_owner.stop_computer_sessions();
        let computer_result = computer_owner.drain_computer_sessions().await;
        let native_result = match native_browser.as_mut() {
            Some(owner) => owner.shutdown().await,
            None => Ok(()),
        };
        if let Some(owner) = browser_owner {
            owner
                .shutdown()
                .await
                .map_err(|_| WorkerError::BrowserCleanupUnknown)?;
        }
        native_result?;
        computer_result.map_err(|_| WorkerError::ComputerCleanupUnknown)?;
        result
    }

    async fn serve_bound_with_signal(
        mut self,
        signal: impl std::future::Future<Output = std::io::Result<()>> + Send,
    ) -> Result<(), WorkerError> {
        let mut listener = match self.listener.take() {
            Some(listener) => listener,
            None => platform::Listener::bind(&self.endpoint).await?,
        };
        let runtime = Arc::clone(&self.runtime);
        let replay = Arc::clone(&self.replay);
        let maintenance = Arc::clone(&self.maintenance);
        let observability_diagnostics = self.observability_diagnostics.clone();
        let managed_configuration_identity = self.managed_configuration_identity.clone();
        let approval_mode = self.approval_mode.clone();
        let key = self.authentication_key.clone();
        let mut drain_interval = tokio::time::interval(Duration::from_secs(1));
        drain_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        drain_interval.tick().await;
        let (shutdown_tx, mut shutdown_rx) = tokio::sync::mpsc::channel::<()>(1);
        let mut tasks = tokio::task::JoinSet::new();
        let (drain_request_tx, drain_request_rx) = tokio::sync::mpsc::channel::<()>(1);
        let drain_runtime = Arc::clone(&runtime);
        let drain_maintenance = Arc::clone(&maintenance);
        tasks.spawn(run_background_drains(drain_request_rx, move || {
            let runtime = Arc::clone(&drain_runtime);
            let maintenance = Arc::clone(&drain_maintenance);
            async move {
                let _ = drain_background_once(runtime.as_ref(), maintenance.as_ref()).await;
            }
        }));
        let mut public_api = self.public_api.take();
        let always_on = match (&public_api, self.always_on_primary_credential.take()) {
            (Some(api), Some(credential_id)) => Some(Arc::new(AlwaysOnHost::Managed {
                runs: Arc::clone(&api.runs),
                credential_id,
            })),
            (None, None) => Some(Arc::new(AlwaysOnHost::Terminal)),
            _ => None,
        };
        let (always_on_stop, always_on_shutdown) = tokio::sync::watch::channel(false);
        if let Some(host) = &always_on {
            let host = Arc::clone(host);
            let runtime = Arc::clone(&runtime);
            tasks.spawn(async move {
                host.serve(&runtime, always_on_shutdown).await;
            });
        }
        let (public_error_tx, mut public_error_rx) = tokio::sync::mpsc::channel::<String>(1);
        let mut public_error_open = false;
        let mut public_shutdown = None;
        let mut public_force_shutdown = None;
        let mut public_completion = None;
        let mut public_abort = None;
        if let Some(api) = public_api.as_mut() {
            let server = api
                .server
                .take()
                .ok_or_else(|| WorkerError::PublicApi("public API server is absent".into()))?;
            let (shutdown, shutdown_rx) = tokio::sync::oneshot::channel();
            let (force_shutdown, force_shutdown_rx) = tokio::sync::oneshot::channel();
            let (completion_tx, completion_rx) = tokio::sync::oneshot::channel();
            public_shutdown = Some(shutdown);
            public_force_shutdown = Some(force_shutdown);
            public_completion = Some(completion_rx);
            public_error_open = true;
            let errors = public_error_tx.clone();
            let server_task = tokio::spawn(async move {
                server
                    .serve_with_force_shutdown(
                        async move {
                            let _ = shutdown_rx.await;
                        },
                        async move {
                            let _ = force_shutdown_rx.await;
                        },
                    )
                    .await
            });
            public_abort = Some(server_task.abort_handle());
            tasks.spawn(async move {
                let result = match server_task.await {
                    Ok(Ok(())) => Ok(()),
                    Ok(Err(error)) => Err(error.to_string()),
                    Err(error) => Err(format!("public API server task failed: {error}")),
                };
                if let Err(error) = &result {
                    let _ = errors.send(error.clone()).await;
                }
                let _ = completion_tx.send(result);
            });
        }
        drop(public_error_tx);
        let mut stop = false;
        let mut public_failure = None;
        tokio::pin!(signal);
        while !stop {
            tokio::select! {
                biased;
                signal = &mut signal => {
                    signal?;
                    stop = true;
                }
                requested = shutdown_rx.recv() => {
                    stop = requested.is_some();
                }
                failure = public_error_rx.recv(), if public_error_open => {
                    match failure {
                        Some(error) => {
                            public_failure = Some(error);
                            stop = true;
                        }
                        None => public_error_open = false,
                    }
                }
                _ = drain_interval.tick() => {
                    request_background_drain(&drain_request_tx);
                }
                completed = tasks.join_next(), if !tasks.is_empty() => {
                    if let Some(result) = completed {
                        result.map_err(|error| WorkerError::Protocol(error.to_string()))?;
                    }
                }
                accepted = listener.accept() => {
                    let stream = accepted?;
                    let key = key.clone();
                    let runtime = Arc::clone(&runtime);
                    let replay = Arc::clone(&replay);
                    let maintenance = Arc::clone(&maintenance);
                    let observability_diagnostics = observability_diagnostics.clone();
                    let managed_configuration_identity = managed_configuration_identity.clone();
                    let approval_mode = approval_mode.clone();
                    let always_on = always_on.clone();
                    let drain_requests = drain_request_tx.clone();
                    let shutdown = shutdown_tx.clone();
                    tasks.spawn(async move {
                        if handle_connection(
                            stream,
                            runtime,
                            WorkerConnectionContext {
                                key: key.expose(),
                                replay: replay.as_ref(),
                                maintenance: maintenance.as_ref(),
                                observability_diagnostics,
                                managed_configuration_identity,
                                approval_mode,
                                always_on,
                                drain_requests: &drain_requests,
                            },
                        )
                            .await
                            .is_ok_and(|stopping| stopping)
                        {
                            let _ = shutdown.send(()).await;
                        }
                    });
                }
            }
        }
        let _ = always_on_stop.send(true);
        if let Some(shutdown) = public_shutdown.take() {
            let _ = shutdown.send(());
        }
        if let Some(api) = public_api.as_ref()
            && !api.runs.shutdown_and_wait(PUBLIC_RUN_SHUTDOWN_GRACE).await
        {
            public_failure.get_or_insert_with(|| {
                "public runs did not reach a durable terminal state before shutdown".into()
            });
        }
        if let Some(force_shutdown) = public_force_shutdown.take() {
            let _ = force_shutdown.send(());
        }
        if let (Some(completion), Some(abort)) = (public_completion.take(), public_abort.take())
            && let Err(error) = await_public_server_shutdown(
                completion,
                abort,
                PUBLIC_TRANSPORT_FORCE_CLOSE_TIMEOUT,
            )
            .await
        {
            public_failure.get_or_insert(error);
        }
        drop(shutdown_tx);
        drop(drain_request_tx);
        while let Some(result) = tasks.join_next().await {
            result.map_err(|error| WorkerError::Protocol(error.to_string()))?;
        }
        runtime.checkpoint()?;
        listener.cleanup();
        drop(public_api);
        match public_failure {
            Some(error) => Err(WorkerError::PublicApi(error)),
            None => Ok(()),
        }
    }
}

fn open_authentication_key(
    config: &RuntimeConfig,
    workspace: &Path,
) -> Result<WorkerAuthenticationKey, WorkerError> {
    let path = config.worker_ipc_auth_path_at(workspace)?;
    match config.open_resolved_home_file(&path)? {
        Some(file) => {
            let (file, was_created) = file.into_parts();
            WorkerAuthenticationKey::load_or_create_file(file, was_created)
        }
        None => WorkerAuthenticationKey::load_or_create(&path),
    }
}

async fn await_public_server_shutdown(
    completion: tokio::sync::oneshot::Receiver<Result<(), String>>,
    abort: tokio::task::AbortHandle,
    timeout: Duration,
) -> Result<(), String> {
    match tokio::time::timeout(timeout, completion).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err("public API server completion monitor disappeared".into()),
        Err(_) => {
            abort.abort();
            Err("public API transport did not force-close within its shutdown timeout".into())
        }
    }
}

fn request_background_drain(requests: &tokio::sync::mpsc::Sender<()>) {
    // One pending token is sufficient because every pass drains each durable queue
    // until empty. Keeping that token in the channel while a pass is active makes
    // the wake level-triggered: work queued after the current pass inspected its
    // queue always receives an immediate follow-up pass.
    let _ = requests.try_send(());
}

async fn run_background_drains<F, Fut>(mut requests: tokio::sync::mpsc::Receiver<()>, mut drain: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    while requests.recv().await.is_some() {
        drain().await;
    }
}

pub(super) fn operation_requests_drain(operation: &WorkerOperation) -> bool {
    matches!(
        operation,
        WorkerOperation::AgentQueue { .. }
            | WorkerOperation::AgentRequeue { .. }
            | WorkerOperation::WorkflowStart { queued: true, .. }
    )
}

async fn dispatch_interactive(
    runtime: &Runtime,
    request: InteractiveWorkerRequest,
    observer: &mut dyn RunEventObserver,
    control: &RunControl,
) -> Result<Value, WorkerError> {
    match request {
        InteractiveWorkerRequest::TerminalModelCardSave { session_id, update } => {
            Ok(serde_json::to_value(
                runtime
                    .save_terminal_model_card(&session_id, update, control)
                    .await?,
            )?)
        }
        InteractiveWorkerRequest::ShellRun {
            session_id,
            command,
        } => Ok(runtime
            .run_user_shell(&session_id, &command, control)
            .await?),
        InteractiveWorkerRequest::PluginManage { request } => {
            Ok(Box::pin(runtime.manage_plugin(request)).await?)
        }
        InteractiveWorkerRequest::GitHubPullRequest { arguments } => {
            Ok(runtime.call_github_pull_request(arguments, control).await?)
        }
        InteractiveWorkerRequest::SandboxBoundaryAcknowledge { session_id, mode } => {
            let bridge = ACTIVE_INTERACTIVE_RUN.try_with(Clone::clone).map_err(|_| {
                WorkerError::Protocol("no interactive worker client attached".into())
            })?;
            let acknowledgement_choice = match mode {
                SandboxBoundaryMode::External => "Acknowledge the external boundary",
                SandboxBoundaryMode::DangerFullAccess => "Enable danger full access",
            };
            let title = match mode {
                SandboxBoundaryMode::External => "External sandbox boundary",
                SandboxBoundaryMode::DangerFullAccess => "Danger full access",
            };
            let answer = bridge
                .request(WorkerPrompt {
                    command_context: None,
                    prompt_id: Uuid::now_v7().to_string(),
                    kind: WorkerPromptKind::SandboxBoundaryAcknowledgement,
                    title: title.into(),
                    question: format!(
                        "Acknowledge the configured {} direct-execution boundary for this attached client session?",
                        mode.as_backend()
                    ),
                    choices: vec![
                        acknowledgement_choice.into(),
                        "Keep process execution blocked".into(),
                    ],
                    allow_free_form: false,
                    details: json!({"mode": mode}),
                })
                .await
                .map_err(WorkerError::Protocol)?;
            if control.is_cancelled() || answer.as_deref() != Some(acknowledgement_choice) {
                return Ok(json!({"acknowledged": false}));
            }
            let mut acknowledgement = [0_u8; 32];
            getrandom::fill(&mut acknowledgement)
                .map_err(|error| WorkerError::Protocol(error.to_string()))?;
            let acknowledgement =
                SandboxBoundaryAcknowledgement::new(hex::encode(acknowledgement))?;
            runtime.acknowledge_sandbox_boundary_for_interactive_client(
                &session_id,
                mode,
                acknowledgement.expose(),
            )?;
            Ok(json!({
                "acknowledged": true,
                "sandbox_boundary_acknowledgement": acknowledgement,
            }))
        }
        InteractiveWorkerRequest::Run {
            mode,
            role,
            instructions,
            prompt,
            images,
            max_turns,
            session_id,
            explicit_skills,
            sticky_skills,
            tools_paused,
            include_provider_response_diagnostics,
        } => {
            let paused_control = tools_paused.then(|| control.clone().with_tools_paused());
            let control = paused_control.as_ref().unwrap_or(control);
            let content = if images.is_empty() {
                ModelContent::Text(prompt)
            } else {
                let mut parts = Vec::with_capacity(images.len() + usize::from(!prompt.is_empty()));
                if !prompt.is_empty() {
                    parts.push(ModelContentPart::Text { text: prompt });
                }
                parts.extend(
                    images
                        .into_iter()
                        .map(|image| ModelContentPart::Image { image }),
                );
                ModelContent::Parts(parts)
            };
            Ok(serde_json::to_value(
                Box::pin(runtime.run_with_mode_with_skills_stream_controlled_content(
                    mode,
                    &role,
                    &instructions,
                    &content,
                    max_turns,
                    Some(&session_id),
                    &explicit_skills,
                    &sticky_skills,
                    include_provider_response_diagnostics,
                    observer,
                    control,
                ))
                .await?,
            )?)
        }
        InteractiveWorkerRequest::ImageAttach { path } => Ok(serde_json::to_value(
            import_image_reference(runtime, &path).await?,
        )?),
        InteractiveWorkerRequest::ImagePreview { image } => Ok(serde_json::to_value(
            BASE64.encode(runtime.preview_run_input_image(&image).await?),
        )?),
        InteractiveWorkerRequest::PresentationHistoryAppend { session_id, entry } => {
            Ok(serde_json::to_value(
                runtime
                    .append_terminal_history_for_session(&session_id, &entry)
                    .await?,
            )?)
        }
        InteractiveWorkerRequest::PresentationSave {
            session_id,
            preferences,
        } => Ok(serde_json::to_value(
            runtime
                .save_presentation_preferences_for_session(&session_id, preferences)
                .await?,
        )?),
        InteractiveWorkerRequest::TuiDraftPresentationSave {
            session_id,
            preferences,
            expected_preferences,
        } => {
            Box::pin(save_terminal_draft_preferences(
                runtime,
                &session_id,
                preferences,
                *expected_preferences,
                control,
            ))
            .await
        }
        InteractiveWorkerRequest::PlanApprove {
            session_id,
            plan_id,
            revision,
        } => Ok(serde_json::to_value(
            runtime
                .approve_plan_at_revision(&session_id, &plan_id, revision)
                .await?,
        )?),
        InteractiveWorkerRequest::PlanDiscard {
            session_id,
            plan_id,
            revision,
        } => Ok(serde_json::to_value(
            runtime
                .discard_plan_at_revision(&session_id, &plan_id, revision)
                .await?,
        )?),
        InteractiveWorkerRequest::PlanExecute {
            role,
            session_id,
            plan_id,
            revision,
            strategy,
            max_turns,
        } => Ok(serde_json::to_value(
            runtime
                .execute_plan_stream_controlled(
                    &role,
                    &session_id,
                    &plan_id,
                    revision,
                    strategy,
                    max_turns,
                    observer,
                    control,
                )
                .await?,
        )?),
        InteractiveWorkerRequest::GoalResume {
            role,
            session_id,
            goal_id,
        } => Ok(serde_json::to_value(
            runtime
                .resume_goal_stream_controlled(&role, &session_id, &goal_id, observer, control)
                .await?,
        )?),
    }
}

async fn save_terminal_draft_preferences(
    runtime: &Runtime,
    session_id: &str,
    preferences: TerminalPreferences,
    expected_preferences: TerminalPreferences,
    control: &RunControl,
) -> Result<Value, WorkerError> {
    let mode = runtime.terminal_draft_presentation_boundary(session_id)?;
    if mode.is_some() && !control.is_cancelled() {
        let bridge = ACTIVE_INTERACTIVE_RUN
            .try_with(Clone::clone)
            .map_err(|_| WorkerError::Protocol("no interactive worker client attached".into()))?;
        const SAVE_SETTINGS: &str = "Save terminal settings";
        let answer = bridge
            .request(WorkerPrompt {
                command_context: None,
                prompt_id: Uuid::now_v7().to_string(),
                kind: WorkerPromptKind::TerminalDraftPreferencesAcknowledgement,
                title: SAVE_SETTINGS.into(),
                question: "Danger full access is configured and still needs acknowledgement. Allow this terminal settings save for the unsaved conversation?".into(),
                choices: vec![SAVE_SETTINGS.into(), "Keep settings unchanged".into()],
                allow_free_form: false,
                details: Value::Null,
            })
            .await
            .map_err(WorkerError::Protocol)?;
        if !control.is_cancelled() && answer.as_deref() != Some(SAVE_SETTINGS) {
            return Err(RuntimeError::Gateway(colossus_policy::GatewayError::Denied(
                "terminal settings save was declined".into(),
            ))
            .into());
        }
    }
    Ok(serde_json::to_value(
        runtime
            .save_terminal_draft_preferences(
                session_id,
                preferences,
                expected_preferences,
                mode,
                control,
            )
            .await?,
    )?)
}

struct InteractiveModelSelection {
    configured: Option<colossus_contracts::WorkflowAgentOptions>,
    terminal: Option<colossus_contracts::TerminalModelProfile>,
    saved: Option<colossus_contracts::SavedTerminalModelRef>,
}

async fn handle_interactive_connection<S>(
    stream: S,
    runtime: &Runtime,
    context: InteractiveConnectionContext<'_>,
    request: InteractiveWorkerRequest,
    approval_mode: Option<WorkerApprovalMode>,
    sandbox_boundary_acknowledgement: Option<SandboxBoundaryAcknowledgement>,
    model_selection: InteractiveModelSelection,
) -> Result<bool, WorkerError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (outbound_tx, outbound_rx) = tokio::sync::mpsc::channel(256);
    let bridge = InteractiveRunBridge::new(outbound_tx.clone(), approval_mode);
    let control = if matches!(
        &request,
        InteractiveWorkerRequest::Run { .. }
            | InteractiveWorkerRequest::PlanExecute { .. }
            | InteractiveWorkerRequest::GoalResume { .. }
    ) {
        RunControl::interruptible()
    } else {
        RunControl::default()
    };
    let mut observer = ChannelWorkerObserver {
        sender: outbound_tx,
    };
    let run = ACTIVE_INTERACTIVE_RUN.scope(
        bridge.clone(),
        colossus_policy::with_sandbox_boundary_acknowledgement(
            sandbox_boundary_acknowledgement
                .as_ref()
                .map(|acknowledgement| acknowledgement.expose().to_owned()),
            Box::pin(async {
                let options = model_selection.configured.unwrap_or_default();
                if usize::from(options.model_profile.is_some())
                    + usize::from(model_selection.terminal.is_some())
                    + usize::from(model_selection.saved.is_some())
                    > 1
                {
                    return Err(WorkerError::Protocol(
                        "Choose one model for this terminal operation.".into(),
                    ));
                }
                let run_target = match &request {
                    InteractiveWorkerRequest::Run {
                        role, session_id, ..
                    }
                    | InteractiveWorkerRequest::PlanExecute {
                        role, session_id, ..
                    }
                    | InteractiveWorkerRequest::GoalResume {
                        role, session_id, ..
                    } => Some((role.as_str(), session_id.as_str())),
                    _ => None,
                };
                if let Some(model) = model_selection.saved {
                    let role = run_target.map(|(role, _)| role.to_owned()).ok_or_else(|| {
                        WorkerError::Protocol(
                            "A saved model card can only be selected for a terminal agent run."
                                .into(),
                        )
                    })?;
                    return runtime
                        .with_saved_terminal_model(
                            &role,
                            &model,
                            options.reasoning_effort,
                            dispatch_interactive(runtime, request, &mut observer, &control),
                        )?
                        .await;
                }
                if let Some(profile) = model_selection.terminal {
                    let (role, session_id) = run_target.ok_or_else(|| {
                        WorkerError::Protocol(
                            "A discovered model can only be selected for a terminal agent run."
                                .into(),
                        )
                    })?;
                    let (role, session_id) = (role.to_owned(), session_id.to_owned());
                    return runtime
                        .with_terminal_model_selection(
                            &role,
                            &session_id,
                            &profile,
                            options.reasoning_effort,
                            dispatch_interactive(runtime, request, &mut observer, &control),
                        )?
                        .await;
                }
                let role = run_target.map_or("primary", |(role, _)| role);
                if options.model_profile.is_some() || options.reasoning_effort.is_some() {
                    runtime.model_route_with_options(role, &options)?;
                }
                runtime
                    .with_model_selection(
                        options,
                        dispatch_interactive(runtime, request, &mut observer, &control),
                    )
                    .await
            }),
        ),
    );
    drive_interactive_connection(stream, context, outbound_rx, bridge, &control, run).await
}

pub(super) struct InteractiveConnectionContext<'a> {
    pub(super) key: &'a [u8; 32],
    pub(super) request_id: &'a str,
    pub(super) connection_nonce: &'a str,
    pub(super) settle_without_client: bool,
}

pub(super) async fn drive_interactive_connection<S, F>(
    stream: S,
    context: InteractiveConnectionContext<'_>,
    mut outbound_rx: tokio::sync::mpsc::Receiver<WorkerFrameContent>,
    bridge: InteractiveRunBridge,
    control: &RunControl,
    run: F,
) -> Result<bool, WorkerError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    F: std::future::Future<Output = Result<Value, WorkerError>>,
{
    tokio::pin!(run);
    let InteractiveConnectionContext {
        key,
        request_id,
        connection_nonce,
        settle_without_client,
    } = context;
    let (mut reader, mut writer) = tokio::io::split(stream);
    let (client_tx, mut client_rx) = tokio::sync::mpsc::channel(16);
    let reader_key = *key;
    let reader_request_id = request_id.to_owned();
    let reader_connection_nonce = connection_nonce.to_owned();
    let reader_task = AbortTaskOnDrop::new(tokio::spawn(async move {
        let mut sequence = 0_u64;
        loop {
            let frame = read_message::<_, WorkerClientFrame>(&mut reader, MAX_REQUEST_BYTES)
                .await
                .and_then(|frame| {
                    validate_client_frame(
                        &reader_key,
                        &reader_request_id,
                        &reader_connection_nonce,
                        &mut sequence,
                        &frame,
                    )
                });
            let finished = frame.is_err();
            if client_tx.send(frame).await.is_err() || finished {
                break;
            }
        }
    }));

    let mut sequence = 0_u64;
    let transport_error = loop {
        tokio::select! {
            result = &mut run => {
                // A runtime future may become ready immediately after enqueueing its
                // last released output. Flush the one ordered queue before the
                // terminal frame so clients never observe completion out of order.
                while let Ok(content) = outbound_rx.try_recv() {
                    sequence = sequence.saturating_add(1);
                    if let Err(error) = write_signed_frame(
                        &mut writer,
                        key,
                        request_id,
                        sequence,
                        content,
                    ).await {
                        bridge.cancel_run(control).await;
                        reader_task.abort();
                        return Err(error);
                    }
                }
                sequence = sequence.saturating_add(1);
                let content = match result {
                    Ok(result) => WorkerFrameContent::Complete { result },
                    Err(error) => WorkerFrameContent::Error {
                        message: interactive_error(&error),
                    },
                };
                let write_result =
                    write_signed_frame(&mut writer, key, request_id, sequence, content).await;
                reader_task.abort();
                bridge.cancel_all().await;
                write_result?;
                return Ok(false);
            }
            outbound = outbound_rx.recv() => {
                let Some(content) = outbound else { continue; };
                sequence = sequence.saturating_add(1);
                if let Err(error) = write_signed_frame(
                    &mut writer,
                    key,
                    request_id,
                    sequence,
                    content,
                ).await {
                    break error;
                }
            }
            client = client_rx.recv() => {
                match client {
                    Some(Ok(ClientFrameContent::PromptResponse { prompt_id, answer })) => {
                        if let Err(error) = bridge.respond(&prompt_id, answer).await {
                            break error;
                        }
                    }
                    Some(Ok(ClientFrameContent::Cancel)) => {
                        // Cancellation must release both the application loop and an
                        // effect or tool currently waiting for attached-user input.
                        bridge.cancel_run(control).await;
                    }
                    Some(Ok(ClientFrameContent::Interrupt)) => {
                        control.interrupt();
                        bridge.cancel_run(control).await;
                    }
                    Some(Err(error)) => {
                        break error;
                    }
                    None => {
                        break WorkerError::Protocol(
                            "interactive worker client disconnected".into(),
                        );
                    }
                }
            }
        }
    };
    bridge.cancel_run(control).await;
    reader_task.abort();
    if settle_without_client || control.is_interrupted() {
        // Release any pending approval and keep polling settlement after an
        // authenticated stop or an operation that already owns detached cleanup.
        drop(outbound_rx);
        let _ = run.await;
    }
    Err(transport_error)
}

fn interactive_error(error: &WorkerError) -> String {
    match error {
        WorkerError::Runtime(error) => match error.provider_response_diagnostic() {
            Some(diagnostic) => bounded_diagnostic_error(&format!(
                "{error}\n\n{}",
                format_provider_response_diagnostic(diagnostic)
            )),
            None => bounded_error(&error.to_string()),
        },
        _ => bounded_error(&error.to_string()),
    }
}

struct WorkerConnectionContext<'a> {
    key: &'a [u8; 32],
    replay: &'a Mutex<ReplayGuard>,
    maintenance: &'a tokio::sync::Mutex<()>,
    observability_diagnostics: Option<Arc<dyn Fn() -> Value + Send + Sync>>,
    managed_configuration_identity: Option<String>,
    approval_mode: WorkerApprovalModeState,
    always_on: Option<Arc<AlwaysOnHost>>,
    drain_requests: &'a tokio::sync::mpsc::Sender<()>,
}

async fn handle_connection<S>(
    mut stream: S,
    runtime: Arc<Runtime>,
    context: WorkerConnectionContext<'_>,
) -> Result<bool, WorkerError>
where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let WorkerConnectionContext {
        key,
        replay,
        maintenance,
        observability_diagnostics,
        managed_configuration_identity,
        approval_mode,
        always_on,
        drain_requests,
    } = context;
    let connection_nonce =
        match tokio::time::timeout(HANDSHAKE_TIMEOUT, server_handshake(&mut stream, key))
            .await
            .map_err(|_| WorkerError::Protocol("worker client handshake timed out".into()))
            .and_then(std::convert::identity)
        {
            Ok(nonce) => nonce,
            Err(error) => {
                runtime.record_worker_ipc_audit(false, None, None, Some(&error.to_string()))?;
                return Err(error);
            }
        };
    let request: WorkerRequest = match tokio::time::timeout(
        HANDSHAKE_TIMEOUT,
        read_message(&mut stream, MAX_REQUEST_BYTES),
    )
    .await
    .map_err(|_| WorkerError::Protocol("worker request framing timed out".into()))
    .and_then(std::convert::identity)
    {
        Ok(request) => request,
        Err(error) => {
            runtime.record_worker_ipc_audit(false, None, None, Some(&error.to_string()))?;
            return Err(error);
        }
    };
    if let Err(error) = validate_request(key, &request, replay, &connection_nonce) {
        runtime.record_worker_ipc_audit(
            false,
            Some(&request.request_id),
            Some(operation_name(&request.operation)),
            Some(&error.to_string()),
        )?;
        return Err(error);
    }
    runtime.record_worker_ipc_audit(
        true,
        Some(&request.request_id),
        Some(operation_name(&request.operation)),
        None,
    )?;
    let request_id = request.request_id.clone();
    let requests_drain = operation_requests_drain(&request.operation);
    if request.tool_interface.is_some() && !operation_accepts_tool_interface(&request.operation) {
        return Err(WorkerError::Protocol(
            "tool interface selection requires an agent operation".into(),
        ));
    }
    let tool_interface = request.tool_interface;
    let execute = async {
        match request.operation {
            WorkerOperation::RunInteractive {
                request,
                model_options,
                terminal_model,
                saved_terminal_model,
                approval_mode,
                sandbox_boundary_acknowledgement,
            } => {
                handle_interactive_connection(
                    stream,
                    runtime.as_ref(),
                    InteractiveConnectionContext {
                        key,
                        request_id: &request_id,
                        connection_nonce: &connection_nonce,
                        settle_without_client: matches!(
                            &request,
                            InteractiveWorkerRequest::GitHubPullRequest { .. }
                        ),
                    },
                    request,
                    approval_mode,
                    sandbox_boundary_acknowledgement,
                    InteractiveModelSelection {
                        configured: model_options,
                        terminal: terminal_model,
                        saved: saved_terminal_model.map(|model| *model),
                    },
                )
                .await
            }
            WorkerOperation::RunModel {
                role,
                instructions,
                prompt,
                attachments,
                max_turns,
                session_id,
                explicit_skills,
                sticky_skills,
            } => {
                let mut observer = IpcRunObserver {
                    stream: &mut stream,
                    key,
                    request_id: &request_id,
                    sequence: 0,
                };
                let attachment_paths = attachments
                    .into_iter()
                    .map(PathBuf::from)
                    .collect::<Vec<_>>();
                let prompt = match prepare_model_content(&runtime, &prompt, &attachment_paths).await
                {
                    Ok(prompt) => prompt,
                    Err(error) => {
                        observer.error(error.to_string()).await?;
                        return Ok(false);
                    }
                };
                let control = RunControl::default();
                let result = runtime
                    .run_with_mode_with_skills_stream_controlled_content(
                        AgentRunMode::Execute,
                        &role,
                        &instructions,
                        &prompt,
                        max_turns,
                        session_id.as_deref(),
                        &explicit_skills,
                        &sticky_skills,
                        false,
                        &mut observer,
                        &control,
                    )
                    .await;
                match result {
                    Ok(AgentRunOutcome::Completed { result }) => {
                        observer.complete(serde_json::to_value(result)?).await?
                    }
                    Ok(AgentRunOutcome::Cancelled { .. }) => {
                        observer
                            .error("run was cancelled before completion".into())
                            .await?
                    }
                    Err(error) => observer.error(error.to_string()).await?,
                }
                Ok(false)
            }
            WorkerOperation::RunPlan {
                role,
                instructions,
                prompt,
                attachments,
                max_turns,
                session_id,
                explicit_skills,
                sticky_skills,
            } => {
                let mut observer = IpcRunObserver {
                    stream: &mut stream,
                    key,
                    request_id: &request_id,
                    sequence: 0,
                };
                let attachment_paths = attachments
                    .into_iter()
                    .map(PathBuf::from)
                    .collect::<Vec<_>>();
                let prompt = match prepare_model_content(&runtime, &prompt, &attachment_paths).await
                {
                    Ok(prompt) => prompt,
                    Err(error) => {
                        observer.error(error.to_string()).await?;
                        return Ok(false);
                    }
                };
                let control = RunControl::default();
                let result = runtime
                    .run_with_mode_with_skills_stream_controlled_content(
                        AgentRunMode::Plan(colossus_contracts::PlanDraftTarget::Create),
                        &role,
                        &instructions,
                        &prompt,
                        max_turns,
                        session_id.as_deref(),
                        &explicit_skills,
                        &sticky_skills,
                        false,
                        &mut observer,
                        &control,
                    )
                    .await;
                match result {
                    Ok(AgentRunOutcome::Completed { result }) => {
                        observer.complete(serde_json::to_value(result)?).await?
                    }
                    Ok(AgentRunOutcome::Cancelled { .. }) => {
                        observer
                            .error("run was cancelled before completion".into())
                            .await?
                    }
                    Err(error) => observer.error(error.to_string()).await?,
                }
                Ok(false)
            }
            operation => {
                let shutdown = matches!(operation, WorkerOperation::Shutdown);
                let ping = matches!(operation, WorkerOperation::Ping);
                let mut result = match operation {
                    WorkerOperation::AlwaysOn { command } => always_on
                        .as_ref()
                        .ok_or_else(|| {
                            WorkerError::Protocol("Always On is unavailable for this worker".into())
                        })
                        .and_then(|host| host.command(&runtime, command))
                        .and_then(|profile| Ok(serde_json::to_value(profile)?)),
                    operation => {
                        dispatch(
                            &runtime,
                            operation,
                            maintenance,
                            &approval_mode,
                            observability_diagnostics.as_ref(),
                        )
                        .await
                    }
                };
                if ping && let Ok(value) = &mut result {
                    value["workspace_capabilities"] =
                        serde_json::to_value(runtime.workspace_capabilities(|_| true))?;
                    let mut profiles = [
                        runtime.tool_interface_profile("primary", true),
                        runtime.tool_interface_profile("research_worker", true),
                    ];
                    if profiles
                        .iter()
                        .any(|profile| !profile.model_override_interfaces.is_empty())
                    {
                        value["tool_interface_profiles_v2"] = serde_json::to_value(&profiles)?;
                        // Installed terminals decode the original array with deny_unknown_fields.
                        for profile in &mut profiles {
                            profile.model_override_interfaces.clear();
                        }
                    }
                    value["tool_interface_profiles"] = serde_json::to_value(profiles)?;
                }
                if ping
                    && let (Ok(value), Some(identity)) =
                        (&mut result, managed_configuration_identity)
                {
                    value["managed_configuration_identity"] = Value::String(identity);
                }
                let succeeded = result.is_ok();
                if succeeded && requests_drain {
                    // Durable work is committed at this point. Request its drain before
                    // response I/O so a disconnect cannot suppress scheduling.
                    request_background_drain(drain_requests);
                }
                let content = match result {
                    Ok(result) => WorkerFrameContent::Complete { result },
                    Err(error) => WorkerFrameContent::Error {
                        message: bounded_error(&error.to_string()),
                    },
                };
                write_signed_frame(&mut stream, key, &request_id, 1, content).await?;
                Ok(shutdown && succeeded)
            }
        }
    };
    if let Some(interface) = tool_interface {
        runtime
            .with_model_selection(
                colossus_contracts::WorkflowAgentOptions {
                    tool_interface: Some(interface),
                    ..Default::default()
                },
                Box::pin(execute),
            )
            .await
    } else {
        execute.await
    }
}

#[cfg(test)]
mod shutdown_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[tokio::test]
    async fn drain_request_during_active_pass_runs_an_immediate_follow_up() {
        let (request_tx, request_rx) = tokio::sync::mpsc::channel(1);
        let (started_tx, mut started_rx) = tokio::sync::mpsc::unbounded_channel();
        let release_first = Arc::new(tokio::sync::Notify::new());
        let passes = Arc::new(AtomicUsize::new(0));
        let worker = tokio::spawn(run_background_drains(request_rx, {
            let passes = Arc::clone(&passes);
            let release_first = Arc::clone(&release_first);
            move || {
                let pass = passes.fetch_add(1, Ordering::AcqRel) + 1;
                let started = started_tx.clone();
                let release_first = Arc::clone(&release_first);
                async move {
                    started.send(pass).expect("drain observer");
                    if pass == 1 {
                        release_first.notified().await;
                    }
                }
            }
        }));

        request_background_drain(&request_tx);
        assert_eq!(started_rx.recv().await, Some(1));

        // The first pass has already consumed its token and is still active. This
        // request must remain pending instead of being discarded as "already draining."
        request_background_drain(&request_tx);
        release_first.notify_one();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(1), started_rx.recv())
                .await
                .expect("follow-up drain must not wait for the periodic timer"),
            Some(2)
        );

        drop(request_tx);
        tokio::time::timeout(Duration::from_secs(1), worker)
            .await
            .expect("drain worker shutdown")
            .expect("drain worker task");
        assert_eq!(passes.load(Ordering::Acquire), 2);
    }

    #[tokio::test]
    async fn public_server_shutdown_aborts_after_the_force_close_timeout() {
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let server_task = tokio::spawn(async move {
            let _ = started_tx.send(());
            std::future::pending::<()>().await;
        });
        let abort = server_task.abort_handle();
        let (completion_tx, completion_rx) = tokio::sync::oneshot::channel();
        let monitor = tokio::spawn(async move {
            let _ = server_task.await;
            let _ = completion_tx.send(Ok(()));
        });
        started_rx.await.expect("server task started");

        let error = await_public_server_shutdown(completion_rx, abort, Duration::from_millis(10))
            .await
            .expect_err("pending public server must time out");
        assert!(error.contains("did not force-close"));
        tokio::time::timeout(Duration::from_secs(1), monitor)
            .await
            .expect("aborted public server monitor must finish")
            .expect("monitor task");
    }

    #[tokio::test]
    async fn public_server_shutdown_preserves_transport_failure() {
        let server_task = tokio::spawn(std::future::pending::<()>());
        let abort = server_task.abort_handle();
        let (completion_tx, completion_rx) = tokio::sync::oneshot::channel();
        completion_tx
            .send(Err("transport failed".into()))
            .expect("completion receiver");

        let error =
            await_public_server_shutdown(completion_rx, abort.clone(), Duration::from_secs(1))
                .await
                .expect_err("transport failure");
        assert_eq!(error, "transport failed");
        abort.abort();
    }
}
