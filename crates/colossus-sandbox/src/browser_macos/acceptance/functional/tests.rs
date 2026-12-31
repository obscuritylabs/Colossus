use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use colossus_browser_presentation::{Configure, FrameCodec};
use colossus_contracts::{
    BrowserAction, BrowserDocumentId, BrowserOpenOptions, BrowserOrigin, BrowserScope,
    BrowserSessionBinding, BrowserSnapshotId, BrowserTabId, BrowserTarget, BrowserUrl,
};
use colossus_ports::{BrowserDriverCommand, BrowserScreenshotReadRequest, RunControl};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

#[test]
fn version_matches_helper_envelope() {
    assert!(supported_version("14.0"));
    assert!(supported_version("26.1.2"));
    assert!(!supported_version("13.6"));
    assert!(!supported_version(""));
}

#[tokio::test]
async fn retirement_waits_for_live_helper_and_rechecks_named_policy() {
    let parent = tempfile::tempdir().unwrap();
    let session = Session::new(fresh(&parent.path().canonicalize().unwrap(), "").unwrap());
    let path = session.root.path().join("session.policy");
    session
        .policy
        .set(File::create_new(&path).unwrap())
        .unwrap();
    let helper = File::open(&path).unwrap();
    helper.lock_shared().unwrap();
    assert!(
        tokio::time::timeout(Duration::from_millis(75), session.retire())
            .await
            .is_err()
    );
    assert!(path.exists());
    drop(helper);
    let late = File::open(&path).unwrap();
    session.retire().await.unwrap();
    assert!(late.try_lock_shared().is_err());
    assert!(!session.root.path().exists());
}

#[tokio::test]
async fn retirement_refuses_swapped_policy() {
    let parent = tempfile::tempdir().unwrap();
    let session = Session::new(fresh(&parent.path().canonicalize().unwrap(), "").unwrap());
    let path = session.root.path().join("session.policy");
    session
        .policy
        .set(File::create_new(&path).unwrap())
        .unwrap();
    fs::rename(&path, path.with_extension("old")).unwrap();
    fs::write(&path, b"another allocation").unwrap();
    assert!(matches!(session.retire().await, Err(Error::OutcomeUnknown)));
    assert_eq!(fs::read(&path).unwrap(), b"another allocation");
}

#[tokio::test]
async fn retirement_retries_when_profile_removal_fails_after_unlink() {
    use std::os::unix::fs::PermissionsExt as _;
    let parent = tempfile::tempdir().unwrap();
    let session = Session::new(fresh(&parent.path().canonicalize().unwrap(), "").unwrap());
    let root = session.root.path();
    let policy = root.join("session.policy");
    session
        .policy
        .set(File::create_new(&policy).unwrap())
        .unwrap();
    let locked = root.join("profile");
    fs::create_dir(&locked).unwrap();
    fs::write(locked.join("entry"), b"fixture").unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o500)).unwrap();
    let first = session.retire().await;
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(matches!(first, Err(Error::OutcomeUnknown)));
    assert!(!policy.exists());
    session.retire().await.unwrap();
    assert!(!root.exists());
}

fn cdhash(path: &Path) -> [u8; 20] {
    let result = std::process::Command::new("/usr/bin/codesign")
        .args(["-d", "--verbose=4"])
        .arg(path)
        .output()
        .unwrap();
    assert!(result.status.success());
    let text = String::from_utf8(result.stderr).unwrap();
    let hash = text
        .lines()
        .find_map(|line| line.strip_prefix("CDHash="))
        .unwrap();
    hex::decode(hash).unwrap().try_into().unwrap()
}

async fn serve() -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let mut header = Vec::new();
                let mut buffer = [0; 1024];
                while !header.windows(4).any(|part| part == b"\r\n\r\n") {
                    let Ok(Ok(count)) =
                        tokio::time::timeout(Duration::from_secs(4), socket.read(&mut buffer))
                            .await
                    else {
                        return;
                    };
                    if count == 0 || header.len() >= 8192 {
                        return;
                    }
                    header.extend_from_slice(&buffer[..count]);
                }
                let page = r#"<!doctype html><meta charset="utf-8"><title>Installed browser</title>
                    <body style="background:rgb(231,241,255)"><input aria-label="City">
                    <button onclick="document.querySelector('output').textContent='Saved '+document.querySelector('input').value">Save city</button>
                    <output>Waiting</output></body>"#;
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{page}",
                    page.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });
    (origin, task)
}

fn open(origin: &str) -> BrowserDriverOpenRequest {
    BrowserDriverOpenRequest {
        binding: BrowserSessionBinding {
            runtime_id: "fixture-runtime".into(),
            workspace_id: "fixture-workspace".into(),
            application_id: "fixture-application".into(),
            scope: BrowserScope::Conversation {
                id: "fixture-conversation".into(),
            },
        },
        run_id: Some("fixture".into()),
        session_id: BrowserSessionId::parse(format!("bs_{}", "1".repeat(32))).unwrap(),
        tab_id: BrowserTabId::parse(format!("bt_{}", "2".repeat(32))).unwrap(),
        document_id: BrowserDocumentId::parse(format!("bd_{}", "3".repeat(32))).unwrap(),
        options: BrowserOpenOptions {
            public_web: false,
            mode: BrowserMode::Embedded,
            allowed_origins: vec![BrowserOrigin::parse(origin).unwrap()],
            initial_url: Some(BrowserUrl::parse(format!("{origin}/fixture")).unwrap()),
            profile: Default::default(),
        },
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "requires an installed Mac Desktop ZIP, WindowServer, and Apple Silicon"]
async fn installed_mac_browser() {
    run_installed(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "requires installed Mac app and external HTTPS access to example.com"]
async fn mac_browser_public_https() {
    run_installed(true).await;
}

async fn run_installed(public_https: bool) {
    let contents = PathBuf::from(
        std::env::var_os("COLOSSUS_MAC_BROWSER_TEST_APP").expect("installed app required"),
    )
    .canonicalize()
    .unwrap()
    .join("Contents");
    let main = contents.join(HOST).join("Contents/MacOS");
    let front = cdhash(&main.join("colossus-native-browser-host"));
    let body = cdhash(&main.join("colossus-native-browser-host Body"));
    let digest: [u8; 32] = Sha256::digest(fs::read(contents.join(INVENTORY)).unwrap()).into();
    assert!(MacosFunctionalBrowser::install(&contents, [0; 32], front, body).is_err());
    let supervisor = MacosFunctionalBrowser::install(&contents, digest, front, body).unwrap();
    let root = supervisor.state.path().to_owned();
    let (origin, task) = serve().await;
    let mut request = open(&origin);
    if public_https {
        request.options.initial_url = Some(BrowserUrl::parse("https://example.com/").unwrap());
        request.options.public_web = true;
    }
    let control = BrowserDriverControl::new(RunControl::default(), RunControl::default());
    let exercise = async {
        let browser = supervisor
            .launch(&request, &control)
            .await
            .expect("start signed host and helpers");
        let tab = browser
            .open_session(request.clone(), &control)
            .await
            .expect("navigate");
        let mut command = BrowserDriverCommand {
            binding: request.binding.clone(),
            run_id: "fixture".into(),
            session_id: request.session_id.clone(),
            target: BrowserTarget {
                tab_id: tab.tab_id,
                document_id: tab.document_id,
            },
            control_generation: 1,
            action: BrowserAction::Snapshot { max_nodes: 100 },
            next_document_id: BrowserDocumentId::parse(format!("bd_{}", "4".repeat(32))).unwrap(),
            snapshot_id: None,
            new_tab: None,
        };
        if public_https {
            for counter in 1..100 {
                command.snapshot_id =
                    Some(BrowserSnapshotId::parse(format!("bn_{counter:032x}")).unwrap());
                let observation = browser.execute(command.clone(), &control).await.unwrap();
                command.target.document_id = observation.tab.document_id;
                if observation
                    .snapshot
                    .unwrap()
                    .nodes
                    .iter()
                    .any(|node| node.name.contains("Example Domain"))
                {
                    browser.close_session(&request.session_id).await.unwrap();
                    return;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            panic!("did not observe expected public HTTPS page");
        }
        let mut counter = 0;
        for label in ["City", "Save city", "Saved Oslo"] {
            let element = loop {
                counter += 1;
                assert!(counter < 70, "missing accessible name {label}");
                command.snapshot_id =
                    Some(BrowserSnapshotId::parse(format!("bn_{counter:032x}")).unwrap());
                command.action = BrowserAction::Snapshot { max_nodes: 100 };
                let observation = browser
                    .execute(command.clone(), &control)
                    .await
                    .expect("inspect page");
                command.target.document_id = observation.tab.document_id;
                if let Some(node) = observation
                    .snapshot
                    .unwrap()
                    .nodes
                    .into_iter()
                    .find(|node| node.name == label)
                {
                    break node.element;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            };
            command.snapshot_id = None;
            command.action = match label {
                "City" => BrowserAction::Fill {
                    element,
                    text: "Oslo".into(),
                },
                "Save city" => BrowserAction::Click { element },
                _ => break,
            };
            let observation = browser
                .execute(command.clone(), &control)
                .await
                .expect("act on page");
            command.target.document_id = observation.tab.document_id;
        }
        let (presenter, digest) = supervisor.presentation(&request).await.unwrap();
        let lease = presenter
            .configure(Configure {
                session: request.session_id.clone(),
                target: command.target.clone(),
                control_generation: 1,
                viewport_generation: 1,
                width: 640,
                height: 480,
                scale_milli: 2000,
                lease_ms: 1500,
            })
            .await
            .unwrap();
        let mut codec = FrameCodec::new(presenter.surface_key(), digest, lease).unwrap();
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            assert!(Instant::now() < deadline, "missing page pixels");
            presenter.renew(lease, 1500).await.unwrap();
            if let Some(bytes) = presenter.next_frame(lease).await.unwrap()
                && codec
                    .decode(bytes)
                    .unwrap()
                    .pixels
                    .chunks_exact(4)
                    .any(|pixel| pixel == [255, 241, 231, 255])
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        command.action = BrowserAction::Screenshot {
            max_bytes: 4 * 1024 * 1024,
        };
        let capture = browser.capture(command.clone(), &control).await.unwrap();
        assert_eq!((capture.width, capture.height), (1280, 960));
        let mut png = Vec::new();
        while png.len() < capture.size_bytes as usize {
            let part = browser
                .read_screenshot_chunk(
                    BrowserScreenshotReadRequest {
                        binding: request.binding.clone(),
                        run_id: "fixture".into(),
                        session_id: request.session_id.clone(),
                        target: capture.target.clone(),
                        control_generation: 1,
                        transfer_id: capture.transfer_id.clone(),
                        offset: png.len() as u32,
                    },
                    &control,
                )
                .await
                .unwrap();
            assert!(!part.data_base64.is_empty());
            png.extend(STANDARD.decode(&part.data_base64).unwrap());
        }
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        assert_eq!(hex::encode(Sha256::digest(&png)), capture.sha256);
        use colossus_contracts::{
            BrowserAnnotation, BrowserAnnotationTarget, BrowserRectangle, BrowserViewport,
        };
        let snapshot_id = BrowserSnapshotId::parse(format!("bn_{:032x}", counter + 1)).unwrap();
        command.action = BrowserAction::Snapshot { max_nodes: 100 };
        command.snapshot_id = Some(snapshot_id.clone());
        browser.execute(command.clone(), &control).await.unwrap();
        command.snapshot_id = None;
        command.action = BrowserAction::Annotate {
            ttl_ms: 15_000,
            snapshot_id,
            viewport: BrowserViewport {
                width: 1280,
                height: 960,
            },
            annotations: vec![BrowserAnnotation {
                target: BrowserAnnotationTarget::Rectangle {
                    rect: BrowserRectangle {
                        x: 80,
                        y: 140,
                        width: 90,
                        height: 60,
                    },
                },
                label: "Test".into(),
                color: Default::default(),
            }],
        };
        browser
            .execute(command.clone(), &control)
            .await
            .expect("annotate Retina viewport");
        command.action = BrowserAction::AnnotatedScreenshot {
            max_bytes: 4 * 1024 * 1024,
        };
        let marked = browser
            .capture(command.clone(), &control)
            .await
            .expect("capture overlay");
        assert_ne!(capture.sha256, marked.sha256);
        assert!(browser.supports_suspension());
        browser
            .suspend_session(&request.session_id, 1)
            .await
            .expect("pause");
        browser
            .resume_session(&request.session_id, "next-run", 2, &control)
            .await
            .expect("resume");
        command.control_generation = 2;
        command.run_id = "next-run".into();
        command.action = BrowserAction::Snapshot { max_nodes: 100 };
        command.snapshot_id =
            Some(BrowserSnapshotId::parse(format!("bn_{:032x}", counter + 2)).unwrap());
        let resumed = browser.execute(command, &control).await.unwrap();
        assert!(
            resumed
                .snapshot
                .unwrap()
                .nodes
                .iter()
                .any(|node| node.name == "Saved Oslo")
        );
        browser.close_session(&request.session_id).await.unwrap();
        let sessions = supervisor.sessions.lock().await;
        let resource = sessions[&request.session_id].lock().await;
        assert!(resource.cef_acknowledged);
        assert!(matches!(
            resource.receipt,
            Some(super::super::MacosBrowserShutdownReceipt::GracefulDirectChildExit)
        ));
    };
    use futures::FutureExt as _;
    let result =
        std::panic::AssertUnwindSafe(tokio::time::timeout(Duration::from_secs(90), exercise))
            .catch_unwind()
            .await;
    supervisor
        .shutdown()
        .await
        .expect("reap and retire profiles");
    assert!(!root.exists());
    task.abort();
    result.unwrap().unwrap();
}
