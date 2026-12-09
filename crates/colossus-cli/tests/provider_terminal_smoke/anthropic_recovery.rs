use super::{
    ChildGuard, event_count, process_support, protected_provider_process, read_request,
    request_body, respond_json, terminal_support::Terminal, wait_for_exit, write_failure_config,
};
use portable_pty::CommandBuilder;
use serde_json::{Value, json};
use std::{
    fs,
    io::ErrorKind,
    net::TcpListener,
    path::{Path, PathBuf},
    process::Stdio,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const ORIGINAL_MODEL: &str = "fixture-original-model";
const CHANGED_MODEL: &str = "fixture-changed-model";
const TITLE: &str = "Saved replay fixture";
const SIGNATURE: &str = "PTY_EXACT_REPLAY_SIGNATURE";
const TOOL_CALL: &str = "replay-title-call";
const FIRST_PROMPT: &str = "Start a signed exchange.";
const BLOCKED_PROMPT: &str = "Keep this message as a draft.";
const RESUME_PROMPT: &str = "Finish the signed exchange.";
const NEXT_PROMPT: &str = "Use the current tool interface.";
const RECOVERED: &str = "Saved exchange completed.";
const NEXT_TURN: &str = "Current interface used.";

#[test]
fn anthropic_recovery_reuses_saved_tools_and_blocks_a_changed_route_in_both_hosts() {
    let binary = Path::new(env!("CARGO_BIN_EXE_colossus"));
    for with_worker in [false, true] {
        let workspace = process_support::tempdir().expect("Messages test workspace");
        let home = process_support::isolated_user_home(workspace.path());
        let (origin, requests, provider) = messages_provider();
        let config = messages_config(workspace.path(), &origin);
        let cli = || protected_provider_process(binary, &config, &home);
        let mut worker = with_worker.then(|| {
            let mut worker = ChildGuard(
                cli()
                    .arg("worker")
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .expect("start Messages test worker"),
            );
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let status = cli().args(["worker", "--status"]).output().unwrap();
                if status.status.success() {
                    break;
                }
                assert!(
                    worker.0.try_wait().unwrap().is_none() && Instant::now() < deadline,
                    "Messages test worker did not start: {}",
                    String::from_utf8_lossy(&status.stderr)
                );
                thread::sleep(Duration::from_millis(20));
            }
            worker
        });

        let process = cli();
        let mut command = CommandBuilder::new(process.get_program());
        command.cwd(workspace.path());
        command.args(process.get_args());
        for (key, value) in process.get_envs() {
            command.env(key, value.expect("fixture environment entry"));
        }
        command.args(["--alt-screen", "--approval-mode", "full-access"]);
        if with_worker {
            command.arg("--worker-required");
        }
        command.arg("tui");
        let mut terminal = Terminal::start(command);
        terminal.wait("Enter sends");
        terminal.resize(40, 140);
        terminal.command(FIRST_PROMPT, "HTTP 404");
        let receive = || {
            requests
                .recv_timeout(Duration::from_secs(10))
                .expect("next Messages request")
        };
        let initial = receive();
        let interrupted = receive();

        terminal.command("/tool-interface code-only", "code_only");
        terminal.command("/model changed", CHANGED_MODEL);
        terminal.command(BLOCKED_PROMPT, "Enter or Esc · Back to draft");
        let assert_setup_review = || {
            terminal.wait_until("recovery setup details", |screen| {
                screen.contains("Enter or Esc · Back to draft")
                    && screen.contains("Provider route or reasoning changed.")
                    && screen.contains("Tools: Direct → Code-only")
            });
            assert_eq!(requests.try_recv(), Err(mpsc::TryRecvError::Empty));
        };
        assert_setup_review();
        terminal.send(b"\x1b");
        terminal.wait_for_composer("Escape restores the blocked prompt", |draft| {
            draft == BLOCKED_PROMPT
        });
        terminal.send(b"\r");
        assert_setup_review();
        terminal.send(b"\r");
        terminal.wait_for_composer("Enter restores the blocked prompt", |draft| {
            draft == BLOCKED_PROMPT
        });
        assert_eq!(requests.try_recv(), Err(mpsc::TryRecvError::Empty));

        terminal.send(&[0x7f; BLOCKED_PROMPT.len()]);
        terminal.wait_for_composer("clear the unsent draft", str::is_empty);
        terminal.command("/model default", ORIGINAL_MODEL);
        terminal.command(RESUME_PROMPT, RECOVERED);
        terminal.wait("ok · approval");
        let resumed = receive();
        terminal.command(NEXT_PROMPT, NEXT_TURN);
        terminal.wait("ok · approval");
        let next = receive();
        terminal.send(b"/exit\r");
        assert!(terminal.wait_for_exit().success());
        provider.join().expect("Messages fixture provider");

        assert_eq!(initial["model"], ORIGINAL_MODEL);
        assert!(
            initial["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|tool| tool["name"] == "session_set_title")
        );
        assert_eq!(resumed["model"], ORIGINAL_MODEL);
        assert_eq!(resumed["system"], initial["system"]);
        assert_eq!(resumed["tools"], initial["tools"]);
        let signed_prefix = message_blocks(&interrupted);
        assert!(
            signed_prefix.iter().any(|(_, block)| {
                block["type"] == "thinking" && block["signature"] == SIGNATURE
            })
        );
        assert!(signed_prefix.iter().any(|(_, block)| {
            block["type"] == "tool_result"
                && block["tool_use_id"] == TOOL_CALL
                && block["content"]
                    .as_str()
                    .is_some_and(|text| text.contains(TITLE))
        }));
        let replay = message_blocks(&resumed);
        assert_eq!(
            replay.strip_prefix(signed_prefix.as_slice()),
            Some([("user", json!({"type": "text", "text": RESUME_PROMPT}))].as_slice())
        );
        assert_eq!(next["model"], ORIGINAL_MODEL);
        let tools = next["tools"]
            .as_array()
            .expect("ordinary Code-only catalog");
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0]["name"], "code_exec");
        assert!(!next.to_string().contains(SIGNATURE));

        let read_json = |arguments: &[&str]| -> Vec<Value> {
            let output = cli().args(arguments).output().unwrap();
            assert!(
                output.status.success(),
                "{arguments:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            serde_json::from_slice(&output.stdout).expect("Messages fixture JSON")
        };
        let events = read_json(&["audit", "show", "--limit", "200"]);
        assert_eq!(event_count(&events, "session.title.set.v1"), 1);
        let sessions = read_json(&["sessions", "list"]);
        assert_eq!(sessions.len(), 1, "recovery kept the original conversation");
        let id = sessions[0]["id"]
            .as_str()
            .expect("original conversation ID");
        let transcript = read_json(&["sessions", "messages", id]);
        let user_messages = transcript
            .iter()
            .map(|record| &record["message"])
            .filter(|message| message["role"] == "user")
            .map(|message| message["content"].as_str().expect("user text"))
            .collect::<Vec<_>>();
        assert_eq!(user_messages, [FIRST_PROMPT, RESUME_PROMPT, NEXT_PROMPT]);

        if let Some(worker) = &mut worker {
            let shutdown = cli().args(["worker", "--shutdown"]).output().unwrap();
            assert!(shutdown.status.success());
            wait_for_exit(&mut worker.0);
        }
    }
}

fn messages_config(workspace: &Path, origin: &str) -> PathBuf {
    let path = write_failure_config(workspace, origin, "session.set_title");
    let mut config: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    config["access"]["actions"]["allow"] = json!([
        "agent.run",
        "context.show",
        "presentation.history.append",
        "provider.anthropic.messages",
        "session.set_title"
    ]);
    config["plugins"]["enabled"] = json!(false);
    config["providers"]["profiles"]["failure"]["kind"] = json!("anthropic_messages");
    let mut model = config["models"]["profiles"]["failure"].clone();
    model["model"] = json!(ORIGINAL_MODEL);
    model["capabilities"]["streaming"] = json!(false);
    config["models"]["profiles"]["failure"] = model.clone();
    model["model"] = json!(CHANGED_MODEL);
    config["models"]["profiles"]["changed"] = model;
    fs::write(&path, serde_json::to_vec(&config).unwrap()).unwrap();
    path
}

fn messages_provider() -> (String, mpsc::Receiver<Value>, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("Messages listener");
    listener.set_nonblocking(true).unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let (captured, requests) = mpsc::channel();
    let provider = thread::spawn(move || {
        let signed_tool_call = json!([
            {"type": "thinking", "thinking": "Private fixture reasoning", "signature": SIGNATURE},
            {"type": "tool_use", "id": TOOL_CALL, "name": "session_set_title", "input": {"title": TITLE}}
        ]);
        for (step, stop, content) in [
            (0, "tool_use", signed_tool_call),
            (1, "", Value::Null),
            (2, "end_turn", json!([{"type": "text", "text": RECOVERED}])),
            (3, "end_turn", json!([{"type": "text", "text": NEXT_TURN}])),
        ] {
            let deadline = Instant::now() + Duration::from_secs(45);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {
                        assert!(
                            Instant::now() < deadline,
                            "Messages request {step} timed out"
                        );
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("accept Messages request: {error}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            let request = read_request(&mut stream);
            assert!(request.starts_with("POST /v1/messages "));
            captured.send(request_body(&request)).unwrap();
            if step == 1 {
                respond_json(
                    &mut stream,
                    "404 Not Found",
                    r#"{"error":"fixture interruption"}"#,
                );
            } else {
                let message = json!({
                    "type": "message",
                    "id": format!("msg-fixture-{step}"),
                    "role": "assistant",
                    "model": ORIGINAL_MODEL,
                    "content": content,
                    "stop_reason": stop,
                    "usage": {"input_tokens": 10, "output_tokens": 3}
                });
                respond_json(&mut stream, "200 OK", &message.to_string());
            }
        }
    });
    (origin, requests, provider)
}

fn message_blocks(request: &Value) -> Vec<(&str, Value)> {
    request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|message| {
            let role = message["role"].as_str().unwrap();
            message["content"]
                .as_array()
                .unwrap()
                .iter()
                .map(move |block| (role, block.clone()))
        })
        .collect()
}
