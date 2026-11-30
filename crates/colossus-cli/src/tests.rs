use super::*;
use std::collections::BTreeSet;

#[path = "terminal_command_tests.rs"]
mod terminal_commands;

#[path = "dev_credentials_tests.rs"]
mod development_credentials;

#[path = "worker_codex_auth_tests.rs"]
mod worker_codex_auth;

#[path = "cloud_command_tests.rs"]
mod cloud_commands;

struct PrivateTempDir {
    #[cfg(windows)]
    path: PathBuf,
    #[cfg(not(windows))]
    directory: tempfile::TempDir,
}

impl PrivateTempDir {
    fn path(&self) -> &Path {
        #[cfg(windows)]
        {
            &self.path
        }
        #[cfg(not(windows))]
        {
            self.directory.path()
        }
    }
}

#[cfg(windows)]
impl Drop for PrivateTempDir {
    fn drop(&mut self) {
        let parent = fs::canonicalize(current_user_profile()).expect("canonical Windows profile");
        assert_eq!(self.path.parent(), Some(parent.as_path()));
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn private_tempdir() -> PrivateTempDir {
    #[cfg(windows)]
    {
        let parent = fs::canonicalize(current_user_profile()).expect("canonical Windows profile");
        let path = parent.join(format!("ColossusCliTest-{}", uuid::Uuid::now_v7()));
        colossus_windows_native::create_private_directory(&path).expect("private test directory");
        PrivateTempDir { path }
    }

    #[cfg(not(windows))]
    {
        let directory = {
            let directory = tempfile::tempdir().expect("private temporary directory");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;

                fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o700))
                    .expect("private temporary directory permissions");
            }
            directory
        };
        PrivateTempDir { directory }
    }
}

#[cfg(windows)]
fn current_user_profile() -> PathBuf {
    let (account, _) = current_windows_user();
    let user_name = account
        .rsplit('\\')
        .next()
        .filter(|value| !value.is_empty())
        .expect("current Windows account name");
    let system_drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_owned());
    let users_root = PathBuf::from(format!("{system_drive}\\Users"));
    for entry in fs::read_dir(&users_root).expect("Windows users directory") {
        let entry = entry.expect("Windows user profile entry");
        if entry
            .file_name()
            .to_string_lossy()
            .eq_ignore_ascii_case(user_name)
        {
            return entry.path();
        }
    }
    panic!("Windows user profile not found for {account}");
}

#[cfg(windows)]
fn current_windows_user() -> (String, String) {
    let output = std::process::Command::new("whoami.exe")
        .args(["/user", "/fo", "csv", "/nh"])
        .output()
        .expect("query current Windows user SID");
    assert!(
        output.status.success(),
        "failed to query current Windows user SID\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("Windows user SID output is UTF-8");
    let mut columns = stdout.split(',');
    let account = columns
        .next()
        .map(|value| value.trim().trim_matches('"').to_owned())
        .filter(|value| !value.is_empty())
        .expect("Windows account in whoami output");
    let sid_tail = columns
        .next()
        .and_then(|value| value.trim().trim_matches('"').strip_prefix("S-"))
        .expect("Windows user SID in whoami output");
    assert!(
        sid_tail
            .chars()
            .all(|character| character.is_ascii_digit() || character == '-'),
        "unexpected Windows user SID: S-{sid_tail}"
    );
    (account, format!("S-{sid_tail}"))
}

#[test]
fn sandbox_helper_is_detected_before_the_async_runtime_starts() {
    assert!(sandbox_helper_requested(
        ["colossus", "__sandbox-helper"]
            .into_iter()
            .map(std::ffi::OsString::from)
    ));
    assert!(!sandbox_helper_requested(
        ["colossus", "sandbox", "doctor"]
            .into_iter()
            .map(std::ffi::OsString::from)
    ));
    assert!(sandbox_protection_probe_requested(
        ["colossus", "__sandbox-protection-probe"]
            .into_iter()
            .map(std::ffi::OsString::from)
    ));
    assert!(!sandbox_protection_probe_requested(
        ["colossus", "sandbox", "doctor"]
            .into_iter()
            .map(std::ffi::OsString::from)
    ));
}

#[test]
fn runtime_command_finalization_checkpoints_before_deferred_output() {
    let order = Arc::new(Mutex::new(Vec::new()));
    let checkpoint_order = Arc::clone(&order);
    let render_order = Arc::clone(&order);

    finalize_runtime_command(
        Ok("deferred output"),
        move || {
            checkpoint_order.lock().expect("order").push("checkpoint");
            Ok(())
        },
        move |output| {
            assert_eq!(output, "deferred output");
            render_order.lock().expect("order").push("render");
            Ok(())
        },
    )
    .expect("finalization");

    assert_eq!(
        order.lock().expect("order").as_slice(),
        ["checkpoint", "render"]
    );
}

#[test]
fn runtime_command_finalization_checkpoints_after_command_failure() {
    let checkpointed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let checkpointed_by_closure = Arc::clone(&checkpointed);
    let command: Result<(), Box<dyn Error>> = Err(Box::new(cli_error("command failed")));

    let error = finalize_runtime_command(
        command,
        move || {
            checkpointed_by_closure.store(true, std::sync::atomic::Ordering::SeqCst);
            Err(colossus_runtime::RuntimeError::Config(
                "checkpoint failed".into(),
            ))
        },
        |_| panic!("failed command must not render deferred output"),
    )
    .expect_err("combined error");

    assert!(checkpointed.load(std::sync::atomic::Ordering::SeqCst));
    assert!(error.to_string().contains("command failed"));
    assert!(error.to_string().contains("checkpoint also failed"));
}

#[test]
fn codex_login_supports_browser_and_device_code_flows() {
    let browser = Cli::try_parse_from(["colossus", "codex", "login"]).expect("browser login");
    assert!(matches!(
        browser.command,
        Command::Codex(CodexCommand {
            command: CodexAction::Login { device_code: false },
            ..
        })
    ));

    let device = Cli::try_parse_from([
        "colossus",
        "codex",
        "--codex-bin",
        "/opt/codex",
        "login",
        "--device-code",
    ])
    .expect("device login");
    assert!(matches!(
        device.command,
        Command::Codex(CodexCommand {
            codex_bin,
            command: CodexAction::Login { device_code: true },
        }) if codex_bin == Path::new("/opt/codex")
    ));
}

#[test]
fn update_check_is_a_standalone_command() {
    let cli = Cli::try_parse_from(["colossus", "update", "check"]).expect("update check");
    assert!(matches!(
        cli.command,
        Command::Update(UpdateCommand {
            command: Some(UpdateAction::Check),
            version: None,
        })
    ));
}

#[test]
fn update_defaults_to_apply_and_accepts_one_exact_version() {
    let latest = Cli::try_parse_from(["colossus", "update"]).expect("latest update");
    assert!(matches!(
        latest.command,
        Command::Update(UpdateCommand {
            command: None,
            version: None,
        })
    ));
    let exact =
        Cli::try_parse_from(["colossus", "update", "--version", "v0.10.9"]).expect("exact update");
    assert!(matches!(
        exact.command,
        Command::Update(UpdateCommand {
            command: None,
            version: Some(ref version),
        }) if version == "v0.10.9"
    ));
    assert!(Cli::try_parse_from(["colossus", "update", "check", "--version", "v0.10.9"]).is_err());
}

#[test]
fn embedded_fallback_requires_an_absent_worker_not_a_busy_worker() {
    assert!(worker_probe_allows_embedded_fallback(
        &colossus_worker::WorkerError::Unavailable("worker-endpoint".into()),
        false,
    ));
    assert!(!worker_probe_allows_embedded_fallback(
        &colossus_worker::WorkerError::Busy("worker-endpoint".into()),
        false,
    ));
    assert!(!worker_probe_allows_embedded_fallback(
        &colossus_worker::WorkerError::Unavailable("worker-endpoint".into()),
        true,
    ));
}

fn session_summary(id: &str) -> SessionSummary {
    SessionSummary {
        id: id.into(),
        title: Some("Test session".into()),
        created_at: "2026-07-15T00:00:00Z".into(),
        updated_at: "2026-07-15T00:00:00Z".into(),
        message_count: 1,
        last_run_id: None,
        last_user_preview: None,
    }
}

#[test]
fn transient_activity_refresh_preserves_semantic_suffix() {
    assert_eq!(
        activity_line_at("[activity] waiting elapsed=1.00s", 2.5),
        "[activity] waiting elapsed=2.50s"
    );
    assert_eq!(
        activity_line_at(
            "[activity] tool=filesystem.read elapsed=0.25s arguments={}",
            3.75,
        ),
        "[activity] tool=filesystem.read elapsed=3.75s arguments={}"
    );
    assert_eq!(
        activity_line_at("[activity] waiting", 1.0),
        "[activity] waiting elapsed=1.00s"
    );
    assert_eq!(
        activity_elapsed(&RunEvent::ToolStarted {
            turn: 1,
            call: ToolCall {
                call_id: "call-ask".into(),
                name: "user.ask".into(),
                arguments: json!({"question": "What should I remember?"}),
            },
            elapsed_seconds: 0.5,
        }),
        None,
        "interactive input must not keep a transient activity repaint alive"
    );
}

#[test]
fn structured_output_is_human_for_terminals_and_json_for_automation() {
    let value = json!([
        {"name": "filesystem.read", "status": "ready"},
        {"name": "filesystem.search", "status": "ready"}
    ]);
    let redirected = render_structured_output(
        &value,
        OutputMode::Auto,
        false,
        80,
        TerminalPreferences::default(),
    )
    .expect("redirected output");
    assert_eq!(
        serde_json::from_str::<Value>(&redirected).expect("json"),
        value
    );

    let terminal = render_structured_output(
        &value,
        OutputMode::Auto,
        true,
        80,
        TerminalPreferences::default(),
    )
    .expect("terminal output");
    assert!(terminal.contains("Name"));
    assert!(terminal.contains("filesystem.read"));
    assert!(terminal.contains('┌'));

    let explicit_json = render_structured_output(
        &value,
        OutputMode::Json,
        true,
        80,
        TerminalPreferences::default(),
    )
    .expect("explicit json");
    assert_eq!(
        serde_json::from_str::<Value>(&explicit_json).expect("json"),
        value
    );
}

#[test]
fn danger_full_access_warning_is_not_suppressed_for_non_terminal_invocations() {
    let report = SecurityPostureReport {
        findings: vec![SecurityPostureFinding {
            code: "sandbox.danger_full_access".into(),
            severity: SecurityPostureSeverity::Warning,
            summary: "full access".into(),
            remediation: "select isolation".into(),
        }],
    };
    assert!(should_emit_security_posture_warning(&report, false));

    let plaintext_only = SecurityPostureReport {
        findings: vec![SecurityPostureFinding {
            code: "storage.plaintext".into(),
            severity: SecurityPostureSeverity::Warning,
            summary: "plaintext".into(),
            remediation: "enable encryption".into(),
        }],
    };
    assert!(!should_emit_security_posture_warning(
        &plaintext_only,
        false
    ));
    assert!(should_emit_security_posture_warning(&plaintext_only, true));
}

#[test]
fn run_output_keeps_private_metadata_for_automation_and_renders_human_text() {
    let value = json!({
        "run_id": "run-private-metadata",
        "session_id": "session-private-metadata",
        "model": "provider/private-model",
        "output": "## Ready\n\n- response only",
        "event_count": 35,
        "elapsed_seconds": 13.5
    });
    let terminal = render_run_output(
        &value,
        value["output"].as_str().expect("response"),
        None,
        OutputMode::Auto,
        true,
        80,
        TerminalPreferences::default(),
    )
    .expect("terminal run output");
    assert!(terminal.contains("Ready"));
    assert!(terminal.contains("response only"));
    for metadata in [
        "Agent response",
        "Run id",
        "Session id",
        "private-model",
        "Event count",
        "Elapsed seconds",
    ] {
        assert!(!terminal.contains(metadata), "{metadata}: {terminal}");
    }

    let explicit_human = render_run_output(
        &value,
        value["output"].as_str().expect("response"),
        None,
        OutputMode::Human,
        false,
        80,
        TerminalPreferences::default(),
    )
    .expect("explicit human run output");
    assert!(explicit_human.contains("response only"));
    assert!(!explicit_human.contains("run-private-metadata"));

    for (mode, terminal) in [(OutputMode::Auto, false), (OutputMode::Json, true)] {
        let structured = render_run_output(
            &value,
            value["output"].as_str().expect("response"),
            None,
            mode,
            terminal,
            80,
            TerminalPreferences::default(),
        )
        .expect("structured run output");
        assert_eq!(
            serde_json::from_str::<Value>(&structured).expect("run JSON"),
            value
        );
    }
}

#[test]
fn terminal_completion_catalog_includes_commands_and_discovered_skills() {
    let themes = ThemeLibrary::default();
    let values = terminal_completion_values(
        &[
            "colossus/coding".into(),
            "dev.example.review/repo-review".into(),
        ],
        &themes,
    );
    assert!(values.contains(&"/help".into()));
    assert!(values.contains(&"/tui prefs".into()));
    assert!(values.contains(&"/workflow status".into()));
    assert!(values.contains(&"/workflow schedule list".into()));
    assert!(values.contains(&"/workflow schedule tick".into()));
    assert!(values.contains(&"/workflow webhook list".into()));
    assert!(values.contains(&"/workflow subscription list".into()));
    assert!(values.contains(&"/theme hacker".into()));
    assert!(values.contains(&"/theme preview high_contrast".into()));
    assert!(values.contains(&"@colossus/coding".into()));
    assert!(values.contains(&"@dev.example.review/repo-review".into()));

    let (prompt, skills) = resolve_skill_mentions(
        "@colossus/coding @dev.example.review/repo-review Review this repository",
        &[
            "colossus/coding".into(),
            "dev.example.review/repo-review".into(),
        ],
    );
    assert_eq!(prompt, "Review this repository");
    assert_eq!(
        skills,
        vec!["colossus/coding", "dev.example.review/repo-review"]
    );
    let (prompt, skills) = resolve_skill_mentions(
        "@repo-review hello",
        &["dev.example.review/repo-review".into()],
    );
    assert_eq!(prompt, "@repo-review hello");
    assert!(skills.is_empty());
}

#[test]
fn development_config_init_clones_settings_and_isolates_storage() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let source = directory.path().join("config.yaml");
    let destination = directory.path().join("config.dev.yaml");
    let mut source_config = RuntimeConfig::offline_template(directory.path().join("state.redb"));
    source_config.agent.max_turns = 7;
    fs::write(
        &source,
        source_config.to_yaml().expect("source configuration YAML"),
    )
    .expect("source configuration");

    init_config(&destination, true, Some(&source), None, None, None)
        .expect("development configuration");
    let development = RuntimeConfig::from_path(&destination).expect("strict development config");
    assert_eq!(development.agent.max_turns, 7);
    assert_eq!(
        development.storage.path,
        directory.path().join("state.dev.redb")
    );
    assert_eq!(
        development.storage.adapter,
        colossus_runtime::StorageAdapter::Redb
    );
    assert!(development.storage.postgres.is_none());
    assert!(matches!(
        development.storage.keys,
        colossus_runtime::KeyConfig::None
    ));
    assert!(init_config(&destination, true, Some(&source), None, None, None,).is_err());
}

#[test]
fn development_init_preserves_sparse_source_origin_and_applies_only_explicit_overrides() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let source = directory.path().join("source.yaml");
    let source_helper =
        serde_json::to_string(&directory.path().join("source-helper").display().to_string())
            .expect("helper YAML path");
    let source_root =
        serde_json::to_string(&directory.path().join("source-root").display().to_string())
            .expect("root YAML path");
    let source_tool =
        serde_json::to_string(&directory.path().join("source-tool").display().to_string())
            .expect("tool YAML path");
    fs::write(
        &source,
        format!(
            r#"schemaVersion: 3
storage:
  path: source.redb
access:
  profile: minimal
  tools:
    exclude:
      - echo
context:
  preserveRecentMessages: 3
sandbox:
  backend: danger_full_access
  profile: custom-safe
  acknowledgeDangerFullAccess: true
  helperPath: {source_helper}
  filesystem:
    - root: {source_root}
      mode: write
  executables:
    - {source_tool}
  environment:
    - SOURCE_TOKEN
  networkDestinations:
    - https://source.example
  timeoutMs: 45000
"#
        ),
    )
    .expect("sparse source configuration");

    let preserved_path = directory.path().join("preserved.yaml");
    init_config(&preserved_path, true, Some(&source), None, None, None)
        .expect("preserved sparse development configuration");
    let preserved_source: Value =
        serde_saphyr::from_str(&fs::read_to_string(&preserved_path).expect("preserved YAML"))
            .expect("preserved source document");
    assert_eq!(preserved_source["access"]["profile"], "minimal");
    assert_eq!(preserved_source["access"]["tools"]["exclude"][0], "echo");
    assert_eq!(preserved_source["context"]["preserveRecentMessages"], 3);
    assert_eq!(preserved_source["sandbox"]["backend"], "danger_full_access");
    assert_eq!(preserved_source["sandbox"]["profile"], "custom-safe");
    assert!(preserved_source.get("policy").is_none());
    assert_eq!(
        preserved_source["storage"]["path"],
        directory
            .path()
            .join("state.dev.redb")
            .display()
            .to_string()
    );

    let overridden_path = directory.path().join("overridden.yaml");
    init_config(
        &overridden_path,
        true,
        Some(&source),
        Some(AccessProfile::Development),
        Some(SandboxProfile::WorkspaceDevelopment),
        Some(StorageKeys::None),
    )
    .expect("explicitly overridden development configuration");
    let overridden_source: Value =
        serde_saphyr::from_str(&fs::read_to_string(&overridden_path).expect("overridden YAML"))
            .expect("overridden source document");
    assert_eq!(overridden_source["access"]["profile"], "development");
    assert_eq!(overridden_source["access"]["tools"]["exclude"][0], "echo");
    assert_eq!(
        overridden_source["sandbox"]["backend"],
        colossus_runtime::SandboxConfig::platform_isolating().backend
    );
    assert_eq!(
        overridden_source["sandbox"]["profile"],
        "workspace-development"
    );
    assert!(
        overridden_source["sandbox"]
            .get("acknowledgeDangerFullAccess")
            .is_none()
    );
    assert_eq!(
        overridden_source["sandbox"]
            .as_object()
            .expect("sandbox mapping")
            .keys()
            .map(String::as_str)
            .collect::<BTreeSet<_>>(),
        BTreeSet::from(["backend", "profile"])
    );
    let overridden = RuntimeConfig::from_path(&overridden_path).expect("overridden config");
    let mut expected = colossus_runtime::SandboxConfig::platform_isolating();
    expected.profile = "workspace-development".into();
    assert_eq!(overridden.sandbox.backend, expected.backend);
    assert_eq!(overridden.sandbox.profile, expected.profile);
    assert_eq!(overridden.sandbox.helper_path, expected.helper_path);
    assert_eq!(overridden.sandbox.filesystem, expected.filesystem);
    assert_eq!(overridden.sandbox.executables, expected.executables);
    assert_eq!(overridden.sandbox.environment, expected.environment);
    assert_eq!(
        overridden.sandbox.network_destinations,
        expected.network_destinations
    );
    assert_eq!(overridden.sandbox.timeout_ms, expected.timeout_ms);
    assert_eq!(overridden_source["storage"]["keys"]["kind"], "none");
}

#[test]
fn development_init_preserves_encrypted_protection_with_fresh_storage_identity() {
    let directory = tempfile::tempdir().expect("temporary directory");

    let platform_source = directory.path().join("platform-source.yaml");
    fs::write(
        &platform_source,
        r#"schemaVersion: 3
storage:
  path: source.redb
  keys:
    kind: platform
    service: example.service
    journal_key_id: source-journal
    signing_key_id: source-signing
"#,
    )
    .expect("platform source");
    let platform_destination = directory.path().join("platform-development.yaml");
    init_config(
        &platform_destination,
        true,
        Some(&platform_source),
        None,
        None,
        None,
    )
    .expect("platform development configuration");
    let platform = RuntimeConfig::from_path(&platform_destination).expect("platform config");
    match platform.storage.keys {
        colossus_runtime::KeyConfig::Platform {
            service,
            journal_key_id,
            signing_key_id,
        } => {
            assert_eq!(service, "example.service");
            assert_ne!(journal_key_id, "source-journal");
            assert_ne!(signing_key_id, "source-signing");
        }
        other => panic!("expected platform storage keys, got {other:?}"),
    }

    let environment_source = directory.path().join("environment-source.yaml");
    fs::write(
        &environment_source,
        r#"schemaVersion: 3
storage:
  path: source.redb
  keys:
    kind: environment
    journal_variable: SOURCE_JOURNAL_KEY
    journal_key_id: source-journal
    signing_variable: SOURCE_SIGNING_KEY
    anchor_path: source-anchor.json
"#,
    )
    .expect("environment source");
    let environment_destination = directory.path().join("environment-development.yaml");
    init_config(
        &environment_destination,
        true,
        Some(&environment_source),
        None,
        None,
        None,
    )
    .expect("environment development configuration");
    let environment =
        RuntimeConfig::from_path(&environment_destination).expect("environment config");
    match environment.storage.keys {
        colossus_runtime::KeyConfig::Environment {
            journal_variable,
            journal_key_id,
            signing_variable,
            anchor_path,
        } => {
            assert_eq!(journal_variable, "SOURCE_JOURNAL_KEY");
            assert_eq!(signing_variable, "SOURCE_SIGNING_KEY");
            assert_ne!(journal_key_id, "source-journal");
            assert_eq!(anchor_path, directory.path().join("secure-anchor.dev.json"));
        }
        other => panic!("expected environment storage keys, got {other:?}"),
    }

    fs::write(directory.path().join("secure-anchor.dev.json"), "occupied")
        .expect("orphan target anchor");
    let rejected_destination = directory.path().join("environment-collision.yaml");
    let error = init_config(
        &rejected_destination,
        true,
        Some(&environment_source),
        None,
        None,
        None,
    )
    .expect_err("inherited environment protection must reject an orphan target anchor");
    assert!(error.to_string().contains("state or anchor already exists"));
    assert!(!rejected_destination.exists());
}

#[test]
fn config_init_from_requires_development_mode() {
    let error = Cli::try_parse_from([
        "colossus",
        "config",
        "init",
        "--from",
        ".colossus/config.yaml",
    ])
    .err()
    .expect("--from without --development must fail");
    assert_eq!(
        error.kind(),
        clap::error::ErrorKind::MissingRequiredArgument
    );
}

#[test]
fn plugin_install_accepts_one_oci_reference_without_registry_flags() {
    assert!(matches!(
        Cli::try_parse_from([
            "colossus",
            "plugin",
            "install",
            "oci://ghcr.io/obscuritylabs/colossus-plugin-outlook-classic:v1",
        ])
        .expect("singular plugin alias")
        .command,
        Command::Plugins(_)
    ));
    let parsed = Cli::try_parse_from([
        "colossus", "plugins", "install",
        "oci://ghcr.io/obscuritylabs/colossus-plugin-outlook-classic:0.1.0-alpha.3.ci.3.1-windows-amd64",
    ]).expect("OCI install syntax");
    let Command::Plugins(PluginsCommand { command: action }) = parsed.command else {
        panic!("plugin install command");
    };
    let request = action.request().expect("typed request");
    assert!(matches!(request,
        colossus_contracts::PluginManagementRequest::Install {
            source: colossus_contracts::PluginInstallSource::Reference { registry, reference },
            trust_profile,
        } if registry.is_empty()
            && reference == "ghcr.io/obscuritylabs/colossus-plugin-outlook-classic:0.1.0-alpha.3.ci.3.1-windows-amd64"
            && trust_profile == "default"
    ));
    let invalid = Cli::try_parse_from([
        "colossus",
        "plugins",
        "install",
        "https://ghcr.io/example/plugin:v1",
    ])
    .expect("a positional string is parsed before request validation");
    let Command::Plugins(PluginsCommand { command: action }) = invalid.command else {
        panic!("plugin install command");
    };
    assert!(action.request().is_err());
}

#[test]
fn plugin_add_translates_local_and_oci_sources_to_shared_orchestration() {
    use colossus_contracts::{PluginInstallSource as Source, PluginManagementRequest as Request};
    for (input, expected) in [
        (
            ".agents/plugins/review",
            Source::Directory {
                path: ".agents/plugins/review".into(),
            },
        ),
        (
            "oci://registry.example/team/review:v1",
            Source::Reference {
                registry: String::new(),
                reference: "registry.example/team/review:v1".into(),
            },
        ),
    ] {
        let cli = Cli::try_parse_from(["colossus", "plugins", "add", input]).expect("syntax");
        let Command::Plugins(command) = cli.command else {
            panic!("plugins command");
        };
        assert_eq!(
            command.command.request().expect("request"),
            Request::Add {
                source: expected,
                trust_profile: "default".into()
            }
        );
    }
}

#[test]
fn config_init_local_conflicts_with_an_explicit_config() {
    let parsed = Cli::try_parse_from([
        "colossus",
        "--config",
        "custom.yaml",
        "config",
        "init",
        "--local",
    ])
    .expect("Clap must parse global and nested arguments without panicking");
    let Command::Config(ConfigCommand {
        command: ConfigAction::Init { local, .. },
    }) = parsed.command
    else {
        panic!("config init command");
    };
    let error = validate_config_init_scope(parsed.config.as_deref(), local)
        .expect_err("local and explicit config must conflict");
    assert!(error.to_string().contains("cannot be combined"));
}

#[test]
fn config_selection_uses_explicit_workspace_global_precedence_without_fallback() {
    let temporary = private_tempdir();
    let root = temporary.path().canonicalize().expect("canonical root");
    let workspace = root.join("workspace");
    fs::create_dir(&workspace).expect("workspace");
    let home = ColossusHome::ensure_at(root.join("home")).expect("home");

    assert!(select_config(None, &workspace, &home).is_err());
    fs::write(home.config_path(), "global").expect("global config");
    let global = select_config(None, &workspace, &home).expect("global selection");
    assert_eq!(global.source, ConfigSource::Global);
    assert_eq!(global.path, home.config_path());

    let local_path = workspace.join(".colossus/config.yaml");
    fs::create_dir_all(local_path.parent().expect("local parent")).expect("local parent");
    fs::write(&local_path, "malformed higher-priority config").expect("local config");
    let local = select_config(None, &workspace, &home).expect("local selection");
    assert_eq!(local.source, ConfigSource::Workspace);
    assert_eq!(local.path, local_path);
    assert!(load_selected_config(&local, &workspace, &home).is_err());

    let explicit = select_config(Some(Path::new("missing.yaml")), &workspace, &home)
        .expect("explicit selection");
    assert_eq!(explicit.source, ConfigSource::Explicit);
    assert_eq!(explicit.path, workspace.join("missing.yaml"));
    assert!(RuntimeConfig::from_path(&explicit.path).is_err());
}

#[cfg(unix)]
#[test]
fn automatic_local_config_rejects_linked_file_and_parent_without_global_fallback() {
    use std::os::unix::fs::symlink;

    let temporary = private_tempdir();
    let root = temporary.path().canonicalize().expect("canonical root");
    let workspace = root.join("workspace");
    let outside = root.join("outside");
    fs::create_dir(&workspace).expect("workspace");
    fs::create_dir(&outside).expect("outside");
    let home = ColossusHome::ensure_at(root.join("home")).expect("home");
    fs::write(home.config_path(), "global").expect("global config");
    fs::create_dir(workspace.join(".colossus")).expect("local directory");
    fs::write(outside.join("config.yaml"), "outside").expect("outside config");
    symlink(
        outside.join("config.yaml"),
        workspace.join(".colossus/config.yaml"),
    )
    .expect("config link");
    assert!(select_config(None, &workspace, &home).is_err());

    fs::remove_file(workspace.join(".colossus/config.yaml")).expect("remove config link");
    fs::remove_dir(workspace.join(".colossus")).expect("remove local directory");
    symlink(&outside, workspace.join(".colossus")).expect("directory link");
    assert!(select_config(None, &workspace, &home).is_err());
}

#[cfg(unix)]
#[test]
fn automatic_local_config_rejects_fifo_without_global_fallback() {
    let temporary = private_tempdir();
    let root = temporary.path().canonicalize().expect("canonical root");
    let workspace = root.join("workspace");
    fs::create_dir(&workspace).expect("workspace");
    fs::create_dir(workspace.join(".colossus")).expect("local directory");
    let home = ColossusHome::ensure_at(root.join("home")).expect("home");
    fs::write(home.config_path(), "global").expect("global config");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(workspace.join(".colossus/config.yaml"))
            .status()
            .expect("run mkfifo")
            .success()
    );

    assert!(select_config(None, &workspace, &home).is_err());

    fs::remove_file(workspace.join(".colossus/config.yaml")).expect("remove local FIFO");
    fs::remove_file(home.config_path()).expect("remove global config");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(home.config_path())
            .status()
            .expect("run mkfifo")
            .success()
    );
    assert!(select_config(None, &workspace, &home).is_err());
}

#[test]
fn default_and_local_config_init_select_the_expected_storage_locations() {
    let temporary = private_tempdir();
    let root = temporary.path().canonicalize().expect("canonical root");
    let workspace = root.join("workspace");
    fs::create_dir(&workspace).expect("workspace");
    let home = ColossusHome::ensure_at(root.join("home")).expect("home");
    let identity = detect_workspace_identity(&workspace).expect("workspace identity");
    let home_workspace = home
        .workspace_surface_dir(
            identity.canonical_path(),
            identity.as_ref(),
            HomeSurface::Cli,
        )
        .expect("home workspace");

    let global_target = config_init_target(None, false, &workspace, &home, &home_workspace, false);
    init_config_at(&global_target, false, None, None, None, None).expect("global init");
    let global_source: Value = serde_saphyr::from_str(
        &fs::read_to_string(home.config_path()).expect("global source YAML"),
    )
    .expect("global source document");
    assert_eq!(
        fs::read_to_string(home.config_path()).expect("global source text"),
        "schemaVersion: 3\nstorage:\n  location: home_workspace\n  path: state.redb\n"
    );
    let global_root = global_source.as_object().expect("global source mapping");
    assert_eq!(
        global_root
            .keys()
            .map(String::as_str)
            .collect::<BTreeSet<_>>(),
        BTreeSet::from(["schemaVersion", "storage"])
    );
    assert_eq!(global_source["storage"]["location"], "home_workspace");
    assert_eq!(global_source["storage"]["path"], "state.redb");
    let global = RuntimeConfig::from_path(home.config_path()).expect("global config");
    assert_eq!(global.access.profile, AccessProfile::AllowAll);
    assert_eq!(global.sandbox.backend, "danger_full_access");
    assert!(global.sandbox.acknowledge_danger_full_access);
    assert_eq!(global.storage.location, StorageLocation::HomeWorkspace);
    assert_eq!(global.storage.path, Path::new("state.redb"));
    let resolved = global
        .resolve_storage_paths(&workspace, &home_workspace)
        .expect("resolved global storage");
    assert_eq!(resolved.storage.path, home_workspace.join("state.redb"));

    let local_target = config_init_target(None, true, &workspace, &home, &home_workspace, false);
    init_config_at(&local_target, false, None, None, None, None).expect("local init");
    let local_source: Value = serde_saphyr::from_str(
        &fs::read_to_string(workspace.join(".colossus/config.yaml")).expect("local source YAML"),
    )
    .expect("local source document");
    assert_eq!(
        fs::read_to_string(workspace.join(".colossus/config.yaml")).expect("local source text"),
        "schemaVersion: 3\nstorage:\n  location: workspace\n  path: .colossus/state.redb\n"
    );
    let local_root = local_source.as_object().expect("local source mapping");
    assert_eq!(
        local_root
            .keys()
            .map(String::as_str)
            .collect::<BTreeSet<_>>(),
        BTreeSet::from(["schemaVersion", "storage"])
    );
    assert_eq!(local_source["storage"]["location"], "workspace");
    assert_eq!(local_source["storage"]["path"], ".colossus/state.redb");
    let local =
        RuntimeConfig::from_path(workspace.join(".colossus/config.yaml")).expect("local config");
    assert_eq!(local.storage.location, StorageLocation::Workspace);
    assert_eq!(local.storage.path, Path::new(".colossus/state.redb"));
}

#[test]
fn global_development_init_replaces_source_storage_with_partition_relative_state() {
    let temporary = private_tempdir();
    let root = temporary.path().canonicalize().expect("canonical root");
    let workspace = root.join("workspace");
    fs::create_dir(&workspace).expect("workspace");
    let home = ColossusHome::ensure_at(root.join("home")).expect("home");
    let identity = detect_workspace_identity(&workspace).expect("workspace identity");
    let home_workspace = home
        .workspace_surface_dir(
            identity.canonical_path(),
            identity.as_ref(),
            HomeSurface::Cli,
        )
        .expect("home workspace");
    let source_path = root.join("source.yaml");
    let mut source = RuntimeConfig::offline_template(root.join("source-state.redb"));
    source.agent.max_turns = 7;
    fs::write(&source_path, source.to_yaml().expect("source YAML")).expect("source config");

    let target = config_init_target(None, false, &workspace, &home, &home_workspace, true);
    init_config_at(&target, true, Some(&source_path), None, None, None)
        .expect("global development init");
    let generated = RuntimeConfig::from_path(home.config_path()).expect("global config");
    assert_eq!(generated.agent.max_turns, 7);
    assert_eq!(generated.storage.location, StorageLocation::HomeWorkspace);
    assert_eq!(generated.storage.path, Path::new("state.dev.redb"));
    assert_ne!(generated.storage.path, source.storage.path);
}

#[test]
fn effective_resolution_metadata_is_credential_free_and_complete() {
    let temporary = private_tempdir();
    let root = temporary.path().canonicalize().expect("canonical root");
    let home = ColossusHome::ensure_at(root.join("home")).expect("home");
    let selection = ConfigSelection {
        path: home.config_path(),
        source: ConfigSource::Global,
    };
    let report = config_resolution_report(
        &selection,
        &home,
        "0123456789abcdef",
        &root.join("state.redb"),
    );
    assert_eq!(report["configSource"], "global");
    assert_eq!(report["configScope"], "global");
    assert_eq!(report["configPath"], json!(home.config_path()));
    assert_eq!(report["colossusHome"], json!(home.root()));
    assert_eq!(report["workspacePartitionId"], "0123456789abcdef");
    assert_eq!(report["statePath"], json!(root.join("state.redb")));
    let encoded = serde_json::to_string(&report).expect("resolution JSON");
    assert!(!encoded.contains("credential"));
    assert!(!encoded.contains("secret"));
}

#[test]
fn development_config_init_refuses_orphaned_state() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let destination = directory.path().join("config.dev.yaml");
    fs::write(directory.path().join("state.dev.redb"), b"orphaned state")
        .expect("orphaned development state");

    let error = init_config(&destination, true, None, None, None, None)
        .expect_err("orphaned state must fail closed");
    assert!(error.to_string().contains("restore the matching config"));
    assert!(!destination.exists());
}

#[cfg(unix)]
#[test]
fn development_config_init_rejects_dangling_state_and_anchor_entries() {
    use std::os::unix::fs::symlink;

    let state_directory = tempfile::tempdir().expect("state directory");
    let state_destination = state_directory.path().join("config.dev.yaml");
    symlink(
        state_directory.path().join("missing-state-target"),
        state_directory.path().join("state.dev.redb"),
    )
    .expect("dangling state link");
    let error = init_config(&state_destination, true, None, None, None, None)
        .expect_err("dangling state entry must fail closed");
    assert!(error.to_string().contains("restore the matching config"));
    assert!(!state_destination.exists());

    let anchor_directory = tempfile::tempdir().expect("anchor directory");
    let source = anchor_directory.path().join("source.yaml");
    fs::write(
        &source,
        r#"schemaVersion: 3
storage:
  path: source.redb
  keys:
    kind: environment
    journal_variable: JOURNAL_KEY
    journal_key_id: source-journal
    signing_variable: SIGNING_KEY
    anchor_path: source-anchor.json
"#,
    )
    .expect("environment source");
    symlink(
        anchor_directory.path().join("missing-anchor-target"),
        anchor_directory.path().join("secure-anchor.dev.tmp"),
    )
    .expect("dangling anchor staging link");
    let anchor_destination = anchor_directory.path().join("config.dev.yaml");
    let error = init_config(&anchor_destination, true, Some(&source), None, None, None)
        .expect_err("dangling anchor staging entry must fail closed");
    assert!(error.to_string().contains("restore the matching config"));
    assert!(!anchor_destination.exists());
}

#[test]
fn config_cli_does_not_offer_a_migration_command() {
    let error = Cli::try_parse_from([
        "colossus",
        "--config",
        ".colossus/config.yaml",
        "config",
        "migrate",
    ])
    .err()
    .expect("pre-1.0 configuration migration must not be exposed");
    assert_eq!(error.kind(), clap::error::ErrorKind::InvalidSubcommand);
}

#[test]
fn config_cli_leaves_default_profiles_implicit_and_accepts_allow_all_spelling() {
    let default =
        Cli::try_parse_from(["colossus", "config", "init"]).expect("default init command");
    let Command::Config(ConfigCommand {
        command:
            ConfigAction::Init {
                access_profile,
                storage_keys,
                ..
            },
    }) = default.command
    else {
        panic!("expected config init");
    };
    assert_eq!(access_profile, None);
    assert_eq!(storage_keys, None);

    let permissive = Cli::try_parse_from([
        "colossus",
        "config",
        "init",
        "--access-profile",
        "allow-all",
    ])
    .expect("allow-all profile");
    let Command::Config(ConfigCommand {
        command: ConfigAction::Init { access_profile, .. },
    }) = permissive.command
    else {
        panic!("expected config init");
    };
    assert_eq!(access_profile, Some(AccessProfile::AllowAll));
}

#[test]
fn config_init_generates_each_storage_key_mode_without_secret_values() {
    for (argument, expected_kind) in [
        ("none", "none"),
        ("platform", "platform"),
        ("environment", "environment"),
    ] {
        let directory = tempfile::tempdir().expect("directory");
        let destination = directory.path().join("config.yaml");
        let mode = match argument {
            "none" => StorageKeys::None,
            "platform" => StorageKeys::Platform,
            "environment" => StorageKeys::Environment,
            _ => unreachable!(),
        };
        init_config(&destination, false, None, None, None, Some(mode)).expect("generated config");
        let generated = RuntimeConfig::from_path(&destination).expect("strict config");
        assert_eq!(
            generated.storage.keys.protection_label(),
            if argument == "none" {
                "plaintext"
            } else {
                "encrypted"
            }
        );
        let yaml = fs::read_to_string(&destination).expect("configuration YAML");
        assert!(yaml.contains(&format!("kind: {expected_kind}")));
        assert!(!yaml.contains("secret:"));
        if argument == "environment" {
            assert!(yaml.contains("COLOSSUS_JOURNAL_KEY"));
            assert!(yaml.contains("COLOSSUS_SIGNING_KEY"));
            assert!(yaml.contains("secure-anchor.json"));
        }
    }
}

#[test]
fn config_init_omits_default_runtime_limits() {
    let directory = tempfile::tempdir().expect("directory");
    let destination = directory.path().join("config.yaml");
    init_config(&destination, false, None, None, None, None).expect("generated config");

    let yaml = fs::read_to_string(&destination).expect("configuration YAML");
    let document: Value = serde_saphyr::from_str(&yaml).expect("configuration value");
    let root = document.as_object().expect("configuration mapping");
    assert!(!root.contains_key("agent"));
    assert!(!root.contains_key("subagents"));

    let generated = RuntimeConfig::from_path(destination).expect("strict config");
    assert_eq!(generated.agent.max_turns, 100);
    assert_eq!(generated.subagents.max_concurrent, 10);
}

#[test]
fn config_init_generates_all_four_access_profiles() {
    for profile in [
        AccessProfile::Minimal,
        AccessProfile::Development,
        AccessProfile::AllowAll,
        AccessProfile::Pinned,
    ] {
        let directory = tempfile::tempdir().expect("temporary directory");
        let destination = directory.path().join("config.yaml");
        init_config(&destination, false, None, Some(profile), None, None)
            .expect("generated config");
        let generated = RuntimeConfig::from_path(&destination).expect("strict config");
        assert_eq!(generated.access.profile, profile);
        assert_eq!(generated.sandbox.profile, "offline-default");
        assert_eq!(generated.sandbox.backend, "danger_full_access");
    }
}

#[test]
fn config_init_accepts_an_explicit_sandbox_profile_override() {
    let parsed = Cli::try_parse_from([
        "colossus",
        "config",
        "init",
        "--sandbox-profile",
        "offline-default",
    ])
    .expect("sandbox profile override");
    let Command::Config(ConfigCommand {
        command: ConfigAction::Init {
            sandbox_profile, ..
        },
    }) = parsed.command
    else {
        panic!("expected config init");
    };
    assert_eq!(sandbox_profile, Some(SandboxProfile::OfflineDefault));

    let directory = tempfile::tempdir().expect("directory");
    let destination = directory.path().join("config.yaml");
    init_config(
        &destination,
        false,
        None,
        None,
        Some(SandboxProfile::OfflineDefault),
        None,
    )
    .expect("generated config");
    let generated = RuntimeConfig::from_path(destination).expect("strict config");
    assert_eq!(generated.sandbox.profile, "offline-default");
    assert_eq!(
        generated.sandbox.backend,
        colossus_runtime::SandboxConfig::platform_isolating().backend
    );
    assert!(!generated.sandbox.acknowledge_danger_full_access);
}

#[test]
fn worker_workspace_mismatch_is_rejected() {
    use colossus_runtime::StorageAdapter;
    let selected = tempfile::tempdir().expect("selected workspace");
    let worker = tempfile::tempdir().expect("worker workspace");
    let status = json!({"workspace": worker.path()});
    let error = validate_selected_worker(&status, selected.path(), StorageAdapter::Redb)
        .expect_err("mismatched worker workspace");
    assert!(
        error
            .to_string()
            .contains("does not match selected workspace")
    );
    let legacy = json!({"workspace": selected.path()});
    validate_selected_worker(&legacy, selected.path(), StorageAdapter::Redb)
        .expect("older redb worker");
    assert!(validate_selected_worker(&legacy, selected.path(), StorageAdapter::Sqlite).is_err());
    let sqlite = json!({"workspace": selected.path(), "storage_adapter": "sqlite"});
    validate_selected_worker(&sqlite, selected.path(), StorageAdapter::Sqlite)
        .expect("matching SQLite worker");
    assert!(validate_selected_worker(&sqlite, selected.path(), StorageAdapter::Redb).is_err());
}

#[test]
fn workflow_schedule_cli_parses_the_complete_creation_contract() {
    let cli = Cli::try_parse_from([
        "colossus",
        "workflow",
        "schedule",
        "create",
        "nightly",
        "smoke",
        "1.0.0",
        "--cadence-seconds",
        "3600",
        "--inputs",
        r#"{"message":"scheduled"}"#,
        "--misfire",
        "skip",
        "--disabled",
        "--starts-at",
        "2026-01-01T12:00:00Z",
    ])
    .expect("workflow schedule command");
    let Command::Workflow(WorkflowCommand {
        command:
            WorkflowAction::Schedule {
                command:
                    WorkflowScheduleAction::Create {
                        schedule_id,
                        name,
                        version,
                        cadence_seconds,
                        inputs,
                        misfire,
                        disabled,
                        starts_at,
                    },
            },
    }) = cli.command
    else {
        panic!("expected workflow schedule creation command");
    };
    assert_eq!(schedule_id, "nightly");
    assert_eq!(name, "smoke");
    assert_eq!(version, "1.0.0");
    assert_eq!(cadence_seconds, 3_600);
    assert_eq!(inputs, r#"{"message":"scheduled"}"#);
    assert_eq!(misfire, WorkflowScheduleMisfireArg::Skip);
    assert!(disabled);
    assert_eq!(starts_at.as_deref(), Some("2026-01-01T12:00:00Z"));
}

#[test]
fn workflow_webhook_cli_parses_creation_and_delivery_contracts() {
    let create = Cli::try_parse_from([
        "colossus",
        "workflow",
        "webhook",
        "create",
        "github-main",
        "smoke",
        "1.0.0",
        "--secret-reference",
        "env:COLOSSUS_WEBHOOK_SECRET",
        "--replay-window-seconds",
        "600",
        "--max-body-bytes",
        "4096",
    ])
    .expect("workflow webhook create command");
    assert!(matches!(
        create.command,
        Command::Workflow(WorkflowCommand {
            command: WorkflowAction::Webhook {
                command: WorkflowWebhookAction::Create {
                    webhook_id,
                    replay_window_seconds: 600,
                    max_body_bytes: 4096,
                    ..
                }
            }
        }) if webhook_id == "github-main"
    ));

    let ingest = Cli::try_parse_from([
        "colossus",
        "workflow",
        "webhook",
        "ingest",
        "github-main",
        "--delivery-id",
        "delivery-1",
        "--timestamp",
        "2026-07-16T12:00:00Z",
        "--signature",
        "sha256=abcd",
        "--header",
        "content-type=application/json",
        "--body",
        r#"{"event":"push"}"#,
    ])
    .expect("workflow webhook ingest command");
    assert!(matches!(
        ingest.command,
        Command::Workflow(WorkflowCommand {
            command: WorkflowAction::Webhook {
                command: WorkflowWebhookAction::Ingest {
                    delivery_id,
                    headers,
                    ..
                }
            }
        }) if delivery_id == "delivery-1" && headers == vec!["content-type=application/json"]
    ));
}

#[test]
fn workflow_subscription_cli_parses_the_complete_creation_contract() {
    let cli = Cli::try_parse_from([
        "colossus",
        "workflow",
        "subscription",
        "create",
        "new-tasks",
        "smoke",
        "1.0.0",
        "--event-type",
        "task.created.v1",
        "--stream-prefix",
        "task:",
        "--after-sequence",
        "41",
        "--disabled",
    ])
    .expect("workflow subscription command");
    let Command::Workflow(WorkflowCommand {
        command:
            WorkflowAction::Subscription {
                command:
                    WorkflowSubscriptionAction::Create {
                        subscription_id,
                        name,
                        version,
                        event_type,
                        stream_prefix,
                        disabled,
                        after_sequence,
                    },
            },
    }) = cli.command
    else {
        panic!("expected workflow subscription creation command");
    };
    assert_eq!(subscription_id, "new-tasks");
    assert_eq!(name, "smoke");
    assert_eq!(version, "1.0.0");
    assert_eq!(event_type, "task.created.v1");
    assert_eq!(stream_prefix.as_deref(), Some("task:"));
    assert!(disabled);
    assert_eq!(after_sequence, Some(41));
}

#[test]
fn workflow_webhook_http_parser_is_bounded_and_strips_auth_headers() {
    let body = br#"{"event":"push"}"#;
    let request = format!(
        "POST /v1/workflow-webhooks/github-main HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {}\r\nContent-Type: application/json\r\nX-Colossus-Delivery-Id: delivery-1\r\nX-Colossus-Timestamp: 2026-07-16T12:00:00Z\r\nX-Colossus-Signature: sha256={}\r\nX-Github-Event: push\r\n\r\n{}",
        body.len(),
        "a".repeat(64),
        String::from_utf8_lossy(body),
    );
    let delivery = parse_webhook_http_request(request.as_bytes()).expect("webhook request");
    assert_eq!(delivery.webhook_id, "github-main");
    assert_eq!(delivery.delivery_id, "delivery-1");
    assert_eq!(delivery.body, body);
    assert_eq!(delivery.headers.get("x-github-event"), Some(&"push".into()));
    assert!(!delivery.headers.contains_key("x-colossus-signature"));
    assert!(!delivery.headers.contains_key("content-length"));

    let duplicate = request.replacen(
        "Host: 127.0.0.1\r\n",
        "Host: 127.0.0.1\r\nHost: duplicate\r\n",
        1,
    );
    assert!(parse_webhook_http_request(duplicate.as_bytes()).is_err());
    let chunked = request.replacen(
        "Content-Length:",
        "Transfer-Encoding: chunked\r\nContent-Length:",
        1,
    );
    assert!(parse_webhook_http_request(chunked.as_bytes()).is_err());
}

#[test]
fn tui_parses_with_the_global_inline_flag_and_repl_is_rejected() {
    let default = Cli::try_parse_from(["colossus", "tui"]).expect("default TUI");
    assert!(!default.no_alt_screen);
    assert!(!default.alt_screen);
    assert_eq!(default.screen_mode(), ScreenMode::Alternate);

    let tui = Cli::try_parse_from(["colossus", "tui", "--no-alt-screen"]).expect("explicit TUI");
    assert!(tui.no_alt_screen);
    assert!(!tui.alt_screen);
    assert!(matches!(tui.command, Command::Tui { .. }));
    assert_eq!(tui.screen_mode(), ScreenMode::Inline);

    let alternate =
        Cli::try_parse_from(["colossus", "tui", "--alt-screen"]).expect("alternate TUI");
    assert!(alternate.alt_screen);
    assert!(!alternate.no_alt_screen);
    assert_eq!(alternate.screen_mode(), ScreenMode::Alternate);

    let conflict = Cli::try_parse_from(["colossus", "tui", "--alt-screen", "--no-alt-screen"])
        .err()
        .expect("screen modes conflict");
    assert_eq!(conflict.kind(), clap::error::ErrorKind::ArgumentConflict);

    let error = Cli::try_parse_from(["colossus", "--no-alt-screen", "repl", "--resume"])
        .err()
        .expect("removed REPL command");
    assert_eq!(error.kind(), clap::error::ErrorKind::InvalidSubcommand);
}

#[test]
fn desktop_worker_required_flag_is_hidden_and_tui_only() {
    let tui = Cli::try_parse_from([
        "colossus",
        "tui",
        "--worker-required",
        "--desktop-worker-auth",
    ])
    .expect("desktop worker-required TUI");
    assert!(tui.worker_required);
    assert!(tui.desktop_worker_auth);
    assert!(matches!(tui.command, Command::Tui { .. }));

    let help = Cli::try_parse_from(["colossus", "--help"])
        .err()
        .expect("help exits through clap")
        .to_string();
    assert!(!help.contains("worker-required"));
    assert!(!help.contains("desktop-worker-auth"));

    assert!(
        Cli::try_parse_from(["colossus", "tui", "--desktop-worker-auth"]).is_err(),
        "the inherited channel must require fail-closed worker attachment"
    );
}

#[test]
fn always_on_requires_an_existing_session_for_enable_and_durable_worker_storage() {
    let enabled = Cli::try_parse_from(["colossus", "always-on", "enable", "session-1"])
        .expect("enable an existing session");
    assert!(matches!(
        &enabled.command,
        Command::AlwaysOn(AlwaysOnAgentCommand {
            command: AlwaysOnAction::Enable { session_id },
        }) if session_id == "session-1"
    ));
    assert!(Cli::try_parse_from(["colossus", "always-on", "enable"]).is_err());
    for operation in ["status", "pause", "wake"] {
        let cli =
            Cli::try_parse_from(["colossus", "always-on", operation]).expect("Always On operation");
        assert!(matches!(cli.command, Command::AlwaysOn(_)));
        assert!(
            Cli::try_parse_from(["colossus", "always-on", operation, "other-session"]).is_err()
        );
    }

    let directory = tempfile::tempdir().expect("temporary directory");
    let mut config = RuntimeConfig::offline_template(directory.path().join("always-on"));
    config.storage.adapter = colossus_runtime::StorageAdapter::Ephemeral;
    assert!(
        reject_ephemeral_worker_attachment(&config, &enabled.command)
            .expect_err("background work cannot use ephemeral storage")
            .to_string()
            .contains("requires durable storage"),
    );
    config.storage.adapter = colossus_runtime::StorageAdapter::Redb;
    reject_ephemeral_worker_attachment(&config, &enabled.command)
        .expect("durable configurations can attach to the worker");
}

#[test]
fn ephemeral_storage_refuses_worker_modes_that_need_a_separate_process() {
    let directory = tempfile::tempdir().expect("temporary directory");
    let mut ephemeral =
        RuntimeConfig::offline_template(directory.path().join("ephemeral-instance"));
    ephemeral.storage.adapter = colossus_runtime::StorageAdapter::Ephemeral;

    for arguments in [
        vec!["colossus", "worker"],
        vec!["colossus", "worker", "--status"],
        vec!["colossus", "worker", "--shutdown"],
        vec![
            "colossus",
            "worker",
            "--public-api-dir",
            "/tmp/colossus-public-api",
        ],
    ] {
        let command = Cli::try_parse_from(arguments.clone())
            .expect("worker command")
            .command;
        let error = reject_ephemeral_worker_attachment(&ephemeral, &command)
            .expect_err("ephemeral storage cannot host or reach a worker");
        assert!(
            error.to_string().contains("cannot host or reach a worker"),
            "unexpected rejection for {arguments:?}: {error}"
        );
    }

    for arguments in [
        vec!["colossus", "worker", "--once"],
        vec!["colossus", "sessions", "list"],
    ] {
        let command = Cli::try_parse_from(arguments.clone())
            .expect("process-local command")
            .command;
        reject_ephemeral_worker_attachment(&ephemeral, &command)
            .unwrap_or_else(|error| panic!("process-local {arguments:?} must stay valid: {error}"));
    }

    let mut redb = ephemeral;
    redb.storage.adapter = colossus_runtime::StorageAdapter::Redb;
    let served = Cli::try_parse_from(["colossus", "worker"])
        .expect("worker command")
        .command;
    reject_ephemeral_worker_attachment(&redb, &served)
        .expect("file-backed redb keeps serving workers");
}

#[test]
fn worker_human_terminal_opt_in_requires_public_host_and_separate_scope() {
    assert!(Cli::try_parse_from(["colossus", "worker", "--enable-human-terminals"]).is_err());
    let parsed = Cli::try_parse_from([
        "colossus",
        "worker",
        "--public-api-dir",
        "/private/api",
        "--enable-human-terminals",
    ])
    .unwrap();
    assert!(matches!(
        parsed.command,
        Command::Worker(WorkerCommand {
            enable_human_terminals: true,
            ..
        })
    ));
    let parsed = Cli::try_parse_from([
        "colossus",
        "worker",
        "--public-api-dir",
        "/private/api",
        "--enroll-application",
        "app:fleet",
        "--scope",
        "terminals:control",
        "--role",
        "primary",
        "--credential-keyring-service",
        "fixture",
        "--credential-keyring-account",
        "fixture",
    ])
    .unwrap();
    assert!(
        matches!(parsed.command, Command::Worker(WorkerCommand { enable_human_terminals: false, scope, .. }) if scope == ["terminals:control"])
    );
}

#[test]
fn worker_public_api_cli_preserves_legacy_modes_and_requires_explicit_enrollment_bounds() {
    let legacy = Cli::try_parse_from(["colossus", "worker", "--once"]).expect("legacy once");
    assert!(matches!(
        legacy.command,
        Command::Worker(WorkerCommand {
            once: true,
            public_api_dir: None,
            ..
        })
    ));

    let hosted = Cli::try_parse_from([
        "colossus",
        "worker",
        "--public-api-dir",
        "/tmp/colossus-public-api",
    ])
    .expect("public API host");
    assert!(matches!(
        hosted.command,
        Command::Worker(WorkerCommand {
            public_api_dir: Some(path),
            enroll_application: None,
            revoke_credential: None,
            ..
        }) if path == Path::new("/tmp/colossus-public-api")
    ));

    let enrolled = Cli::try_parse_from([
        "colossus",
        "worker",
        "--public-api-dir",
        "/tmp/colossus-public-api",
        "--enroll-application",
        "app:desktop",
        "--scope",
        "runs:execute",
        "--scope",
        "runs:read",
        "--role",
        "primary",
        "--tool",
        "session.list",
        "--credential-keyring-service",
        "com.example.desktop",
        "--credential-keyring-account",
        "colossus-bearer",
    ])
    .expect("bounded enrollment");
    assert!(matches!(
        enrolled.command,
        Command::Worker(WorkerCommand {
            enroll_application: Some(application_id),
            scope,
            role,
            tool,
            replace_credential: false,
            retire_credential_keyring_service: None,
            retire_credential_keyring_account: None,
            ..
        }) if application_id == "app:desktop"
            && scope == ["runs:execute", "runs:read"]
            && role == ["primary"]
            && tool == ["session.list"]
    ));

    let missing_role = Cli::try_parse_from([
        "colossus",
        "worker",
        "--public-api-dir",
        "/tmp/colossus-public-api",
        "--enroll-application",
        "app:desktop",
        "--scope",
        "runs:read",
        "--credential-keyring-service",
        "com.example.desktop",
        "--credential-keyring-account",
        "colossus-bearer",
    ])
    .err()
    .expect("role ceiling is mandatory");
    assert_eq!(
        missing_role.kind(),
        clap::error::ErrorKind::MissingRequiredArgument
    );

    let migrated = Cli::try_parse_from([
        "colossus",
        "worker",
        "--public-api-dir",
        "/tmp/colossus-public-api",
        "--enroll-application",
        "app:colossus-desktop",
        "--scope",
        "runs:read",
        "--role",
        "primary",
        "--credential-keyring-service",
        "com.obscuritylabs.colossus.desktop.external",
        "--credential-keyring-account",
        "auto",
        "--retire-credential-keyring-service",
        "com.obscuritylabs.colossus.desktop",
        "--retire-credential-keyring-account",
        "colossus-public-api",
    ])
    .expect("explicit keyring migration");
    assert!(matches!(
        migrated.command,
        Command::Worker(WorkerCommand {
            replace_credential: false,
            retire_credential_keyring_service: Some(service),
            retire_credential_keyring_account: Some(account),
            ..
        }) if service == "com.obscuritylabs.colossus.desktop"
            && account == "colossus-public-api"
    ));
}

#[test]
fn worker_public_api_modes_conflict_and_never_accept_bearer_material() {
    for arguments in [
        vec![
            "colossus",
            "worker",
            "--status",
            "--public-api-dir",
            "/tmp/colossus-public-api",
        ],
        vec![
            "colossus",
            "worker",
            "--public-api-dir",
            "/tmp/colossus-public-api",
            "--revoke-credential",
            "018f0000-0000-7000-8000-000000000001",
            "--enroll-application",
            "app:desktop",
            "--scope",
            "runs:read",
            "--role",
            "primary",
            "--credential-keyring-service",
            "com.example.desktop",
            "--credential-keyring-account",
            "colossus-bearer",
        ],
    ] {
        assert_eq!(
            Cli::try_parse_from(arguments)
                .err()
                .expect("conflicting worker mode")
                .kind(),
            clap::error::ErrorKind::ArgumentConflict
        );
    }

    let bearer = Cli::try_parse_from([
        "colossus",
        "worker",
        "--public-api-dir",
        "/tmp/colossus-public-api",
        "--bearer",
        "must-never-enter-argv",
    ])
    .err()
    .expect("bearer input must not exist");
    assert_eq!(bearer.kind(), clap::error::ErrorKind::UnknownArgument);

    let replace_without_enrollment =
        Cli::try_parse_from(["colossus", "worker", "--replace-credential"])
            .err()
            .expect("replacement requires explicit enrollment");
    assert_eq!(
        replace_without_enrollment.kind(),
        clap::error::ErrorKind::MissingRequiredArgument
    );

    let incomplete_retirement = Cli::try_parse_from([
        "colossus",
        "worker",
        "--public-api-dir",
        "/tmp/colossus-public-api",
        "--enroll-application",
        "app:colossus-desktop",
        "--scope",
        "runs:read",
        "--role",
        "primary",
        "--credential-keyring-service",
        "com.obscuritylabs.colossus.desktop.external",
        "--credential-keyring-account",
        "auto",
        "--retire-credential-keyring-service",
        "com.obscuritylabs.colossus.desktop",
    ])
    .err()
    .expect("retirement keyring selectors must be paired");
    assert_eq!(
        incomplete_retirement.kind(),
        clap::error::ErrorKind::MissingRequiredArgument
    );

    let conflicting_retirement = Cli::try_parse_from([
        "colossus",
        "worker",
        "--public-api-dir",
        "/tmp/colossus-public-api",
        "--enroll-application",
        "app:colossus-desktop",
        "--scope",
        "runs:read",
        "--role",
        "primary",
        "--credential-keyring-service",
        "com.obscuritylabs.colossus.desktop.external",
        "--credential-keyring-account",
        "auto",
        "--replace-credential",
        "--retire-credential-keyring-service",
        "com.obscuritylabs.colossus.desktop",
        "--retire-credential-keyring-account",
        "colossus-public-api",
    ])
    .err()
    .expect("destination replacement and source retirement are distinct modes");
    assert_eq!(
        conflicting_retirement.kind(),
        clap::error::ErrorKind::ArgumentConflict
    );
}

#[test]
fn mcp_oauth_cli_supports_browser_manual_status_and_logout_operations() {
    let browser =
        Cli::try_parse_from(["colossus", "mcp", "auth", "login", "splunk"]).expect("browser login");
    assert!(matches!(
        browser.command,
        Command::Mcp(McpCommand {
            command: McpAction::Auth(McpAuthCommand {
                command: McpAuthAction::Login {
                    server,
                    manual: false,
                },
            }),
        }) if server == "splunk"
    ));

    let manual = Cli::try_parse_from(["colossus", "mcp", "auth", "login", "splunk", "--manual"])
        .expect("manual login");
    assert!(matches!(
        manual.command,
        Command::Mcp(McpCommand {
            command: McpAction::Auth(McpAuthCommand {
                command: McpAuthAction::Login {
                    server,
                    manual: true,
                },
            }),
        }) if server == "splunk"
    ));

    for operation in ["status", "logout"] {
        Cli::try_parse_from(["colossus", "mcp", "auth", operation, "splunk"])
            .expect("credential operation");
    }
}

#[test]
fn resume_picker_recognizes_selection_cancellation_commands_and_bad_input() {
    let sessions = vec![
        session_summary("session-one"),
        session_summary("session-two"),
    ];

    assert_eq!(
        parse_session_picker_input("2", &sessions),
        SessionPickerInput::Selected("session-two".into())
    );
    assert_eq!(
        parse_session_picker_input("session-one", &sessions),
        SessionPickerInput::Selected("session-one".into())
    );
    assert_eq!(
        parse_session_picker_input(" /session ", &sessions),
        SessionPickerInput::Command("/session".into())
    );
    assert_eq!(
        parse_session_picker_input("", &sessions),
        SessionPickerInput::Cancelled
    );
    assert_eq!(
        parse_session_picker_input("99", &sessions),
        SessionPickerInput::Invalid
    );
    assert_eq!(
        parse_session_picker_input("not a session", &sessions),
        SessionPickerInput::Invalid
    );
}

#[test]
fn theme_picker_accepts_numbers_names_previews_commands_and_cancellation() {
    let names = ThemeLibrary::default().names();
    assert_eq!(
        parse_theme_picker_input("2", &names),
        ThemePickerInput::Selected("mono".into())
    );
    assert_eq!(
        parse_theme_picker_input("high-contrast", &names),
        ThemePickerInput::Selected("high_contrast".into())
    );
    assert_eq!(
        parse_theme_picker_input("p 5", &names),
        ThemePickerInput::Preview("hacker".into())
    );
    assert_eq!(
        parse_theme_picker_input("preview carrot", &names),
        ThemePickerInput::Preview("carrot".into())
    );
    assert_eq!(
        parse_theme_picker_input("/help", &names),
        ThemePickerInput::Command("/help".into())
    );
    assert_eq!(
        parse_theme_picker_input("", &names),
        ThemePickerInput::Cancelled
    );
    assert_eq!(
        parse_theme_picker_input("99", &names),
        ThemePickerInput::Invalid
    );
}
