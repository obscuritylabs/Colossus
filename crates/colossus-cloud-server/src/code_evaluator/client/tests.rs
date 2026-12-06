use super::*;
use colossus_ports::StoreError;
use std::{
    fs,
    os::unix::fs::PermissionsExt as _,
    sync::atomic::{AtomicBool, Ordering},
};
use tokio::{io::AsyncWriteExt as _, net::UnixListener, sync::oneshot};
use zeroize::Zeroizing;

const READY: &[u8] = b"\0\0\0\x1c{\"type\":\"ready\",\"version\":2}";
const LEGACY_READY: &[u8] = b"\0\0\0\x1c{\"type\":\"ready\",\"version\":1}";

struct Fixture {
    _directory: tempfile::TempDir,
    listener: UnixListener,
    client: Arc<EvaluatorClient>,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::TempDir::new().unwrap();
        let config = CodeEvaluatorConfig {
            socket: directory.path().join("evaluator.sock"),
            key_file: directory.path().join("key"),
        };
        fs::write(&config.key_file, [11; 32]).unwrap();
        fs::set_permissions(&config.key_file, fs::Permissions::from_mode(0o400)).unwrap();
        let listener = UnixListener::bind(&config.socket).unwrap();
        Self {
            _directory: directory,
            listener,
            client: EvaluatorClient::load(config).unwrap(),
        }
    }
}

struct Fence(AtomicBool);

impl RuntimeExecutionFence for Fence {
    fn verify(&self) -> Result<(), StoreError> {
        if self.0.load(Ordering::SeqCst) {
            Ok(())
        } else {
            Err(StoreError::WriterLeaseHeld)
        }
    }
}

struct NoBroker;

#[async_trait]
impl CodeModeBroker for NoBroker {
    async fn request(
        &mut self,
        _operation: CodeModeOperation,
    ) -> Result<serde_json::Value, ToolError> {
        panic!("the fixture must not execute a broker operation");
    }
}

fn execution() -> CodeModeExecution {
    CodeModeExecution {
        run_id: "run-a".into(),
        cell_id: "cell-a".into(),
    }
}

#[tokio::test]
async fn hosted_compute_limits_require_a_typed_worker_response() {
    let Fixture {
        _directory,
        listener,
        client,
    } = Fixture::new();
    let evaluator = client.bind("project".into(), "user".into(), 1, None);
    let server = tokio::spawn(async move {
        for (version, ready, terminal) in [
            (
                protocol::Version::V2,
                READY,
                br#"{"type":"compute_budget_exceeded"}"#.as_slice(),
            ),
            (
                protocol::Version::V1,
                LEGACY_READY,
                br#"{"type":"failed","message":"all fuel consumed by WebAssembly"}"#,
            ),
        ] {
            if version == protocol::Version::V1 {
                // An old service rejects the new hello before authentication.
                let (mut unsupported, _) = listener.accept().await.unwrap();
                let mut hello = [0; 66];
                unsupported.read_exact(&mut hello).await.unwrap();
                assert_eq!(&hello[..2], &[2, 2]);
            }
            let (mut stream, _) = listener.accept().await.unwrap();
            let (accepted_version, purpose) =
                protocol::accept(&mut stream, &Zeroizing::new([11; 32]))
                    .await
                    .unwrap();
            assert_eq!(accepted_version, version);
            assert!(matches!(purpose, protocol::Purpose::Evaluate));
            stream.write_u8(protocol::ACK).await.unwrap();
            stream.write_all(ready).await.unwrap();
            let size = stream.read_u32().await.unwrap();
            let mut start = vec![0; size as usize];
            stream.read_exact(&mut start).await.unwrap();
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&start).unwrap()["type"],
                "start"
            );
            stream
                .write_u32(u32::try_from(terminal.len()).unwrap())
                .await
                .unwrap();
            stream.write_all(terminal).await.unwrap();
        }
    });
    let run = execution();
    let control = RunControl::default();
    let mut broker = NoBroker;
    let limited = evaluator
        .evaluate(&run, "return 1", &mut broker, &control)
        .await;
    assert!(matches!(limited, Err(ToolError::CodeComputeBudgetExceeded)));
    let legacy = evaluator
        .evaluate(&run, "return 1", &mut broker, &control)
        .await;
    assert!(matches!(legacy, Err(ToolError::Failed(_))));
    server.await.unwrap();
}

#[tokio::test]
async fn every_placement_and_cell_identity_is_bound_to_authentication() {
    let fixture = Fixture::new();
    let bind = |project: &str, user: &str, generation| {
        fixture
            .client
            .bind(project.into(), user.into(), generation, None)
    };
    let owner = bind("project-a", "user-a", 1);
    let original = owner.binding(&execution());
    assert_ne!(
        original,
        bind("project-b", "user-a", 1).binding(&execution())
    );
    assert_ne!(
        original,
        bind("project-a", "user-b", 1).binding(&execution())
    );
    assert_ne!(
        original,
        bind("project-a", "user-a", 2).binding(&execution())
    );
    let mut execution = execution();
    execution.run_id = "run-b".into();
    assert_ne!(original, owner.binding(&execution));
    execution.run_id = "run-a".into();
    execution.cell_id = "cell-b".into();
    assert_ne!(original, owner.binding(&execution));
}

#[tokio::test]
async fn a_lease_lost_while_waiting_for_ready_cannot_send_source() {
    let Fixture {
        _directory,
        listener,
        client,
    } = Fixture::new();
    let fence = Arc::new(Fence(AtomicBool::new(true)));
    let evaluator = client.bind("project".into(), "user".into(), 3, Some(fence.clone()));
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        assert!(matches!(
            protocol::accept(&mut stream, &Zeroizing::new([11; 32]))
                .await
                .unwrap(),
            (protocol::Version::V2, protocol::Purpose::Evaluate)
        ));
        stream.write_u8(protocol::ACK).await.unwrap();
        fence.0.store(false, Ordering::SeqCst);
        stream.write_all(READY).await.unwrap();
        assert_eq!(
            stream.read_u8().await.unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    });
    let result = evaluator
        .evaluate(
            &execution(),
            "return 'private source';",
            &mut NoBroker,
            &RunControl::default(),
        )
        .await;
    assert!(matches!(result, Err(ToolError::Denied(_))));
    timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn a_replacement_owner_cannot_revalidate_the_previous_evaluator_before_dispatch() {
    let fixture = Fixture::new();
    let original_fence = Arc::new(Fence(AtomicBool::new(true)));
    let original = fixture.client.bind(
        "project".into(),
        "user".into(),
        3,
        Some(original_fence.clone()),
    );
    original.verify_placement().await.unwrap();

    original_fence.0.store(false, Ordering::SeqCst);
    let replacement = fixture.client.bind(
        "project".into(),
        "user".into(),
        4,
        Some(Arc::new(Fence(AtomicBool::new(true)))),
    );
    replacement.verify_placement().await.unwrap();
    assert!(matches!(
        original.verify_placement().await,
        Err(ToolError::Denied(_))
    ));
}

#[tokio::test]
async fn an_evaluator_rejecting_probe_is_never_declared_ready() {
    let Fixture {
        _directory,
        listener,
        client,
    } = Fixture::new();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        assert!(matches!(
            protocol::accept(&mut stream, &Zeroizing::new([11; 32]))
                .await
                .unwrap(),
            (protocol::Version::V2, protocol::Purpose::Probe)
        ));
        // A proven transport peer whose worker failed never acknowledges readiness.
    });
    assert!(!client.ready().await);
    server.await.unwrap();
}

#[tokio::test]
async fn a_partial_or_unauthenticated_challenge_never_retries_as_legacy() {
    for challenge_length in [1, 64] {
        let Fixture {
            _directory,
            listener,
            client,
        } = Fixture::new();
        let probe = tokio::spawn(async move { client.probe().await });
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut hello = [0; 66];
        stream.read_exact(&mut hello).await.unwrap();
        assert_eq!(&hello[..2], &[2, 1]);
        stream
            .write_all(&[0; 64][..challenge_length])
            .await
            .unwrap();
        drop(stream);
        tokio::select! {
            biased;
            _ = listener.accept() => panic!("a failed challenge opened a legacy connection"),
            ready = probe => assert!(!ready.unwrap()),
        }
    }
}

struct RevokingBroker(Arc<Fence>);

#[async_trait]
impl CodeModeBroker for RevokingBroker {
    async fn request(
        &mut self,
        _operation: CodeModeOperation,
    ) -> Result<serde_json::Value, ToolError> {
        self.0.0.store(false, Ordering::SeqCst);
        Ok(serde_json::json!("private result"))
    }
}

#[tokio::test]
async fn lease_loss_inside_a_broker_operation_withholds_its_result() {
    let fence = Arc::new(Fence(AtomicBool::new(true)));
    let lease = Lease {
        fence: Some(fence.clone()),
    };
    let mut inner = RevokingBroker(fence);
    let mut broker = FencedBroker {
        lease: &lease,
        inner: &mut inner,
    };
    let result = broker
        .request(CodeModeOperation::Search {
            query: "example".into(),
        })
        .await;
    assert!(matches!(result, Err(ToolError::Denied(_))));
}

struct BlockingBroker {
    started: Option<oneshot::Sender<()>>,
    settle: oneshot::Receiver<()>,
}

#[async_trait]
impl CodeModeBroker for BlockingBroker {
    async fn request(
        &mut self,
        _operation: CodeModeOperation,
    ) -> Result<serde_json::Value, ToolError> {
        self.started.take().unwrap().send(()).unwrap();
        (&mut self.settle).await.unwrap();
        Err(ToolError::OutcomeUnknown("settlement evidence".into()))
    }
}

#[tokio::test]
async fn lost_lease_closes_the_socket_while_an_inflight_broker_settles() {
    let Fixture {
        _directory,
        listener,
        client,
    } = Fixture::new();
    let fence = Arc::new(Fence(AtomicBool::new(true)));
    let evaluator = client.bind("project".into(), "user".into(), 3, Some(fence.clone()));
    let (started, wait_for_start) = oneshot::channel();
    let (allow_settlement, settle) = oneshot::channel();
    let owner = tokio::spawn(async move {
        evaluator
            .evaluate(
                &execution(),
                "return 'source';",
                &mut BlockingBroker {
                    started: Some(started),
                    settle,
                },
                &RunControl::default(),
            )
            .await
    });
    let (mut stream, _) = listener.accept().await.unwrap();
    protocol::accept(&mut stream, &Zeroizing::new([11; 32]))
        .await
        .unwrap();
    stream.write_u8(protocol::ACK).await.unwrap();
    stream.write_all(READY).await.unwrap();
    let size = stream.read_u32().await.unwrap();
    let mut source = vec![0; size as usize];
    stream.read_exact(&mut source).await.unwrap();
    let request = br#"{"type":"request","id":1,"operation":{"op":"search","query":"example"}}"#;
    stream.write_u32(request.len() as u32).await.unwrap();
    stream.write_all(request).await.unwrap();
    wait_for_start.await.unwrap();
    fence.0.store(false, Ordering::SeqCst);

    let disconnected = timeout(Duration::from_secs(2), stream.read_u8())
        .await
        .unwrap();
    assert_eq!(
        disconnected.unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof
    );
    assert!(!owner.is_finished(), "broker settlement must stay owned");
    allow_settlement.send(()).unwrap();
    assert!(matches!(
        owner.await.unwrap(),
        Err(ToolError::OutcomeUnknown(_))
    ));
}
