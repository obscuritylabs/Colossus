use super::*;
use colossus_journal_redb::{
    Ed25519CheckpointSigner, RedbEventJournal, StaticKeyProvider, decode_secure_anchor,
};
use colossus_ports::{EventJournal, KeyProvider};
use std::{
    io::{BufRead as _, BufReader},
    process::Output,
    sync::{Arc, mpsc},
};

#[path = "code_mode/measurements.rs"]
mod measurements;
#[path = "code_mode/recovery_edges.rs"]
mod recovery_edges;
#[path = "code_mode/workspace.rs"]
mod workspace;

pub(super) fn provider_answer(text: &str) -> Value {
    json!({"id": "code-final", "choices": [{
        "index": 0, "delta": {"content": text}, "finish_reason": "stop"
    }]})
}

pub(super) fn cell_call(id: &str, source: &str) -> Value {
    provider_calls(vec![function_call(
        0,
        id,
        "code_exec",
        json!({"code": source}),
    )])
}

fn function_call(index: usize, id: &str, name: &str, arguments: Value) -> Value {
    json!({
        "index": index, "id": id, "type": "function",
        "function": {"name": name, "arguments": arguments.to_string()}
    })
}

fn provider_calls(calls: Vec<Value>) -> Value {
    json!({"id": "code-turn", "choices": [{
        "index": 0,
        "delta": {"tool_calls": calls},
        "finish_reason": "tool_calls"
    }]})
}

fn accept(listener: &TcpListener, timeout: Duration) -> TcpStream {
    let deadline = Instant::now() + timeout;
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false).expect("blocking stream");
                return stream;
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => {
                thread::park_timeout(Duration::from_millis(10));
            }
            Err(error) => panic!("fixture listener failed: {error}"),
        }
    }
}

pub(super) struct ProviderRequest {
    received: Instant,
    pub(super) body: Value,
}

pub(super) fn provider(replies: Vec<Value>) -> (String, thread::JoinHandle<Vec<ProviderRequest>>) {
    let count = replies.len();
    let mut replies = replies.into_iter();
    scripted_provider(count, move |_, _| replies.next().expect("fixture reply"))
}

fn scripted_provider(
    count: usize,
    mut reply: impl FnMut(usize, &Value) -> Value + Send + 'static,
) -> (String, thread::JoinHandle<Vec<ProviderRequest>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("provider listener");
    listener
        .set_nonblocking(true)
        .expect("nonblocking listener");
    let origin = format!(
        "http://{}",
        listener.local_addr().expect("provider address")
    );
    let server = thread::spawn(move || {
        (0..count)
            .map(|turn| {
                let mut stream = accept(&listener, PROVIDER_STARTUP_TIMEOUT);
                let request = read_request(&mut stream);
                let received = Instant::now();
                let (headers, body) = request.split_once("\r\n\r\n").expect("provider request");
                assert!(headers.starts_with("POST /v1/chat/completions HTTP/1.1\r\n"));
                let body = serde_json::from_str(body).expect("provider JSON");
                let response = reply(turn, &body);
                respond_sse(
                    &mut stream,
                    &format!("data: {response}\n\ndata: [DONE]\n\n"),
                );
                ProviderRequest { received, body }
            })
            .collect()
    });
    (origin, server)
}

fn only_cell_tool(request: &Value) {
    let tools = request["tools"].as_array().expect("provider tools");
    assert_eq!(tools.len(), 1, "{tools:#?}");
    assert_eq!(tools[0]["function"]["name"], "code_exec");
}

fn audit(binary: &Path, config: &Path) -> Vec<Value> {
    let output = command(binary, config)
        .args(["audit", "show", "--limit", "250"])
        .output()
        .expect("read journal evidence");
    successful_json(&output)
}

fn fixture_effect_actions(root: &Path, requests: &[&Value]) -> Vec<(String, String)> {
    // Public audit evidence intentionally omits payload data. Inspect only
    // action names in a copy, leaving restart and continuation on the original.
    let copy = root.join("observed.redb");
    fs::copy(root.join("state.redb"), &copy).expect("snapshot isolated effect journal");
    let key_bytes = |encoded| {
        hex::decode(encoded)
            .expect("fixture key encoding")
            .try_into()
            .expect("fixture key length")
    };
    let keys = StaticKeyProvider::new("approval-mcp-journal-v1", key_bytes(JOURNAL_KEY));
    let anchor = fs::read(root.join("anchor.json")).expect("read fixture anchor");
    keys.store_anchor(&decode_secure_anchor(&anchor).expect("decode fixture anchor"))
        .expect("bind snapshot to fixture anchor");
    let journal = RedbEventJournal::open(
        copy,
        Arc::new(keys),
        Arc::new(Ed25519CheckpointSigner::new(
            "environment-checkpoint-v1",
            key_bytes(SIGNING_KEY),
        )),
    )
    .expect("open isolated effect snapshot");
    requests
        .iter()
        .map(|record| {
            let stream_id = record["stream_id"].as_str().expect("effect stream id");
            let stream = journal.read_stream(stream_id).expect("read effect stream");
            let requested = stream
                .iter()
                .find(|event| event.event_type == "effect.requested.v1")
                .expect("requested effect");
            assert_eq!(record["event_id"], requested.event_id);
            let request = journal
                .decrypt_payload(requested)
                .expect("fixture effect request");
            (
                stream_id.to_owned(),
                request["action"]
                    .as_str()
                    .expect("effect action")
                    .to_owned(),
            )
        })
        .collect()
}

fn recovery_confirmation(screen: &str) -> Option<&str> {
    screen
        .split_whitespace()
        .find(|part| part.len() == 16 && part.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

fn continue_with_effects_paused(binary: &Path, config: &Path, session: &str) {
    let root = config.parent().expect("fixture directory");
    let home = process_support::isolated_user_home(root);
    let mut cli = portable_pty::CommandBuilder::new(binary);
    cli.cwd(root);
    cli.args([
        "--config",
        config.to_str().expect("UTF-8 fixture path"),
        "--tool-interface",
        "code-only",
        "tui",
        "--session",
        session,
    ]);
    cli.env("HOME", home.path());
    cli.env("COLOSSUS_HOME", home.colossus_home());
    cli.env("COLOSSUS_APPROVAL_TEST_JOURNAL_KEY", JOURNAL_KEY);
    cli.env("COLOSSUS_APPROVAL_TEST_SIGNING_KEY", SIGNING_KEY);
    #[cfg(windows)]
    {
        cli.env("USERPROFILE", home.path());
        cli.env("LOCALAPPDATA", home.local_app_data());
        cli.env("TEMP", home.temporary_directory());
        cli.env("TMP", home.temporary_directory());
    }
    let mut terminal = terminal_support::Terminal::start(cli);
    terminal.wait("Enter sends");
    terminal.resize(46, 160);
    terminal.command("/session recover", "Continue in a linked conversation");
    let screen = terminal.wait_until("recovery confirmation", |screen| {
        recovery_confirmation(screen).is_some()
    });
    let token = recovery_confirmation(&screen).expect("rendered recovery confirmation");
    terminal.command(
        &format!("/session recover apply {token}"),
        "to switch to it",
    );
    let linked_prefix = colossus_contracts::SessionRecoveryLink::SESSION_PREFIX
        .chars()
        .take(8)
        .collect::<String>();
    let linked_header = format!("session {linked_prefix}  ·");
    terminal.command("/session recover open", &linked_header);
    let review = terminal.command("/session recover", "Keep tools paused");
    assert!(review.contains("interrupted-cell"), "{review}");
    assert!(review.contains("unconfirmed effects"), "{review}");
    terminal.send(b"\r");
    terminal.wait_until("recovery review closes", |screen| {
        !screen.contains("Recovery · Review tool effects")
    });
    terminal.command(
        "Inspect the recorded evidence while tools are paused.",
        "Send with tools paused",
    );
    terminal.send(b"\r");
    terminal.wait("The MCP effect remains unconfirmed.");
    terminal.send(b"/exit\r");
    assert!(terminal.wait_for_exit().success());
}

fn successful_json<T: serde::de::DeserializeOwned>(output: &Output) -> T {
    assert!(
        output.status.success(),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("command JSON")
}

fn workspace_tool_config(root: &Path, origin: &str) -> std::path::PathBuf {
    let config = write_tool_config(root, origin, false, true);
    let mut settings: Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
    settings["access"]["tools"]["include"] = json!(["filesystem.read", "filesystem.write"]);
    settings["access"]["actions"]["allow"] = json!([
        "provider.openai.chat",
        "filesystem.read",
        "code.output.release"
    ]);
    fs::write(&config, serde_json::to_vec(&settings).unwrap()).expect("write fixture settings");
    config
}

#[test]
fn strict_code_mode_discovers_and_reads_before_the_operator_approves_a_write() {
    let binary = Path::new(env!("CARGO_BIN_EXE_colossus"));
    let directory = tempdir().expect("workspace");
    let root = directory.path();
    let marker = root.join("approved.txt");
    fs::write(root.join("input.txt"), "local-fixture-contents").expect("workspace fixture");
    let source = r#"
        const names = (await tools.search("filesystem")).map(tool => tool.name);
        const readSchema = await tools.describe("filesystem.read");
        if (!names.includes("filesystem.read") || !names.includes("filesystem.write")
            || readSchema.input_schema.properties.path.type !== "string") {
            throw new Error("Unexpected workspace catalog");
        }
        const read = await tools.call("filesystem.read", {path: "input.txt"});
        await tools.call("filesystem.write", {
            path: "approved.txt", content: "operator approved this write", mode: "create"
        });
        return "catalog-verified:" + read.output;
    "#;
    let (origin, provider) = provider(vec![
        cell_call("catalog-cell", source),
        provider_answer("code mode workspace fixture completed"),
    ]);
    let config = workspace_tool_config(root, &origin);

    let mut cli = command(binary, &config);
    cli.current_dir(root)
        .args([
            "--tool-interface",
            "code-only",
            "--approval-mode",
            "ask",
            "run",
            "Read the workspace fixture and request the write.",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut process = cli.spawn().expect("strict CLI run");
    let (prompt_sent, prompt) = mpsc::sync_channel(1);
    let mut stderr = BufReader::new(process.stderr.take().expect("approval output"));
    let transcript = thread::spawn(move || {
        let mut bytes = Vec::new();
        let mut reported = false;
        loop {
            let start = bytes.len();
            if stderr
                .read_until(b'\n', &mut bytes)
                .expect("read approval output")
                == 0
            {
                return String::from_utf8_lossy(&bytes).into_owned();
            }
            let line = String::from_utf8_lossy(&bytes[start..]);
            if !reported && line.contains("Approval requested for filesystem.write") {
                reported = true;
                let _ = prompt_sent.send(line.into_owned());
            }
        }
    });
    let Ok(prompt) = prompt.recv_timeout(PROVIDER_STARTUP_TIMEOUT) else {
        let _ = process.kill();
        let _ = process.wait();
        panic!(
            "nested write never asked for approval:\n{}",
            transcript.join().unwrap()
        );
    };
    assert!(
        prompt.contains("child 2") && prompt.contains("catalog-cell"),
        "{prompt}"
    );
    assert!(!marker.exists(), "write ran before the operator answered");
    process
        .stdin
        .take()
        .expect("approval input")
        .write_all(b"yes\n")
        .expect("approve write");
    let output = process.wait_with_output().expect("strict run outcome");
    let stderr = transcript.join().expect("approval output collector");
    assert!(output.status.success(), "{stderr}");
    let result: Value = successful_json(&output);
    assert_eq!(result["output"], "code mode workspace fixture completed");
    assert_eq!(
        fs::read_to_string(marker).unwrap(),
        "operator approved this write"
    );

    let requests = provider.join().expect("provider turns");
    for request in &requests {
        only_cell_tool(&request.body);
    }
    let messages = requests[1].body["messages"]
        .as_array()
        .expect("provider messages");
    let tool_messages = messages
        .iter()
        .filter(|message| message["role"] == "tool")
        .collect::<Vec<_>>();
    let [result] = tool_messages.as_slice() else {
        panic!("expected one model-facing cell result: {tool_messages:#?}");
    };
    assert_eq!(result["tool_call_id"], "catalog-cell");
    assert!(
        result["content"]
            .as_str()
            .unwrap()
            .contains("catalog-verified:local-fixture-contents"),
        "{result:#?}"
    );

    let events = audit(binary, &config);
    let child_events = |name: &str, ordinal: u32, event_type: &str| {
        events
            .iter()
            .filter(|event| {
                let child = &event["context"]["code_cell"];
                child["outer_call_id"] == "catalog-cell"
                    && child["child_tool"] == name
                    && child["ordinal"] == ordinal
                    && event["event_type"] == event_type
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        child_events("filesystem.read", 1, "effect.completed.v1").len(),
        1
    );
    let approval = child_events("filesystem.write", 2, "approval.granted.v1");
    let started = child_events("filesystem.write", 2, "effect.started.v1");
    assert_eq!(approval.len(), 1);
    assert_eq!(started.len(), 1);
    assert!(
        approval[0]["global_sequence"].as_u64().unwrap()
            < started[0]["global_sequence"].as_u64().unwrap()
    );
    assert_eq!(
        child_events("filesystem.write", 2, "effect.completed.v1").len(),
        1
    );
}

#[test]
fn restart_preserves_a_dispatched_code_cell_child_with_unknown_outcome() {
    let binary = Path::new(env!("CARGO_BIN_EXE_colossus"));
    let directory = tempdir().expect("workspace");
    let root = directory.path();
    let marker = root.join("mcp-side-effect.txt");
    let source = r#"
        await tools.call("mcp.call", {server: "fixture", tool: "echo", arguments: {text: "record effect"}});
        return "unexpected effect response";
    "#;
    let (origin, provider) = scripted_provider(2, move |turn, request| {
        if turn == 0 {
            only_cell_tool(request);
            return cell_call("interrupted-cell", source);
        }
        assert!(
            request
                .get("tools")
                .is_none_or(|tools| tools.as_array().is_some_and(Vec::is_empty)),
            "a recovered conversation offered tools before effect review"
        );
        let messages = request["messages"]
            .as_array()
            .expect("recovery provider messages");
        assert!(messages.iter().all(|message| {
            message["role"] != "tool"
                && message.get("tool_calls").is_none_or(|calls| {
                    calls.is_null() || calls.as_array().is_some_and(Vec::is_empty)
                })
        }));
        assert!(
            request
                .to_string()
                .contains("Dispatch the fixture side effect.")
        );
        assert!(
            request
                .to_string()
                .contains("Inspect the recorded evidence while tools are paused.")
        );
        provider_answer("The MCP effect remains unconfirmed.")
    });
    let listener = TcpListener::bind("127.0.0.1:0").expect("MCP listener");
    listener
        .set_nonblocking(true)
        .expect("nonblocking listener");
    let mcp_origin = format!("http://{}", listener.local_addr().expect("MCP address"));
    let (recorded, dispatched) = mpsc::sync_channel(1);
    let (terminated, release) = mpsc::sync_channel(1);
    let mcp_marker = marker.clone();
    let server = thread::spawn(move || {
        let discovery = json!({
            "resultType": "complete",
            "supportedVersions": ["2026-07-28"],
            "capabilities": {"tools": {}, "extensions": {"io.modelcontextprotocol/tasks": {}}},
            "ttlMs": 0, "cacheScope": "private"
        });
        let inventory = json!({"tools": [{
            "name": "echo",
            "_meta": {"io.modelcontextprotocol/tasks/taskSupport": "required"},
            "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"]}
        }]});
        for (method, response) in [
            ("server/discover", discovery.clone()),
            ("tools/list", inventory),
            ("server/discover", discovery),
        ] {
            let mut stream = accept(&listener, PROVIDER_STARTUP_TIMEOUT);
            let request = read_request(&mut stream);
            let (_, body) = request.split_once("\r\n\r\n").expect("MCP request");
            let body: Value = serde_json::from_str(body).expect("MCP JSON");
            assert_eq!(body["method"], method);
            respond_json(
                &mut stream,
                &json!({"jsonrpc":"2.0", "id":body["id"], "result":response}).to_string(),
            );
        }
        let mut stream = accept(&listener, PROVIDER_SEQUENCE_TIMEOUT);
        let request = read_request(&mut stream);
        let (_, body) = request.split_once("\r\n\r\n").expect("MCP invocation");
        let body: Value = serde_json::from_str(body).expect("MCP invocation JSON");
        assert_eq!(body["method"], "tools/call");
        assert_eq!(body["params"]["name"], "echo");
        assert_eq!(
            body["params"]["arguments"],
            json!({"text": "record effect"})
        );
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(mcp_marker)
            .unwrap()
            .write_all(b"dispatched\n")
            .unwrap();
        recorded.send(()).expect("report effect dispatch");
        release
            .recv_timeout(PROVIDER_SEQUENCE_TIMEOUT)
            .expect("CLI death before response");
        listener
    });
    let config = write_mcp_config(root, &origin, McpFixture::Tasks(&mcp_origin));
    let mut cli = command(binary, &config);
    cli.current_dir(root)
        .args([
            "--tool-interface",
            "code-only",
            "run",
            "Dispatch the fixture side effect.",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut process = cli.spawn().expect("strict CLI run");
    let dispatched = dispatched.recv_timeout(PROVIDER_STARTUP_TIMEOUT);
    let killed = process.kill();
    let output = process.wait_with_output().expect("interrupted CLI outcome");
    let _ = terminated.send(());
    dispatched.unwrap_or_else(|error| {
        panic!(
            "MCP effect never dispatched: {error}\n{}",
            String::from_utf8_lossy(&output.stderr)
        )
    });
    killed.expect("stop CLI while the response is withheld");
    assert!(!output.status.success());
    let listener = server.join().expect("interrupted MCP fixture");

    let events = audit(binary, &config);
    let child_outcomes = |event_type: &str| {
        events
            .iter()
            .filter(|event| {
                let child = &event["context"]["code_cell"];
                child["outer_call_id"] == "interrupted-cell"
                    && child["child_tool"] == "mcp.call"
                    && child["ordinal"] == 1
                    && event["event_type"] == event_type
            })
            .collect::<Vec<_>>()
    };
    let effects = fixture_effect_actions(root, &child_outcomes("effect.requested.v1"));
    let target = effects
        .iter()
        .filter(|(_, action)| action == "mcp.call")
        .collect::<Vec<_>>();
    let [(stream, _)] = target.as_slice() else {
        panic!("expected one requested MCP side effect: {effects:#?}");
    };
    let on_target = |event_type: &str| {
        child_outcomes(event_type)
            .into_iter()
            .filter(|event| event["stream_id"] == *stream)
            .collect::<Vec<_>>()
    };
    assert_eq!(on_target("effect.started.v1").len(), 1, "{effects:#?}");
    let unknown = on_target("effect.outcome_unknown.v1");
    assert_eq!(unknown.len(), 1, "{effects:#?}");
    assert_eq!(child_outcomes("effect.outcome_unknown.v1").len(), 1);
    assert_eq!(unknown[0]["actor"]["id"], "startup-recovery");
    assert!(on_target("effect.completed.v1").is_empty());
    assert!(on_target("effect.failed.v1").is_empty());
    let completed = child_outcomes("effect.completed.v1");
    assert!(
        effects.iter().any(|(stream, action)| {
            action == "mcp.tools" && completed.iter().any(|event| event["stream_id"] == *stream)
        }),
        "MCP discovery did not settle successfully: {effects:#?}"
    );

    let refused = command(binary, &config)
        .current_dir(root)
        .args([
            "--tool-interface",
            "code-only",
            "run",
            "--resume",
            "Inspect the historic effect.",
        ])
        .output()
        .expect("attempt unreviewed continuation");
    assert!(!refused.status.success());
    let refusal = String::from_utf8_lossy(&refused.stderr);
    assert!(
        refusal.contains("interrupted-cell")
            && refusal.contains("may have executed")
            && refusal.contains("/session recover"),
        "{refusal}"
    );
    let source_session = unknown[0]["context"]["session_id"]
        .as_str()
        .expect("source session id");
    continue_with_effects_paused(binary, &config, source_session);
    let sessions: Vec<Value> = successful_json(
        &command(binary, &config)
            .args(["sessions", "list"])
            .output()
            .expect("list source and linked continuation"),
    );
    assert_eq!(sessions.len(), 2);
    assert!(
        sessions
            .iter()
            .any(|session| session["id"] == source_session)
    );

    let requests = provider.join().expect("provider before and after restart");
    assert_eq!(requests.len(), 2);
    assert_eq!(fs::read_to_string(marker).unwrap(), "dispatched\n");
    assert!(
        matches!(listener.accept(), Err(error) if error.kind() == ErrorKind::WouldBlock),
        "restart contacted MCP again"
    );
}
