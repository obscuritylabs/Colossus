use super::*;

/// The outer research effect contains bounded provider and collection effects that
/// execute sequentially. Its deadline must contain those inner deadlines; otherwise
/// the generic sandbox timeout can interrupt a valid research run while an inner
/// external effect is still active and force an `outcome_unknown` terminal state.
pub(super) fn research_run_timeout_ms(provider_timeout_ms: u64, config: &RuntimeConfig) -> u64 {
    let max_sources = u64::try_from(config.research.max_sources).unwrap_or(u64::MAX);
    let max_workers = u64::try_from(config.research.max_workers).unwrap_or(u64::MAX);
    // Include configured plugin overlays even before their components are installed:
    // later run snapshots may expose them without rebuilding the outer effect policy.
    let max_mcp_servers = u64::try_from(
        config
            .mcp
            .servers
            .len()
            .saturating_add(config.plugins.mcp_servers.len()),
    )
    .unwrap_or(u64::MAX);
    let mcp_pages = u64::try_from(MAX_MCP_PAGES).unwrap_or(u64::MAX);
    let mcp_collection_calls = if max_mcp_servers == 0 {
        0
    } else {
        // Initial inherited discovery visits every server. Every selected or
        // projected call then rediscovers its complete schema before invocation.
        max_mcp_servers
            .saturating_mul(mcp_pages)
            .saturating_add(max_sources.saturating_mul(mcp_pages.saturating_add(1)))
    };
    let model_calls = max_sources
        .saturating_add(max_workers) // MCP tool selection per lane
        .saturating_add(2); // planning plus synthesis
    let collection_calls = max_workers.saturating_mul(mcp_collection_calls.max(1));
    provider_timeout_ms
        .saturating_mul(model_calls)
        .saturating_add(config.sandbox.timeout_ms.saturating_mul(collection_calls))
        .saturating_add(config.sandbox.timeout_ms) // bounded orchestration overhead
}

struct StartupObservation {
    span: tracing::Span,
    succeeded: bool,
}

impl StartupObservation {
    fn new(span: tracing::Span) -> Self {
        Self {
            span,
            succeeded: false,
        }
    }

    fn success(&mut self) {
        self.succeeded = true;
    }
}

impl Drop for StartupObservation {
    fn drop(&mut self) {
        self.span.record(
            "otel.status_code",
            if self.succeeded { "OK" } else { "ERROR" },
        );
        if !self.succeeded {
            self.span.record("error.type", "_OTHER");
        }
    }
}

fn observe_startup_phase<T, E>(
    otel_name: &'static str,
    phase: &'static str,
    operation: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    let span = tracing::info_span!(
        target: "colossus.startup",
        "startup_phase",
        otel.name = otel_name,
        otel.kind = "internal",
        otel.status_code = tracing::field::Empty,
        error.type = tracing::field::Empty,
        colossus.startup.phase = phase,
    );
    span.in_scope(|| {
        let result = operation();
        span.record(
            "otel.status_code",
            if result.is_ok() { "OK" } else { "ERROR" },
        );
        if result.is_err() {
            span.record("error.type", "_OTHER");
        }
        result
    })
}

/// Fully composed auditable runtime.
pub struct Runtime {
    pub(super) workspace: PathBuf,
    pub(super) colossus_home_root: Option<ConfinedRoot>,
    pub(super) automatic_agent_instructions: bool,
    pub(super) instruction_snapshots: Arc<InstructionSnapshotStore>,
    pub(super) writer_lease: Option<LocalWriterLease>,
    pub(super) storage_diagnostic: Value,
    pub(super) security_posture: SecurityPostureReport,
    pub(super) journal: Arc<dyn EventJournal>,
    pub(super) run_input_media: Arc<JournalRunInputMediaResolver>,
    pub(super) recovery_reason: Option<String>,
    pub(super) projections: Arc<ProjectionWorker>,
    pub(super) session_catalog: Arc<crate::session_catalog::RuntimeSessionCatalog>,
    pub(super) thread_catalog: crate::thread_catalog::RuntimeThreadCatalog,
    pub(super) session_activity: Arc<ProjectedSessionActivityReader>,
    pub(super) audit_exports: Arc<AuditExportService>,
    pub(super) telemetry: Arc<TelemetryService>,
    pub(super) plugins_enabled: bool,
    pub(super) plugin_store: Option<Arc<PluginStore>>,
    pub(super) plugin_configuration: Arc<PluginsConfig>,
    pub(super) plugin_catalog: Arc<PluginCatalogSource>,
    pub(super) startup_plugin_skill_ids: Vec<String>,
    pub(super) plugin_credentials: Arc<dyn CredentialResolver>,
    pub(super) tls_roots: AdditionalRootCertificates,
    pub(super) plugin_executor: Arc<dyn EffectExecutor>,
    pub(super) integrations: Arc<dyn IntegrationRepository>,
    pub(super) bundle_executor: Arc<dyn EffectExecutor>,
    pub(super) integration_executor: Arc<IntegrationExecutor>,
    pub(super) integration_effect_executor: Arc<dyn EffectExecutor>,
    pub(super) sessions: Arc<dyn SessionRepository>,
    pub(super) native_session_lifecycle:
        Arc<crate::native_session_lifecycle::NativeSessionLifecycle>,
    pub(super) communication: Arc<colossus_communication::CommunicationService>,
    pub(super) context_executor: Arc<ContextEffectExecutor>,
    pub(super) presentation: Arc<dyn PresentationRepository>,
    pub(super) presentation_executor: Arc<PresentationEffectExecutor>,
    pub(super) work: Arc<dyn WorkRepository>,
    pub(super) work_executor: Arc<WorkEffectExecutor>,
    pub(super) memory_executor: Arc<MemoryEffectExecutor>,
    pub(super) research: Arc<dyn ResearchRepository>,
    pub(super) research_executor: Arc<ResearchEffectExecutor>,
    pub(super) policy: Arc<dyn PolicyDecisionPoint>,
    pub(super) gateway: Arc<EffectGateway>,
    pub(super) _risk_evaluator: Arc<dyn RiskEvaluator>,
    pub(super) providers: Arc<ProviderRegistry>,
    pub(super) recovery_provider: Arc<GatewayModelProvider>,
    pub(super) terminal_model_catalog: crate::terminal_model_catalog::TerminalModelCatalog,
    pub(super) search: Arc<dyn SearchProvider>,
    pub(super) agent: Arc<AgentService>,
    pub(super) agent_max_turns: u16,
    pub(super) subagent_max_concurrent: usize,
    pub(super) subagent_notify: watch::Sender<u64>,
    pub(super) subagent_drain_lock: TokioMutex<()>,
    pub(super) subagent_event_sinks: Arc<StdMutex<HashMap<String, SubagentRunSink>>>,
    pub(super) tools: Arc<dyn ToolRegistry>,
    pub(super) access: AccessResolution,
    pub(super) filesystem_executor: Arc<dyn EffectExecutor>,
    pub(super) process_executor: Arc<dyn EffectExecutor>,
    pub(super) user_shell: crate::user_shell::UserShellExecutor,
    pub(super) process_sessions: Arc<ProcessSessions>,
    pub(super) browser: Option<Arc<crate::browser_tools::RuntimeBrowserTools>>,
    pub(super) computer: Option<Arc<crate::computer_tools::RuntimeComputerTools>>,
    pub(super) http_executor: Arc<HttpExecutor>,
    pub(super) sandbox_executor_config: SandboxExecutorConfig,
    pub(super) sandbox_backend: String,
    pub(super) sandbox_profile: String,
    pub(super) sandbox_boundary_gate: Arc<SandboxBoundaryGate>,
    pub(super) sandbox_boundary_acknowledgement_lock: std::sync::Mutex<()>,
    pub(super) development_sandbox: DevelopmentSandbox,
    pub(super) sandbox_filesystem: Vec<FilesystemGrant>,
    pub(super) sandbox_executables: Vec<PathBuf>,
    pub(super) sandbox_network_destinations: Vec<String>,
    pub(super) workflow_repository: Arc<dyn WorkflowRepository>,
    pub(super) workflows: Arc<WorkflowService>,
    // Declared last so every runtime service is dropped before workspace ownership
    // is released to another effect-capable runtime.
    pub(super) _workspace_lease: Arc<workspace_lease::WorkspaceOwnershipLease>,
}

impl Runtime {
    /// Whether trusted composition supplied an isolated code evaluator for this placement.
    pub fn code_mode_available(&self) -> bool {
        self.agent.code_mode_available()
    }

    /// The tool interfaces permitted by the operator in this deployment.
    pub fn allowed_tool_interfaces(&self) -> &[colossus_contracts::ToolInterface] {
        self.agent.allowed_tool_interfaces()
    }

    /// Resolve the requested tool interface against the configured agent role.
    pub fn resolve_tool_interface(
        &self,
        role: &str,
        requested: Option<colossus_contracts::ToolInterface>,
    ) -> colossus_contracts::ToolInterface {
        self.agent.resolve_tool_interface(role, requested)
    }

    /// Compose mandatory encryption, journal verification, policy, gateway, and workflows.
    pub fn open(config: &RuntimeConfig) -> Result<Self, RuntimeError> {
        Self::open_with_approval(config, Arc::new(DenyApproval))
    }

    /// Compose the runtime with an explicit terminal or embedded approval provider.
    pub fn open_with_approval(
        config: &RuntimeConfig,
        approvals: Arc<dyn ApprovalProvider>,
    ) -> Result<Self, RuntimeError> {
        Self::open_with_interfaces(config, approvals, None)
    }

    /// Compose the runtime with optional interactive interface ports.
    pub fn open_with_interfaces(
        config: &RuntimeConfig,
        approvals: Arc<dyn ApprovalProvider>,
        user_prompts: Option<Arc<dyn UserPromptProvider>>,
    ) -> Result<Self, RuntimeError> {
        Self::open_with_options(
            config,
            approvals,
            user_prompts,
            RuntimeOpenOptions::current()?,
        )
    }

    /// Compose the runtime for one explicit canonical workspace.
    pub fn open_with_options(
        config: &RuntimeConfig,
        approvals: Arc<dyn ApprovalProvider>,
        user_prompts: Option<Arc<dyn UserPromptProvider>>,
        options: RuntimeOpenOptions,
    ) -> Result<Self, RuntimeError> {
        Self::open_with_provider_credentials(
            config,
            approvals,
            user_prompts,
            options,
            Arc::new(EnvironmentCredentialResolver),
        )
    }

    /// Compose the runtime with a host-provided, late-bound provider credential resolver.
    ///
    /// Credential resolution remains inside the permit-bearing provider adapter and is
    /// therefore not performed during configuration parsing or runtime startup.
    pub fn open_with_provider_credentials(
        config: &RuntimeConfig,
        approvals: Arc<dyn ApprovalProvider>,
        user_prompts: Option<Arc<dyn UserPromptProvider>>,
        options: RuntimeOpenOptions,
        provider_credentials: Arc<dyn CredentialResolver>,
    ) -> Result<Self, RuntimeError> {
        Self::open_with_provider_credentials_and_codex_auth(
            config,
            approvals,
            user_prompts,
            options,
            provider_credentials,
            None,
        )
    }

    /// Compose the runtime with host-provided API credentials and one explicit Codex
    /// credential store selected by trusted composition code.
    ///
    /// The store remains behind the permit-bearing provider adapter. Its path is never
    /// added to runtime configuration, model input, or public diagnostics.
    pub fn open_with_provider_credentials_and_codex_auth(
        config: &RuntimeConfig,
        approvals: Arc<dyn ApprovalProvider>,
        user_prompts: Option<Arc<dyn UserPromptProvider>>,
        options: RuntimeOpenOptions,
        provider_credentials: Arc<dyn CredentialResolver>,
        codex_auth: Option<CodexAuthStore>,
    ) -> Result<Self, RuntimeError> {
        if options.controlled_chat
            && codex_auth.is_none()
            && config
                .providers
                .profiles
                .values()
                .any(|profile| profile.kind == ProviderKind::OpenAiCodex)
        {
            return Err(RuntimeError::Config(
                "controlled chat: Codex requires explicit host-bound account custody".into(),
            ));
        }
        let controlled_config = options
            .controlled_chat
            .then(|| crate::controlled_chat::prepare_config(config, &options))
            .transpose()?;
        let config = controlled_config.as_ref().unwrap_or(config);
        validate_storage_config(&config.storage)?;
        config.browser.validate()?;
        config.computer.validate()?;
        validate_builtin_plugin_trust_identity(&config.plugins)?;
        let storage_adapter = config.storage.adapter.diagnostic_name();
        let startup_verification = match config.storage.startup_verification {
            StartupVerificationMode::Incremental => "incremental",
            StartupVerificationMode::Full => "full",
        };
        let startup_span = tracing::info_span!(
            target: "colossus.startup",
            "runtime_open",
            otel.name = "colossus.runtime.open",
            otel.kind = "internal",
            otel.status_code = tracing::field::Empty,
            error.type = tracing::field::Empty,
            colossus.storage.adapter = storage_adapter,
            colossus.storage.startup_verification = startup_verification,
            colossus.runtime.recovery_mode = tracing::field::Empty,
        );
        let _startup_guard = startup_span.enter();
        let mut startup_observation = StartupObservation::new(startup_span.clone());
        let colossus_home = options.colossus_home.clone();
        let colossus_home_root = options.colossus_home_root.clone();
        let automatic_agent_instructions =
            options.automatic_agent_instructions && !options.controlled_chat;
        let model_network_tools = options.model_network_tools && !options.controlled_chat;
        let code_evaluator = if config.access.code_mode_selection() == Some(false) {
            None
        } else {
            options.code_evaluator.clone().or_else(|| {
                if options.controlled_chat
                    || !config
                        .agent
                        .allowed_tool_interfaces
                        .iter()
                        .any(|interface| *interface != colossus_contracts::ToolInterface::Direct)
                {
                    return None;
                }
                colossus_code_mode::RestrictedCodeEvaluator::current_host()
                    .map(|worker| Arc::new(worker) as Arc<dyn colossus_ports::CodeModeEvaluator>)
            })
        };
        let browser_host = options.browser_host.clone();
        let computer_host = options.computer_host.clone();
        let computer_artifacts = options.computer_artifacts.clone();
        let browser_artifacts = options.browser_artifacts.clone();
        match (&colossus_home, &colossus_home_root) {
            (None, None) => {}
            (Some(home), Some(root)) if home == root.path() => {
                root.revalidate().map_err(|error| {
                    RuntimeError::Config(format!("the explicit Colossus home is unsafe: {error}"))
                })?
            }
            _ => {
                return Err(RuntimeError::Config(
                    "the explicit Colossus home authority is inconsistent".into(),
                ));
            }
        }
        let workspace = fs::canonicalize(&options.workspace)?;
        if !workspace.is_dir() {
            return Err(RuntimeError::Config(format!(
                "workspace is not a directory: {}",
                workspace.display()
            )));
        }
        let development_protection =
            crate::development_credentials::runtime_development_protection(
                config,
                colossus_home_root.as_ref(),
                &workspace,
            )?;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let development_protection = development_protection
            .with_native_profile_roots(
                browser_host
                    .as_ref()
                    .map_or_else(Vec::new, |host| host.protected_profile_roots().to_vec()),
            )
            .map_err(|_| {
                RuntimeError::Config("native browser profile confinement is invalid".into())
            })?;
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        if browser_host
            .as_ref()
            .is_some_and(|host| !host.protected_profile_roots().is_empty())
        {
            return Err(RuntimeError::Config(
                "native browser profile confinement is unavailable on this platform".into(),
            ));
        }
        let mut tls_roots = config
            .network
            .ca_bundle_path
            .as_ref()
            .map(|path| {
                AdditionalRootCertificates::from_pem_bundle_path(workspace_absolute_path(
                    &workspace, path,
                ))
            })
            .transpose()
            .map_err(|error| {
                RuntimeError::Config(format!("network.caBundlePath is invalid: {error}"))
            })?
            .unwrap_or_default();
        let client_identity = match (
            config.network.client_certificate_path.as_ref(),
            config.network.client_key_path.as_ref(),
        ) {
            (Some(certificate), Some(key)) => Some(
                colossus_network::ClientIdentity::from_pem_paths(
                    workspace_absolute_path(&workspace, certificate),
                    workspace_absolute_path(&workspace, key),
                )
                .map_err(|error| {
                    RuntimeError::Config(format!("network client identity is invalid: {error}"))
                })?,
            ),
            (None, None) => options.client_identity.clone(),
            _ => {
                return Err(RuntimeError::Config(
                    "network client identity requires certificate and key paths".into(),
                ));
            }
        };
        if let Some(identity) = client_identity {
            tls_roots = tls_roots.with_client_identity(identity);
        }
        let workspace_lease = observe_startup_phase(
            "colossus.runtime.workspace.acquire",
            "workspace_acquire",
            || {
                workspace_lease::WorkspaceOwnershipLease::acquire_expected(
                    &workspace,
                    options.expected_workspace_identity.as_ref(),
                )
            },
        )?;
        let workspace_lease = Arc::new(workspace_lease);
        let workspace_identity = workspace_lease.identity();
        workspace_identity.revalidate()?;
        let development_sandbox = derive_development_sandbox(config, &workspace)?;
        let storage_path = config.resolved_storage_path_at(&workspace)?;
        let repository_id = options.shared_storage.as_ref().map_or_else(
            || repository_identity(&workspace),
            |shared| shared.identity.clone(),
        );
        let storage =
            observe_startup_phase("colossus.runtime.storage.open", "storage_open", || {
                if let Some(shared) = &options.shared_storage {
                    return shared.compose();
                }
                compose_storage(
                    config,
                    &storage_path,
                    &tls_roots,
                    colossus_home_root.as_ref(),
                )
            })?;
        let StorageComposition {
            keys,
            writer_lease,
            journal,
            projections: projection_store,
            recovery_reason,
            diagnostic: storage_diagnostic,
        } = storage;
        let journal: Arc<dyn EventJournal> = Arc::new(ObservedEventJournal::new(
            journal,
            config.observability.logs.journal_payloads,
        ));
        let instruction_snapshots = Arc::new(InstructionSnapshotStore::new(Arc::clone(&journal)));
        let work: Arc<dyn WorkRepository> =
            Arc::new(EventSourcedWorkRepository::new(Arc::clone(&journal)));
        let mut projection_handlers = default_handlers();
        projection_handlers.push(Arc::new(colossus_session::SessionCatalogProjection));
        let thread_index = Arc::new(colossus_api::ThreadCatalog::new(Arc::clone(&keys))?);
        projection_handlers.push(thread_index.clone());
        let projections = Arc::new(ProjectionWorker::new(
            Arc::clone(&journal),
            Arc::clone(&projection_store),
            projection_handlers,
        )?);
        let session_activity = Arc::new(ProjectedSessionActivityReader::new(Arc::clone(
            &projection_store,
        )));
        let thread_catalog = crate::thread_catalog::RuntimeThreadCatalog::new(
            thread_index,
            Arc::clone(&projection_store),
        );
        let telemetry = Arc::new(TelemetryService::new(Arc::clone(&journal)));
        let integrations: Arc<dyn IntegrationRepository> =
            Arc::new(EventSourcedIntegrationRepository::new(Arc::clone(&journal)));
        let bundles = Arc::new(BundleService::new(
            config.bundles.trusted_publishers.clone(),
        ));
        let raw_bundle_executor = Arc::new(BundleExecutor::new(Arc::clone(&bundles)));
        let bundle_executor: Arc<dyn EffectExecutor> = Arc::new(WorkspaceBoundEffectExecutor::new(
            workspace_identity.clone(),
            raw_bundle_executor,
        ));
        let integration_executor = Arc::new(
            IntegrationExecutor::new(Arc::clone(&integrations))?.with_tls_roots(tls_roots.clone()),
        );
        let integration_effect_executor: Arc<dyn EffectExecutor> =
            Arc::new(WorkspaceBoundEffectExecutor::new(
                workspace_identity.clone(),
                Arc::clone(&integration_executor),
            ));
        let integration_specs = integration_executor.tool_specs()?;
        let plugin_store = colossus_home
            .as_ref()
            .map(PluginStore::new)
            .transpose()?
            .map(Arc::new);
        let mut plugin_configuration = config.plugins.clone();
        let startup_bundled = if let Some(store) = &plugin_store {
            match store.bootstrap_bundled_for_startup(
                colossus_bundled_plugins::core_artifact()?,
                terminal_actor(),
            ) {
                Ok(bundled) => Some(bundled),
                // Preserve an already recorded core as unavailable until verified again.
                Err(StoreError::Verification(_)) if store.bundled_digest()?.is_some() => {
                    plugin_configuration.exclude.push("colossus".into());
                    None
                }
                Err(error) => return Err(error.into()),
            }
        } else {
            None
        };
        let workspace_plugins = Arc::new(crate::workspace_plugins::WorkspacePlugins::new(
            &workspace,
            colossus_home.as_deref(),
            Arc::clone(&work),
            Arc::clone(&instruction_snapshots),
        )?);
        let plugin_catalog = Arc::new(PluginCatalogSource {
            computer_available: config.computer.enabled
                && computer_host
                    .as_ref()
                    .is_some_and(|host| host.capabilities().available),
            browser_available: config.browser.enabled
                && browser_host.as_ref().is_some_and(|host| {
                    crate::browser_tools::supports_tool(Some(&host.capabilities()), "browser.open")
                }),
            store: plugin_store.clone(),
            workspace_plugins: Arc::clone(&workspace_plugins),
            configuration: Arc::new(plugin_configuration.clone()),
            standalone_mcp: config.mcp.clone(),
            sandbox: config.sandbox.clone(),
            workspace: workspace.clone(),
            mcp_template: std::sync::OnceLock::new(),
        });
        let (active_plugins, _startup_plugin_leases) = plugin_catalog.snapshot(startup_bundled)?;
        let startup_plugin_skill_ids = active_plugins
            .iter()
            .flat_map(|plugin| plugin.skills.iter().map(|skill| skill.id.clone()))
            .collect();
        let plugins = Arc::new(active_plugins);
        let active_plugin_extensions = compile_active_plugin_extensions(
            &plugins,
            &config.plugins,
            &config.mcp,
            &config.sandbox,
            plugin_store.as_deref(),
            workspace_plugins.store.as_deref(),
        )?;
        let security_posture =
            security_posture::build_security_posture(config, &active_plugin_extensions.mcp);
        let session_catalog = Arc::new(crate::session_catalog::RuntimeSessionCatalog::new(
            Arc::clone(&journal),
            Arc::clone(&projection_store),
            Arc::clone(&projections),
        )?);
        let sessions: Arc<dyn SessionRepository> = Arc::new(
            EventSourcedSessionRepository::new(Arc::clone(&journal))
                .with_catalog(session_catalog.clone()),
        );
        let presentation: Arc<dyn PresentationRepository> = Arc::new(
            EventSourcedPresentationRepository::new(Arc::clone(&journal)),
        );
        let communication = Arc::new(colossus_communication::CommunicationService::new(
            Arc::clone(&journal),
            Arc::clone(&sessions),
        ));
        let work_service = Arc::new(
            WorkService::new(Arc::clone(&work), Arc::clone(&sessions)).with_communication(
                Arc::clone(&communication) as Arc<dyn colossus_ports::ChildCommunication>,
            ),
        );
        if !journal.is_recovery_mode() {
            observe_startup_phase(
                "colossus.runtime.projections.catch_up",
                "projection_catch_up",
                || -> Result<(), RuntimeError> {
                    recover_interrupted_subagents(work.as_ref(), work_service.as_ref())?;
                    communication.recover()?;
                    let report = projections.drain_selected(
                        256,
                        16_384,
                        crate::session_catalog::required_for_open_and_checkpoint,
                    )?;
                    if report.projections.iter().any(|status| !status.ready) {
                        return Err(StoreError::Adapter(
                            "startup projections did not catch up within the configured bound"
                                .into(),
                        )
                        .into());
                    }
                    Ok(())
                },
            )?;
        }
        let memory_repository: Arc<dyn MemoryRepository> =
            Arc::new(EventSourcedMemoryRepository::new(Arc::clone(&journal)));
        let research: Arc<dyn ResearchRepository> =
            Arc::new(EventSourcedResearchRepository::new(Arc::clone(&journal)));
        if !journal.is_recovery_mode() {
            observe_startup_phase(
                "colossus.runtime.effects.recover",
                "effect_recovery",
                || -> Result<(), RuntimeError> {
                    recover_unknown_effects(journal.as_ref())?;
                    if writer_lease.is_some() {
                        colossus_mcp::recover_mcp_task_receipts(journal.as_ref())?;
                    }
                    Ok(())
                },
            )?;
        }
        let run_input_media = Arc::new(JournalRunInputMediaResolver::new(Arc::clone(&journal)));
        let context_repository: Arc<dyn ContextRepository> =
            Arc::new(EventSourcedContextRepository::new(Arc::clone(&journal)));
        let keyless = matches!(config.storage.keys, KeyConfig::None);
        let continuations: Arc<dyn colossus_ports::ProviderContinuationRepository> =
            Arc::new(colossus_context::EventSourcedProviderContinuations::new(
                Arc::clone(&journal),
                !keyless,
            ));
        let providers = Arc::new(
            provider_registry(
                &config.providers,
                &config.models,
                Arc::clone(&provider_credentials),
                codex_auth,
                &tls_roots,
                configured_resource_authority(&config.sandbox),
                Some(Arc::clone(&run_input_media) as Arc<dyn RunInputMediaResolver>),
            )?
            .with_unavailable_roles(options.unavailable_model_roles.clone())
            .with_continuations(Arc::clone(&continuations))?,
        );
        let searches = Arc::new(search_registry(
            config,
            &tls_roots,
            Arc::clone(&provider_credentials),
        )?);
        let browser = browser_host
            .as_ref()
            .filter(|_| config.browser.enabled)
            .map(|host| {
                Arc::new(crate::browser_tools::RuntimeBrowserTools::new(
                    host,
                    workspace_identity.clone(),
                    repository_id.clone(),
                    &config.browser,
                    browser_artifacts.clone(),
                ))
            });
        let browser_capabilities = browser
            .as_ref()
            .map(|browser| browser.coordinator.capabilities());
        let computer = computer_host
            .as_ref()
            .filter(|host| config.computer.enabled && host.capabilities().available)
            .map(|host| {
                crate::computer_tools::RuntimeComputerTools::new(
                    host,
                    workspace_identity.clone(),
                    repository_id.clone(),
                    &config.computer,
                    computer_artifacts.clone(),
                )
                .map(Arc::new)
            })
            .transpose()?;
        let AccessPolicyComposition {
            candidate_tool_specs,
            access,
            access_executables,
            access_filesystem,
            policy,
        } = compose_access_policy(AccessPolicyInputs {
            config,
            workspace: &workspace,
            development_sandbox: &development_sandbox,
            searches: searches.as_ref(),
            integration_specs: &integration_specs,
            active_plugin_extensions: &active_plugin_extensions,
            plugin_store: plugin_store.clone(),
            tls_roots: &tls_roots,
            model_network_tools,
            controlled_chat: options.controlled_chat,
            interactive: user_prompts.is_some(),
            browser_capabilities: browser_capabilities.as_ref(),
            computer_available: computer.is_some(),
        })?;
        let mut permit_key = [0_u8; 32];
        getrandom::fill(&mut permit_key).map_err(|_| {
            RuntimeError::Config("operating-system randomness is unavailable".into())
        })?;
        let mut sandbox_job_key = [0_u8; 32];
        getrandom::fill(&mut sandbox_job_key).map_err(|_| {
            RuntimeError::Config("operating-system randomness is unavailable".into())
        })?;
        let sandbox_executor_config = SandboxExecutorConfig {
            helper_executable: SandboxExecutorConfig::resolve_helper_executable(
                config.sandbox.helper_path.as_deref(),
            )?,
            oci_runtime: config
                .sandbox
                .oci_runtime
                .as_ref()
                .map(fs::canonicalize)
                .transpose()?,
            oci_image: config.sandbox.oci_image.clone(),
            oci_proxy_image: config.sandbox.oci_proxy_image.clone(),
        };
        let raw_filesystem_executor = Arc::new(
            FilesystemExecutor::new()
                .with_workspace_search_exclusions(colossus_home.iter().cloned().collect())
                .with_protected_filesystem(development_protection.clone()),
        );
        let filesystem_executor: Arc<dyn EffectExecutor> = Arc::new(
            WorkspaceBoundEffectExecutor::new(workspace_identity.clone(), raw_filesystem_executor),
        );
        let raw_process_executor = Arc::new(
            SandboxProcessExecutor::new(sandbox_executor_config.clone(), sandbox_job_key)
                .with_protected_filesystem(development_protection),
        );
        let process_executor: Arc<dyn EffectExecutor> =
            Arc::new(WorkspaceBoundEffectExecutor::new(
                workspace_identity.clone(),
                Arc::clone(&raw_process_executor),
            ));
        let mut effective_executables = access_executables.clone();
        effective_executables.extend(active_plugin_extensions.executables.iter().cloned());
        let mut effective_filesystem = access_filesystem.clone();
        effective_filesystem.extend(active_plugin_extensions.filesystem.iter().cloned());
        validate_mcp_config(
            &active_plugin_extensions.mcp,
            &workspace,
            McpValidationContext {
                resource_authority: configured_resource_authority(&config.sandbox),
                sandbox_executables: &effective_executables,
                sandbox_filesystem: &effective_filesystem,
                sandbox_environment: &config.sandbox.environment,
                sandbox_timeout_ms: config.sandbox.timeout_ms,
                sandbox_max_output_bytes: config.sandbox.max_output_bytes,
            },
        )?;
        let mcp_executor = McpExecutor::new(
            &config.mcp,
            &workspace,
            &config.sandbox.backend,
            Arc::clone(&process_executor),
        )?
        .with_credentials(Arc::clone(&provider_credentials))
        .with_tls_roots(tls_roots.clone())
        // Operator OAuth runs outside the effect gateway and has no session-scoped
        // acknowledgement capability. Only the global acknowledgement may widen it.
        .with_oauth_resource_authority(globally_acknowledged_resource_authority(&config.sandbox))
        .with_oauth_policy(
            config.sandbox.network_destinations.clone(),
            config.sandbox.environment.clone(),
            config.sandbox.timeout_ms,
            config.sandbox.max_output_bytes,
        );
        let mcp_executor = if !config
            .mcp
            .servers
            .values()
            .any(|server| server.oauth.is_some())
            && !config
                .plugins
                .mcp_servers
                .values()
                .any(|server| server.oauth.is_some())
        {
            mcp_executor
        } else {
            match active_plugin_extensions.mcp.oauth_credential_store {
                McpOAuthCredentialStoreKind::Auto
                    if config.storage.adapter == StorageAdapter::Ephemeral =>
                {
                    mcp_executor.with_ephemeral_oauth_storage(repository_id.clone())?
                }
                McpOAuthCredentialStoreKind::Auto => match &config.storage.keys {
                    KeyConfig::None => {
                        let path = config
                            .storage
                            .adapter
                            .auxiliary_path(&storage_path, "mcp-oauth.redb");
                        match config.open_resolved_home_file(&path)? {
                            Some(file) => mcp_executor.with_plaintext_oauth_storage_file(
                                file.into_file(),
                                repository_id.clone(),
                            )?,
                            None => mcp_executor
                                .with_plaintext_oauth_storage(&path, repository_id.clone())?,
                        }
                    }
                    KeyConfig::Platform { .. } => mcp_executor.with_oauth_vault(
                        crate::credential_vault::oauth_vault_for_host(
                            options.oauth_credential_vault.as_ref(),
                            colossus_home_root.as_ref(),
                            &storage_path,
                        )?,
                        repository_id.clone(),
                    ),
                    KeyConfig::Environment { .. } => {
                        let path = config
                            .storage
                            .adapter
                            .auxiliary_path(&storage_path, "mcp-oauth.redb");
                        match config.open_resolved_home_file(&path)? {
                            Some(file) => mcp_executor.with_encrypted_oauth_storage_file(
                                file.into_file(),
                                Arc::clone(&keys),
                                repository_id.clone(),
                            )?,
                            None => mcp_executor.with_encrypted_oauth_storage(
                                &path,
                                Arc::clone(&keys),
                                repository_id.clone(),
                            )?,
                        }
                    }
                },
                McpOAuthCredentialStoreKind::Platform => mcp_executor.with_oauth_vault(
                    crate::credential_vault::oauth_vault_for_host(
                        options.oauth_credential_vault.as_ref(),
                        colossus_home_root.as_ref(),
                        &storage_path,
                    )?,
                    repository_id.clone(),
                ),
                McpOAuthCredentialStoreKind::PlaintextState => {
                    let path = config
                        .storage
                        .adapter
                        .auxiliary_path(&storage_path, "mcp-oauth.redb");
                    match config.open_resolved_home_file(&path)? {
                        Some(file) => mcp_executor.with_plaintext_oauth_storage_file(
                            file.into_file(),
                            repository_id.clone(),
                        )?,
                        None => mcp_executor
                            .with_plaintext_oauth_storage(&path, repository_id.clone())?,
                    }
                }
                McpOAuthCredentialStoreKind::EncryptedState => {
                    if matches!(config.storage.keys, KeyConfig::None) {
                        return Err(RuntimeError::Config(
                            "mcp.oauthCredentialStore encrypted_state requires platform or environment storage keys"
                                .into(),
                        ));
                    }
                    let path = config
                        .storage
                        .adapter
                        .auxiliary_path(&storage_path, "mcp-oauth.redb");
                    match config.open_resolved_home_file(&path)? {
                        Some(file) => mcp_executor.with_encrypted_oauth_storage_file(
                            file.into_file(),
                            Arc::clone(&keys),
                            repository_id.clone(),
                        )?,
                        None => mcp_executor.with_encrypted_oauth_storage(
                            &path,
                            Arc::clone(&keys),
                            repository_id.clone(),
                        )?,
                    }
                }
            }
        };
        let mcp_executor = Arc::new(mcp_executor);
        plugin_catalog
            .mcp_template
            .set(Arc::clone(&mcp_executor))
            .map_err(|_| RuntimeError::Config("plugin MCP template initialized twice".into()))?;
        let mcp_effect_executor: Arc<dyn EffectExecutor> =
            Arc::new(WorkspaceBoundEffectExecutor::new(
                workspace_identity.clone(),
                Arc::clone(&mcp_executor),
            ));
        let http_executor = Arc::new(
            HttpExecutor::new()
                .with_tls_roots(tls_roots.clone())
                .with_max_redirects(config.network.max_redirects)
                .map_err(|error| RuntimeError::Config(error.to_string()))?,
        );
        let mut known_capabilities = access
            .actions
            .iter()
            .map(|action| action.name.clone())
            .collect::<Vec<_>>();
        known_capabilities.push(RUN_INPUT_FILE_READ_ACTION.into());
        let sandbox_boundary_mode = SandboxBoundaryMode::from_backend(&config.sandbox.backend);
        let sandbox_boundary_acknowledged = match sandbox_boundary_mode {
            Some(SandboxBoundaryMode::External) => config.sandbox.acknowledge_external_boundary,
            Some(SandboxBoundaryMode::DangerFullAccess) => {
                config.sandbox.acknowledge_danger_full_access
            }
            None => false,
        };
        let sandbox_boundary_gate = Arc::new(SandboxBoundaryGate::new(
            sandbox_boundary_mode,
            sandbox_boundary_acknowledged,
        ));
        let gateway = EffectGateway::new(
            Arc::clone(&journal),
            Arc::clone(&policy),
            approvals,
            SafetyKernel::new(known_capabilities)
                .with_sandbox_boundary_gate(Arc::clone(&sandbox_boundary_gate)),
            permit_key,
        );
        let gateway = Arc::new(if let Some(shared) = &options.shared_storage {
            gateway.with_execution_fence(shared.fence.clone())
        } else {
            gateway
        });
        let search_provider: Arc<dyn SearchProvider> = Arc::new(GatewaySearchProvider {
            gateway: Arc::clone(&gateway),
            searches,
        });
        let memory_indexes = compose_memory_indexes(config)?;
        let external_work: Arc<dyn ExternalWorkQueue> = Arc::new(JournalExternalWorkQueue::new(
            Arc::clone(&journal),
            Arc::clone(&projection_store),
        ));
        if options.shared_storage.is_some() && config.memory.index_enabled {
            // The lexical index is a disposable host-local cache. A successor may
            // have an empty cache while SQL retains its predecessor's cursor.
            // Replay this idempotent consumer under the new fenced owner; memory
            // lifecycle truth remains in the shared journal.
            external_work.reset("memory.tantivy-v1")?;
        }
        let audit_exporter: Option<Arc<dyn AuditExporter>> = match &config.audit.exporter {
            AuditExporterConfig::Disabled => None,
            AuditExporterConfig::Directory { path } => {
                Some(Arc::new(GatewayDirectoryAuditExporter::new(
                    workspace_absolute_path(&workspace, path),
                    Arc::clone(&gateway),
                    Arc::clone(&filesystem_executor),
                )?))
            }
            AuditExporterConfig::WormHttp {
                endpoint,
                credential_reference,
            } => Some(Arc::new(GatewayWormAuditExporter::new(
                endpoint,
                credential_reference.clone(),
                Arc::clone(&gateway),
                Arc::clone(&http_executor) as Arc<dyn EffectExecutor>,
            )?)),
        };
        let audit_exports = Arc::new(AuditExportService::new(
            Arc::clone(&journal),
            Arc::clone(&external_work),
            audit_exporter,
        ));
        let memory_service = Arc::new(MemoryService::with_indexes(
            Arc::clone(&journal),
            memory_repository,
            Arc::clone(&external_work),
            memory_indexes,
            Arc::clone(&sessions),
        )?);
        let work_executor = Arc::new(WorkEffectExecutor {
            service: Arc::clone(&work_service),
            repository: Arc::clone(&work),
            sessions: Arc::clone(&sessions),
            instruction_snapshots: Arc::clone(&instruction_snapshots),
        });
        let presentation_executor = Arc::new(PresentationEffectExecutor {
            repository: Arc::clone(&presentation),
        });
        let memory_executor = Arc::new(MemoryEffectExecutor {
            service: Arc::clone(&memory_service),
            repository_id: repository_id.clone(),
        });
        let raw_plugin_executor = Arc::new(PluginEffectExecutor {
            catalog: Arc::clone(&plugin_catalog),
        });
        let plugin_executor: Arc<dyn EffectExecutor> = Arc::new(WorkspaceBoundEffectExecutor::new(
            workspace_identity.clone(),
            raw_plugin_executor,
        ));
        let memory_retriever: Arc<dyn MemoryRetriever> = Arc::new(GatewayMemoryRetriever {
            gateway: Arc::clone(&gateway),
            executor: Arc::clone(&memory_executor),
            limit: config.memory.retrieval_limit,
            repository_id: repository_id.clone(),
        });
        let active_tools = access
            .active_tool_names()
            .into_iter()
            .collect::<BTreeSet<_>>();
        let tool_specs = candidate_tool_specs
            .into_iter()
            .filter(|spec| active_tools.contains(&spec.name))
            .collect::<Vec<_>>();
        let tool_registry: Arc<dyn ToolRegistry> = Arc::new(StaticToolRegistry::new(tool_specs)?);
        let recovery_provider = Arc::new(GatewayModelProvider {
            gateway: Arc::clone(&gateway),
            providers: Arc::clone(&providers),
            sessions: Arc::clone(&sessions),
            snapshots: Arc::clone(&context_repository),
            continuations,
            keyless,
            pending: StdMutex::default(),
        });
        let model_provider: Arc<dyn ModelProvider> = recovery_provider.clone();
        let risk_evaluator: Arc<dyn RiskEvaluator> = Arc::new(GatewayRiskEvaluator {
            provider: Arc::clone(&model_provider),
        });
        let weak_risk_evaluator: Weak<dyn RiskEvaluator> = Arc::downgrade(&risk_evaluator);
        gateway.bind_risk_evaluator(weak_risk_evaluator)?;
        let research_model = Arc::new(GatewayResearchModel {
            provider: Arc::clone(&model_provider),
        });
        let research_collector: Arc<dyn ResearchCollector> = Arc::new(GatewayResearchCollector {
            gateway: Arc::clone(&gateway),
            filesystem: Arc::clone(&filesystem_executor),
            workspace: workspace.clone(),
            search: Arc::clone(&search_provider),
            plugins: Arc::clone(&plugin_catalog),
            identity: workspace_identity.clone(),
            model: Arc::clone(&research_model),
            code_mode_evaluator: code_evaluator.clone(),
        });
        let research_service = Arc::new(ResearchService::new_with_model(
            Arc::clone(&research),
            Arc::clone(&sessions),
            research_collector,
            Some(research_model as Arc<dyn ResearchModel>),
            ResearchLimits {
                max_sources: config.research.max_sources,
                max_workers: config.research.max_workers,
            },
        )?);
        if !journal.is_recovery_mode() {
            observe_startup_phase(
                "colossus.runtime.research.recover",
                "research_recovery",
                || -> Result<(), RuntimeError> {
                    research_service.recover_interrupted(system_actor("research-recovery"))?;
                    Ok(())
                },
            )?;
        }
        let research_executor = Arc::new(ResearchEffectExecutor {
            service: research_service,
        });
        let context = Arc::new(
            ContextService::new(
                config.context.clone(),
                Arc::clone(&sessions),
                context_repository,
                Arc::clone(&model_provider),
            )?
            .with_work_repository(Arc::clone(&work))
            .with_memory_retriever(memory_retriever),
        );
        let context_executor = Arc::new(ContextEffectExecutor {
            service: Arc::clone(&context),
            tool_definitions: colossus_tools::model_definitions(tool_registry.as_ref()),
        });
        let process_sessions = Arc::new(ProcessSessions::open(
            Arc::clone(&journal),
            Arc::clone(&gateway),
            Arc::clone(&raw_process_executor),
            Arc::clone(&workspace_lease),
        )?);
        let workflow_tools = Arc::new(std::sync::OnceLock::new());
        let shell_tools = Arc::new(GatewayToolExecutor {
            workflows: Some(Arc::clone(&workflow_tools)),
            gateway: Arc::clone(&gateway),
            filesystem: Arc::clone(&filesystem_executor),
            process: Some(Arc::clone(&process_executor)),
            process_sessions: Some(Arc::clone(&process_sessions)),
            http: Arc::clone(&http_executor),
            work: Some(Arc::clone(&work_executor)),
            memory: Some(Arc::clone(&memory_executor)),
            plugins: Some(Arc::clone(&plugin_executor)),
            integrations: Some(Arc::clone(&integration_executor)),
            mcp: Some(Arc::clone(&mcp_executor)),
            bound_effects: Some(GatewayBoundEffects {
                identity: workspace_identity.clone(),
                integration: Arc::clone(&integration_effect_executor),
                mcp: Arc::clone(&mcp_effect_executor),
            }),
            search: Some(Arc::clone(&search_provider)),
            workspace: workspace.clone(),
            repository_id: repository_id.clone(),
            plugin_skill_roots: BTreeMap::new(),
            executables: access_executables
                .iter()
                .map(|path| {
                    resolve_configured_executable(
                        path,
                        &config.sandbox.backend,
                        &active_plugin_extensions.mcp,
                    )
                })
                .collect::<std::io::Result<Vec<_>>>()?
                .into_iter()
                .flatten()
                .collect(),
        });
        let isolating = config.sandbox.backend
            == crate::config::default_isolating_sandbox_backend()
            && matches!(config.sandbox.backend.as_str(), "native" | "windows_job");
        #[cfg(target_os = "linux")]
        let isolated_workspace = {
            let process = Arc::clone(&raw_process_executor);
            let requires_masks = !development_sandbox.protected_filesystem.is_empty();
            move || isolating && process.native_workspace_supported(requires_masks)
        };
        #[cfg(not(target_os = "linux"))]
        let isolated_workspace = move || isolating;
        let code_workspace = Arc::new(crate::gateway_tool_dispatch::WorkspaceFiles::new(
            Arc::clone(&shell_tools),
            isolated_workspace,
        ));
        let user_shell = crate::user_shell::UserShellExecutor {
            tools: Arc::clone(&shell_tools),
            process: raw_process_executor,
            identity: workspace_identity.clone(),
        };
        let gateway_tool_executor: Arc<dyn ToolExecutor> = shell_tools;
        let gateway_tool_executor: Arc<dyn ToolExecutor> = if let Some(computer) = &computer {
            Arc::new(crate::computer_tools::ComputerToolExecutor {
                gateway: Arc::clone(&gateway),
                registry: Arc::clone(&tool_registry),
                computer: Arc::clone(computer),
                journal: Arc::clone(&journal),
                inner: gateway_tool_executor,
            })
        } else {
            gateway_tool_executor
        };
        let gateway_tool_executor: Arc<dyn ToolExecutor> = if let Some(browser) = &browser {
            Arc::new(crate::browser_tools::BrowserToolExecutor {
                gateway: Arc::clone(&gateway),
                registry: Arc::clone(&tool_registry),
                browser: Arc::clone(browser),
                journal: Arc::clone(&journal),
                inner: gateway_tool_executor,
            })
        } else {
            gateway_tool_executor
        };
        let communication_tool_executor: Arc<dyn ToolExecutor> =
            Arc::new(super::communication::CommunicationToolExecutor {
                service: Arc::clone(&communication),
                gateway: Arc::clone(&gateway),
                inner: gateway_tool_executor,
            });
        let trace_tool_executor: Arc<dyn ToolExecutor> = Arc::new(TraceToolExecutor {
            journal: Arc::clone(&journal),
            gateway: Arc::clone(&gateway),
            filesystem: Arc::clone(&filesystem_executor),
            workspace: workspace.clone(),
            inner: communication_tool_executor,
        });
        let context_tool_executor: Arc<dyn ToolExecutor> = Arc::new(ContextToolExecutor {
            gateway: Arc::clone(&gateway),
            context: Arc::clone(&context_executor),
            inner: trace_tool_executor,
        });
        let interface_tool_executor: Arc<dyn ToolExecutor> = if let Some(prompts) = user_prompts {
            Arc::new(InteractiveToolExecutor {
                prompts,
                inner: context_tool_executor,
            })
        } else {
            context_tool_executor
        };
        let discoverable_tool_executor: Arc<dyn ToolExecutor> =
            Arc::new(DiscoverableToolExecutor {
                registry: Arc::clone(&tool_registry),
                inner: interface_tool_executor,
            });
        let (subagent_notify, _) = watch::channel(0_u64);
        let scheduled_tool_executor: Arc<dyn ToolExecutor> =
            Arc::new(SubagentSchedulingToolExecutor {
                notify: subagent_notify.clone(),
                inner: discoverable_tool_executor,
            });
        let tool_executor: Arc<dyn ToolExecutor> = Arc::new(WorkspaceBoundToolExecutor {
            identity: workspace_identity.clone(),
            inner: scheduled_tool_executor,
        });
        let native_session_lifecycle = Arc::new(
            crate::native_session_lifecycle::NativeSessionLifecycle::new(
                Arc::clone(&sessions),
                Arc::clone(&work),
                Arc::clone(&journal),
            )
            .with_process_sessions(Arc::clone(&process_sessions)),
        );
        let run_lifecycle: Arc<dyn colossus_ports::AgentRunLifecycle> = Arc::new(
            crate::run_lifecycle::RuntimeRunLifecycle::new(
                Arc::clone(&process_sessions),
                browser.clone(),
                computer.clone(),
            )
            .with_session_lifecycle(Arc::clone(&native_session_lifecycle)),
        );
        let agent = Arc::new(
            AgentService::new(
                Arc::clone(&journal),
                model_provider,
                Arc::clone(&tool_registry),
                tool_executor,
                Arc::clone(&sessions),
            )
            .with_work_repository(Arc::clone(&work))
            .with_code_mode(
                code_evaluator,
                config.agent.tool_interface,
                config.agent.role_tool_interfaces.clone(),
                config.agent.allowed_tool_interfaces.clone(),
            )
            .with_context_preparer(Arc::clone(&context) as Arc<dyn ContextPreparer>)
            .with_code_output_release(gateway.clone())
            .with_code_workspace(code_workspace)
            .with_inbox(Arc::clone(&communication) as Arc<dyn colossus_ports::AgentInbox>)
            .with_run_provenance(Arc::new(CatalogRunProvenance))
            .with_run_lifecycle(run_lifecycle),
        );
        let workflow_repository: Arc<dyn WorkflowRepository> =
            Arc::new(EventSourcedWorkflowRepository::new(Arc::clone(&journal)));
        let effects = Arc::new(GatewayWorkflowEffects {
            gateway: Arc::clone(&gateway),
            agent: Some(Arc::clone(&agent)),
            agent_max_turns: config.agent.max_turns,
        });
        let workflows = Arc::new(WorkflowService::new(
            Arc::clone(&journal),
            Arc::clone(&workflow_repository),
            effects,
        ));
        workflow_tools
            .set(Arc::downgrade(&workflows))
            .map_err(|_| RuntimeError::Config("workflow tools were already bound".into()))?;
        if !journal.is_recovery_mode() {
            observe_startup_phase(
                "colossus.runtime.workflows.recover",
                "workflow_recovery",
                || -> Result<(), RuntimeError> {
                    workflows.recover_interrupted()?;
                    projections.drain_selected(
                        256,
                        16_384,
                        crate::session_catalog::required_for_open_and_checkpoint,
                    )?;
                    Ok(())
                },
            )?;
        }
        workspace_identity.revalidate()?;
        startup_span.record("colossus.runtime.recovery_mode", journal.is_recovery_mode());
        startup_observation.success();
        Ok(Self {
            workspace,
            colossus_home_root,
            automatic_agent_instructions,
            instruction_snapshots,
            writer_lease,
            storage_diagnostic,
            security_posture,
            journal,
            run_input_media,
            recovery_reason,
            projections,
            session_catalog,
            thread_catalog,
            session_activity,
            audit_exports,
            telemetry,
            plugins_enabled: config.plugins.enabled,
            plugin_store,
            plugin_configuration: Arc::new(plugin_configuration),
            plugin_catalog,
            startup_plugin_skill_ids,
            plugin_credentials: provider_credentials,
            tls_roots,
            plugin_executor,
            integrations,
            bundle_executor,
            integration_executor,
            integration_effect_executor,
            sessions,
            native_session_lifecycle,
            communication,
            context_executor,
            presentation,
            presentation_executor,
            work,
            work_executor,
            memory_executor,
            research,
            research_executor,
            policy,
            gateway,
            _risk_evaluator: risk_evaluator,
            providers,
            recovery_provider,
            terminal_model_catalog: Default::default(),
            search: search_provider,
            agent,
            agent_max_turns: config.agent.max_turns,
            subagent_max_concurrent: config.subagents.max_concurrent,
            subagent_notify,
            subagent_drain_lock: TokioMutex::new(()),
            subagent_event_sinks: Arc::new(StdMutex::new(HashMap::new())),
            tools: tool_registry,
            access,
            filesystem_executor,
            process_executor,
            user_shell,
            process_sessions,
            browser,
            computer,
            http_executor,
            sandbox_executor_config,
            sandbox_backend: config.sandbox.backend.clone(),
            sandbox_profile: config.sandbox.profile.clone(),
            sandbox_boundary_gate,
            sandbox_boundary_acknowledgement_lock: std::sync::Mutex::new(()),
            development_sandbox,
            sandbox_filesystem: config.sandbox.filesystem.clone(),
            sandbox_executables: config.sandbox.executables.clone(),
            sandbox_network_destinations: config.sandbox.network_destinations.clone(),
            workflow_repository,
            workflows,
            _workspace_lease: workspace_lease,
        })
    }
}
