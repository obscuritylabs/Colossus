//! Native managed-sidecar bootstrap and pinned-gRPC lifecycle acceptance test.

#![cfg(unix)]

use colossus_api::{ApiScope, IdempotencyKey, scopes};
use colossus_sdk::{
    ApiMajor, AppPrivateInstanceDir, BackendKind, Colossus, CreateRunRequest, GetRunRequest,
    InputContentPart, InstanceId, ManagedAccessProfile, ManagedJournalPayloadMode,
    ManagedOtlpProtocol, ManagedRuntimeConfig, ManagedTelemetryConfig, NativeSidecarLifecycle,
    NativeSidecarStatus, RunMode, RunStatus, Secret, Sha256Digest, SidecarApplicationGrant,
    SidecarApprovalBrokerGrant, SidecarBootstrapConfig, SidecarOptions, VerifiedExecutable,
};
use colossus_worker_protocol::{WorkerControlClient, worker_ipc_endpoint};
use sha2::{Digest as _, Sha256};
use std::{
    collections::BTreeMap,
    fs::{File, Permissions},
    io::Read as _,
    os::unix::fs::PermissionsExt as _,
    path::Path,
    time::Duration,
};
use uuid::Uuid;
use zeroize::Zeroizing;

const KEYRING_SERVICE: &str = "com.obscuritylabs.colossus.managed-runtime";

fn current_workspace_identity(metadata: &std::fs::Metadata) -> colossus_sdk::WorkspaceIdentity {
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt as _;

        colossus_sdk::WorkspaceIdentity::from_macos_parts(
            metadata.st_dev(),
            metadata.st_ino(),
            metadata.st_birthtime(),
            metadata.st_birthtime_nsec(),
        )
        .expect("current workspace identity")
    }
    #[cfg(not(target_os = "macos"))]
    {
        use std::os::unix::fs::MetadataExt as _;

        colossus_sdk::WorkspaceIdentity::from_unix_parts(metadata.dev(), metadata.ino())
    }
}

struct KeyringCleanup {
    instance_id: Uuid,
}

impl Drop for KeyringCleanup {
    fn drop(&mut self) {
        for account in [
            format!("journal-key:journal-{}", self.instance_id),
            format!("signing-key:checkpoint-{}", self.instance_id),
            format!("journal-anchor:journal-{}", self.instance_id),
        ] {
            delete_test_credential(&account);
        }
    }
}

#[cfg(target_os = "macos")]
fn delete_test_credential(account: &str) {
    let _ = std::process::Command::new("/usr/bin/security")
        .env_clear()
        .args([
            "delete-generic-password",
            "-s",
            KEYRING_SERVICE,
            "-a",
            account,
        ])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

#[cfg(not(target_os = "macos"))]
fn delete_test_credential(account: &str) {
    if let Ok(entry) = colossus_credentials::SystemCredentialEntry::new(KEYRING_SERVICE, account) {
        let _ = entry.delete();
    }
}

fn executable_digest(path: &Path) -> [u8; 32] {
    let mut file = File::open(path).expect("open sidecar executable");
    let mut digest = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).expect("read executable");
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    digest.finalize().into()
}

async fn wait_for_terminal_run(client: &Colossus, run_id: &str) -> RunStatus {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let run = client
                .get_run(GetRunRequest {
                    run_id: run_id.to_owned(),
                })
                .await
                .expect("get run")
                .run;
            if matches!(
                run.status,
                RunStatus::Completed
                    | RunStatus::Failed
                    | RunStatus::Cancelled
                    | RunStatus::Interrupted
                    | RunStatus::OutcomeUnknown
            ) {
                return run.status;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("run terminal timeout")
}

/// Live acceptance requires a usable platform credential store and loopback sockets.
#[tokio::test]
#[ignore = "requires a native credential store and loopback networking"]
async fn verified_sidecar_bootstraps_pinned_grpc_and_closes_by_guardian_eof() {
    exercise_sidecar(None).await;
}

#[cfg(all(target_os = "macos", feature = "macos-browser-functional-preview"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "requires verified extracted Desktop, platform credential store and loopback"]
async fn packaged_mac_sidecar_opens_browser() {
    let app =
        std::env::var_os("COLOSSUS_MAC_BROWSER_TEST_APP").expect("verified installed Mac app");
    let executable = Path::new(&app)
        .canonicalize()
        .unwrap()
        .join("Contents/MacOS/colossus-sidecar");
    exercise_sidecar(Some(&executable)).await;
}

async fn exercise_sidecar(installed: Option<&Path>) {
    let workspace = tempfile::tempdir().expect("workspace");
    let instance_root = tempfile::Builder::new()
        .permissions(Permissions::from_mode(0o700))
        .tempdir()
        .expect("instance root");
    let instance = instance_root
        .path()
        .join("managed-local")
        .join("d".repeat(64));
    std::fs::create_dir_all(&instance).expect("desktop-shaped instance");
    std::fs::set_permissions(&instance, Permissions::from_mode(0o700))
        .expect("instance permissions");
    let workspace = std::fs::canonicalize(workspace.path()).expect("canonical workspace");
    let workspace_metadata = std::fs::symlink_metadata(&workspace).expect("workspace metadata");
    let instance_dir = std::fs::canonicalize(&instance).expect("canonical instance");
    let executable_bundle = tempfile::tempdir().expect("executable bundle");
    let executable = if let Some(path) = installed {
        path.to_owned()
    } else {
        let executable = executable_bundle.path().join("colossus-sidecar");
        std::fs::copy(env!("CARGO_BIN_EXE_colossus-sidecar"), &executable)
            .expect("copy stable sidecar executable");
        std::fs::set_permissions(&executable, Permissions::from_mode(0o500))
            .expect("sidecar executable permissions");
        executable
    };
    let instance_id = Uuid::now_v7();
    let _cleanup = KeyringCleanup { instance_id };
    let grant = SidecarApplicationGrant::new(
        "app:native-sidecar-acceptance",
        [
            ApiScope::new(scopes::RUNS_EXECUTE).expect("execute scope"),
            ApiScope::new(scopes::RUNS_READ).expect("read scope"),
        ],
        ["primary".into()],
        Vec::<String>::new(),
    )
    .expect("grant");
    let mut runtime_config = ManagedRuntimeConfig::echo(ManagedAccessProfile::Minimal);
    let page = if installed.is_some() {
        use colossus_sdk::ManagedFieldOverride;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        runtime_config = ManagedRuntimeConfig::echo(ManagedAccessProfile::Pinned);
        runtime_config.field_overrides = vec![
            ManagedFieldOverride {
                field_id: "access.tools.include".into(),
                value: serde_json::json!(["browser.open", "browser.close"]),
            },
            ManagedFieldOverride {
                field_id: "access.actions.allow".into(),
                value: serde_json::json!(["browser.open", "browser.close"]),
            },
            ManagedFieldOverride {
                field_id: "sandbox.networkDestinations".into(),
                value: serde_json::json!([origin]),
            },
        ];
        Some(listener)
    } else {
        None
    };
    runtime_config.telemetry = Some(ManagedTelemetryConfig {
        name: "colossus-sidecar-acceptance".into(),
        endpoint: Some("http://127.0.0.1:9".into()),
        protocol: ManagedOtlpProtocol::HttpProtobuf,
        timeout_ms: 100,
        traces_enabled: false,
        trace_sample_ratio_millionths: 0,
        metrics_enabled: false,
        metric_export_interval_ms: 60_000,
        logs_otlp: true,
        logs_stdout_json: false,
        journal_payloads: ManagedJournalPayloadMode::Disabled,
        acknowledge_sensitive_content: false,
        acknowledge_insecure_transport: false,
        resource_attributes: BTreeMap::new(),
    });
    let bootstrap = SidecarBootstrapConfig::new(&workspace, runtime_config, grant)
        .expect("bootstrap")
        .with_colossus_home(
            instance_root
                .path()
                .canonicalize()
                .expect("private root")
                .join("home"),
        )
        .expect("explicit isolated Colossus home")
        .with_expected_workspace_identity(current_workspace_identity(&workspace_metadata))
        .expect("expected workspace identity");
    let bootstrap = bootstrap
        .with_approval_broker_grant(
            SidecarApprovalBrokerGrant::new("app:native-sidecar-acceptance", ["primary".into()])
                .expect("approval broker grant"),
        )
        .expect("approval broker bootstrap")
        .with_worker_ipc_authentication(
            Secret::new(vec![0x5a; 32]).expect("bounded worker authentication"),
        )
        .expect("worker authentication bootstrap")
        .with_connector_grant(
            SidecarApplicationGrant::new(
                "app:cloud-connector-acceptance",
                [
                    ApiScope::new(scopes::RUNS_EXECUTE).unwrap(),
                    ApiScope::new(scopes::RUNS_READ).unwrap(),
                ],
                ["primary".into()],
                Vec::<String>::new(),
            )
            .unwrap(),
        )
        .expect("independent connector grant");
    let bootstrap = if installed.is_some() {
        let mut key = [0; 16];
        getrandom::fill(&mut key).unwrap();
        bootstrap
            .with_native_browser_authentication(Secret::new(hex::encode(key).into_bytes()).unwrap())
            .unwrap()
    } else {
        bootstrap
    };
    let lifecycle = NativeSidecarLifecycle::new(bootstrap);
    assert_eq!(lifecycle.status(), NativeSidecarStatus::Starting);
    let options = SidecarOptions::new(
        InstanceId::from_uuid(instance_id),
        AppPrivateInstanceDir::new(&instance_dir).expect("instance directory"),
        VerifiedExecutable::new(
            &executable,
            Sha256Digest::from_bytes(executable_digest(&executable)),
        )
        .expect("verified executable"),
        ApiMajor::new(1).expect("API major"),
    )
    .expect("sidecar options");
    let native = lifecycle
        .native_browser_client(&options)
        .expect("native browser enrollment");
    let client = Colossus::start_sidecar(&lifecycle, options)
        .await
        .expect("start sidecar");
    assert_eq!(lifecycle.status(), NativeSidecarStatus::Ready);
    assert_eq!(client.backend_kind(), BackendKind::Sidecar);
    if let Some(native) = native {
        assert!(native.available().await.expect("packaged browser probe"));
        verify_browser(native, page.expect("loopback fixture")).await;
        client.close().await.expect("close installed worker");
        return;
    }
    assert!(installed.is_none(), "missing installed browser enrollment");
    let worker = WorkerControlClient::new(
        worker_ipc_endpoint(&instance_dir.join("state.redb")).expect("worker endpoint"),
        Zeroizing::new([0x5a; 32]),
    )
    .expect("worker control client");
    let inventory = worker.plugins().await.expect("embedded core inventory");
    assert_eq!(inventory[0]["manifest"]["name"], "colossus");
    assert_eq!(inventory[0]["origin"], "bundled");
    let skills = inventory[0]["skills"].as_array().expect("core skills");
    assert_eq!(skills.len(), 5);
    for name in [
        "coding",
        "documentation",
        "security-review",
        "plugin-authoring",
        "schedule-task",
    ] {
        assert!(
            skills
                .iter()
                .any(|skill| skill["id"] == format!("colossus/{name}"))
        );
    }
    let diagnostic = worker
        .observability_doctor()
        .await
        .expect("managed observability diagnostic");
    let log_check = diagnostic["checks"]
        .as_array()
        .expect("diagnostic checks")
        .iter()
        .find(|check| check["name"] == "logs")
        .expect("logs diagnostic");
    assert_ne!(log_check["status"], "not_applicable");
    let created = client
        .create_run(CreateRunRequest {
            tool_interface: None,
            model_profile: None,
            reasoning_effort: None,
            plugin_skill_ids: Vec::new(),
            input: vec![InputContentPart::Text("managed sidecar self-test".into())],
            session_id: None,
            end_user_id: None,
            role: "primary".into(),
            mode: RunMode::Execute,
            goal_max_iterations: 0,
            research_depth: None,
            research_sources: Vec::new(),
            plan_action: None,
            branch: None,
            max_turns: 1,
            idempotency_key: IdempotencyKey::new(Uuid::now_v7().to_string())
                .expect("idempotency key"),
        })
        .await
        .expect("create run");
    let run_id = created.run.run_id;
    assert!(!run_id.is_empty());
    let connector = client
        .connector_runs()
        .expect("independent native cloud client");
    assert!(client.instance_id().is_some());
    let rejected = connector
        .get_run(GetRunRequest {
            run_id: run_id.clone(),
        })
        .await;
    assert!(
        rejected.is_err(),
        "cloud caller must not inherit primary Desktop runs"
    );
    let cloud_run = connector
        .create_run(CreateRunRequest {
            tool_interface: None,
            model_profile: None,
            reasoning_effort: None,
            plugin_skill_ids: vec![],
            input: vec![InputContentPart::Text("cloud caller self-test".into())],
            session_id: None,
            end_user_id: None,
            role: "primary".into(),
            mode: RunMode::Execute,
            goal_max_iterations: 0,
            research_depth: None,
            research_sources: vec![],
            plan_action: None,
            branch: None,
            max_turns: 1,
            idempotency_key: IdempotencyKey::new("independent-cloud-run").unwrap(),
        })
        .await
        .expect("cloud application executes beneath its native grant");
    assert!(
        client
            .get_run(GetRunRequest {
                run_id: cloud_run.run.run_id.clone()
            })
            .await
            .is_err(),
        "primary caller must not inherit cloud runs"
    );
    connector
        .get_run(GetRunRequest {
            run_id: cloud_run.run.run_id,
        })
        .await
        .expect("cloud caller reads its own run");
    assert_eq!(
        wait_for_terminal_run(&client, &run_id).await,
        RunStatus::Completed
    );
    client.close().await.expect("graceful close");
    assert_eq!(lifecycle.status(), NativeSidecarStatus::Stopping);
}

async fn verify_browser(
    native: colossus_sdk::NativeBrowserClient,
    listener: tokio::net::TcpListener,
) {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let address = listener.local_addr().unwrap();
    let url = serde_json::from_value(format!("http://{address}/").into()).unwrap();
    let (sender, mut receiver) = tokio::sync::mpsc::channel(2);
    let server = tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let sender = sender.clone();
            tokio::spawn(async move {
                let exchange = async {
                    let mut header = [0; 8192];
                    let mut used = 0;
                    while !header[..used].windows(4).any(|part| part == b"\r\n\r\n") {
                        if used == header.len() {
                            return Ok(false);
                        }
                        let count = socket.read(&mut header[used..]).await?;
                        if count == 0 {
                            return Ok(false);
                        }
                        used += count;
                    }
                    let response = concat!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n",
                        "Content-Length: 18\r\nConnection: close\r\n\r\n<title>Mac</title>"
                    );
                    socket.write_all(response.as_bytes()).await?;
                    Ok::<_, std::io::Error>(header[..used].starts_with(b"GET / "))
                };
                if let Ok(Ok(true)) = tokio::time::timeout(Duration::from_secs(5), exchange).await {
                    let _ = sender.try_send(());
                }
            });
        }
    });
    let page = native
        .open_human(colossus_sdk::NativeBrowserOpenRequest {
            conversation_id: None,
            url,
            width: 800,
            height: 600,
            scale_milli: 1000,
            viewport_generation: 1,
            lease_ms: 1500,
        })
        .await
        .expect("open a page through the packaged worker and Core");
    tokio::time::timeout(Duration::from_secs(10), receiver.recv())
        .await
        .expect("page request timeout")
        .expect("request");
    let presentation = page.presentation();
    let lease = presentation
        .configure(page.configure())
        .await
        .expect("native presenter admission");
    presentation.renew(lease, 1500).await.unwrap();
    page.owner().close().await.expect("packaged browser close");
    server.abort();
}
