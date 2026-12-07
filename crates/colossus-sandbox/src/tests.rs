#[cfg(unix)]
use super::host_process_limits_apply;

#[cfg(target_os = "linux")]
#[test]
fn native_helper_rejects_proxy_fallback_without_a_notify_supervisor() {
    use nono::sandbox::SeccompNetFallback;
    assert!(super::reject_uninstalled_proxy_fallback(SeccompNetFallback::None).is_ok());
    assert!(super::reject_uninstalled_proxy_fallback(SeccompNetFallback::BlockAll).is_ok());
    for bind_ports in [vec![], vec![8080]] {
        assert!(matches!(
            super::reject_uninstalled_proxy_fallback(SeccompNetFallback::ProxyOnly {
                proxy_port: 18080,
                bind_ports,
            }),
            Err(super::SandboxHelperError::Setup(_))
        ));
    }
}
use super::{
    AllowlistProxy, BASE64, FilesystemExecutor, HttpExecutor, OCI_PROXY_CONFIG_VARIABLE,
    SandboxJob, SignedSandboxJob, atomic_create, atomic_write, authority,
    inherit_ambient_environment, non_public_ip, oci_command, oci_proxy_run_arguments,
    oci_remove_arguments, oci_resource_names, proposed_write_bytes, redact_proxy_credential,
    resolve_oci_origins, sandbox_helper_budget, search_files, sha256_hex, tls_server_name,
    validate_process_spec, validate_stdin_completion,
};
#[cfg(unix)]
use super::{ProcessSpec, execute_sandbox_job, normalize_path_arguments};
use super::{ProcessStdinCompletion, StdinAction, StdinCompletionMonitor};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use super::{native_helper_diagnostics, native_target_pid};
use base64::Engine as _;
#[cfg(unix)]
use colossus_contracts::FilesystemGrant;
use colossus_contracts::{
    DecisionOutcome, EffectPhase, EffectRequest, PolicyDecision, PolicyObligations,
    ResourceAuthority, SandboxBoundaryMode,
};
use colossus_policy::{
    BuiltInPolicy, DenyApproval, EffectGateway, SafetyKernel, SandboxBoundaryGate, effect_request,
    system_actor,
};
use colossus_ports::{EventJournal, PolicyDecisionPoint};
use colossus_testkit::InMemoryEventJournal;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use tempfile::tempdir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

#[test]
fn explicit_helper_override_resolves_the_configured_file_and_fails_if_missing() {
    let directory = tempdir().expect("helper directory");
    let path = directory.path().join("custom-helper");
    std::fs::write(&path, []).expect("helper fixture");
    assert_eq!(
        super::SandboxExecutorConfig::resolve_helper_executable(Some(&path)).expect("override"),
        std::fs::canonicalize(&path).expect("canonical helper")
    );
    std::fs::remove_file(&path).expect("remove helper fixture");
    assert_eq!(
        super::SandboxExecutorConfig::resolve_helper_executable(Some(&path))
            .expect_err("missing overrides fail closed")
            .kind(),
        std::io::ErrorKind::NotFound
    );
}

#[cfg(target_os = "linux")]
#[test]
fn native_workspace_checks_policy_and_executor_masks_before_advertising_commands() {
    use std::os::unix::fs::PermissionsExt as _;

    let process = super::SandboxProcessExecutor::new(
        super::SandboxExecutorConfig {
            helper_executable: "/bin/false".into(),
            oci_runtime: None,
            oci_image: None,
            oci_proxy_image: None,
        },
        [0; 32],
    );
    assert!(!process.native_workspace_supported(true));
    assert_eq!(
        process.native_workspace_supported(false),
        nono::Sandbox::is_supported()
    );
    let private = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()
        .expect("private test root");
    let root = colossus_home::ConfinedRoot::bind(private.path()).expect("bind private root");
    let retained = super::ProtectedFilesystem::new(vec![root]).expect("protect private root");
    assert!(
        !process
            .with_protected_filesystem(retained)
            .native_workspace_supported(false)
    );
}

#[cfg(target_os = "windows")]
#[test]
fn canonical_drive_paths_use_process_compatible_syntax_after_authorization() {
    assert_eq!(
        super::windows_process_path(std::path::Path::new(r"\\?\C:\workspace\allowed.txt")),
        r"C:\workspace\allowed.txt"
    );
    for path in [
        r"\\?\UNC\server\share".to_owned(),
        r"\\?\C:\directory.\tool.exe".to_owned(),
        r"\\?\C:\workspace\NUL.tar.gz".to_owned(),
        r"\\?\C:\com¹.data\tool.exe".to_owned(),
        r"\\?\C:\workspace\LPT²".to_owned(),
        format!(r"\\?\C:\{}\tool.exe", "long-directory\\".repeat(24)),
    ] {
        assert_eq!(
            super::windows_process_path(std::path::Path::new(&path)),
            path
        );
    }
}

struct AdapterPostDenyPolicy(BuiltInPolicy);

#[cfg(unix)]
#[test]
fn oci_control_timeout_allows_bounded_cold_runtime_startup() {
    let mut command = std::process::Command::new("/bin/sh");
    command.args(["-c", "sleep 2; printf ready"]);

    let (status, stdout, stderr) =
        super::bounded_control_command(command).expect("bounded command completes");
    assert!(status.success());
    assert_eq!(stdout, b"ready");
    assert!(stderr.is_empty());
}

#[test]
fn helper_budgets_reserve_backend_cleanup_before_the_outer_deadline() {
    let mut obligations = PolicyObligations {
        sandbox_backend: "windows_job".into(),
        timeout_ms: 10_000,
        ..PolicyObligations::default()
    };
    assert_eq!(sandbox_helper_budget(&obligations, 10_000), 3_000);

    obligations.sandbox_backend = "oci".into();
    obligations.timeout_ms = 5_000;
    assert_eq!(sandbox_helper_budget(&obligations, 5_000), 3_000);

    obligations.timeout_ms = 10_000;
    obligations.network_destinations = vec!["https://example.com".into()];
    assert_eq!(sandbox_helper_budget(&obligations, 10_000), 5_000);

    obligations.sandbox_backend = "native".into();
    obligations.network_destinations.clear();
    obligations.timeout_ms = 1_000;
    assert_eq!(sandbox_helper_budget(&obligations, 800), 550);
}

#[async_trait::async_trait]
impl PolicyDecisionPoint for AdapterPostDenyPolicy {
    async fn decide(
        &self,
        request: &EffectRequest,
    ) -> Result<PolicyDecision, colossus_ports::PolicyError> {
        let mut decision = self.0.decide(request).await?;
        if request.phase == EffectPhase::PostEffect {
            decision.outcome = DecisionOutcome::Deny;
            decision.reason = "adapter content denied by post-effect policy".into();
        }
        Ok(decision)
    }

    async fn doctor(&self) -> Result<Value, colossus_ports::PolicyError> {
        self.0.doctor().await
    }
}

#[test]
fn atomic_write_replaces_content_without_following_leaf_symlinks() {
    let directory = tempdir().expect("tempdir");
    let target = directory.path().join("target");
    atomic_write(&target, b"first").expect("first");
    atomic_write(&target, b"second").expect("second");
    assert_eq!(std::fs::read(target).expect("read"), b"second");
}

#[test]
fn atomic_create_never_clobbers_a_concurrent_target() {
    let directory = tempdir().expect("tempdir");
    let target = directory.path().join("target");
    atomic_create(&target, b"first").expect("create");
    assert!(atomic_create(&target, b"second").is_err());
    assert_eq!(std::fs::read(target).expect("read"), b"first");
}

#[test]
fn write_payload_is_strict_and_bounded() {
    assert_eq!(
        proposed_write_bytes(&json!({"text": "ok"}), 2).expect("text"),
        b"ok"
    );
    assert!(proposed_write_bytes(&json!({"text": "too large"}), 2).is_err());
    assert!(proposed_write_bytes(&json!({"unknown": true}), 20).is_err());
}

#[test]
fn proxy_credentials_are_redacted_from_captured_process_output() {
    let credential = "a".repeat(64);
    let basic = BASE64.encode(format!("colossus:{credential}"));
    let output = format!("HTTP_PROXY=http://colossus:{credential}@127.0.0.1:42\n{basic}\n");
    let redacted = redact_proxy_credential(output.as_bytes(), Some(&credential));
    assert!(
        !redacted
            .windows(credential.len())
            .any(|value| value == credential.as_bytes())
    );
    assert!(
        !redacted
            .windows(basic.len())
            .any(|value| value == basic.as_bytes())
    );
    assert!(
        String::from_utf8(redacted)
            .expect("UTF-8")
            .contains("[REDACTED]")
    );
}

#[cfg(unix)]
#[test]
fn proxy_environment_overrides_both_unix_spellings() {
    let proxy = "http://colossus:credential@127.0.0.1:42";
    let mut command = std::process::Command::new("/bin/true");
    command
        .env("http_proxy", "http://attacker.invalid")
        .env("no_proxy", "*");
    super::configure_proxy_environment(&mut command, proxy);
    let environment = command
        .get_envs()
        .map(|(name, value)| {
            (
                name.to_string_lossy().into_owned(),
                value.map(|value| value.to_string_lossy().into_owned()),
            )
        })
        .collect::<BTreeMap<_, _>>();

    for name in [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
    ] {
        assert_eq!(
            environment.get(name).and_then(Option::as_deref),
            Some(proxy)
        );
    }
    assert_eq!(
        environment.get("NO_PROXY").and_then(Option::as_deref),
        Some("")
    );
    assert_eq!(
        environment.get("no_proxy").and_then(Option::as_deref),
        Some("")
    );
}

fn helper_job_fixture() -> SandboxJob {
    SandboxJob {
        workspace_identity: None,
        schema_version: 2,
        streaming: false,
        cancel_only: false,
        deadline_unix_ms: None,
        job_id: "018f0f9b-7b6e-7cc0-8000-000000000001".into(),
        request_id: "request".into(),
        request_hash: "hash".into(),
        decision_id: "decision".into(),
        permit_nonce: "nonce".into(),
        permit_expires_at_unix_ms: i128::MAX,
        executable: PathBuf::from("/bin/echo"),
        process: super::ProcessSpec {
            shell_command: false,
            lifetime: None,
            cwd: PathBuf::from("/tmp"),
            args: Vec::new(),
            environment: BTreeMap::new(),
            stdin_base64: None,
            stdin_completion: None,
            timeout_ms: None,
            max_output_bytes: None,
        },
        obligations: PolicyObligations::default(),
        timeout_ms: 1,
        proxy_port: None,
        proxy_credential: None,
        oci_runtime: None,
        oci_image: None,
        oci_proxy_image: None,
        temporary_root: None,
    }
}

#[test]
fn authenticated_helper_job_rejects_tampering_and_expiry() {
    let job = helper_job_fixture();
    let key = [7_u8; 32];
    let signed = SignedSandboxJob::sign(job.clone(), &key).expect("sign");
    assert!(signed.clone().verify(&key).is_ok());
    assert!(signed.verify(&[8_u8; 32]).is_err());
    let cancel_only = SandboxJob {
        schema_version: 4,
        cancel_only: true,
        deadline_unix_ms: Some(i128::MAX),
        ..job.clone()
    };
    let mut signed =
        SignedSandboxJob::sign(cancel_only.clone(), &key).expect("sign cancel-only job");
    assert!(
        signed
            .clone()
            .verify(&key)
            .expect("verify job")
            .has_control_pipe()
    );
    signed.job.cancel_only = false;
    assert!(signed.verify(&key).is_err());
    for invalid in [
        SandboxJob {
            streaming: true,
            ..cancel_only.clone()
        },
        SandboxJob {
            deadline_unix_ms: None,
            ..cancel_only
        },
    ] {
        assert!(
            SignedSandboxJob::sign(invalid, &key)
                .unwrap()
                .verify(&key)
                .is_err()
        );
    }

    let mut legacy = job.clone();
    legacy.schema_version = 1;
    assert!(
        SignedSandboxJob::sign(legacy, &key)
            .expect("sign legacy job")
            .verify(&key)
            .is_err()
    );

    let mut mismatched = job;
    mismatched.proxy_port = Some(42);
    assert!(
        SignedSandboxJob::sign(mismatched.clone(), &key)
            .expect("sign mismatched proxy")
            .verify(&key)
            .is_err()
    );

    let mut missing_temporary_root = mismatched;
    missing_temporary_root.proxy_port = None;
    missing_temporary_root.obligations.sandbox_backend = "windows_job".into();
    assert!(
        SignedSandboxJob::sign(missing_temporary_root, &key)
            .expect("sign Windows job without temporary root")
            .verify(&key)
            .is_err()
    );
}

#[cfg(target_os = "windows")]
#[tokio::test]
async fn windows_job_drains_descendants_and_preserves_the_leader_exit() {
    use colossus_windows_native::{ExclusiveAppContainerProfile, system_windows_directory};
    use colossus_windows_process::{PrivateReader, SpawnRequest};
    use std::io::Write as _;
    use tokio::io::{AsyncBufReadExt as _, BufReader};

    let system = system_windows_directory().expect("Windows directory");
    let system32 = system.join("System32");
    let home_root = std::env::var_os("COLOSSUS_NATIVE_TEST_ROOT")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .expect("absolute native test parent");
    let home = tempfile::tempdir_in(home_root).expect("owned scratch home");
    let home_path = home.path().to_string_lossy().into_owned();
    let mut nonce = [0_u8; 16];
    getrandom::fill(&mut nonce).expect("random fixture package nonce");
    let package = format!("colossus.browser.{}", hex::encode(nonce));
    let mut profile =
        ExclusiveAppContainerProfile::create(&package).expect("exact networkless fixture profile");
    let mut child = colossus_windows_process::spawn(&SpawnRequest {
        executable: system32.join("cmd.exe"),
        arguments: vec![
            "/D".into(),
            "/S".into(),
            "/C".into(),
            r#"start "" /B cmd.exe /D /S /C "for /L %I in (1,1,2147483647) do @ver >NUL" & echo OWNED-JOB-READY & set /p "OWNED_JOB_EXIT=" & exit /B 17"#.into(),
        ],
        cwd: system32.clone(),
        environment: BTreeMap::from([
            ("SystemRoot".into(), system.to_string_lossy().into_owned()),
            ("PATH".into(), system32.to_string_lossy().into_owned()),
            ("USERPROFILE".into(), home_path.clone()),
            ("LOCALAPPDATA".into(), home_path.clone()),
            ("APPDATA".into(), home_path.clone()),
            ("TEMP".into(), home_path.clone()),
            ("TMP".into(), home_path),
        ]),
        appcontainer_sid: profile.sid_string().expect("package SID"),
        max_processes: 8,
        max_memory_bytes: 256 * 1024 * 1024,
        proxy_port: None,
        network_filter_id: None,
    })
    .expect("atomic AppContainer and Job launch");
    let mut input = child.stdin.take().expect("leader input");
    let (reader, lease) = PrivateReader::from_file(child.stdout.take().expect("Job stdout"))
        .expect("bounded Job stdout reader");
    let mut reader = BufReader::new(reader);
    let mut line = String::new();
    tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut line))
        .await
        .expect("leader readiness deadline")
        .expect("leader readiness");
    assert_eq!(line.trim(), "OWNED-JOB-READY");
    input.write_all(b"complete\r\n").expect("let leader exit");
    assert_eq!(
        child.wait_timeout(Duration::from_secs(2)).unwrap(),
        Some(17)
    );
    let descendants = child.observe_process_tree().expect("inspect exact Job");
    assert_eq!(descendants.len(), 1, "a descendant outlives its leader");
    assert_ne!(descendants[0].process_id(), child.pid);
    profile
        .verify_process(descendants[0].process_handle())
        .expect("same AppContainer");
    drop(descendants);

    super::drain_windows_job_descendants(&child).expect("drain the exact Job");
    assert!(child.wait_tree_timeout(Duration::ZERO).unwrap());
    assert_eq!(child.wait_timeout(Duration::ZERO).unwrap(), Some(17));
    drop(reader);
    lease.cancel();
    assert!(lease.drain(Duration::from_secs(2)));
    drop(child);
    profile.close().expect("retire the exact fixture package");
}

#[test]
fn process_stdin_completion_is_additive_strict_and_mcp_only() {
    let directory = tempdir().expect("directory");
    let mut process = super::ProcessSpec {
        shell_command: false,
        lifetime: None,
        cwd: directory.path().into(),
        args: Vec::new(),
        environment: BTreeMap::new(),
        stdin_base64: Some(BASE64.encode(b"request\n")),
        stdin_completion: None,
        timeout_ms: None,
        max_output_bytes: None,
    };
    let serialized = serde_json::to_value(&process).expect("serialize default");
    assert!(serialized.get("stdin_completion").is_none());
    let legacy: super::ProcessSpec = serde_json::from_value(serialized).expect("legacy shape");
    assert_eq!(legacy.stdin_completion, None);

    process.stdin_completion = Some(ProcessStdinCompletion::JsonRpcResponse {
        response_id: 2,
        abort_error_ids: vec![1],
    });
    validate_stdin_completion(&process, "mcp.call").expect("configured MCP completion");
    validate_stdin_completion(&process, "plugin.mcp.fixture").expect("plugin MCP completion");
    assert!(validate_stdin_completion(&process, "process.spawn").is_err());
    assert_eq!(
        serde_json::to_value(&process).expect("serialize completion")["stdin_completion"],
        json!({
            "kind": "json_rpc_response",
            "response_id": 2,
            "abort_error_ids": [1]
        })
    );

    let mut invalid = process.clone();
    invalid.stdin_base64 = None;
    assert!(validate_stdin_completion(&invalid, "mcp.tools").is_err());
    invalid.stdin_base64 = process.stdin_base64.clone();
    invalid.stdin_completion = Some(ProcessStdinCompletion::JsonRpcResponse {
        response_id: 1,
        abort_error_ids: vec![1],
    });
    assert!(validate_stdin_completion(&invalid, "mcp.tools").is_err());
    invalid.stdin_completion = Some(ProcessStdinCompletion::JsonRpcResponse {
        response_id: 2,
        abort_error_ids: vec![1, 1],
    });
    assert!(validate_stdin_completion(&invalid, "mcp.tools").is_err());
}

#[test]
fn json_rpc_stdin_completion_observes_complete_bounded_jsonl() {
    let completion = ProcessStdinCompletion::JsonRpcResponse {
        response_id: 2,
        abort_error_ids: vec![1],
    };
    let mut monitor = StdinCompletionMonitor::new(&completion);
    let mut stdout = br#"{"jsonrpc":"2.0","id":1,"result":{}}
{"jsonrpc":"2.0","method":"notifications/progress"}
{"jsonrpc":"2.0","id":2,"result"#
        .to_vec();
    assert!(!monitor.should_close(&stdout, false));
    stdout.extend_from_slice(b":{}}\n");
    assert!(monitor.should_close(&stdout, false));

    let mut initialization_error = StdinCompletionMonitor::new(&completion);
    assert!(initialization_error.should_close(
        br#"{"jsonrpc":"2.0","id":1,"error":{"code":-1}}
"#,
        false,
    ));
    let mut malformed = StdinCompletionMonitor::new(&completion);
    assert!(malformed.should_close(b"not-json\n", false));
    let mut truncated = StdinCompletionMonitor::new(&completion);
    assert!(truncated.should_close(b"", true));
}

#[test]
fn json_rpc_stdin_completion_rejects_oversized_lines_before_eof() {
    let completion = ProcessStdinCompletion::JsonRpcResponse {
        response_id: 2,
        abort_error_ids: vec![1],
    };
    let payload = "x".repeat(1024 * 1024);

    let complete_notification = format!(
        "{{\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\",\"params\":{{\"value\":\"{payload}\"}}}}\n"
    );
    let mut complete = StdinCompletionMonitor::new(&completion);
    assert!(complete.should_close(complete_notification.as_bytes(), false));

    let incomplete_notification = format!(
        "{{\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\",\"params\":{{\"value\":\"{payload}"
    );
    let mut incomplete = StdinCompletionMonitor::new(&completion);
    assert!(incomplete.should_close(incomplete_notification.as_bytes(), false));
}

#[test]
fn mcp_exchange_waits_for_supported_initialize_before_writing_a_call() {
    let request = serde_json::json!({"jsonrpc":"2.0", "id":2, "method":"tools/call", "params":{"name":"effect", "arguments":{}}});
    for version in ["2026-07-28", "2099-01-01", "2025-11-25"] {
        let mut monitor = StdinCompletionMonitor::new(&ProcessStdinCompletion::McpExchange {
            request: request.clone(),
        });
        assert!(matches!(monitor.observe(b"", false), StdinAction::Continue));
        let response = serde_json::json!({"jsonrpc":"2.0", "id":1, "result":{"protocolVersion":version, "capabilities":{"tools":{}}, "serverInfo":{"name":"fixture", "version":"1"}}});
        let action = monitor.observe(format!("{response}\n").as_bytes(), false);
        if version == "2025-11-25" {
            let StdinAction::Write(bytes) = action else {
                panic!("validated request must be sent");
            };
            let frames: Vec<serde_json::Value> = std::str::from_utf8(&bytes)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            assert_eq!(frames[0]["method"], "notifications/initialized");
            assert_eq!(frames[1], request);
        } else {
            assert!(
                matches!(action, StdinAction::Close),
                "unsupported negotiation must close without a call"
            );
        }
    }
}

#[test]
fn mcp_exchange_follows_cursors_in_one_child_and_stops_cycles() {
    let mut monitor = StdinCompletionMonitor::new(&ProcessStdinCompletion::McpExchange {
        request: serde_json::json!({"jsonrpc":"2.0", "id":2, "method":"tools/list", "params":{}}),
    });
    let mut stdout = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":\"2025-11-25\",\"capabilities\":{\"tools\":{}},\"serverInfo\":{\"name\":\"fixture\",\"version\":\"1\"}}}\n".to_vec();
    assert!(matches!(
        monitor.observe(&stdout, false),
        StdinAction::Write(_)
    ));
    stdout.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"tools\":[],\"nextCursor\":\"session-cursor\"}}\n");
    let StdinAction::Write(bytes) = monitor.observe(&stdout, false) else {
        panic!("next page must be sent");
    };
    let next: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(next["id"], 3);
    assert_eq!(next["params"]["cursor"], "session-cursor");
    stdout.extend_from_slice(b"{\"jsonrpc\":\"2.0\",\"id\":3,\"result\":{\"tools\":[],\"nextCursor\":\"session-cursor\"}}\n");
    assert!(matches!(
        monitor.observe(&stdout, false),
        StdinAction::Close
    ));
}

#[cfg(target_os = "linux")]
#[test]
fn linux_process_usage_counts_threaded_program_once() {
    const CHILD_VARIABLE: &str = "COLOSSUS_THREADED_USAGE_TEST_CHILD";
    if std::env::var_os(CHILD_VARIABLE).is_some() {
        for _ in 0..32 {
            std::thread::spawn(std::thread::park);
        }
        println!("threaded-child-ready");
        std::io::Write::flush(&mut std::io::stdout()).expect("flush readiness");
        std::thread::park();
        return;
    }

    let mut child = std::process::Command::new(std::env::current_exe().expect("test executable"))
        .args([
            "--exact",
            "tests::linux_process_usage_counts_threaded_program_once",
            "--nocapture",
        ])
        .env(CHILD_VARIABLE, "1")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn threaded test child");
    let stdout = child.stdout.take().expect("child stdout");
    let mut reader = std::io::BufReader::new(stdout);
    let mut line = String::new();
    loop {
        line.clear();
        let count = std::io::BufRead::read_line(&mut reader, &mut line).expect("read readiness");
        assert!(count > 0, "threaded child exited before readiness");
        if line.contains("threaded-child-ready") {
            break;
        }
    }

    let root = sysinfo::Pid::from_u32(child.id());
    let mut system = sysinfo::System::new();
    let usage = super::process_tree_usage(&mut system, root);
    let raw_members = super::process_tree_members(&system, root).len();
    let leader_memory = system.process(root).expect("leader process").memory();
    child.kill().expect("kill threaded child");
    child.wait().expect("wait for threaded child");

    assert!(
        raw_members > 16,
        "sysinfo did not expose Linux task entries"
    );
    assert_eq!(usage.processes, 1);
    assert_eq!(usage.memory, leader_memory);
}

#[cfg(unix)]
#[test]
fn explicit_direct_backends_execute_without_the_native_kernel_sandbox() {
    for backend in ["external", "danger_full_access"] {
        let job = SandboxJob {
            workspace_identity: None,
            schema_version: 2,
            streaming: false,
            cancel_only: false,
            deadline_unix_ms: None,
            job_id: format!("direct-{backend}"),
            request_id: "request".into(),
            request_hash: "hash".into(),
            decision_id: "decision".into(),
            permit_nonce: "nonce".into(),
            permit_expires_at_unix_ms: i128::MAX,
            executable: PathBuf::from("/bin/echo"),
            process: super::ProcessSpec {
                shell_command: false,
                lifetime: None,
                cwd: PathBuf::from("/tmp"),
                args: vec!["direct".into()],
                environment: BTreeMap::new(),
                stdin_base64: None,
                stdin_completion: None,
                timeout_ms: None,
                max_output_bytes: None,
            },
            obligations: PolicyObligations {
                sandbox_backend: backend.into(),
                sandbox_profile: "test".into(),
                timeout_ms: 5_000,
                max_output_bytes: 4096,
                max_processes: 2,
                max_memory_bytes: 64 * 1024 * 1024,
                max_concurrency: 1,
                retention: "test".into(),
                ..PolicyObligations::default()
            },
            timeout_ms: 2_000,
            proxy_port: None,
            proxy_credential: None,
            oci_runtime: None,
            oci_image: None,
            oci_proxy_image: None,
            temporary_root: None,
        };
        let result = execute_sandbox_job(job.clone(), &[7_u8; 32], None).expect("direct execution");
        assert_eq!(result.backend, backend);
        assert!(result.success);
        assert_eq!(
            BASE64.decode(result.stdout_base64).expect("stdout"),
            b"direct\n"
        );

        let mut controlled = SandboxJob {
            schema_version: 4,
            cancel_only: true,
            deadline_unix_ms: Some(
                time::OffsetDateTime::now_utc().unix_timestamp_nanos() / 1_000_000
                    + i128::from(job.timeout_ms),
            ),
            executable: PathBuf::from("/bin/sh"),
            ..job
        };
        controlled.process.args = vec![
            "-c".into(),
            "printf '%050000d' 0; printf '%025000d' 0 >&2".into(),
        ];
        controlled.obligations.max_output_bytes = 128 * 1024;
        let (input, _stop) = std::io::pipe().expect("control pipe");
        let control =
            super::HelperControl::new(input, &controlled.obligations, controlled.streaming);
        let result = execute_sandbox_job(controlled, &[7_u8; 32], Some(&control))
            .expect("controlled direct execution");
        assert!(result.success);
        assert!(!result.stopped && !result.output_truncated);
        assert_eq!(
            BASE64.decode(result.stdout_base64).unwrap(),
            vec![b'0'; 50_000]
        );
        assert_eq!(
            BASE64.decode(result.stderr_base64).unwrap(),
            vec![b'0'; 25_000]
        );
    }
}

#[cfg(unix)]
#[test]
fn direct_backends_do_not_claim_filesystem_confinement_for_cwd_or_argv() {
    let cwd = tempdir().expect("cwd");
    let executable = std::env::current_exe()
        .expect("executable")
        .canonicalize()
        .expect("canonical executable");
    for backend in ["external", "danger_full_access"] {
        let obligations = PolicyObligations {
            sandbox_backend: backend.into(),
            filesystem: vec![FilesystemGrant {
                root: executable.display().to_string(),
                mode: "execute".into(),
            }],
            timeout_ms: 5_000,
            max_output_bytes: 4096,
            ..PolicyObligations::default()
        };
        let mut process = ProcessSpec {
            shell_command: false,
            lifetime: None,
            cwd: cwd.path().into(),
            args: vec!["/path/outside/declared/filesystem".into()],
            environment: BTreeMap::new(),
            stdin_base64: None,
            stdin_completion: None,
            timeout_ms: None,
            max_output_bytes: None,
        };

        validate_process_spec(&process, &executable.display().to_string(), &obligations)
            .expect("direct cwd requires no unenforced filesystem declaration");
        normalize_path_arguments(&mut process, &obligations)
            .expect("direct argv paths require no unenforced filesystem declaration");
        assert_eq!(process.args, ["/path/outside/declared/filesystem"]);
    }
}

#[cfg(unix)]
#[test]
fn danger_full_access_requires_no_process_resource_allowlists() {
    let cwd = tempdir().expect("cwd");
    let executable = std::env::current_exe()
        .expect("executable")
        .canonicalize()
        .expect("canonical executable");
    let process = ProcessSpec {
        shell_command: false,
        lifetime: None,
        cwd: cwd.path().into(),
        args: Vec::new(),
        environment: BTreeMap::from([("UNDECLARED_ENVIRONMENT".into(), "available".into())]),
        stdin_base64: None,
        stdin_completion: None,
        timeout_ms: None,
        max_output_bytes: None,
    };
    let obligations = |backend: &str| PolicyObligations {
        sandbox_backend: backend.into(),
        timeout_ms: 5_000,
        max_output_bytes: 4096,
        ..PolicyObligations::default()
    };

    validate_process_spec(
        &process,
        &executable.display().to_string(),
        &obligations("danger_full_access"),
    )
    .expect("danger full access accepts ambient process resources");
    assert!(
        validate_process_spec(
            &process,
            &executable.display().to_string(),
            &obligations("external"),
        )
        .is_err(),
        "external execution still requires declared resources"
    );
}

#[test]
fn danger_full_access_ambient_environment_keeps_explicit_overrides_and_hides_control_state() {
    let mut environment = BTreeMap::from([
        ("PATH".into(), "/explicit/bin".into()),
        ("EXPLICIT_ONLY".into(), "explicit".into()),
    ]);
    inherit_ambient_environment(
        &mut environment,
        [
            ("PATH".into(), "/ambient/bin".into()),
            ("AMBIENT_ONLY".into(), "ambient".into()),
            ("COLOSSUS_SANDBOX_JOB_KEY".into(), "private".into()),
            ("colossus_sandbox_native_inner".into(), "private".into()),
            (OCI_PROXY_CONFIG_VARIABLE.into(), "private".into()),
        ],
    );

    assert_eq!(environment["PATH"], "/explicit/bin");
    assert_eq!(environment["EXPLICIT_ONLY"], "explicit");
    assert_eq!(environment["AMBIENT_ONLY"], "ambient");
    assert!(!environment.contains_key("COLOSSUS_SANDBOX_JOB_KEY"));
    assert!(!environment.contains_key("colossus_sandbox_native_inner"));
    assert!(!environment.contains_key(OCI_PROXY_CONFIG_VARIABLE));
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn native_supervisor_accepts_only_its_strict_target_announcement() {
    let announcement = b"colossus-native-target-pid:42\n";
    assert_eq!(
        native_target_pid(announcement).map(|pid| pid.as_u32()),
        Some(42)
    );
    assert_eq!(
        native_helper_diagnostics(announcement).expect("strip announcement"),
        Vec::<u8>::new()
    );
    assert!(native_target_pid(b"colossus-native-target-pid:nope\n").is_none());
    assert!(native_helper_diagnostics(b"colossus-native-target-pid:nope\n").is_err());
    assert_eq!(
        native_helper_diagnostics(b"setup failed\n").expect("preserve diagnostics"),
        b"setup failed\n"
    );
}

#[test]
fn proxy_authorities_and_private_ranges_are_strict() {
    assert_eq!(
        authority("example.com:8443", 443).expect("authority"),
        ("example.com".into(), 8443)
    );
    assert!(non_public_ip(IpAddr::V4(Ipv4Addr::LOCALHOST)));
    assert!(!non_public_ip(IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8))));
    let resolved =
        resolve_oci_origins(&["http://127.0.0.1:18080".into()]).expect("explicit IP origin");
    assert_eq!(
        resolved["http://127.0.0.1:18080"],
        [SocketAddr::from(([127, 0, 0, 1], 18_080))]
    );
}

#[test]
fn tls_client_hello_server_name_is_extracted_for_connect_enforcement() {
    let records = tls_client_hello("api.example.com");
    assert_eq!(
        tls_server_name(&records).expect("server name"),
        Some("api.example.com".into())
    );
    let mut truncated = records;
    truncated.pop();
    assert!(tls_server_name(&truncated).is_err());
}

fn tls_client_hello(server_name: &str) -> Vec<u8> {
    let mut server_name_extension = Vec::new();
    let name_len = u16::try_from(server_name.len()).expect("name length");
    server_name_extension.extend_from_slice(&(name_len + 3).to_be_bytes());
    server_name_extension.push(0);
    server_name_extension.extend_from_slice(&name_len.to_be_bytes());
    server_name_extension.extend_from_slice(server_name.as_bytes());

    let mut extensions = Vec::new();
    extensions.extend_from_slice(&0_u16.to_be_bytes());
    extensions.extend_from_slice(
        &u16::try_from(server_name_extension.len())
            .expect("extension length")
            .to_be_bytes(),
    );
    extensions.extend_from_slice(&server_name_extension);

    let mut body = Vec::new();
    body.extend_from_slice(&[3, 3]);
    body.extend_from_slice(&[7; 32]);
    body.push(0);
    body.extend_from_slice(&2_u16.to_be_bytes());
    body.extend_from_slice(&[0x13, 0x01]);
    body.push(1);
    body.push(0);
    body.extend_from_slice(
        &u16::try_from(extensions.len())
            .expect("extensions length")
            .to_be_bytes(),
    );
    body.extend_from_slice(&extensions);

    let mut handshake = vec![
        1,
        u8::try_from((body.len() >> 16) & 0xff).expect("length"),
        u8::try_from((body.len() >> 8) & 0xff).expect("length"),
        u8::try_from(body.len() & 0xff).expect("length"),
    ];
    handshake.extend_from_slice(&body);

    let mut record = vec![22, 3, 1];
    record.extend_from_slice(
        &u16::try_from(handshake.len())
            .expect("record length")
            .to_be_bytes(),
    );
    record.extend_from_slice(&handshake);
    record
}

#[test]
fn oci_profile_applies_resource_and_privilege_limits_without_argv_secrets() {
    let directory = tempdir().expect("directory");
    let runtime_path = |name: &str| {
        let executable_name = if cfg!(windows) {
            format!("{name}.exe")
        } else {
            name.to_owned()
        };
        directory.path().join("oci-bin").join(executable_name)
    };
    let docker_runtime = runtime_path("docker");
    let podman_runtime = runtime_path("podman");
    let podman_remote_runtime = runtime_path("podman-remote");
    let unknown_runtime = runtime_path("unknown");
    let mut obligations = PolicyObligations {
        sandbox_backend: "oci".into(),
        sandbox_profile: "test".into(),
        max_output_bytes: 1024,
        max_processes: 2,
        max_memory_bytes: 64 * 1024 * 1024,
        max_concurrency: 1,
        timeout_ms: 1000,
        retention: "test".into(),
        ..PolicyObligations::default()
    };
    obligations
        .filesystem
        .push(colossus_contracts::FilesystemGrant {
            root: directory.path().display().to_string(),
            mode: "write".into(),
        });
    obligations
        .filesystem
        .push(colossus_contracts::FilesystemGrant {
            root: "/usr/bin/example".into(),
            mode: "execute".into(),
        });
    obligations.allowed_environment.push("TOKEN".into());
    let job = SandboxJob {
        streaming: false,
        workspace_identity: None,
        cancel_only: false,
        deadline_unix_ms: None,
        schema_version: 1,
        job_id: "018f0f9b-7b6e-7cc0-8000-000000000002".into(),
        request_id: "request".into(),
        request_hash: "hash".into(),
        decision_id: "decision".into(),
        permit_nonce: "nonce".into(),
        permit_expires_at_unix_ms: i128::MAX,
        executable: PathBuf::from("/usr/bin/example"),
        process: super::ProcessSpec {
            shell_command: false,
            lifetime: None,
            cwd: directory.path().into(),
            args: vec!["check".into()],
            environment: BTreeMap::from([("TOKEN".into(), "secret-value".into())]),
            stdin_base64: None,
            stdin_completion: None,
            timeout_ms: None,
            max_output_bytes: None,
        },
        obligations,
        timeout_ms: 1000,
        proxy_port: None,
        proxy_credential: None,
        oci_runtime: Some(docker_runtime.clone()),
        oci_image: Some(format!("example@sha256:{}", "a".repeat(64))),
        oci_proxy_image: None,
        temporary_root: None,
    };
    validate_process_spec(&job.process, "/usr/bin/example", &job.obligations)
        .expect("exact OCI image executable");
    let mut oversized_request = job.process.clone();
    oversized_request.timeout_ms = Some(job.obligations.timeout_ms.saturating_add(1));
    let error = validate_process_spec(&oversized_request, "/usr/bin/example", &job.obligations)
        .expect_err("timeout above policy ceiling")
        .to_string();
    assert!(error.contains("timeout_ms"));
    assert!(error.contains(&format!("allowed 1..={} ms", job.obligations.timeout_ms)));
    oversized_request.timeout_ms = None;
    oversized_request.max_output_bytes = Some(job.obligations.max_output_bytes.saturating_add(1));
    let error = validate_process_spec(&oversized_request, "/usr/bin/example", &job.obligations)
        .expect_err("output above policy ceiling")
        .to_string();
    assert!(error.contains("max_output_bytes"));
    assert!(error.contains(&format!(
        "allowed 1024..={} bytes",
        job.obligations.max_output_bytes
    )));
    // Validate before launching: too little space for network evidence must not
    // execute the command and later turn a confirmed exit into OutcomeUnknown.
    let mut network_obligations = job.obligations.clone();
    network_obligations.max_output_bytes = 65_536;
    network_obligations.network_destinations = (0..8)
        .map(|i| format!("https://{}{i}.example.test", "a".repeat(40)))
        .collect();
    let mut network_request = job.process.clone();
    network_request.max_output_bytes = Some(1024);
    let error = validate_process_spec(&network_request, "/usr/bin/example", &network_obligations)
        .expect_err("small cap must preserve network evidence")
        .to_string();
    assert!(error.contains("completion and network-origin evidence"));
    network_request.max_output_bytes = Some(4096);
    validate_process_spec(&network_request, "/usr/bin/example", &network_obligations)
        .expect("bounded exact origin list fits");
    network_obligations.network_destinations = vec!["*".into()];
    assert!(
        validate_process_spec(&network_request, "/usr/bin/example", &network_obligations).is_err()
    );
    network_request.max_output_bytes = None;
    validate_process_spec(&network_request, "/usr/bin/example", &network_obligations)
        .expect("policy cap fits wildcard evidence");
    assert_eq!(
        oci_remove_arguments(docker_runtime.as_path(), "job").expect("Docker cleanup"),
        ["container", "rm", "--force", "job"]
    );
    assert_eq!(
        oci_remove_arguments(podman_runtime.as_path(), "job").expect("Podman cleanup"),
        ["container", "rm", "--force", "--time", "0", "job"]
    );
    assert_eq!(
        oci_remove_arguments(podman_remote_runtime.as_path(), "job")
            .expect("Podman remote cleanup"),
        ["container", "rm", "--force", "--time", "0", "job"]
    );
    assert!(oci_remove_arguments(unknown_runtime.as_path(), "job").is_none());

    let names = oci_resource_names(&job.job_id);
    let proxy_image = format!("sha256:{}", "b".repeat(64));
    let docker_proxy =
        oci_proxy_run_arguments(&job, &names, &proxy_image).expect("Docker proxy arguments");
    assert!(!docker_proxy.contains(&"--userns=keep-id".into()));
    assert!(!docker_proxy.contains(&"--user".into()));

    #[cfg(not(unix))]
    {
        let error = oci_command(&job, None).expect_err("OCI unavailable");
        assert!(
            error
                .to_string()
                .contains("OCI execution is unavailable on this platform")
        );
    }

    #[cfg(unix)]
    {
        let docker_search_path = docker_runtime
            .parent()
            .expect("Docker runtime parent")
            .as_os_str()
            .to_owned();
        let mut job = job;
        let command = oci_command(&job, None).expect("OCI command");
        let args = command
            .get_args()
            .map(|value| value.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        assert!(args.contains(&"--network=none".into()));
        assert!(args.contains(&"--pull=never".into()));
        assert!(!args.contains(&"--interactive".into()));
        assert!(args.contains(&"--read-only".into()));
        assert!(args.contains(&"--cap-drop=ALL".into()));
        assert!(args.contains(&"--user".into()));
        assert!(!args.contains(&"--userns=keep-id".into()));
        assert!(args.contains(&"--pids-limit=2".into()));
        assert!(args.contains(&format!("--memory={}", 64 * 1024 * 1024)));
        assert!(!host_process_limits_apply("oci"));
        assert!(host_process_limits_apply("native"));
        assert!(host_process_limits_apply("broker"));
        assert!(host_process_limits_apply("external"));
        assert!(host_process_limits_apply("danger_full_access"));
        assert!(args.contains(&"--entrypoint".into()));
        assert!(args.contains(&"colossus-018f0f9b7b6e7cc08000000000000002".into()));
        assert!(
            !args
                .iter()
                .any(|argument| argument.contains("secret-value"))
        );
        assert!(command.get_envs().any(|(name, value)| {
            name == "TOKEN" && value.is_some_and(|value| value == "secret-value")
        }));
        assert!(command.get_envs().any(|(name, value)| {
            name == "PATH" && value.is_some_and(|value| value == docker_search_path)
        }));

        job.process.stdin_base64 = Some(BASE64.encode(b"request\n"));
        let interactive = oci_command(&job, None).expect("interactive OCI command");
        assert!(
            interactive
                .get_args()
                .any(|argument| argument == "--interactive")
        );
        job.process.stdin_base64 = None;

        job.oci_runtime = Some(podman_runtime.clone());
        let podman = oci_command(&job, None).expect("Podman command");
        assert!(
            podman
                .get_args()
                .any(|argument| argument == "--userns=keep-id")
        );
        assert!(podman.get_envs().any(|(name, value)| {
            name == "PATH" && value.is_some_and(|value| value == docker_search_path)
        }));
        let podman_proxy =
            oci_proxy_run_arguments(&job, &names, &proxy_image).expect("Podman proxy arguments");
        assert!(!podman_proxy.contains(&"--userns=keep-id".into()));
        assert!(!podman_proxy.contains(&"--user".into()));

        job.obligations
            .network_destinations
            .push("https://example.com".into());
        job.oci_proxy_image = Some(format!("sha256:{}", "b".repeat(64)));
        let proxy_address = SocketAddr::from(([10, 88, 0, 2], super::OCI_PROXY_PORT));
        let command = oci_command(&job, Some(proxy_address)).expect("networked OCI command");
        let args = command
            .get_args()
            .map(|value| value.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        assert!(!args.contains(&"--network=none".into()));
        assert!(args.contains(&"--dns=127.0.0.1".into()));
        assert!(args.contains(&super::oci_resource_names(&job.job_id).internal_network));
        assert!(!args.iter().any(|argument| argument.contains("10.88.0.2")));
        assert!(command.get_envs().any(|(name, value)| {
            name == "HTTPS_PROXY" && value.is_some_and(|value| value == "http://10.88.0.2:18080")
        }));
    }
}

#[tokio::test]
async fn filesystem_and_http_content_denied_post_effect_never_reaches_the_caller() {
    let directory = tempdir().expect("directory");
    let file_secret = "filesystem-private-content";
    let file = directory.path().join("private.txt");
    std::fs::write(&file, file_secret).expect("file fixture");
    let file_journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let file_policy = BuiltInPolicy::offline_default()
        .with_action("filesystem.read", DecisionOutcome::Allow)
        .with_filesystem_read_root(directory.path().display().to_string())
        .with_post_effect(true);
    let file_gateway = EffectGateway::new(
        Arc::clone(&file_journal),
        Arc::new(AdapterPostDenyPolicy(file_policy)),
        Arc::new(DenyApproval),
        SafetyKernel::new(["filesystem.read".into()]),
        [51_u8; 32],
    );
    let mut file_request = effect_request(
        system_actor("filesystem-post-deny"),
        "filesystem.read",
        file.display().to_string(),
        json!({}),
    );
    file_request.capabilities = vec!["filesystem.read".into()];
    let file_error = file_gateway
        .execute(file_request, &FilesystemExecutor::new())
        .await
        .expect_err("filesystem post-effect denial");
    assert!(
        file_error
            .to_string()
            .contains("post-effect release denied")
    );
    assert!(!file_error.to_string().contains(file_secret));
    let file_events = file_journal.read_global(1, 30).expect("file events");
    assert!(
        file_events
            .iter()
            .any(|event| event.event_type == "effect.release_denied.v1")
    );
    assert!(
        file_events
            .iter()
            .all(|event| event.event_type != "effect.completed.v1")
    );

    let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("listen");
    let address = listener.local_addr().expect("address");
    let http_secret = "network-private-content";
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let mut request = [0_u8; 1024];
        let _ = stream.read(&mut request).await.expect("read");
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: text/plain\r\n\r\n{http_secret}",
            http_secret.len()
        );
        stream.write_all(response.as_bytes()).await.expect("write");
    });
    let origin = format!("http://{address}");
    let url = format!("{origin}/private");
    let http_journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let http_policy = BuiltInPolicy::offline_default()
        .with_action("network.http", DecisionOutcome::Allow)
        .with_network_destination(&origin)
        .with_post_effect(true);
    let http_gateway = EffectGateway::new(
        Arc::clone(&http_journal),
        Arc::new(AdapterPostDenyPolicy(http_policy)),
        Arc::new(DenyApproval),
        SafetyKernel::new(["network.http".into()]),
        [52_u8; 32],
    );
    let mut http_request = effect_request(
        system_actor("http-post-deny"),
        "network.http",
        url,
        json!({"method": "GET", "headers": {}}),
    );
    http_request.capabilities = vec!["network.http".into()];
    let http_error = http_gateway
        .execute(http_request, &HttpExecutor::new())
        .await
        .expect_err("HTTP post-effect denial");
    assert!(
        http_error
            .to_string()
            .contains("post-effect release denied")
    );
    assert!(!http_error.to_string().contains(http_secret));
    let http_events = http_journal.read_global(1, 30).expect("HTTP events");
    assert!(
        http_events
            .iter()
            .any(|event| event.event_type == "effect.release_denied.v1")
    );
    assert!(
        http_events
            .iter()
            .all(|event| event.event_type != "effect.completed.v1")
    );
    server.await.expect("server");
}

#[cfg(unix)]
#[tokio::test]
async fn filesystem_symlink_escape_is_denied_before_release() {
    use std::os::unix::fs::symlink;

    let allowed = tempdir().expect("allowed");
    let denied = tempdir().expect("denied");
    let secret = denied.path().join("secret");
    std::fs::write(&secret, "secret").expect("secret");
    let escape = allowed.path().join("escape");
    symlink(&secret, &escape).expect("symlink");
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let policy = BuiltInPolicy::offline_default()
        .with_action("filesystem.read", DecisionOutcome::Allow)
        .with_filesystem_read_root(allowed.path().display().to_string());
    let gateway = EffectGateway::new(
        journal,
        Arc::new(policy),
        Arc::new(DenyApproval),
        SafetyKernel::new(["filesystem.read".into()]),
        [4_u8; 32],
    );
    let mut request = effect_request(
        system_actor("test"),
        "filesystem.read",
        escape.display().to_string(),
        json!({}),
    );
    request.capabilities = vec!["filesystem.read".into()];
    assert!(
        gateway
            .execute(request, &FilesystemExecutor::new())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn filesystem_write_is_permit_bound_and_atomic() {
    let directory = tempdir().expect("directory");
    let target = directory.path().join("created.txt");
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let policy = BuiltInPolicy::offline_default()
        .with_action("filesystem.write", DecisionOutcome::Allow)
        .with_filesystem_root(directory.path().display().to_string(), "write");
    let gateway = EffectGateway::new(
        journal,
        Arc::new(policy),
        Arc::new(DenyApproval),
        SafetyKernel::new(["filesystem.write".into()]),
        [4_u8; 32],
    );
    let mut request = effect_request(
        system_actor("test"),
        "filesystem.write",
        target.display().to_string(),
        json!({
            "operation": "write",
            "display_path": "created.txt",
            "text": "hello hello",
            "mode": "create",
        }),
    );
    request.capabilities = vec!["filesystem.write".into()];
    let written = gateway
        .execute(request, &FilesystemExecutor::new())
        .await
        .expect("write");
    let written: serde_json::Value = serde_json::from_slice(&written.bytes).expect("write JSON");
    assert_eq!(written["path"], "created.txt");
    assert_eq!(written["changed_line_ranges"][0]["start"], 1);
    assert!(
        written["diff"]
            .as_str()
            .is_some_and(|diff| diff.contains("+hello hello"))
    );

    let mut request = effect_request(
        system_actor("test"),
        "filesystem.write",
        target.display().to_string(),
        json!({
            "operation": "replace",
            "display_path": "created.txt",
            "old": "hello",
            "new": "hi",
            "replace_all": true,
        }),
    );
    request.capabilities = vec!["filesystem.write".into()];
    let replaced = gateway
        .execute(request, &FilesystemExecutor::new())
        .await
        .expect("replace");
    let replaced: serde_json::Value =
        serde_json::from_slice(&replaced.bytes).expect("replace JSON");
    assert_eq!(replaced["replacements"], 2);
    assert!(
        replaced["diff"]
            .as_str()
            .is_some_and(|diff| { diff.contains("-hello hello") && diff.contains("+hi hi") })
    );
    assert_eq!(std::fs::read_to_string(target).expect("read"), "hi hi");
}

#[tokio::test]
async fn patch_preview_apply_and_reverse_are_permit_bound_and_atomic() {
    let directory = tempdir().expect("directory");
    let target = directory.path().join("note.txt");
    std::fs::write(&target, "alpha\nbeta\n").expect("fixture");
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let policy = BuiltInPolicy::offline_default()
        .with_post_effect(true)
        .with_action("patch.preview", DecisionOutcome::Allow)
        .with_action("patch.apply", DecisionOutcome::RequireApproval)
        .with_action("patch.reverse", DecisionOutcome::RequireApproval)
        .with_filesystem_root(directory.path().display().to_string(), "write");
    let gateway = EffectGateway::new(
        Arc::clone(&journal),
        Arc::new(policy),
        Arc::new(colossus_policy::AllowApproval {
            approved_by: "test-operator".into(),
        }),
        SafetyKernel::new([
            "patch.preview".into(),
            "patch.apply".into(),
            "patch.reverse".into(),
        ]),
        [41_u8; 32],
    );
    let effect = |action: &str, old: &str, new: &str| {
        let mut request = effect_request(
            system_actor("test"),
            action,
            target.display().to_string(),
            json!({
                "operation": "replace",
                "display_path": "note.txt",
                "old": old,
                "new": new,
                "replace_all": false,
            }),
        );
        request.capabilities = vec![action.into()];
        request
    };
    let preview = gateway
        .execute(
            effect("patch.preview", "beta", "gamma"),
            &FilesystemExecutor::new(),
        )
        .await
        .expect("preview");
    let preview: serde_json::Value = serde_json::from_slice(&preview.bytes).expect("preview JSON");
    assert!(
        preview["diff"]
            .as_str()
            .is_some_and(|diff| diff.contains("+gamma"))
    );
    assert_eq!(
        std::fs::read_to_string(&target).expect("read"),
        "alpha\nbeta\n"
    );

    gateway
        .execute(
            effect("patch.apply", "beta", "gamma"),
            &FilesystemExecutor::new(),
        )
        .await
        .expect("apply");
    assert_eq!(
        std::fs::read_to_string(&target).expect("read"),
        "alpha\ngamma\n"
    );
    gateway
        .execute(
            effect("patch.reverse", "gamma", "beta"),
            &FilesystemExecutor::new(),
        )
        .await
        .expect("reverse");
    assert_eq!(
        std::fs::read_to_string(&target).expect("read"),
        "alpha\nbeta\n"
    );
    let event_types = journal
        .read_global(1, 100)
        .expect("events")
        .into_iter()
        .map(|event| event.event_type)
        .collect::<Vec<_>>();
    assert!(event_types.contains(&"approval.granted.v1".into()));
    assert!(event_types.contains(&"effect.release_requested.v1".into()));
}

#[tokio::test]
async fn filesystem_search_is_bounded_utf8_only_and_skips_control_state() {
    let directory = tempdir().expect("directory");
    std::fs::create_dir_all(directory.path().join("src")).expect("src");
    std::fs::create_dir_all(directory.path().join(".colossus")).expect("control");
    std::fs::write(
        directory.path().join("src/example.rs"),
        "first\nNeedle here\nneedle again\n",
    )
    .expect("fixture");
    std::fs::write(directory.path().join("src/blob.bin"), b"needle\0hidden")
        .expect("binary fixture");
    std::fs::write(directory.path().join(".colossus/secret"), "needle secret")
        .expect("control fixture");
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let policy = BuiltInPolicy::offline_default()
        .with_action("filesystem.search", DecisionOutcome::Allow)
        .with_filesystem_read_root(directory.path().display().to_string());
    let gateway = EffectGateway::new(
        journal,
        Arc::new(policy),
        Arc::new(DenyApproval),
        SafetyKernel::new(["filesystem.search".into()]),
        [4_u8; 32],
    );
    let mut request = effect_request(
        system_actor("test"),
        "filesystem.search",
        directory.path().display().to_string(),
        json!({
            "pattern": "needle",
            "regex": false,
            "case_sensitive": false,
            "glob": "**/*.rs",
            "max_matches": 1,
        }),
    );
    request.capabilities = vec!["filesystem.search".into()];
    let result = gateway
        .execute(request, &FilesystemExecutor::new())
        .await
        .expect("search");
    let value: serde_json::Value = serde_json::from_slice(&result.bytes).expect("JSON");
    let match_path = value["matches"][0]["path"]
        .as_str()
        .expect("match path")
        .replace('\\', "/");
    assert_eq!(match_path, "src/example.rs");
    assert_eq!(value["matches"][0]["line"], 2);
    assert_eq!(value["matches"][0]["column"], 1);
    assert_eq!(value["truncated"], true);
    assert_eq!(value["matches"].as_array().map(Vec::len), Some(1));
}

#[test]
fn ambient_workspace_search_respects_repository_ignores_and_releases_context() {
    let directory = tempdir().expect("directory");
    std::fs::create_dir_all(directory.path().join(".git")).expect("git marker");
    std::fs::create_dir_all(directory.path().join("target")).expect("ignored directory");
    std::fs::create_dir_all(directory.path().join(".colossus")).expect("control directory");
    std::fs::write(directory.path().join(".gitignore"), "target/\n").expect("ignore file");
    std::fs::write(
        directory.path().join("visible.md"),
        "before\nunique needle\nafter\n",
    )
    .expect("visible fixture");
    std::fs::write(directory.path().join("target/ignored.md"), "unique needle")
        .expect("ignored fixture");
    std::fs::write(directory.path().join(".colossus/secret"), "unique needle")
        .expect("control fixture");
    let application_home = directory.path().join("custom-home");
    std::fs::create_dir(&application_home).expect("application home");
    std::fs::write(application_home.join("plugin.md"), "unique needle")
        .expect("bundled content must not become repository evidence");

    let result = search_files(
        directory.path(),
        &json!({
            "pattern": "unique needle",
            "regex": false,
            "case_sensitive": true,
            "max_matches": 10,
            "context_lines": 1,
            "workspace_scoped": true,
        }),
        1024 * 1024,
        true,
        &[application_home],
        &super::ProtectedFilesystem::default()
            .snapshot()
            .expect("unprotected snapshot"),
    )
    .expect("workspace-scoped ambient search");
    let value: serde_json::Value = serde_json::from_slice(&result.bytes).expect("JSON");
    let matches = value["matches"].as_array().expect("matches");
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0]["path"], "visible.md");
    assert_eq!(matches[0]["text"], "1: before\n2: unique needle\n3: after");
}

#[tokio::test]
async fn worm_http_requires_body_and_object_key_hash_binding() {
    let origin = "https://127.0.0.1:1";
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let policy = BuiltInPolicy::offline_default()
        .with_action("audit.export.worm.write", DecisionOutcome::Allow)
        .with_network_destination(origin);
    let gateway = EffectGateway::new(
        Arc::clone(&journal),
        Arc::new(policy),
        Arc::new(DenyApproval),
        SafetyKernel::new(["audit.export.worm.write".into()]),
        [90_u8; 32],
    );
    let body = br#"{"event":"redacted"}"#;
    let content_hash = sha256_hex(body);
    let request = |resource: &str, hash: &str| {
        let mut request = effect_request(
            system_actor("test"),
            "audit.export.worm.write",
            resource,
            json!({
                "method": "PUT",
                "create_only": true,
                "body_base64": BASE64.encode(body),
                "content_sha256": hash,
            }),
        );
        request.capabilities = vec!["audit.export.worm.write".into()];
        request
    };

    let mismatch = gateway
        .execute(
            request(
                &format!(
                    "{origin}/00000000000000000001-event-{}.json",
                    "0".repeat(64)
                ),
                &"0".repeat(64),
            ),
            &HttpExecutor::new(),
        )
        .await
        .expect_err("mismatched body hash must fail");
    assert!(mismatch.to_string().contains("content hash"));

    let unbound = gateway
        .execute(
            request(&format!("{origin}/event.json"), &content_hash),
            &HttpExecutor::new(),
        )
        .await
        .expect_err("unbound object key must fail");
    assert!(unbound.to_string().contains("object key"));
}

#[tokio::test]
async fn brokered_http_is_exact_origin_bounded_and_post_authorized() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("listen");
    let address = listener.local_addr().expect("address");
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let mut request = [0_u8; 1024];
        let _ = stream.read(&mut request).await.expect("read");
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nContent-Type: text/plain\r\n\r\nok",
            )
            .await
            .expect("write");
    });
    let origin = format!("http://{address}");
    let url = format!("{origin}/health");
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let policy = BuiltInPolicy::offline_default()
        .with_action("network.http", DecisionOutcome::Allow)
        .with_network_destination(&origin);
    let gateway = EffectGateway::new(
        Arc::clone(&journal),
        Arc::new(policy),
        Arc::new(DenyApproval),
        SafetyKernel::new(["network.http".into()]),
        [4_u8; 32],
    );
    let mut request = effect_request(
        system_actor("test"),
        "network.http",
        &url,
        json!({"method": "GET", "headers": {}}),
    );
    request.capabilities = vec!["network.http".into()];
    let result = gateway
        .execute(request, &HttpExecutor::new())
        .await
        .expect("request");
    assert_eq!(result.bytes, b"ok");
    assert!(
        journal
            .read_global(1, 30)
            .expect("events")
            .iter()
            .any(|event| event.event_type == "effect.release_requested.v1")
    );
    server.await.expect("server");
}

#[tokio::test]
async fn ambient_http_accepts_loopback_without_a_destination_grant() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.expect("listen");
    let address = listener.local_addr().expect("address");
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.expect("accept");
        let mut request = [0_u8; 1024];
        let _ = stream.read(&mut request).await.expect("read");
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\nambient")
            .await
            .expect("write");
    });
    let url = format!("http://{address}/ambient");
    let policy = BuiltInPolicy::offline_default()
        .with_action("network.http", DecisionOutcome::Allow)
        .with_sandbox("danger_full_access", "test", false)
        .with_resource_authority(ResourceAuthority::Ambient);
    let gateway = EffectGateway::new(
        Arc::new(InMemoryEventJournal::default()),
        Arc::new(policy),
        Arc::new(DenyApproval),
        SafetyKernel::new(["network.http".into()]).with_sandbox_boundary_gate(Arc::new(
            SandboxBoundaryGate::new(Some(SandboxBoundaryMode::DangerFullAccess), true),
        )),
        [5_u8; 32],
    );
    let mut request = effect_request(
        system_actor("ambient-http"),
        "network.http",
        &url,
        json!({"method": "GET", "headers": {}}),
    );
    request.capabilities = vec!["network.http".into()];
    let result = gateway
        .execute(request, &HttpExecutor::new())
        .await
        .expect("ambient loopback request");
    assert_eq!(result.bytes, b"ambient");
    server.await.expect("server");
}

#[tokio::test]
async fn remote_plaintext_http_requires_ambient_authority_in_the_permit() {
    let endpoint = "http://192.0.2.1:9/plaintext";
    let request = || {
        let mut request = effect_request(
            system_actor("plaintext-http"),
            "network.http",
            endpoint,
            json!({"method": "GET", "headers": {}}),
        );
        request.capabilities = vec!["network.http".into()];
        request
    };

    let declared = EffectGateway::new(
        Arc::new(InMemoryEventJournal::default()),
        Arc::new(
            BuiltInPolicy::offline_default()
                .with_action("network.http", DecisionOutcome::Allow)
                .with_network_destination("http://192.0.2.1:9"),
        ),
        Arc::new(DenyApproval),
        SafetyKernel::new(["network.http".into()]),
        [69_u8; 32],
    );
    let error = declared
        .execute(request(), &HttpExecutor::new())
        .await
        .expect_err("declared exact origin must not authorize remote plaintext HTTP");
    assert!(
        error
            .to_string()
            .contains("requires ambient resource authority")
    );

    let ambient = EffectGateway::new(
        Arc::new(InMemoryEventJournal::default()),
        Arc::new(
            BuiltInPolicy::offline_default()
                .with_action("network.http", DecisionOutcome::Allow)
                .with_sandbox("danger_full_access", "test", false)
                .with_resource_authority(ResourceAuthority::Ambient)
                .with_limits(25, 1024 * 1024, 1, 64 * 1024 * 1024, 1),
        ),
        Arc::new(DenyApproval),
        SafetyKernel::new(["network.http".into()]).with_sandbox_boundary_gate(Arc::new(
            SandboxBoundaryGate::new(Some(SandboxBoundaryMode::DangerFullAccess), true),
        )),
        [70_u8; 32],
    );
    let result = ambient.execute(request(), &HttpExecutor::new()).await;
    assert!(result.as_ref().err().is_none_or(|error| {
        !error
            .to_string()
            .contains("requires ambient resource authority")
    }));
}

#[tokio::test]
async fn allowlist_proxy_rejects_an_unlisted_origin_without_connecting_upstream() {
    let proxy = AllowlistProxy::start(vec!["https://example.com".into()])
        .await
        .expect("proxy");
    let mut stream = TcpStream::connect(("127.0.0.1", proxy.port()))
        .await
        .expect("connect");
    stream
        .write_all(b"CONNECT denied.example:443 HTTP/1.1\r\nHost: denied.example\r\n\r\n")
        .await
        .expect("write");
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.expect("response");
    assert!(response.starts_with(b"HTTP/1.1 403"));
    assert!(proxy.observed_origins().is_empty());
}

#[tokio::test]
async fn public_wildcard_proxy_rejects_loopback_without_an_exact_origin() {
    let upstream = TcpListener::bind(("127.0.0.1", 0)).await.expect("listen");
    let address = upstream.local_addr().expect("address");
    let proxy = AllowlistProxy::start(vec!["*".into()])
        .await
        .expect("proxy");
    let mut stream = TcpStream::connect(("127.0.0.1", proxy.port()))
        .await
        .expect("connect");
    stream
        .write_all(
            format!(
                "GET http://{address}/metadata HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .expect("write");
    let mut response = Vec::new();
    stream.read_to_end(&mut response).await.expect("response");
    assert!(response.starts_with(b"HTTP/1.1 403"));
    assert!(
        tokio::time::timeout(Duration::from_millis(50), upstream.accept())
            .await
            .is_err(),
        "wildcard request reached a loopback upstream"
    );
}

#[tokio::test]
async fn authenticated_allowlist_proxy_rejects_missing_credentials_and_strips_valid_ones() {
    for dual_stack in [false, true] {
        let upstream = TcpListener::bind(("127.0.0.1", 0)).await.expect("listen");
        let address = upstream.local_addr().expect("address");
        let origin = format!("http://{address}");
        let credential = "a".repeat(64);
        let authorization = format!("Basic {}", BASE64.encode(format!("colossus:{credential}")));
        let proxy = if dual_stack {
            AllowlistProxy::start_with_authorization(
                vec![origin.clone()],
                Some(authorization.clone()),
                true,
            )
            .await
        } else {
            AllowlistProxy::start_authenticated(vec![origin.clone()], &credential).await
        }
        .expect("authenticated proxy");
        let mut endpoints = vec![proxy.address];
        if dual_stack {
            endpoints.push(SocketAddr::new(
                IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
                proxy.port(),
            ));
        }
        let requests = endpoints.len();
        let server = tokio::spawn(async move {
            for _ in 0..requests {
                let (mut stream, _) = upstream.accept().await.expect("authorized accept");
                let mut request = Vec::new();
                let mut buffer = [0_u8; 1024];
                while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                    let count = stream.read(&mut buffer).await.expect("authorized read");
                    assert!(count > 0);
                    request.extend_from_slice(&buffer[..count]);
                    assert!(request.len() <= 16 * 1024);
                }
                assert!(
                    !String::from_utf8_lossy(&request)
                        .to_ascii_lowercase()
                        .contains("proxy-authorization:")
                );
                stream
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                    )
                    .await
                    .expect("authorized response");
            }
        });
        for endpoint in &endpoints {
            let response = proxy_test_response(
                *endpoint,
                format!("GET {origin}/denied HTTP/1.1\r\nHost: {address}\r\n\r\n"),
            )
            .await;
            assert!(response.starts_with(b"HTTP/1.1 407"));
            let response = proxy_test_response(*endpoint,
                format!("GET http://127.0.0.1:1/denied HTTP/1.1\r\nHost: 127.0.0.1:1\r\nProxy-Authorization: {authorization}\r\n\r\n"),
            ).await;
            assert!(response.starts_with(b"HTTP/1.1 403"));
            let response = proxy_test_response(*endpoint,
                format!("GET {origin}/allowed HTTP/1.1\r\nHost: {address}\r\nProxy-Authorization: {authorization}\r\nConnection: close\r\n\r\n"),
            ).await;
            assert!(response.starts_with(b"HTTP/1.1 200"));
            assert!(response.ends_with(b"ok"));
        }
        server.await.expect("server");
        assert_eq!(proxy.observed_origins(), vec![origin]);
        drop(proxy);
        for endpoint in endpoints {
            tokio::time::timeout(Duration::from_secs(5), async {
                while let Ok(stream) = TcpStream::connect(endpoint).await {
                    drop(stream);
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("private proxy listener closes on drop");
        }
    }
}

async fn proxy_test_response(endpoint: SocketAddr, request: String) -> Vec<u8> {
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut stream = TcpStream::connect(endpoint).await.expect("proxy connect");
        stream
            .write_all(request.as_bytes())
            .await
            .expect("proxy request");
        let mut response = Vec::new();
        stream
            .read_to_end(&mut response)
            .await
            .expect("proxy response");
        response
    })
    .await
    .expect("proxy response deadline")
}

#[tokio::test]
async fn allowlist_proxy_forwards_an_exact_http_origin() {
    let upstream = TcpListener::bind(("127.0.0.1", 0)).await.expect("listen");
    let address = upstream.local_addr().expect("address");
    let server = tokio::spawn(async move {
        let (mut stream, _) = upstream.accept().await.expect("accept");
        let mut request = Vec::new();
        let mut buffer = [0_u8; 1024];
        while !request.windows(4).any(|window| window == b"\r\n\r\n") {
            let count = stream.read(&mut buffer).await.expect("read");
            assert!(count > 0);
            request.extend_from_slice(&buffer[..count]);
        }
        assert!(request.starts_with(b"GET /health HTTP/1.1\r\n"));
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .await
            .expect("response");
    });
    let origin = format!("http://{address}");
    let proxy = AllowlistProxy::start(vec![origin.clone()])
        .await
        .expect("proxy");
    let mut client = TcpStream::connect(("127.0.0.1", proxy.port()))
        .await
        .expect("connect");
    client
        .write_all(
            format!("GET {origin}/health HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .await
        .expect("request");
    let mut response = Vec::new();
    client.read_to_end(&mut response).await.expect("response");
    assert!(response.starts_with(b"HTTP/1.1 200 OK"));
    assert!(response.ends_with(b"ok"));
    server.await.expect("server");
    assert_eq!(proxy.observed_origins(), [origin]);
}

#[tokio::test]
async fn allowlist_proxy_rejects_conflicting_http_host_and_tls_server_name() {
    let proxy = AllowlistProxy::start(vec![
        "http://example.com".into(),
        "https://example.com".into(),
    ])
    .await
    .expect("proxy");

    let mut http = TcpStream::connect(("127.0.0.1", proxy.port()))
        .await
        .expect("connect HTTP");
    http.write_all(b"GET http://example.com/ HTTP/1.1\r\nHost: attacker.example\r\n\r\n")
        .await
        .expect("write HTTP");
    let mut response = Vec::new();
    http.read_to_end(&mut response).await.expect("HTTP close");
    assert!(response.is_empty());

    let mut tls = TcpStream::connect(("127.0.0.1", proxy.port()))
        .await
        .expect("connect TLS");
    tls.write_all(b"CONNECT example.com:443 HTTP/1.1\r\nHost: example.com\r\n\r\n")
        .await
        .expect("write CONNECT");
    let expected = b"HTTP/1.1 200 Connection Established\r\n\r\n";
    let mut established = vec![0_u8; expected.len()];
    tls.read_exact(&mut established)
        .await
        .expect("CONNECT response");
    assert_eq!(&established, expected);
    tls.write_all(&tls_client_hello("attacker.example"))
        .await
        .expect("write ClientHello");
    let mut response = Vec::new();
    tls.read_to_end(&mut response).await.expect("TLS close");
    assert!(response.is_empty());
}
