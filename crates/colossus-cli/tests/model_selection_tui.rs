//! Model changes through the production terminal, both hosts, and provider HTTP.
#[path = "support/process.rs"]
#[allow(dead_code)]
mod process_support;
#[path = "support/terminal.rs"]
#[allow(dead_code)]
mod terminal_support;

use colossus_runtime::RuntimeConfig;
use portable_pty::CommandBuilder;
use serde_json::{Value, json};
use std::{
    fs,
    io::{Read, Write},
    net::TcpListener,
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use terminal_support::Terminal;

struct Worker(Child);
impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn process(binary: &Path, workspace: &Path, home: &process_support::IsolatedUserHome) -> Command {
    let mut command = Command::new(binary);
    command
        .current_dir(workspace)
        .args(["--config", "config.json"])
        .env("HOME", home.path())
        .env("COLOSSUS_HOME", home.colossus_home());
    #[cfg(windows)]
    command
        .env("USERPROFILE", home.path())
        .env("LOCALAPPDATA", home.local_app_data())
        .env("TEMP", home.temporary_directory())
        .env("TMP", home.temporary_directory());
    command
}

fn test_binary(workspace: &Path) -> std::path::PathBuf {
    let binary = workspace.join(if cfg!(windows) {
        "colossus-model-test.exe"
    } else {
        "colossus-model-test"
    });
    fs::copy(env!("CARGO_BIN_EXE_colossus"), &binary).unwrap();
    binary
}

fn provider(replies: &'static [&'static str]) -> (String, thread::JoinHandle<Vec<Value>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let task = thread::spawn(move || {
        let mut requests = Vec::new();
        for reply in replies {
            let deadline = Instant::now() + Duration::from_secs(45);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(Instant::now() < deadline, "provider request timed out");
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("provider accept: {error}"),
                }
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(10)))
                .unwrap();
            let mut bytes = Vec::new();
            let (offset, length) = loop {
                let mut chunk = [0; 4096];
                let count = stream.read(&mut chunk).unwrap();
                assert!(count > 0 && bytes.len() < 1_048_576);
                bytes.extend_from_slice(&chunk[..count]);
                if let Some(end) = bytes.windows(4).position(|value| value == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&bytes[..end]).to_lowercase();
                    let length = headers
                        .lines()
                        .find_map(|line| line.strip_prefix("content-length:"))
                        .unwrap()
                        .trim()
                        .parse::<usize>()
                        .unwrap();
                    if bytes.len() >= end + 4 + length {
                        break (end + 4, length);
                    }
                }
            };
            requests.push(serde_json::from_slice(&bytes[offset..offset + length]).unwrap());
            let body = format!(
                "data: {}\n\ndata: [DONE]\n\n",
                json!({"id": format!("turn-{}", requests.len()), "choices": [{"index": 0, "delta": {"content": reply}, "finish_reason": "stop"}]})
            );
            stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).unwrap();
        }
        requests
    });
    (origin, task)
}

fn start_worker(
    binary: &Path,
    workspace: &Path,
    home: &process_support::IsolatedUserHome,
) -> Worker {
    let child = process(binary, workspace, home)
        .args(["--approval-mode", "deny", "worker"])
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let worker = Worker(child);
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let status = process(binary, workspace, home)
            .args(["worker", "--status"])
            .output()
            .unwrap();
        if status.status.success() {
            return worker;
        }
        assert!(
            Instant::now() < deadline,
            "{}",
            String::from_utf8_lossy(&status.stderr)
        );
        thread::sleep(Duration::from_millis(50));
    }
}

fn open_picker(terminal: &Terminal, command: &str, title: &str) {
    terminal.send(format!("\x1b[200~{command}\x1b[201~").as_bytes());
    // The dim completion suffix is visible in the terminal buffer, but is not
    // part of the input that Enter submits (for example `/model` + ` default`).
    terminal.wait_for_composer("picker command is ready", |draft| {
        draft.starts_with(command)
    });
    terminal.send(b"\r");
    terminal.wait(title);
}

#[test]
fn embedded_and_worker_tui_switch_models_and_reasoning_without_losing_history() {
    for worker_host in [false, true] {
        let directory = process_support::tempdir().unwrap();
        let workspace = directory.path().canonicalize().unwrap();
        let home = process_support::isolated_user_home(&workspace);
        let binary = test_binary(&workspace);
        let (deep_origin, deep_requests) = provider(&["MODEL_TUI_TURN_1_OK"]);
        let (fast_origin, fast_requests) =
            provider(&["MODEL_TUI_TURN_2_OK", "MODEL_TUI_TURN_3_OK"]);
        let mut config = RuntimeConfig::offline_template(workspace.join("state.redb"));
        config.workflows.repository = workspace.join("workflows");
        config.workflows.user = workspace.join("workflows");
        fs::create_dir_all(&config.workflows.repository).unwrap();
        config.providers = serde_json::from_value(json!({"profiles": {
            "fast": { "kind": "open_ai_compatible", "baseUrl": format!("{fast_origin}/v1"), "timeoutMs": 5000 },
            "deep": { "kind": "open_ai_compatible", "baseUrl": format!("{deep_origin}/v1"), "timeoutMs": 5000 },
        }}))
        .unwrap();
        config.models = serde_json::from_value(json!({"profiles": {
            "fast": {"providerProfile": "fast", "model": "live-fast", "reasoningEffort": "low", "contextWindowTokens": 32000, "maxOutputTokens": 4000, "capabilities": {"toolCalls": false, "streaming": true}},
            "deep": {"providerProfile": "deep", "model": "live-deep", "reasoningEffort": "high", "contextWindowTokens": 32000, "maxOutputTokens": 4000, "capabilities": {"toolCalls": true, "streaming": true}},
        }, "roles": {"primary": "fast"}})).unwrap();
        config.agent.allowed_tool_interfaces = colossus_contracts::ToolInterface::ALL.to_vec();
        config.access = serde_json::from_value(json!({"profile": "pinned", "tools": {"include": ["echo"]}, "actions": {"allow": ["provider.openai.chat", "presentation.history.append", "context.show", "plugin.list"]}})).unwrap();
        config.sandbox.network_destinations = vec![deep_origin, fast_origin];
        fs::write(
            workspace.join("config.json"),
            serde_json::to_vec_pretty(&config).unwrap(),
        )
        .unwrap();
        let _worker = worker_host.then(|| start_worker(&binary, &workspace, &home));
        let mut command = CommandBuilder::new(&binary);
        command.cwd(&workspace);
        command.args([
            "--config",
            "config.json",
            "--alt-screen",
            "--approval-mode",
            "deny",
        ]);
        if worker_host {
            command.arg("--worker-required");
        }
        command.arg("tui");
        command.env("HOME", home.path());
        command.env("COLOSSUS_HOME", home.colossus_home());
        command.env("TERM", "xterm-256color");
        #[cfg(windows)]
        {
            command.env("USERPROFILE", home.path());
            command.env("LOCALAPPDATA", home.local_app_data());
            command.env("TEMP", home.temporary_directory());
            command.env("TMP", home.temporary_directory());
        }
        let terminal = Terminal::start(command);
        terminal.wait("Enter sends");
        let empty = terminal.command("/tools", "No items.");
        assert!(!empty.contains("echo"), "{empty}");
        open_picker(&terminal, "/model", "Models · 2 configured");
        terminal.send(b"\x1b[200~deep\x1b[201~");
        // The unfiltered list already contains live-deep. Observe the pasted
        // query and its single match before resizing or applying a choice.
        terminal.wait_until("filtered model picker", |screen| {
            screen.contains("Models · 2 configured")
                && screen.contains("/ deep")
                && screen.contains("› deep · live-deep")
                && !screen.contains("fast · live-fast")
        });
        terminal.resize_frame(24, 55);
        // A clipped wide frame still contains the title. Require exactly one
        // leading column after the narrow redraw, allowing its session context.
        terminal.wait_until_visual_rows("narrow filtered model picker", |screen, rows| {
            screen.contains("/ deep")
                && screen.contains("› deep · live-deep")
                && rows.iter().any(|row| {
                    row.strip_prefix(' ').is_some_and(|header| {
                        !header.starts_with(char::is_whitespace)
                            && header.contains("Models · 2 configured")
                    })
                })
        });
        terminal.send(b"\r");
        terminal.wait("Enter sends");
        // Leave room for the complete reasoning footer beside the wider sidebar.
        terminal.resize(40, 180);
        open_picker(&terminal, "/model", "Models · 2 configured");
        terminal.wait("› deep · live-deep · selected");
        terminal.send(b"\x1b");
        terminal.wait("Enter sends");
        terminal.command("/tool-interface workspace-only", "workspace_only");
        let tools = terminal.command("/tools", "code.exec");
        assert!(
            tools.contains("Workspace-only") && !tools.contains("echo"),
            "{tools}"
        );
        terminal.command("/tool-interface code-only", "code_only");
        open_picker(&terminal, "/effort", "Choose reasoning effort");
        terminal.send(b"low");
        terminal.wait_until("filtered reasoning picker", |screen| {
            screen.contains("Choose reasoning effort · 1 choices") && screen.contains("/ low")
        });
        terminal.send(b"\r");
        terminal.wait("Enter sends");
        terminal.command("Remember this first turn", "MODEL_TUI_TURN_1_OK");
        terminal.command("/effort high", "high reasoning");
        terminal.command("/model fast", "low reasoning");
        terminal.command("/effort high", "high reasoning");
        terminal.command("/model fast", "high reasoning");
        terminal.command(
            "/tool-interface code-only",
            "The selected model cannot call tools.",
        );
        terminal.command("/tool-interface direct", "Tool interface");
        terminal.command("Continue this same conversation", "MODEL_TUI_TURN_2_OK");
        terminal.command("/tool-interface default", "Tool interface");
        terminal.command("/model default", "low reasoning");
        terminal.command("Return to the configured default", "MODEL_TUI_TURN_3_OK");
        let mut requests = deep_requests.join().unwrap();
        requests.extend(fast_requests.join().unwrap());
        assert_eq!(requests[0]["model"], "live-deep");
        assert_eq!(requests[0]["reasoning_effort"], "low");
        assert_eq!(requests[1]["model"], "live-fast");
        assert_eq!(requests[1]["reasoning_effort"], "high");
        assert_eq!(requests[2]["model"], "live-fast");
        assert_eq!(requests[2]["reasoning_effort"], "low");
        assert!(
            requests[1]["messages"]
                .to_string()
                .contains("Remember this first turn")
        );
        assert!(
            requests[1..]
                .iter()
                .all(|request| request["tools"].as_array().is_none_or(Vec::is_empty))
        );
        let strict_tools = requests[0]["tools"]
            .as_array()
            .expect("code-only provider tools");
        assert_eq!(strict_tools.len(), 1);
        assert_eq!(strict_tools[0]["function"]["name"], "code_exec");
        println!(
            "{} TUI verified three provider requests, changed model/effort, restored defaults, retained history and tool ceiling",
            if worker_host { "worker" } else { "embedded" }
        );
    }
}

#[test]
fn workspace_only_launch_checks_the_runtime_owner_before_opening_a_session() {
    for enabled in [false, true] {
        let directory = process_support::tempdir().unwrap();
        let workspace = directory.path().canonicalize().unwrap();
        let home = process_support::isolated_user_home(&workspace);
        let binary = test_binary(&workspace);
        let mut config = RuntimeConfig::offline_template(workspace.join("state.redb"));
        config.workflows.repository = workspace.join("workflows");
        config.workflows.user = config.workflows.repository.clone();
        fs::create_dir_all(&config.workflows.repository).unwrap();
        let path = workspace.join("config.json");
        let defaults = serde_json::to_vec(&config).unwrap();
        config.agent.allowed_tool_interfaces = colossus_contracts::ToolInterface::ALL.to_vec();
        let opted_in = serde_json::to_vec(&config).unwrap();
        fs::write(&path, if enabled { &opted_in } else { &defaults }).unwrap();

        for attached in [false, true] {
            let _worker = attached.then(|| start_worker(&binary, &workspace, &home));
            let mut command = process(&binary, &workspace, &home);
            if attached {
                // The file changed after startup. Only the running worker's
                // authenticated catalog describes its active configuration.
                fs::write(&path, if enabled { &defaults } else { &opted_in }).unwrap();
                command.arg("--worker-required");
            }
            command.args([
                "--output",
                "json",
                "tui",
                "--tool-interface",
                "workspace-only",
            ]);
            if !enabled {
                let output = command.output().unwrap();
                let error = String::from_utf8_lossy(&output.stderr);
                assert!(!output.status.success(), "{output:?}");
                assert!(error.contains("agent.allowedToolInterfaces"), "{error}");
                assert!(error.contains("workspace_only"), "{error}");
                let sessions = process(&binary, &workspace, &home)
                    .args(["--output", "json", "sessions", "list"])
                    .output()
                    .unwrap();
                assert!(sessions.status.success(), "{sessions:?}");
                assert_eq!(
                    serde_json::from_slice::<Value>(&sessions.stdout).unwrap(),
                    json!([])
                );
                continue;
            }
            let mut child = command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(b"/tool-interface\n/tools\nWORKSPACE_LAUNCH_OK\n/quit\n")
                .unwrap();
            let output = child.wait_with_output().unwrap();
            assert!(output.status.success(), "{output:?}");
            let stdout = String::from_utf8(output.stdout).unwrap();
            assert!(
                stdout.contains("\"effective\": \"workspace_only\""),
                "{stdout}"
            );
            assert!(stdout.contains("\"name\": \"code.exec\""), "{stdout}");
            assert!(!stdout.contains("\"name\": \"echo\""), "{stdout}");
            assert!(
                stdout.contains("WORKSPACE_LAUNCH_OK"),
                "{stdout}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}

#[test]
fn embedded_and_worker_line_runners_report_and_apply_the_requested_interface() {
    for worker_host in [false, true] {
        let directory = process_support::tempdir().unwrap();
        let workspace = directory.path().canonicalize().unwrap();
        let home = process_support::isolated_user_home(&workspace);
        let binary = test_binary(&workspace);
        let (origin, requests) = provider(&[
            "LINE_CODE_OK",
            "LINE_WORKSPACE_OK",
            "LINE_DIRECT_OK",
            "LINE_HYBRID_OK",
        ]);
        let mut config = RuntimeConfig::offline_template(workspace.join("state.redb"));
        config.agent.allowed_tool_interfaces = colossus_contracts::ToolInterface::ALL.to_vec();
        config.workflows.repository = workspace.join("workflows");
        config.workflows.user = config.workflows.repository.clone();
        fs::create_dir_all(&config.workflows.repository).unwrap();
        config.providers = serde_json::from_value(json!({"profiles":{"local":{"kind":"open_ai_compatible","baseUrl":format!("{origin}/v1"),"timeoutMs":5000}}})).unwrap();
        config.models = serde_json::from_value(json!({"profiles":{"chat":{"providerProfile":"local","model":"line-test","contextWindowTokens":32000,"maxOutputTokens":4000,"capabilities":{"toolCalls":true,"streaming":true}}},"roles":{"primary":"chat"}})).unwrap();
        config.access = serde_json::from_value(json!({
            "profile":"pinned",
            "tools":{"include":["echo","code.exec","goal.show","goal.update","image.view"]},
            "actions":{"allow":["provider.openai.chat","presentation.history.append","context.show","plugin.list"]}
        })).unwrap();
        // Make image.view a real registry member. The selected model has no image input.
        let images = workspace.join("images");
        fs::create_dir_all(&images).unwrap();
        config.sandbox.filesystem =
            serde_json::from_value(json!([{"root":images,"mode":"read"}])).unwrap();
        config.sandbox.network_destinations = vec![origin];
        fs::write(
            workspace.join("config.json"),
            serde_json::to_vec(&config).unwrap(),
        )
        .unwrap();
        let _worker = worker_host.then(|| start_worker(&binary, &workspace, &home));
        let mut command = process(&binary, &workspace, &home);
        command.args(["--output", "json", "--tool-interface", "hybrid"]);
        if worker_host {
            command.arg("--worker-required");
        } else {
            command.args(["--approval-mode", "deny"]);
        }
        let mut child = command
            .arg("tui")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let input = [
            "/tool-interface",
            "/tool-interface code-only",
            "/tools",
            "First scripted request",
            "/tool-interface workspace-only",
            "/tools",
            "Workspace request",
            "/tool-interface direct",
            "/tools",
            "Second scripted request",
            "/tool-interface default",
            "/tools",
            "Third scripted request",
            "/quit",
            "",
        ]
        .join("\n");
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(
            output.status.success(),
            "worker={worker_host}: {stdout}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let effective: Vec<_> = stdout
            .lines()
            .filter_map(|line| {
                let (_, rest) = line.split_once("\"effective\"")?;
                rest.split('"').nth(1)
            })
            .collect();
        assert_eq!(
            effective,
            ["hybrid", "code_only", "workspace_only", "direct", "hybrid"],
            "{stdout}"
        );
        assert!(stdout.contains("LINE_HYBRID_OK"), "{stdout}");
        let requests = requests.join().unwrap();
        let names = |request: &Value| -> Vec<String> {
            request["tools"]
                .as_array()
                .unwrap()
                .iter()
                .map(|tool| tool["function"]["name"].as_str().unwrap().to_owned())
                .collect()
        };
        assert_eq!(names(&requests[0]), ["code_exec"]);
        assert_eq!(names(&requests[1]), ["code_exec"]);
        assert_eq!(names(&requests[2]), ["echo"]);
        assert_eq!(names(&requests[3]), ["echo", "code_exec"]);

        // Each slash result is a JSON array interleaved with line-runner activity.
        let listings: Vec<_> = stdout
            .match_indices("\n[")
            .filter_map(|(start, _)| {
                serde_json::Deserializer::from_str(&stdout[start + 1..])
                    .into_iter::<Vec<Value>>()
                    .next()?
                    .ok()
            })
            .collect();
        assert_eq!(listings.len(), requests.len(), "{stdout}");
        for (listing, request) in listings.iter().zip(&requests) {
            let displayed: Vec<_> = listing
                .iter()
                .map(|item| item["name"].as_str().unwrap().replace('.', "_"))
                .collect();
            assert_eq!(displayed, names(request), "{stdout}");
        }
        assert!(
            listings[0][0]["description"]
                .as_str()
                .unwrap()
                .contains("Code-only")
        );
        assert!(
            listings[1][0]["description"]
                .as_str()
                .unwrap()
                .contains("No registered tools")
        );
        assert_eq!(listings[1][0]["workspace"], "JavaScript computation only");
        let inventory = process(&binary, &workspace, &home)
            .args(["--output", "json", "tools", "list"])
            .output()
            .unwrap();
        assert!(inventory.status.success(), "{inventory:?}");
        let registered: Vec<Value> = serde_json::from_slice(&inventory.stdout).unwrap();
        let mut names: Vec<_> = registered
            .iter()
            .map(|item| item["name"].as_str().unwrap())
            .collect();
        names.sort_unstable();
        assert_eq!(names, ["echo", "goal.show", "goal.update", "image.view"]);
    }
}
