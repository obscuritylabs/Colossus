use super::*;

#[derive(Debug)]
struct DeferredRunResponse {
    value: Value,
    response: String,
    json_only: bool,
    usage: Option<RunTokenUsage>,
}

impl DeferredRunResponse {
    fn new(
        runtime: &Runtime,
        value: &impl serde::Serialize,
        response: &str,
    ) -> Result<Self, Box<dyn Error>> {
        let value = serde_json::to_value(value)?;
        let usage = embedded_run_usage_for_output(runtime, &value);
        Ok(Self {
            value,
            response: response.into(),
            json_only: false,
            usage,
        })
    }

    fn json(value: Value) -> Self {
        Self {
            value,
            response: String::new(),
            json_only: true,
            usage: None,
        }
    }

    fn render(self) -> Result<(), Box<dyn Error>> {
        if self.json_only {
            print_json(&self.value)
        } else {
            print_run_response(&self.value, &self.response, self.usage.as_ref())
        }
    }
}

#[derive(Debug)]
struct CommandFinalizationError {
    command: Box<dyn Error>,
    checkpoint: colossus_runtime::RuntimeError,
}

impl std::fmt::Display for CommandFinalizationError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "command failed: {}; runtime checkpoint also failed: {}",
            self.command, self.checkpoint
        )
    }
}

impl Error for CommandFinalizationError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(self.command.as_ref())
    }
}

pub(super) fn finalize_runtime_command<T>(
    command: Result<T, Box<dyn Error>>,
    checkpoint: impl FnOnce() -> Result<(), colossus_runtime::RuntimeError>,
    render: impl FnOnce(T) -> Result<(), Box<dyn Error>>,
) -> Result<(), Box<dyn Error>> {
    match (command, checkpoint()) {
        (Ok(output), Ok(())) => render(output),
        (Err(command), Ok(())) => Err(command),
        (Ok(_), Err(checkpoint)) => Err(Box::new(checkpoint)),
        (Err(command), Err(checkpoint)) => Err(Box::new(CommandFinalizationError {
            command,
            checkpoint,
        })),
    }
}

#[tokio::main]
pub(super) async fn runtime_main() -> Result<(), Box<dyn Error>> {
    let mut worktree_usage = None;
    #[cfg(target_os = "linux")]
    {
        let mut browser = None;
        let result = runtime_command(&mut browser, &mut worktree_usage).await;
        if let Some(browser) = browser
            && let Err(cleanup) = browser.shutdown().await
        {
            return Err(match result {
                Ok(()) => cleanup.into(),
                Err(command) => {
                    format!("{command}; bundled browser cleanup remains unacknowledged: {cleanup}")
                        .into()
                }
            });
        }
        result
    }
    #[cfg(not(target_os = "linux"))]
    runtime_command(&mut worktree_usage).await
}

async fn runtime_command(
    #[cfg(target_os = "linux")] browser: &mut Option<browser_bundle::BrowserOwner>,
    worktree_usage: &mut Option<colossus_worktrees::WorkspaceLease>,
) -> Result<(), Box<dyn Error>> {
    let mut cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) if error.kind() == ErrorKind::MissingSubcommand => {
            let mut arguments = std::env::args_os().collect::<Vec<_>>();
            arguments.push("tui".into());
            Cli::parse_from(arguments)
        }
        Err(error) => error.exit(),
    };
    set_output_mode(cli.output);
    if let Command::Config(ConfigCommand {
        command: ConfigAction::ExportRuntimeInstaller { directory },
    }) = &cli.command
    {
        if cli.worker_required
            || cli.desktop_worker_auth
            || cli.approval_mode.is_some()
            || cli.tool_interface.is_some()
            || cli.alt_screen
            || cli.no_alt_screen
            || cli.config.is_some()
        {
            return Err(
                "installer export is offline and does not use configuration or runtime flags"
                    .into(),
            );
        }
        return export_runtime_installer(&cli.workspace.join(directory));
    }
    if let Command::Support(command) = &cli.command {
        return crate::support_report::run(command)
            .await
            .map_err(Into::into);
    }
    if let Command::Worktree(command) = &cli.command {
        if cli.worker_required
            || cli.desktop_worker_auth
            || cli.approval_mode.is_some()
            || cli.config.is_some()
        {
            return Err(
                "worktree operations are offline and do not accept runtime/authentication flags"
                    .into(),
            );
        }
        match worktree_commands::run(command, &cli.workspace)? {
            None => return Ok(()),
            Some(path) => {
                cli.workspace = path;
                cli.command = Command::Tui {
                    session: None,
                    resume: false,
                };
            }
        }
    }
    if let Command::DevelopmentCredentials(command) = &cli.command {
        if cli.worker_required
            || cli.desktop_worker_auth
            || cli.approval_mode.is_some()
            || cli.config.is_some()
        {
            return Err("development credential operations are offline and do not accept runtime/authentication flags".into());
        }
        return dev_credentials::run(command, &cli.workspace)
            .map_err(|error| Box::new(error) as Box<dyn Error>);
    }
    if !matches!(&cli.command, Command::Cloud(command) if command.requires_managed_runtime())
        && let Command::Cloud(command) = cli.command
    {
        return colossus_connector::run_cli(command).await;
    }
    // Metadata validation precedes home/runtime/worker acquisition. The selected
    // account remains native-only and no credential is loaded until a provider permit.
    let worker_codex_auth = match &cli.command {
        Command::Worker(worker) => {
            worker_codex_auth::select(worker.codex_auth_path.as_deref(), &cli.workspace)?
        }
        _ => None,
    };
    // Retain through runtime, worker, TUI, terminal and browser shutdown. Every
    // managed-worktree process joins the same cross-process shared-use lease.
    *worktree_usage = colossus_worktrees::acquire_workspace_lease(&cli.workspace)?;
    let home = ColossusHome::resolve_and_ensure()?;
    if let Command::Update(update) = &cli.command {
        match update.command.as_ref() {
            Some(UpdateAction::Check) => run_update_check().await?,
            None => run_update(update.version.as_deref()).await?,
        }
        return Ok(());
    }
    if (cli.worker_required || cli.desktop_worker_auth)
        && !matches!(cli.command, Command::Tui { .. })
    {
        return Err("--worker-required is only valid with the TUI".into());
    }
    if matches!(cli.command, Command::Acp) && cli.approval_mode.is_some() {
        return Err("ACP uses fail-closed approvals; --approval-mode is unavailable".into());
    }
    if matches!(cli.command, Command::SandboxHelper) {
        colossus_sandbox::run_helper_stdio()?;
        return Ok(());
    }
    let mut runtime_options = RuntimeOpenOptions::for_workspace(&cli.workspace)?
        .with_colossus_home(home.root())?
        .with_browser_artifact_publisher(Arc::new(colossus_api::ReleasedBrowserArtifactPublisher))
        .with_computer_artifact_publisher(Arc::new(
            colossus_api::ReleasedComputerArtifactPublisher,
        ));
    let workspace_identity = detect_workspace_identity(&runtime_options.workspace)?;
    if workspace_identity.canonical_path() != runtime_options.workspace {
        return Err("workspace identity canonicalization changed unexpectedly".into());
    }
    workspace_identity.revalidate()?;
    let expected_workspace_identity =
        WorkspaceIdentityToken::from_home_workspace_identity(workspace_identity.as_ref())
            .ok_or("workspace identity cannot be bound to runtime acquisition")?;
    runtime_options = runtime_options.with_expected_workspace_identity(expected_workspace_identity);
    let workspace_partition_id = home.workspace_partition_id(
        workspace_identity.canonical_path(),
        workspace_identity.as_ref(),
    )?;
    let home_workspace = home.workspace_surface_dir(
        workspace_identity.canonical_path(),
        workspace_identity.as_ref(),
        HomeSurface::Cli,
    )?;
    let desktop_workspace = cli
        .desktop_worker_auth
        .then(|| bind_desktop_tui_workspace(&runtime_options.workspace))
        .transpose()?;
    if let Some(workspace) = desktop_workspace.as_ref() {
        workspace.enter()?;
    } else {
        std::env::set_current_dir(&runtime_options.workspace)?;
    }
    if provider_setup::dispatch(&cli, &home, &home_workspace, &runtime_options).await? {
        return Ok(());
    }
    if let Command::Config(ConfigCommand {
        command:
            ConfigAction::Init {
                local,
                development,
                from,
                access_profile,
                sandbox_profile,
                storage_keys,
            },
    }) = &cli.command
    {
        validate_config_init_scope(cli.config.as_deref(), *local)?;
        let target = config_init_target(
            cli.config.as_deref(),
            *local,
            &runtime_options.workspace,
            &home,
            &home_workspace,
            *development,
        );
        return init_config_at(
            &target,
            *development,
            from.as_deref(),
            *access_profile,
            *sandbox_profile,
            *storage_keys,
        );
    }
    if let Command::Codex(command) = &cli.command {
        let action = match command.command {
            CodexAction::Login { device_code: false } => CodexCliAction::Login,
            CodexAction::Login { device_code: true } => CodexCliAction::LoginDeviceCode,
            CodexAction::Status => CodexCliAction::Status,
            CodexAction::Logout => CodexCliAction::Logout,
        };
        run_codex_account_operation(&command.codex_bin, action).await?;
        let operation = match action {
            CodexCliAction::Login => "login",
            CodexCliAction::LoginDeviceCode => "login_device_code",
            CodexCliAction::Status => "status",
            CodexCliAction::Logout => "logout",
        };
        print_json(&json!({
            "operation": operation,
            "credential_store": "file",
            "completed": true,
        }))?;
        return Ok(());
    }
    let config_selection = select_config(cli.config.as_deref(), &runtime_options.workspace, &home)?;
    let config_path = config_selection.path.clone();
    let source_config = load_selected_config(&config_selection, &runtime_options.workspace, &home)?;
    let interactive_tui = matches!(&cli.command, Command::Tui { .. })
        && io::stdin().is_terminal()
        && io::stdout().is_terminal();
    if !interactive_tui {
        emit_security_posture_warning(&source_config.security_posture())?;
    }
    if matches!(
        cli.command,
        Command::Config(ConfigCommand {
            command: ConfigAction::Show
        })
    ) {
        print!("{}", source_config.to_resolved_yaml()?);
        return Ok(());
    }
    let mut config =
        source_config.resolve_storage_paths(&runtime_options.workspace, &home_workspace)?;
    if let Some(interface) = cli.tool_interface {
        match &cli.command {
            Command::Run { role, .. }
            | Command::Goals(GoalsCommand {
                command: GoalsAction::Run { role, .. },
            }) => {
                config
                    .agent
                    .role_tool_interfaces
                    .insert(role.clone(), interface);
            }
            Command::Tui { .. } => {
                for role in ["primary", "research_worker"] {
                    config
                        .agent
                        .role_tool_interfaces
                        .insert(role.into(), interface);
                }
            }
            Command::Research(ResearchCommand {
                command: ResearchAction::Run { .. },
            }) => {
                config
                    .agent
                    .role_tool_interfaces
                    .insert("research_worker".into(), interface);
            }
            _ => {
                return Err(
                    "--tool-interface requires run, tui, goals run, or research run".into(),
                );
            }
        }
    }
    #[cfg(windows)]
    if config.computer.enabled {
        let context = colossus_native_computer::TrustedComputerContext::for_current_host()?;
        let driver = optional_computer_host(colossus_native_computer::NativeComputerDriver::new(
            std::env::current_exe()?,
            context,
        ))?;
        if let Some(driver) = driver {
            runtime_options = runtime_options
                .with_computer_host(colossus_runtime::RuntimeComputerHost::new(Arc::new(driver)));
        }
    }
    if let Command::Cloud(command) = cli.command {
        if cli.worker_required || cli.desktop_worker_auth || cli.approval_mode.is_some() {
            return Err("managed Cloud enrollment uses its explicit connector grant; TUI worker and approval-mode flags are unavailable".into());
        }
        return managed_cloud::run(
            command,
            &config,
            runtime_options,
            &config_path,
            &home_workspace,
        )
        .await;
    }
    let config_resolution = config_resolution_report(
        &config_selection,
        &home,
        &workspace_partition_id,
        &config.storage.path,
    );
    reject_ephemeral_worker_attachment(&config, &cli.command)?;
    match &cli.command {
        Command::Worker(worker)
            if !worker.once
                && !worker.shutdown
                && !worker.status
                && worker.enroll_application.is_none()
                && worker.revoke_credential.is_none() =>
        {
            #[cfg(target_os = "linux")]
            if config.browser.enabled
                && let Some(owner) = browser_bundle::discover(&home_workspace).await?
            {
                runtime_options = runtime_options.with_browser_host(owner.host());
                *browser = Some(owner);
            }
            let observability =
                colossus_observability::ObservabilityGuard::install(&config.observability)?;
            let observability_diagnostics = observability
                .as_ref()
                .map(colossus_observability::ObservabilityGuard::diagnostics)
                .unwrap_or_default();
            let mode = match cli.approval_mode.unwrap_or(ApprovalMode::Ask) {
                ApprovalMode::Deny => WorkerApprovalMode::Deny,
                ApprovalMode::Ask => WorkerApprovalMode::Ask,
                ApprovalMode::RiskAuto => WorkerApprovalMode::RiskAuto,
                ApprovalMode::FullAccess => WorkerApprovalMode::FullAccess,
            };
            #[cfg(target_os = "linux")]
            let browser_owner = browser.clone();
            #[cfg(not(target_os = "linux"))]
            let browser_owner = None;
            let server = WorkerServer::open_with_verified_browser(
                &config,
                mode,
                worker_codex_auth::runtime_options(worker, runtime_options.clone()),
                Arc::new(colossus_runtime::EnvironmentCredentialResolver),
                worker_codex_auth,
                None,
                browser_owner,
            )
            .map_err(worker_open_error)?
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
            let (server, public_environment) = if let Some(directory) =
                worker.public_api_dir.as_deref()
            {
                let store =
                    credential_store(directory, worker.public_api_vault_key_variable.as_deref())?;
                let environment = PublicApiEnvironment::open(directory, store.as_ref())?;
                let credentials = environment.credential_manager(&server);
                let options = environment
                    .host_options(&credentials)?
                    .with_human_terminals(worker.enable_human_terminals);
                let server = server.enable_public_api(options).await?;
                eprintln!(
                    "public API discovery published in {}",
                    environment.directory().display()
                );
                (server, Some(environment))
            } else {
                (server, None)
            };
            eprintln!("worker listening on {}", server.endpoint());
            let result = server.serve().await;
            drop(public_environment);
            if let Some(observability) = observability {
                observability.shutdown();
            }
            result?;
            return Ok(());
        }
        Command::Worker(WorkerCommand { shutdown: true, .. }) => {
            let client = WorkerClient::from_config(&config)?;
            validate_selected_worker(
                &client.ping().await?,
                &runtime_options.workspace,
                config.storage.adapter,
            )?;
            print_json(&client.call(WorkerOperation::Shutdown).await?)?;
            return Ok(());
        }
        Command::Worker(WorkerCommand { status: true, .. }) => {
            let client = WorkerClient::from_config(&config)?;
            let status = client.ping().await?;
            validate_selected_worker(&status, &runtime_options.workspace, config.storage.adapter)?;
            print_json(&status)?;
            return Ok(());
        }
        Command::Worker(worker)
            if worker.enroll_application.is_some() || worker.revoke_credential.is_some() =>
        {
            if WorkerClient::discover(&config)?.is_some() {
                return Err(
                    "offline public API administration refused because a worker endpoint exists"
                        .into(),
                );
            }
            let server = WorkerServer::open_with_mode_at_workspace(
                &config,
                WorkerApprovalMode::Deny,
                runtime_options.clone(),
            )
            .map_err(worker_open_error)?;
            let directory = worker
                .public_api_dir
                .as_deref()
                .ok_or(PublicApiAdminError::InvalidDirectory)?;
            let store =
                credential_store(directory, worker.public_api_vault_key_variable.as_deref())?;
            let environment = PublicApiEnvironment::open(directory, store.as_ref())?;
            if let Some(application_id) = worker.enroll_application.as_deref() {
                let destination_service = worker
                    .credential_keyring_service
                    .as_deref()
                    .ok_or(PublicApiAdminError::InvalidKeyringIdentifier)?;
                let destination_account = worker
                    .credential_keyring_account
                    .as_deref()
                    .ok_or(PublicApiAdminError::InvalidKeyringIdentifier)?;
                let retirement_source = match (
                    worker.retire_credential_keyring_service.as_deref(),
                    worker.retire_credential_keyring_account.as_deref(),
                ) {
                    (Some(service), Some(account)) => {
                        Some(CredentialRetirementSource { service, account })
                    }
                    (None, None) => None,
                    _ => return Err(PublicApiAdminError::InvalidRotationSource.into()),
                };
                let metadata = enroll_application(
                    &environment,
                    &server,
                    store.as_ref(),
                    EnrollmentRequest {
                        application_id,
                        scopes: &worker.scope,
                        roles: &worker.role,
                        tools: &worker.tool,
                        destination_service,
                        destination_account,
                        replace_destination: worker.replace_credential,
                        retirement_source,
                    },
                )?;
                print_json(&metadata)?;
            } else if let Some(credential_id) = worker.revoke_credential.as_deref() {
                print_json(&revoke_credential(&environment, &server, credential_id)?)?;
            }
            return Ok(());
        }
        _ => {}
    }
    let inherited_worker = desktop_workspace
        .as_ref()
        .map(|workspace| inherited_desktop_worker_client(&config, workspace))
        .transpose()?;
    let screen_mode = cli.screen_mode();
    let herdr = matches!(cli.command, Command::Tui { .. })
        .then(|| {
            HerdrReporter::from_env(
                &cli,
                &runtime_options.workspace,
                &config_path,
                interactive_tui,
            )
        })
        .flatten();
    if !matches!(cli.command, Command::Acp)
        && dispatch_to_worker_if_active(
            &config,
            &config_path,
            &runtime_options.workspace,
            &cli.command,
            WorkerDispatchOptions {
                tool_interface: cli.tool_interface,
                approval_mode: cli.approval_mode,
                screen_mode,
                worker_required: cli.worker_required,
                inherited_worker,
                herdr: herdr.clone(),
                config_resolution: config_resolution.clone(),
            },
        )
        .await?
    {
        return Ok(());
    }
    // Only the embedded runtime uses this file's allowlist. A running worker
    // can own a different configuration even when both use the same workspace.
    if let Some(interface) = cli.tool_interface
        && !config.agent.allowed_tool_interfaces.contains(&interface)
    {
        let source = match config_selection.source {
            ConfigSource::Explicit => "the file selected by --config",
            ConfigSource::Workspace => ".colossus/config.yaml in this workspace",
            ConfigSource::Global => "the global config.yaml",
        };
        let name = interface.as_str();
        return Err(format!(
            "--tool-interface {} is disabled. Add {name} to agent.allowedToolInterfaces in {source}, or omit --tool-interface to use the configured default.",
            name.replace('_', "-")
        )
        .into());
    }
    if matches!(&cli.command, Command::AlwaysOn(_)) {
        return Err(
            "Always On requires an active worker. Start `colossus worker` in this workspace, then retry."
                .into(),
        );
    }
    if interactive_tui && cli.output == OutputMode::Json {
        return Err(
            "interactive --output json is not supported; omit it for the TUI or redirect line-mode input"
                .into(),
        );
    }
    #[cfg(target_os = "linux")]
    if config.browser.enabled
        && let Some(owner) = browser_bundle::discover(&home_workspace).await?
    {
        runtime_options = runtime_options.with_browser_host(owner.host());
        *browser = Some(owner);
    }
    let prompt_router = interactive_tui.then(|| Arc::new(tui_host::TuiPromptRouter::default()));
    let configured_approval = cli.approval_mode.unwrap_or(ApprovalMode::Ask);
    let acp_approvals =
        matches!(&cli.command, Command::Acp).then(|| Arc::new(acp::AcpApprovalProvider::default()));
    let tui_approvals = prompt_router.as_ref().map(|router| {
        Arc::new(tui_host::TuiApprovalProvider::new(
            Arc::clone(router),
            configured_approval,
        ))
    });
    let approvals: Arc<dyn ApprovalProvider> = tui_approvals
        .as_ref()
        .map(|approvals| Arc::clone(approvals) as Arc<dyn ApprovalProvider>)
        .or_else(|| {
            acp_approvals
                .as_ref()
                .map(|approvals| Arc::clone(approvals) as Arc<dyn ApprovalProvider>)
        })
        .unwrap_or_else(|| approval_provider(&cli.command, cli.approval_mode));
    let user_prompts: Option<Arc<dyn UserPromptProvider>> =
        if let Some(router) = prompt_router.as_ref() {
            Some(Arc::new(tui_host::TuiUserPromptProvider {
                router: Arc::clone(router),
            }))
        } else if matches!(&cli.command, Command::Tui { .. }) {
            Some(Arc::new(TerminalUserPrompt {
                lock: Mutex::new(()),
            }))
        } else {
            None
        };
    let acp_workspace = runtime_options.workspace.clone();
    let runtime = Arc::new(
        Runtime::open_with_options(&config, approvals, user_prompts, runtime_options)
            .map_err(runtime_open_error)?,
    );
    let command_result = runtime
        .run_with_background_projection_maintenance(async {
            if let (Command::Tui { .. }, Some(interface)) = (&cli.command, cli.tool_interface) {
                check_tui_launch_interface(
                    &runtime.tool_interface_profile("primary", true),
                    interface,
                    interactive_tui,
                )?;
            }
            let mut deferred_run_response = None;
            match cli.command {
        Command::Acp => acp::serve(
            Arc::clone(&runtime), &acp_workspace,
            acp_approvals.as_ref().ok_or("ACP approval bridge is unavailable")?.clone(),
        ).await?,
        Command::Cloud(_) => unreachable!("handled before runtime construction"),
        Command::Support(_) => unreachable!("handled before runtime construction"),
        Command::DevelopmentCredentials(_) => unreachable!("handled before runtime construction"),
        Command::Update(_) => unreachable!("handled before runtime construction"),
        Command::AlwaysOn(_) => unreachable!("handled before runtime construction"),
        Command::Config(ConfigCommand {
            command: ConfigAction::Effective,
        }) => {
            let mut report = runtime.effective_access();
            attach_config_resolution(&mut report, &config_resolution)?;
            print_json(&report)?;
        }
        Command::Config(_) => unreachable!("handled before runtime construction"),
        Command::Preferences(command) => match command.command {
            PreferencesAction::Show => print_json(&runtime.presentation_preferences()?)?,
            PreferencesAction::History { limit } => {
                print_json(&runtime.terminal_history(limit.clamp(1, TERMINAL_HISTORY_CAPACITY))?)?
            }
            PreferencesAction::Reset => print_json(
                &runtime
                    .save_presentation_preferences(TerminalPreferences::default())
                    .await?,
            )?,
        },
        Command::Audit(command) => match command.command {
            AuditAction::Verify => {
                print_json(&runtime.journal().verify()?)?;
            }
            AuditAction::AnchorStatus => print_json(&runtime.audit_anchor_status()?)?,
            AuditAction::Show { from, limit } => {
                print_json(&runtime.audit_evidence(from, limit)?)?;
            }
            AuditAction::Export { from, limit } => {
                for evidence in runtime.audit_evidence(from, limit)? {
                    println!("{}", serde_json::to_string(&evidence)?);
                }
            }
            AuditAction::ExporterStatus => print_json(&runtime.audit_export_status()?)?,
            AuditAction::ExporterDrain => print_json(&runtime.drain_audit_exports().await?)?,
            AuditAction::ExporterReset => print_json(&runtime.reset_audit_exports()?)?,
        },
        Command::Policy(command) => match command.command {
            PolicyAction::Doctor => print_json(&runtime.policy_doctor().await?)?,
        },
        Command::Projection(command) => match command.command {
            ProjectionAction::Status => print_json(&runtime.projection_status()?)?,
            ProjectionAction::Drain => print_json(&runtime.drain_projections()?)?,
            ProjectionAction::Rebuild { name } => {
                print_json(&runtime.rebuild_projection(name.as_deref())?)?;
            }
        },
        Command::State(command) => match command.command {
            StateAction::Doctor => print_json(&runtime.state_doctor()?)?,
        },
        Command::Sandbox(command) => match command.command {
            SandboxAction::Doctor => print_json(&runtime.sandbox_doctor())?,
        },
        Command::Process(command) => match command.command {
            ProcessAction::Run {
                executable,
                cwd,
                environment,
                args,
            } => print_json(
                &runtime
                    .run_process(executable, cwd, args, parse_environment(environment)?)
                    .await?,
            )?,
        },
        Command::Network(command) => match command.command {
            NetworkAction::Get { url } => {
                let result = runtime.http_get(&url).await?;
                println!("{}", String::from_utf8_lossy(&result.bytes));
            }
        },
        Command::Workflow(command) => workflow_command(&runtime, command.command).await?,
        Command::Provider(command) => match command.command {
            ProviderAction::Presets | ProviderAction::Discover(_) | ProviderAction::Setup(_) => unreachable!("handled before runtime construction"),
            ProviderAction::Profiles => print_json(&runtime.provider_profiles())?,
            ProviderAction::Doctor {
                profile,
                include_provider_response,
            } => {
                print_json(
                    &runtime
                        .provider_doctor_with_diagnostics(
                            profile.as_deref(),
                            include_provider_response,
                        )
                        .await?,
                )?;
            }
            ProviderAction::Models { profile } => {
                print_json(&runtime.provider_models(profile.as_deref()).await?)?;
            }
        },
        Command::Codex(_) => unreachable!("handled before runtime construction"),
        Command::Search(command) => match command.command {
            SearchAction::Profiles => print_json(&runtime.search_profiles())?,
            SearchAction::Query { query, role, limit } => {
                print_json(&runtime.search(&role, &query, limit).await?)?;
            }
        },
        Command::Models(command) => match command.command {
            ModelsAction::Profiles => print_json(&runtime.model_profiles())?,
            ModelsAction::Doctor {
                profile,
                include_provider_response,
            } => {
                print_json(
                    &runtime
                        .model_doctor_with_diagnostics(
                            profile.as_deref(),
                            include_provider_response,
                        )
                        .await?,
                )?;
            }
            ModelsAction::Routes => print_json(&runtime.provider_routes())?,
            ModelsAction::Route { role } => print_json(&runtime.provider_route(&role)?)?,
        },
        Command::Artifacts(command) => match command.command {
            ArtifactsAction::Upload {
                path,
                purpose,
                idempotency_key,
            } => {
                let key =
                    idempotency_key.unwrap_or_else(|| format!("cli-artifact-{}", Uuid::now_v7()));
                print_json(&upload_artifact_file(&runtime, &path, purpose.into(), &key).await?)?;
            }
            ArtifactsAction::Show { artifact_id } => {
                print_json(&get_artifact(&runtime, &artifact_id).await?)?;
            }
            ArtifactsAction::Download {
                artifact_id,
                output,
            } => {
                print_json(&download_artifact_file(&runtime, &artifact_id, &output).await?)?;
            }
        },
        Command::Tools(command) => match command.command {
            ToolsAction::List => print_json(&runtime.tool_catalog())?,
        },
        Command::Sessions(command) => match command.command {
            SessionsAction::List { limit } => print_json(&runtime.list_sessions(limit)?)?,
            SessionsAction::Show { session_id } => print_json(
                &runtime
                    .get_session(&session_id)?
                    .ok_or_else(|| cli_error(format!("session not found: {session_id}")))?,
            )?,
            SessionsAction::Messages { session_id } => {
                print_json(&runtime.session_messages(&session_id)?)?;
            }
            SessionsAction::Export { session_id, output, format } => {
                crate::transcript_export::export_transcript(
                    crate::transcript_export::TranscriptSource::Embedded(&runtime),
                    &session_id, &output, format,
                ).await.map_err(cli_error)?;
                if output != Path::new("-") { eprintln!("Conversation exported."); }
            }
            SessionsAction::New { title } => {
                print_json(&runtime.create_session(title.as_deref())?)?;
            }
        },
        Command::Work { session } => {
            let session_id = session
                .map(Ok)
                .unwrap_or_else(|| runtime.latest_session().map(|session| session.id))?;
            print_json(&runtime.work_state(&session_id)?)?;
        }
        Command::Context(command) => match command.command {
            ContextAction::Status { session_id, role } => {
                print_json(&runtime.context_status_for_role(&session_id, &role).await?)?;
            }
            ContextAction::List { session_id } => {
                print_json(&runtime.context_snapshots(&session_id).await?)?;
            }
            ContextAction::Compact { session_id, role } => {
                print_json(&runtime.compact_context_for_role(&session_id, &role).await?)?;
            }
            ContextAction::Restore {
                session_id,
                snapshot_id,
            } => print_json(&runtime.restore_context(&session_id, &snapshot_id).await?)?,
        },
        Command::Tasks(command) => match command.command {
            TasksAction::List {
                session,
                status,
                limit,
            } => print_json(&runtime.list_tasks(
                session.as_deref(),
                status.map(Into::into),
                limit,
            )?)?,
            TasksAction::Show { task_id } => print_json(
                &runtime
                    .get_task(&task_id)?
                    .ok_or_else(|| cli_error(format!("task not found: {task_id}")))?,
            )?,
            TasksAction::Create {
                session_id,
                title,
                description,
                status,
            } => print_json(
                &runtime
                    .create_task(&session_id, &title, &description, status.into())
                    .await?,
            )?,
            TasksAction::Update {
                task_id,
                title,
                description,
                status,
            } => print_json(
                &runtime
                    .update_task(
                        &task_id,
                        title.as_deref(),
                        description.as_deref(),
                        status.map(Into::into),
                    )
                    .await?,
            )?,
        },
        Command::Decisions(command) => match command.command {
            DecisionsAction::List {
                session,
                status,
                limit,
            } => print_json(&runtime.list_decisions(
                session.as_deref(),
                Some(status.into()),
                limit,
            )?)?,
            DecisionsAction::Show { decision_id } => print_json(
                &runtime
                    .get_decision(&decision_id)?
                    .ok_or_else(|| cli_error(format!("decision not found: {decision_id}")))?,
            )?,
            DecisionsAction::Create {
                session_id,
                title,
                decision,
                priority,
                intent,
                applies_when,
                rationale,
                source_excerpt,
            } => print_json(
                &runtime
                    .create_decision(
                        &session_id,
                        &title,
                        &decision,
                        priority.into(),
                        &intent,
                        &applies_when,
                        &rationale,
                        &source_excerpt,
                    )
                    .await?,
            )?,
            DecisionsAction::Update {
                decision_id,
                title,
                decision,
                priority,
                intent,
                applies_when,
                rationale,
                source_excerpt,
            } => print_json(
                &runtime
                    .update_decision(
                        &decision_id,
                        title.as_deref(),
                        decision.as_deref(),
                        priority.map(Into::into),
                        intent.as_deref(),
                        applies_when.as_deref(),
                        rationale.as_deref(),
                        source_excerpt.as_deref(),
                    )
                    .await?,
            )?,
            DecisionsAction::Archive { decision_id } => {
                print_json(&runtime.archive_decision(&decision_id).await?)?;
            }
            DecisionsAction::Supersede {
                decision_id,
                title,
                decision,
                priority,
                intent,
                applies_when,
                rationale,
                source_excerpt,
            } => print_json(
                &runtime
                    .supersede_decision(
                        &decision_id,
                        &title,
                        &decision,
                        priority.into(),
                        &intent,
                        &applies_when,
                        &rationale,
                        &source_excerpt,
                    )
                    .await?,
            )?,
        },
        Command::Plans(command) => match command.command {
            PlansAction::List {
                session,
                status,
                limit,
            } => print_json(&runtime.list_plans(
                session.as_deref(),
                status.map(Into::into),
                limit,
            )?)?,
            PlansAction::Show { plan_id } => print_json(
                &runtime
                    .get_plan(&plan_id)?
                    .ok_or_else(|| cli_error(format!("plan not found: {plan_id}")))?,
            )?,
            PlansAction::Create {
                session_id,
                prompt,
                content,
                steps,
            } => {
                let steps = steps
                    .into_iter()
                    .enumerate()
                    .map(|(index, title)| PlanStep {
                        index: u32::try_from(index + 1).unwrap_or(u32::MAX),
                        title,
                        detail: String::new(),
                        requires_mutation: false,
                    })
                    .collect();
                print_json(
                    &runtime
                        .create_plan(&session_id, &prompt, &content, steps)
                        .await?,
                )?;
            }
            PlansAction::Approve { plan_id } => {
                print_json(&runtime.approve_plan(&plan_id).await?)?;
            }
        },
        Command::Goals(command) => match command.command {
            GoalsAction::List {
                session,
                status,
                limit,
            } => print_json(&runtime.list_goals(
                session.as_deref(),
                status.map(Into::into),
                limit,
            )?)?,
            GoalsAction::Show { goal_id } => print_json(
                &runtime
                    .get_goal(&goal_id)?
                    .ok_or_else(|| cli_error(format!("goal not found: {goal_id}")))?,
            )?,
            GoalsAction::Run {
                objective,
                session,
                role,
                max_iterations,
                source_plan,
            } => print_json(
                &runtime
                    .run_goal(
                        &role,
                        &objective,
                        &session,
                        max_iterations,
                        source_plan.as_deref(),
                    )
                    .await?,
            )?,
        },
        Command::Agents(command) => match command.command {
            AgentsAction::Queue {
                session_id,
                task,
                role,
            } => print_json(&runtime.queue_subagent(&session_id, &task, &role).await?)?,
            AgentsAction::List {
                session,
                status,
                limit,
            } => print_json(&runtime.list_subagents(
                session.as_deref(),
                status.map(Into::into),
                limit,
            )?)?,
            AgentsAction::Show { job_id } => print_json(
                &runtime
                    .get_subagent(&job_id)?
                    .ok_or_else(|| cli_error(format!("subagent not found: {job_id}")))?,
            )?,
            AgentsAction::Status { session } => {
                print_json(&runtime.subagent_queue_status(session.as_deref())?)?;
            }
            AgentsAction::Drain => print_json(&runtime.drain_subagents().await?)?,
            AgentsAction::Cancel { job_id } => {
                print_json(&runtime.cancel_subagent(&job_id).await?)?;
            }
            AgentsAction::Requeue { job_id } => {
                print_json(&runtime.requeue_subagent(&job_id).await?)?;
            }
        },
        Command::Memories(command) => match command.command {
            MemoriesAction::List { status, limit } => {
                print_json(&runtime.list_memories(status.status(), limit).await?)?;
            }
            MemoriesAction::Show { memory_id } => print_json(
                &runtime
                    .get_memory(&memory_id)
                    .await?
                    .ok_or_else(|| cli_error(format!("memory not found: {memory_id}")))?,
            )?,
            MemoriesAction::Search {
                query,
                session,
                repository,
                limit,
            } => print_json(
                &runtime
                    .search_memories(&query, session.as_deref(), repository.as_deref(), limit)
                    .await?,
            )?,
            MemoriesAction::Create {
                text,
                scope,
                scope_id,
                kind,
                confidence,
                rationale,
                expires_at,
            } => print_json(
                &runtime
                    .create_memory(
                        memory_scope(scope, scope_id)?,
                        &kind,
                        confidence,
                        &text,
                        &rationale,
                        expires_at,
                    )
                    .await?,
            )?,
            MemoriesAction::Archive { memory_id } => {
                print_json(&runtime.archive_memory(&memory_id).await?)?;
            }
            MemoriesAction::Supersede {
                memory_id,
                text,
                rationale,
            } => print_json(
                &runtime
                    .supersede_memory(&memory_id, &text, &rationale)
                    .await?,
            )?,
            MemoriesAction::Index(command) => match command.command {
                MemoryIndexAction::Status => {
                    print_json(&runtime.memory_index_status().await?)?;
                }
                MemoryIndexAction::Sync => {
                    print_json(&runtime.sync_memory_index().await?)?;
                }
                MemoryIndexAction::Rebuild => {
                    print_json(&runtime.rebuild_memory_index().await?)?;
                }
            },
        },
        Command::Research(command) => match command.command {
            ResearchAction::Run {
                question,
                session,
                depth,
                sources,
            } => {
                let session_id = match session {
                    Some(session_id) => {
                        runtime
                            .get_session(&session_id)?
                            .ok_or_else(|| cli_error(format!("session not found: {session_id}")))?
                            .id
                    }
                    None => runtime.create_session(Some("Research"))?.id,
                };
                print_json(
                    &runtime
                        .run_research(
                            &session_id,
                            &question,
                            depth.into(),
                            sources.into_iter().map(Into::into).collect(),
                        )
                        .await?,
                )?;
            }
            ResearchAction::List { session, limit } => {
                print_json(&runtime.list_research_runs(session.as_deref(), limit)?)?;
            }
            ResearchAction::Show { run_id } => print_json(
                &runtime
                    .get_research_run(&run_id)?
                    .ok_or_else(|| cli_error(format!("research run not found: {run_id}")))?,
            )?,
            ResearchAction::Sources { run_id } => {
                print_json(&runtime.research_sources(&run_id)?)?;
            }
            ResearchAction::Claims { run_id } => {
                print_json(&runtime.research_claims(&run_id)?)?;
            }
        },
        Command::Telemetry(command) => match command.command {
            TelemetryAction::Runs { session, limit } => {
                print_json(&runtime.telemetry_runs(session.as_deref(), limit)?)?;
            }
            TelemetryAction::Show { run_id, limit } => {
                print_json(&runtime.telemetry_run(&run_id, limit)?)?;
            }
            TelemetryAction::Metrics { session, limit } => {
                print_json(&runtime.telemetry_metrics(session.as_deref(), limit)?)?;
            }
        },
        Command::Plugins(command) => {
            let request = command.command.request().map_err(cli_error)?;
            let mut result = runtime.manage_plugin(request).await?;
            if let PluginsAction::List { limit } = command.command
                && let Some(entries) = result.as_array_mut() {
                entries.truncate(limit);
            }
            print_json(&result)?;
        }
        Command::Bundle(command) => match command.command {
            BundleAction::KeyInfo {
                signing_key_reference,
            } => print_json(
                &runtime
                    .bundle_signing_key_info(&signing_key_reference)
                    .await?,
            )?,
            BundleAction::Verify { path } => print_json(&runtime.verify_bundle(path).await?)?,
            BundleAction::Build {
                source,
                destination,
                name,
                version,
                publisher,
                created_at,
                source_revision,
                signing_key_reference,
            } => print_json(
                &runtime
                    .build_bundle(
                        source,
                        destination,
                        &name,
                        &version,
                        &publisher,
                        &created_at,
                        source_revision.as_deref(),
                        &signing_key_reference,
                    )
                    .await?,
            )?,
            BundleAction::Install { path, prefix } => {
                print_json(&runtime.install_bundle(path, prefix).await?)?
            }
        },
        Command::Integrations(command) => match command.command {
            IntegrationsAction::List { limit } => {
                print_json(&runtime.list_integrations(limit)?)?;
            }
            IntegrationsAction::Show { name } => print_json(
                &runtime
                    .get_integration(&name)?
                    .ok_or_else(|| cli_error(format!("integration not found: {name}")))?,
            )?,
            IntegrationsAction::Connect {
                name,
                base_url,
                auth_type,
                credential_reference,
                auth_header,
                auth_scheme,
                scopes,
            } => {
                let mode = auth_type.unwrap_or(match name.as_str() {
                    "github" => IntegrationAuthMode::Bearer,
                    "searxng" if credential_reference.is_some() => IntegrationAuthMode::ApiKey,
                    _ => IntegrationAuthMode::None,
                });
                let auth = integration_auth(mode, auth_header, auth_scheme);
                print_json(
                    &runtime
                        .connect_native_integration(
                            &name,
                            base_url.as_deref(),
                            auth,
                            credential_reference.as_deref(),
                            &scopes,
                        )
                        .await?,
                )?;
            }
            IntegrationsAction::ImportOpenapi {
                name,
                spec,
                base_url,
                auth_type,
                credential_reference,
                auth_header,
                auth_scheme,
                scopes,
            } => {
                let source = if spec.starts_with('@') {
                    spec
                } else {
                    format!("@{spec}")
                };
                let document = parse_json_argument(&runtime, &source).await?;
                let auth = integration_auth(auth_type, auth_header, auth_scheme);
                print_json(
                    &runtime
                        .import_openapi_integration(
                            &name,
                            document,
                            base_url.as_deref(),
                            auth,
                            credential_reference.as_deref(),
                            &scopes,
                        )
                        .await?,
                )?;
            }
            IntegrationsAction::Disconnect { name } => {
                print_json(&runtime.disconnect_integration(&name).await?)?;
            }
            IntegrationsAction::Call { tool, arguments } => {
                let arguments = parse_json_argument(&runtime, &arguments).await?;
                print_json(&runtime.call_integration_tool(&tool, arguments).await?)?;
            }
        },
        Command::Mcp(command) => match command.command {
            McpAction::Servers => print_json(&runtime.mcp_servers()?)?,
            McpAction::Doctor { server } => print_json(&runtime.mcp_doctor(&server).await)?,
            McpAction::Tools { server } => {
                print_json(&runtime.mcp_tools(server.as_deref()).await?)?;
            }
            McpAction::Call {
                server,
                tool,
                arguments,
            } => {
                let arguments = parse_json_argument(&runtime, &arguments).await?;
                print_json(&runtime.mcp_call(&server, &tool, arguments).await?)?;
            }
            McpAction::Auth(command) => {
                run_mcp_auth(&runtime, command.command).await?;
            }
        },
        Command::Run {
            prompt,
            plan,
            execute_plan,
            goal,
            goal_max_iterations,
            role,
            instructions,
            max_turns,
            session,
            resume,
            skills,
            attachments,
            stream,
        } => {
            if execute_plan.is_some() && !attachments.is_empty() {
                return Err(cli_error(
                    "--attach is not supported with --execute-plan; attach files to the planning run instead",
                )
                .into());
            }
            if execute_plan.is_some() && stream {
                return Err(cli_error(
                    "--stream is not supported with --execute-plan; inspect the returned run JSON",
                )
                .into());
            }
            if let Some(plan_id) = execute_plan {
                if goal {
                    let approved = runtime
                        .get_plan(&plan_id)?
                        .ok_or_else(|| cli_error(format!("plan not found: {plan_id}")))?;
                    let result = match runtime
                        .run_goal(
                            &role,
                            "",
                            &approved.session_id,
                            goal_max_iterations,
                            Some(&plan_id),
                        )
                        .await {
                            Ok(result) => result,
                            Err(error) => {
                                print_embedded_observed_usage(&runtime, None, RunUsageScope::LastGoalIteration, StreamTarget::Stderr);
                                return Err(error.into());
                            }
                        };
                    runtime.drain_subagents().await?;
                    let response = result
                        .iterations
                        .last()
                        .map(|iteration| iteration.output.as_str())
                        .unwrap_or(result.goal.summary.as_str());
                    deferred_run_response = Some(DeferredRunResponse::new(&runtime, &result, response)?);
                } else {
                    let result = match runtime
                        .run_approved_plan(&role, &plan_id, max_turns)
                        .await {
                            Ok(result) => result,
                            Err(error) => {
                                print_embedded_observed_usage(&runtime, None, RunUsageScope::Run, StreamTarget::Stderr);
                                return Err(error.into());
                            }
                        };
                    runtime.drain_subagents().await?;
                    deferred_run_response =
                        Some(DeferredRunResponse::new(&runtime, &result, &result.output)?);
                }
                return Ok(deferred_run_response);
            }
            let prompt = prompt
                .as_deref()
                .ok_or_else(|| cli_error("a prompt or --execute-plan is required"))?;
            let prompt = prepare_model_content(&runtime, prompt, &attachments).await?;
            let session_id = if resume {
                Some(runtime.latest_session()?.id)
            } else {
                session
            };
            let control = RunControl::default();
            let (outcome, usage_identity) = if stream {
                let mut observer = TerminalStreamObserver::new(StreamTarget::Stderr);
                let mut usage_observer = UsageTrackingObserver::new(&mut observer, session_id.as_deref());
                let result = runtime
                    .run_with_mode_with_skills_stream_controlled_content(
                        if plan {
                            AgentRunMode::Plan(PlanDraftTarget::Create)
                        } else {
                            AgentRunMode::Execute
                        },
                        &role,
                        &instructions,
                        &prompt,
                        max_turns,
                        session_id.as_deref(),
                        &skills,
                        &[],
                        false,
                        &mut usage_observer,
                        &control,
                    )
                    .await;
                let identity = usage_observer.into_identity();
                observer.finish_line()?;
                (result, identity)
            } else {
                let mut observer = SilentStreamObserver;
                let mut usage_observer = UsageTrackingObserver::new(&mut observer, session_id.as_deref());
                let result = runtime
                    .run_with_mode_with_skills_stream_controlled_content(
                        if plan {
                            AgentRunMode::Plan(PlanDraftTarget::Create)
                        } else {
                            AgentRunMode::Execute
                        },
                        &role,
                        &instructions,
                        &prompt,
                        max_turns,
                        session_id.as_deref(),
                        &skills,
                        &[],
                        false,
                        &mut usage_observer,
                        &control,
                    )
                    .await;
                (result, usage_observer.into_identity())
            };
            let outcome = match outcome {
                Ok(outcome) => outcome,
                Err(error) => {
                    print_embedded_observed_usage(&runtime, usage_identity.as_ref(), RunUsageScope::Run, StreamTarget::Stderr);
                    return Err(error.into());
                }
            };
            let result = match outcome {
                AgentRunOutcome::Completed { result } => result,
                AgentRunOutcome::Cancelled { .. } => {
                    print_embedded_observed_usage(&runtime, usage_identity.as_ref(), RunUsageScope::Run, StreamTarget::Stderr);
                    return Err(cli_error("run was cancelled before completion").into());
                }
            };
            runtime.drain_subagents().await?;
            deferred_run_response = Some(DeferredRunResponse::new(&runtime, &result, &result.output)?);
        }
        Command::Worktree(_) => return Err("worktree dispatch must finish before runtime startup".into()),
        Command::Echo { message } => {
            let result = runtime.echo(&message).await?;
            println!("{}", String::from_utf8_lossy(&result.bytes));
        }
        Command::Tui { session, resume } if interactive_tui => {
            let themes = ThemeLibrary::load_for_config(&config_path)?;
            let router = prompt_router
                .clone()
                .ok_or_else(|| cli_error("interactive prompt router is unavailable"))?;
            let host = Arc::new(tui_host::EmbeddedInteractiveHost::new(
                Arc::clone(&runtime),
                themes,
                router,
                tui_approvals
                    .clone()
                    .ok_or_else(|| cli_error("interactive approvals are unavailable"))?,
            ));
            run_tui(
                host,
                TuiOptions {
                        dictation: crate::dictation::local_port(),
                    bootstrap: BootstrapRequest {
                        session_id: session,
                        resume_latest: resume,
                    },
                    screen_mode,
                    allow_native_clipboard: !cli.desktop_worker_auth,
                    background_notice: Some(default_update_notice_provider()),
                    lifecycle: herdr.clone().map(|reporter| reporter as Arc<dyn colossus_tui::InteractiveLifecycleObserver>),
                },
            )
            .await?;
        }
        Command::Tui { session, resume } => {
            let themes = ThemeLibrary::load_for_config(&config_path)?;
            line_runner(&runtime, session, resume, configured_approval, &themes, herdr.as_deref()).await?
        }
        Command::Worker(WorkerCommand {
            once,
            shutdown: false,
            status: false,
            ..
        }) => {
            let recovered = runtime.workflows().recover_interrupted()?;
            let drained = runtime.workflows().drain().await?;
            let projections = runtime.drain_projections()?;
            let subagents = runtime.drain_subagents().await?;
            deferred_run_response = Some(DeferredRunResponse::json(json!({
                "once": once,
                "recovered": recovered,
                "projections": projections,
                "drained": drained,
                "subagents": subagents,
            })));
        }
        Command::Worker(WorkerCommand { shutdown: true, .. }) => {
            unreachable!("handled before runtime construction")
        }
        Command::Worker(WorkerCommand { status: true, .. }) => {
            unreachable!("handled before runtime construction")
        }
        Command::SandboxHelper => unreachable!("handled before runtime construction"),
            }
            Ok::<_, Box<dyn Error>>(deferred_run_response)
        })
        .await;
    // A final run/worker result is rendered only after the dedicated browser's
    // retained process, egress and installation obligations are acknowledged.
    #[cfg(target_os = "linux")]
    let command_result = if let Some(owner) = browser.as_ref()
        && let Err(cleanup) = owner.shutdown().await
    {
        Err(match command_result {
            Ok(_) => Box::new(cleanup) as Box<dyn Error>,
            Err(command) => {
                format!("{command}; bundled browser cleanup remains unacknowledged: {cleanup}")
                    .into()
            }
        })
    } else {
        command_result
    };
    runtime.stop_computer_sessions();
    let command_result = match runtime.drain_computer_sessions().await {
        Ok(()) => command_result,
        Err(cleanup) => Err(match command_result {
            Ok(_) => format!("computer cleanup remains unacknowledged: {cleanup}").into(),
            Err(command) => {
                format!("{command}; computer cleanup remains unacknowledged: {cleanup}").into()
            }
        }),
    };
    finalize_runtime_command(
        command_result,
        || runtime.checkpoint(),
        |output| {
            if let Some(output) = output {
                output.render()?;
            }
            Ok(())
        },
    )
}

#[cfg(windows)]
fn optional_computer_host<T>(
    candidate: Result<T, colossus_ports::ComputerDriverError>,
) -> Result<Option<T>, colossus_ports::ComputerDriverError> {
    // The native constructor proves the executable/context first. Only the ordinary
    // interactive desktop prerequisite is optional; trust failures remain fatal.
    match candidate {
        Ok(host) => Ok(Some(host)),
        Err(colossus_ports::ComputerDriverError::Unavailable) => Ok(None),
        Err(error) => Err(error),
    }
}

fn runtime_open_error(error: colossus_runtime::RuntimeError) -> Box<dyn Error> {
    if matches!(
        error,
        colossus_runtime::RuntimeError::Store(colossus_ports::StoreError::WriterLeaseHeld)
    ) {
        Box::new(cli_error("runtime writer lease is already held"))
    } else {
        Box::new(error)
    }
}

fn worker_open_error(error: colossus_worker::WorkerError) -> Box<dyn Error> {
    if matches!(
        error,
        colossus_worker::WorkerError::Runtime(colossus_runtime::RuntimeError::Store(
            colossus_ports::StoreError::WriterLeaseHeld
        )) | colossus_worker::WorkerError::Store(colossus_ports::StoreError::WriterLeaseHeld)
    ) {
        Box::new(cli_error("runtime writer lease is already held"))
    } else {
        Box::new(error)
    }
}

#[cfg(all(test, windows))]
mod computer_host_tests {
    use super::optional_computer_host;
    use colossus_ports::ComputerDriverError;

    #[test]
    fn optional_computer_host_preserves_other_cli_work_only_for_unavailable_desktop() {
        assert_eq!(optional_computer_host(Ok(7)), Ok(Some(7)));
        assert_eq!(
            optional_computer_host::<()>(Err(ComputerDriverError::Unavailable)),
            Ok(None)
        );
        for failure in [
            ComputerDriverError::Denied,
            ComputerDriverError::InvalidInput,
            ComputerDriverError::Failed,
            ComputerDriverError::Busy,
            ComputerDriverError::Stale,
            ComputerDriverError::OutcomeUnknown,
        ] {
            assert_eq!(optional_computer_host::<()>(Err(failure)), Err(failure));
        }
    }
}
