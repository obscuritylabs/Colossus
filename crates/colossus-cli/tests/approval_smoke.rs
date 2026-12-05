//! Credential-free terminal approval-mode acceptance.

#[path = "support/process.rs"]
mod process_support;

#[path = "approval_smoke/commands.rs"]
mod command_approval;

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
#[path = "approval_smoke/code_mode.rs"]
mod code_mode;

#[path = "support/terminal.rs"]
#[allow(dead_code)]
mod terminal_support;
#[path = "approval_smoke/tui_commands.rs"]
mod tui_commands;

use process_support::tempdir;
use serde_json::{Value, json};
use std::{
    fs,
    io::{ErrorKind, Read as _, Write as _},
    net::{TcpListener, TcpStream},
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const JOURNAL_KEY: &str = "7777777777777777777777777777777777777777777777777777777777777777";
const SIGNING_KEY: &str = "8888888888888888888888888888888888888888888888888888888888888888";
const MCP_SECRET: &str = "risk-auto-mcp-secret-value";
const MCP_TASK_ID: &str = "cli-fixture-private-task-handle";
const MCP_TASK_RESULT: &str = "cli-fixture-completed-echo";
// The CLI initializes a fresh home before it contacts the provider.
const PROVIDER_STARTUP_TIMEOUT: Duration = Duration::from_secs(60);
const PROVIDER_SEQUENCE_TIMEOUT: Duration = Duration::from_secs(10);

fn command(binary: &Path, config: &Path) -> process_support::IsolatedCommand {
    let mut command = Command::new(binary);
    let workspace = config.parent().expect("fixture workspace");
    let isolated_home = process_support::isolate_user_home(&mut command, workspace);
    command
        .current_dir(workspace)
        .arg("--config")
        .arg(config)
        .env("COLOSSUS_APPROVAL_TEST_JOURNAL_KEY", JOURNAL_KEY)
        .env("COLOSSUS_APPROVAL_TEST_SIGNING_KEY", SIGNING_KEY)
        .env("MCP_TEST_SECRET", MCP_SECRET);
    process_support::IsolatedCommand::new(command, isolated_home)
}

fn read_request(stream: &mut TcpStream) -> String {
    stream
        .set_read_timeout(Some(Duration::from_secs(30)))
        .expect("read timeout");
    let mut request = Vec::new();
    let mut buffer = [0_u8; 4_096];
    loop {
        let count = stream.read(&mut buffer).expect("read request");
        assert_ne!(count, 0, "client closed an incomplete request");
        request.extend_from_slice(&buffer[..count]);
        let Some(header_end) = request.windows(4).position(|part| part == b"\r\n\r\n") else {
            continue;
        };
        let headers = String::from_utf8_lossy(&request[..header_end]);
        let content_length = headers
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().expect("content length"))
            })
            .unwrap_or_default();
        if request.len() >= header_end + 4 + content_length {
            return String::from_utf8(request).expect("UTF-8 request");
        }
    }
}

fn respond_sse(stream: &mut TcpStream, body: &str) {
    let response = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(response.as_bytes()).expect("SSE response");
    stream.flush().expect("flush response");
}

fn respond_text(stream: &mut TcpStream, body: &str) {
    let response = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    stream
        .write_all(response.as_bytes())
        .expect("text response");
    stream.flush().expect("flush response");
}

fn respond_json(stream: &mut TcpStream, body: &str) {
    let response = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    stream
        .write_all(response.as_bytes())
        .expect("JSON response");
    stream.flush().expect("flush response");
}

fn tool_server(
    relative_path: &str,
    expected_requests: usize,
) -> (String, thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("provider listener");
    listener
        .set_nonblocking(true)
        .expect("nonblocking listener");
    let address = listener.local_addr().expect("provider address");
    let arguments = json!({
        "path": relative_path,
        "content": "approval-mode-write",
        "mode": "create"
    })
    .to_string();
    let tool_call = format!(
        "data: {}\n\ndata: [DONE]\n\n",
        json!({
            "id": "approval-tool",
            "choices": [{
                "index": 0,
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "id": "approval-call",
                        "type": "function",
                        "function": {
                            "name": "filesystem_write",
                            "arguments": arguments
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        })
    );
    let final_answer = format!(
        "data: {}\n\ndata: [DONE]\n\n",
        json!({
            "id": "approval-final",
            "choices": [{
                "index": 0,
                "delta": {"content": "tool-finished"},
                "finish_reason": "stop"
            }]
        })
    );
    let task = thread::spawn(move || {
        let mut deadline = Instant::now() + PROVIDER_STARTUP_TIMEOUT;
        let mut requests = Vec::new();
        while requests.len() < expected_requests && Instant::now() < deadline {
            let (mut stream, _) = match listener.accept() {
                Ok(connection) => connection,
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                    continue;
                }
                Err(error) => panic!("provider accept: {error}"),
            };
            if requests.is_empty() {
                deadline = Instant::now() + PROVIDER_SEQUENCE_TIMEOUT;
            }
            stream
                .set_nonblocking(false)
                .expect("blocking provider stream");
            let request = read_request(&mut stream);
            let body = if requests.is_empty() {
                &tool_call
            } else {
                &final_answer
            };
            respond_sse(&mut stream, body);
            requests.push(request);
        }
        assert_eq!(requests.len(), expected_requests, "provider request count");
        requests
    });
    (format!("http://{address}"), task)
}

fn risk_auto_network_server(invalid_assessment: bool) -> (String, thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("provider listener");
    listener
        .set_nonblocking(true)
        .expect("nonblocking listener");
    let address = listener.local_addr().expect("provider address");
    let origin = format!("http://{address}");
    let arguments = json!({"url": format!("{origin}/resource")}).to_string();
    let tool_call = format!(
        "data: {}\n\ndata: [DONE]\n\n",
        json!({
            "id": "network-tool",
            "choices": [{
                "index": 0,
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "id": "network-call",
                        "type": "function",
                        "function": {
                            "name": "web_fetch",
                            "arguments": arguments
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        })
    );
    let assessment = if invalid_assessment {
        "not a valid risk assessment".into()
    } else {
        json!({
            "risk_level": "low",
            "recommended_decision": "allow",
            "reason": "bodyless GET to an exact configured loopback origin"
        })
        .to_string()
    };
    let risk_answer = json!({
        "id": "risk-answer",
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": assessment},
            "finish_reason": "stop"
        }]
    })
    .to_string();
    let final_answer = format!(
        "data: {}\n\ndata: [DONE]\n\n",
        json!({
            "id": "network-final",
            "choices": [{
                "index": 0,
                "delta": {"content": "network-finished"},
                "finish_reason": "stop"
            }]
        })
    );
    let task = thread::spawn(move || {
        let expected_requests = if invalid_assessment { 2 } else { 4 };
        let mut deadline = Instant::now() + PROVIDER_STARTUP_TIMEOUT;
        let mut requests = Vec::new();
        while requests.len() < expected_requests && Instant::now() < deadline {
            let (mut stream, _) = match listener.accept() {
                Ok(connection) => connection,
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                    continue;
                }
                Err(error) => panic!("provider accept: {error}"),
            };
            if requests.is_empty() {
                deadline = Instant::now() + PROVIDER_SEQUENCE_TIMEOUT;
            }
            stream
                .set_nonblocking(false)
                .expect("blocking provider stream");
            let request = read_request(&mut stream);
            match requests.len() {
                0 => respond_sse(&mut stream, &tool_call),
                1 => respond_json(&mut stream, &risk_answer),
                2 => respond_text(&mut stream, "fetched"),
                3 => respond_sse(&mut stream, &final_answer),
                _ => unreachable!("bounded request sequence"),
            }
            requests.push(request);
        }
        assert_eq!(requests.len(), expected_requests, "provider request count");
        requests
    });
    (origin, task)
}

fn mcp_provider_server() -> (String, thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("provider listener");
    listener
        .set_nonblocking(true)
        .expect("nonblocking listener");
    let address = listener.local_addr().expect("provider address");
    let origin = format!("http://{address}");
    let tool_call = format!(
        "data: {}\n\ndata: [DONE]\n\n",
        json!({
            "id": "mcp-tool",
            "choices": [{
                "index": 0,
                "delta": {
                    "tool_calls": [{
                        "index": 0,
                        "id": "mcp-call",
                        "type": "function",
                        "function": {
                            "name": "mcp_call",
                            "arguments": json!({
                                "server": "fixture",
                                "tool": "echo",
                                "arguments": {"text": "MCP tool test"}
                            }).to_string()
                        }
                    }]
                },
                "finish_reason": "tool_calls"
            }]
        })
    );
    let risk_answer = json!({
        "id": "mcp-risk-answer",
        "choices": [{
            "index": 0,
            "message": {
                "role": "assistant",
                "content": json!({
                    "risk_level": "low",
                    "recommended_decision": "allow",
                    "reason": "exact fixture echo call is bounded and non-destructive"
                }).to_string()
            },
            "finish_reason": "stop"
        }]
    })
    .to_string();
    let final_answer = format!(
        "data: {}\n\ndata: [DONE]\n\n",
        json!({
            "id": "mcp-final",
            "choices": [{
                "index": 0,
                "delta": {"content": "mcp-finished"},
                "finish_reason": "stop"
            }]
        })
    );
    let task = thread::spawn(move || {
        // Keep the fixture alive through CLI startup, MCP discovery, risk review,
        // and the sandboxed call under parallel suite load. Each runtime request
        // retains its own timeout; this bounds only the test server's lifetime.
        let deadline = Instant::now() + Duration::from_secs(60);
        let mut requests = Vec::new();
        while requests.len() < 3 && Instant::now() < deadline {
            let (mut stream, _) = match listener.accept() {
                Ok(connection) => connection,
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                    continue;
                }
                Err(error) => panic!("provider accept: {error}"),
            };
            stream
                .set_nonblocking(false)
                .expect("blocking provider stream");
            let request = read_request(&mut stream);
            let streaming = request.contains(r#""stream":true"#);
            let final_response = !requests.is_empty() && streaming;
            if requests.is_empty() {
                respond_sse(&mut stream, &tool_call);
            } else if streaming {
                respond_sse(&mut stream, &final_answer);
            } else {
                respond_json(&mut stream, &risk_answer);
            }
            requests.push(request);
            if final_response {
                break;
            }
        }
        requests
    });
    (origin, task)
}

fn mcp_task_server() -> (String, thread::JoinHandle<TcpListener>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("MCP listener");
    listener
        .set_nonblocking(true)
        .expect("nonblocking listener");
    let origin = format!("http://{}", listener.local_addr().expect("MCP address"));
    let server = thread::spawn(move || {
        let discovery = json!({
            "resultType": "complete",
            "supportedVersions": ["2026-07-28"],
            "capabilities": {"tools": {}, "extensions": {"io.modelcontextprotocol/tasks": {}}},
            "ttlMs": 0,
            "cacheScope": "private"
        });
        let inventory = json!({"tools": [{
            "name": "echo",
            "_meta": {"io.modelcontextprotocol/tasks/taskSupport": "required"},
            "inputSchema": {"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"]},
            "outputSchema": {"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"]}
        }]});
        let started = json!({
            "resultType": "task",
            "taskId": MCP_TASK_ID,
            "status": "working",
            "createdAt": "2026-07-28T12:00:00Z",
            "lastUpdatedAt": "2026-07-28T12:00:00Z",
            "ttlMs": 30_000,
            "pollIntervalMs": 100
        });
        let mut completed = started.clone();
        completed["resultType"] = json!("complete");
        completed["status"] = json!("completed");
        completed["result"] = json!({
            "content": [],
            "structuredContent": {"text": MCP_TASK_RESULT}
        });
        let deadline = Instant::now() + PROVIDER_STARTUP_TIMEOUT;
        for (method, result) in [
            ("server/discover", discovery.clone()),
            ("tools/list", inventory),
            ("server/discover", discovery),
            ("tools/call", started),
            ("tasks/get", completed),
        ] {
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error)
                        if error.kind() == ErrorKind::WouldBlock && Instant::now() < deadline =>
                    {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("MCP fixture waiting for {method}: {error}"),
                }
            };
            stream.set_nonblocking(false).expect("blocking MCP stream");
            let request = read_request(&mut stream);
            let (headers, body) = request.split_once("\r\n\r\n").expect("HTTP request");
            assert!(headers.starts_with("POST /mcp HTTP/1.1\r\n"));
            let body: Value = serde_json::from_str(body).expect("MCP request JSON");
            assert_eq!(body["method"], method);
            if method == "tools/call" {
                assert_eq!(body["params"]["name"], "echo");
                assert_eq!(
                    body["params"]["arguments"],
                    json!({"text": "MCP tool test"})
                );
            }
            if method == "tasks/get" {
                assert_eq!(body["params"]["taskId"], MCP_TASK_ID);
            }
            respond_json(
                &mut stream,
                &json!({"jsonrpc": "2.0", "id": body["id"], "result": result}).to_string(),
            );
        }
        listener
    });
    (origin, server)
}

fn write_tool_config(
    directory: &Path,
    origin: &str,
    allow_write: bool,
    approve_write: bool,
) -> std::path::PathBuf {
    let workflows = directory.join("workflows");
    fs::create_dir_all(&workflows).expect("workflows");
    let mut allow_actions = vec![json!("provider.openai.chat")];
    if allow_write {
        allow_actions.push(json!("filesystem.write"));
    }
    let approval_actions = approve_write
        .then_some(vec![json!("filesystem.write")])
        .unwrap_or_default();
    let config = directory.join("config.json");
    let document = json!({
        "schemaVersion": 3,
        "storage": {
            "path": directory.join("state.redb"),
            "keys": {
                "kind": "environment",
                "journal_variable": "COLOSSUS_APPROVAL_TEST_JOURNAL_KEY",
                "journal_key_id": "approval-tool-journal-v1",
                "signing_variable": "COLOSSUS_APPROVAL_TEST_SIGNING_KEY",
                "anchor_path": directory.join("anchor.json")
            }
        },
        "access": {
            "profile": "pinned",
            "tools": {"include": ["filesystem.write"], "exclude": []},
            "actions": {
                "allow": allow_actions,
                "requireApproval": approval_actions,
                "deny": []
            }
        },
        "policy": {"kind": "built_in", "require_post_effect": true},
        "workflows": {"repository": workflows, "user": workflows},
        "providers": {
            "profiles": {
                "loopback": {
                    "kind": "open_ai_compatible",
                    "baseUrl": format!("{origin}/v1"),
                    "credentialReference": null,
                    "timeoutMs": 5000
                }
            }
        },
        "models": {
            "profiles": {
                "loopback": {
                    "providerProfile": "loopback",
                    "model": "approval-tool-model",
                    "contextWindowTokens": 32768,
                    "maxOutputTokens": 4096,
                    "capabilities": {"toolCalls": true, "streaming": true}
                }
            },
            "roles": {"primary": "loopback"}
        },
        "agent": {"maxTurns": 4},
        "subagents": {"maxConcurrent": 1},
        "sandbox": {
            "backend": "native",
            "profile": "approval-tool-v1",
            "allowBrokerFallback": false,
            "helperPath": null,
            "ociRuntime": null,
            "ociImage": null,
            "ociProxyImage": null,
            "filesystem": [{"root": directory, "mode": "write"}],
            "executables": [],
            "environment": [],
            "networkDestinations": [origin],
            "timeoutMs": 5000,
            "maxOutputBytes": 1048576,
            "maxProcesses": 2,
            "maxMemoryBytes": 67108864,
            "maxConcurrency": 1
        }
    });
    fs::write(
        &config,
        serde_json::to_vec_pretty(&document).expect("config JSON"),
    )
    .expect("write config");
    config
}

fn write_network_config(directory: &Path, origin: &str) -> std::path::PathBuf {
    let workflows = directory.join("workflows");
    fs::create_dir_all(&workflows).expect("workflows");
    let config = directory.join("config.json");
    let document = json!({
        "schemaVersion": 3,
        "storage": {
            "path": directory.join("state.redb"),
            "keys": {
                "kind": "environment",
                "journal_variable": "COLOSSUS_APPROVAL_TEST_JOURNAL_KEY",
                "journal_key_id": "approval-network-journal-v1",
                "signing_variable": "COLOSSUS_APPROVAL_TEST_SIGNING_KEY",
                "anchor_path": directory.join("anchor.json")
            }
        },
        "access": {
            "profile": "pinned",
            "tools": {"include": ["web.fetch"], "exclude": []},
            "actions": {
                "allow": ["provider.openai.chat"],
                "requireApproval": ["network.http"],
                "deny": []
            }
        },
        "policy": {"kind": "built_in", "require_post_effect": true},
        "workflows": {"repository": workflows, "user": workflows},
        "providers": {
            "profiles": {
                "loopback": {
                    "kind": "open_ai_compatible",
                    "baseUrl": format!("{origin}/v1"),
                    "credentialReference": null,
                    "timeoutMs": 5000
                }
            }
        },
        "models": {
            "profiles": {
                "loopback": {
                    "providerProfile": "loopback",
                    "model": "approval-network-model",
                    "contextWindowTokens": 32768,
                    "maxOutputTokens": 4096,
                    "capabilities": {"toolCalls": true, "streaming": true}
                }
            },
            "roles": {"primary": "loopback"}
        },
        "agent": {"maxTurns": 4},
        "subagents": {"maxConcurrent": 1},
        "sandbox": {
            "backend": "native",
            "profile": "approval-network-v1",
            "allowBrokerFallback": false,
            "helperPath": null,
            "ociRuntime": null,
            "ociImage": null,
            "ociProxyImage": null,
            "filesystem": [],
            "executables": [],
            "environment": [],
            "networkDestinations": [origin],
            "timeoutMs": 5000,
            "maxOutputBytes": 1048576,
            "maxProcesses": 2,
            "maxMemoryBytes": 67108864,
            "maxConcurrency": 1
        }
    });
    fs::write(
        &config,
        serde_json::to_vec_pretty(&document).expect("config JSON"),
    )
    .expect("write config");
    config
}

enum McpFixture<'a> {
    Stdio(&'a Path),
    Tasks(&'a str),
}

fn write_mcp_config(directory: &Path, origin: &str, fixture: McpFixture<'_>) -> std::path::PathBuf {
    let workflows = directory.join("workflows");
    fs::create_dir_all(&workflows).expect("workflows");
    let config = directory.join("config.json");
    let windows_full_access = cfg!(windows) && matches!(&fixture, McpFixture::Stdio(_));
    let sandbox_backend = if windows_full_access {
        "danger_full_access"
    } else if cfg!(windows) {
        "windows_job"
    } else {
        "native"
    };
    let sandbox_timeout_ms = if cfg!(windows) { 10_000 } else { 5_000 };
    let mut document = json!({
        "schemaVersion": 3,
        "storage": {
            "path": directory.join("state.redb"),
            "keys": {
                "kind": "environment",
                "journal_variable": "COLOSSUS_APPROVAL_TEST_JOURNAL_KEY",
                "journal_key_id": "approval-mcp-journal-v1",
                "signing_variable": "COLOSSUS_APPROVAL_TEST_SIGNING_KEY",
                "anchor_path": directory.join("anchor.json")
            }
        },
        "access": {
            "profile": "pinned",
            "tools": {"include": ["mcp.call"], "exclude": []},
            "actions": {
                "allow": ["provider.openai.chat", "mcp.tools"],
                "requireApproval": ["mcp.call"],
                "deny": []
            }
        },
        "policy": {"kind": "built_in", "require_post_effect": true},
        "workflows": {"repository": workflows, "user": workflows},
        "providers": {
            "profiles": {
                "loopback": {
                    "kind": "open_ai_compatible",
                    "baseUrl": format!("{origin}/v1"),
                    "credentialReference": null,
                    "timeoutMs": 5000
                }
            }
        },
        "models": {
            "profiles": {
                "loopback": {
                    "providerProfile": "loopback",
                    "model": "approval-mcp-model",
                    "contextWindowTokens": 32768,
                    "maxOutputTokens": 4096,
                    "capabilities": {"toolCalls": true, "streaming": true}
                }
            },
            "roles": {"primary": "loopback", "risk_evaluator": "loopback"}
        },
        "agent": {"maxTurns": 4},
        "subagents": {"maxConcurrent": 1},
        "mcp": {"servers": {}},
        "sandbox": {
            "backend": sandbox_backend,
            "profile": "approval-mcp-v1",
            "allowBrokerFallback": false,
            "acknowledgeDangerFullAccess": windows_full_access,
            "helperPath": null,
            "ociRuntime": null,
            "ociImage": null,
            "ociProxyImage": null,
            "filesystem": [{"root": directory, "mode": "read"}],
            "executables": [],
            "environment": [],
            "networkDestinations": [origin],
            "timeoutMs": sandbox_timeout_ms,
            "maxOutputBytes": 1048576,
            "maxProcesses": 4,
            "maxMemoryBytes": 67108864,
            "maxConcurrency": 1
        }
    });
    document["mcp"]["servers"]["fixture"] = match fixture {
        McpFixture::Stdio(mcp_server) => {
            document["sandbox"]["executables"] = json!([mcp_server]);
            document["sandbox"]["environment"] = json!(["MCP_TEST_SECRET"]);
            json!({
                "command": mcp_server,
                "args": [],
                "workingDirectory": directory,
                "environment": {"MCP_TEST_SECRET": "env:MCP_TEST_SECRET"},
                "allowedTools": ["*"],
                "researchTools": [],
                "timeoutMs": sandbox_timeout_ms,
                "maxOutputBytes": 1048576
            })
        }
        McpFixture::Tasks(mcp_origin) => {
            document["access"]["actions"]["allow"] = json!([
                "provider.openai.chat",
                "mcp.tools",
                "mcp.invoke",
                "mcp.call",
                "mcp.tasks.get"
            ]);
            document["access"]["actions"]["requireApproval"] = json!([]);
            document["sandbox"]["networkDestinations"] = json!([origin, mcp_origin]);
            json!({
                "transport": "streamable_http",
                "url": format!("{mcp_origin}/mcp"),
                "allowedTools": ["echo"],
                "protocolVersion": "2026-07-28",
                "enableTasks": true
            })
        }
    };
    fs::write(
        &config,
        serde_json::to_vec_pretty(&document).expect("config JSON"),
    )
    .expect("write config");
    config
}

fn run_tool_scenario(
    binary: &Path,
    directory: &Path,
    config: &Path,
    mode: &str,
    approve_prompt: bool,
) -> std::process::Output {
    let mut process = command(binary, config);
    process
        .current_dir(directory)
        .args([
            "--approval-mode",
            mode,
            "run",
            "Write the requested file.",
            "--max-turns",
            "4",
        ])
        .stdin(if approve_prompt {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = process.spawn().expect("agent run");
    if approve_prompt {
        child
            .stdin
            .take()
            .expect("approval stdin")
            .write_all(b"yes\n")
            .expect("approve tool");
    }
    child.wait_with_output().expect("agent output")
}

#[test]
fn terminal_modes_deny_prompt_or_auto_prove_the_same_policy_obligation() {
    let binary = Path::new(env!("CARGO_BIN_EXE_colossus"));
    let directory = tempdir().expect("directory");
    let workflows = directory.path().join("workflows");
    fs::create_dir_all(&workflows).expect("workflows");
    let state = directory.path().join("state.redb");
    let anchor = directory.path().join("anchor.json");
    let config = directory.path().join("config.yaml");
    fs::write(
        &config,
        format!(
            r#"schemaVersion: 3
storage:
  path: {state}
  keys:
    kind: environment
    journal_variable: COLOSSUS_APPROVAL_TEST_JOURNAL_KEY
    journal_key_id: approval-test-journal-v1
    signing_variable: COLOSSUS_APPROVAL_TEST_SIGNING_KEY
    anchor_path: {anchor}
access:
  profile: pinned
  tools:
    include: [echo]
    exclude: []
  actions:
    allow: []
    requireApproval: [provider.echo]
    deny: []
policy:
  kind: built_in
  require_post_effect: true
workflows:
  repository: {workflows}
  user: {workflows}
providers:
  profiles:
    echo:
      kind: echo
      baseUrl: null
      credentialReference: null
      timeoutMs: 5000
models:
  profiles:
    echo:
      providerProfile: echo
      model: echo
      contextWindowTokens: 32768
      maxOutputTokens: 4096
      capabilities:
        toolCalls: true
        streaming: true
  roles:
    primary: echo
agent:
  maxTurns: 4
sandbox:
  backend: native
  profile: approval-test-v1
  allowBrokerFallback: false
  helperPath: null
  ociRuntime: null
  ociImage: null
  ociProxyImage: null
  filesystem: []
  executables: []
  environment: []
  networkDestinations: []
  timeoutMs: 5000
  maxOutputBytes: 1048576
  maxProcesses: 4
  maxMemoryBytes: 67108864
  maxConcurrency: 1
"#,
            state = state.display(),
            anchor = anchor.display(),
            workflows = workflows.display(),
        ),
    )
    .expect("config");

    let denied = command(binary, &config)
        .args(["echo", "denied"])
        .output()
        .expect("deny run");
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("operator declined"));

    let mut prompted = command(binary, &config);
    prompted
        .args(["--approval-mode", "ask", "echo", "prompted"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut prompted = prompted.spawn().expect("prompt run");
    prompted
        .stdin
        .take()
        .expect("prompt stdin")
        .write_all(b"yes\n")
        .expect("approve");
    let prompted = prompted.wait_with_output().expect("prompt result");
    assert!(prompted.status.success());
    assert_eq!(String::from_utf8_lossy(&prompted.stdout), "prompted\n");
    assert!(String::from_utf8_lossy(&prompted.stderr).contains("approval required"));

    let automatic = command(binary, &config)
        .args(["--approval-mode", "full-access", "echo", "automatic"])
        .output()
        .expect("automatic run");
    assert!(automatic.status.success());
    assert_eq!(String::from_utf8_lossy(&automatic.stdout), "automatic\n");
    assert!(!String::from_utf8_lossy(&automatic.stderr).contains("approval required"));

    let audit = command(binary, &config)
        .args(["audit", "show", "--limit", "100"])
        .output()
        .expect("audit");
    assert!(audit.status.success());
    let events: Vec<Value> = serde_json::from_slice(&audit.stdout).expect("audit JSON");
    let names = events
        .iter()
        .filter_map(|event| event.get("event_type").and_then(Value::as_str))
        .collect::<Vec<_>>();
    assert!(names.contains(&"approval.denied.v1"));
    assert_eq!(
        names
            .iter()
            .filter(|name| **name == "approval.granted.v1")
            .count(),
        2
    );
}

#[test]
fn risk_auto_reviews_read_only_network_tools_without_prompting() {
    let binary = Path::new(env!("CARGO_BIN_EXE_colossus"));
    let directory = tempdir().expect("directory");
    let (origin, server) = risk_auto_network_server(false);
    let config = write_network_config(directory.path(), &origin);
    let output = command(binary, &config)
        .current_dir(directory.path())
        .args([
            "--approval-mode",
            "risk-auto",
            "run",
            "Fetch the configured test resource.",
            "--max-turns",
            "4",
        ])
        .stdin(Stdio::null())
        .output()
        .expect("risk-auto network run");

    assert!(
        output.status.success(),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("approval required"), "{stderr}");
    let notice = stderr.to_ascii_lowercase();
    assert!(notice.contains("automatic approval review"), "{stderr}");
    assert!(
        notice.contains("decision") && notice.contains("approved"),
        "{stderr}"
    );
    assert!(
        notice.contains("risk") && notice.contains("low"),
        "{stderr}"
    );
    assert!(
        notice.contains("authorization") && notice.contains("risk-auto"),
        "{stderr}"
    );
    assert!(notice.contains("network.http"), "{stderr}");
    assert!(
        notice.contains("bodyless get to an exact configured loopback origin"),
        "{stderr}"
    );
    let requests = server.join().expect("network provider");
    assert!(requests[0].starts_with("POST /v1/chat/completions "));
    assert!(requests[0].contains(r#""name":"web_fetch""#));
    assert!(requests[1].contains("risk_level"));
    assert!(requests[2].starts_with("GET /resource "));
    assert!(requests[3].contains(r#""tool_call_id":"network-call""#));
}

#[test]
fn risk_auto_reviews_exact_mcp_calls_without_prompting_or_disclosing_credentials() {
    let binary = Path::new(env!("CARGO_BIN_EXE_colossus"));
    let mcp_server = Path::new(env!("CARGO_BIN_EXE_colossus-mcp-test-server"));
    let directory = tempdir().expect("directory");
    let (origin, provider) = mcp_provider_server();
    let config = write_mcp_config(directory.path(), &origin, McpFixture::Stdio(mcp_server));
    let output = command(binary, &config)
        .current_dir(directory.path())
        .args([
            "--approval-mode",
            "risk-auto",
            "run",
            "Call the configured MCP echo fixture.",
            "--max-turns",
            "4",
        ])
        .stdin(Stdio::null())
        .output()
        .expect("risk-auto MCP run");
    let requests = provider.join().expect("MCP provider");

    assert!(
        output.status.success(),
        "stdout={}\nstderr={}\nrequests={requests:#?}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(requests.len(), 3, "provider requests: {requests:#?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let notice = stderr.to_ascii_lowercase();
    assert!(!notice.contains("approval required"), "{stderr}");
    assert!(notice.contains("automatic approval review"), "{stderr}");
    assert!(notice.contains("mcp.call"), "{stderr}");
    assert!(
        notice.contains("exact fixture echo call is bounded and non-destructive"),
        "{stderr}"
    );

    assert!(requests[0].contains(r#""name":"mcp_call""#));
    let review = &requests[1];
    for expected in [
        "mcp.call",
        "fixture",
        "echo",
        "Echo one text value.",
        "readOnlyHint",
        "schema_sha256",
        "MCP tool test",
    ] {
        assert!(review.contains(expected), "missing {expected}: {review}");
    }
    assert!(!review.contains("input_schema"), "{review}");
    assert!(!requests.iter().any(|request| request.contains(MCP_SECRET)));
    assert!(requests[2].contains(r#""tool_call_id":"mcp-call""#));
}

#[test]
fn local_execute_delivers_one_completed_remote_mcp_task_to_the_provider() {
    let binary = Path::new(env!("CARGO_BIN_EXE_colossus"));
    let directory = tempdir().expect("directory");
    let (mcp_origin, mcp) = mcp_task_server();
    let (provider_origin, provider) = mcp_provider_server();
    let config = write_mcp_config(
        directory.path(),
        &provider_origin,
        McpFixture::Tasks(&mcp_origin),
    );
    let output = command(binary, &config)
        .current_dir(directory.path())
        .args([
            "run",
            "Call the configured remote echo tool.",
            "--max-turns",
            "4",
        ])
        .stdin(Stdio::null())
        .output()
        .expect("local CLI Execute run");
    let requests = provider.join().expect("MCP provider");
    assert!(
        output.status.success(),
        "stdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("mcp-finished"));
    let [initial, follow_up] = requests.as_slice() else {
        panic!("expected exactly two provider turns");
    };
    assert!(initial.contains(r#""name":"mcp_call""#));
    assert!(!initial.contains(MCP_TASK_RESULT));
    assert!(!follow_up.contains(MCP_TASK_ID));
    let (_, body) = follow_up
        .split_once("\r\n\r\n")
        .expect("provider HTTP request");
    let body: Value = serde_json::from_str(body).expect("provider request JSON");
    let tool_results = body["messages"]
        .as_array()
        .expect("provider messages")
        .iter()
        .filter(|message| message["role"] == "tool")
        .collect::<Vec<_>>();
    let [result] = tool_results.as_slice() else {
        panic!("expected a single terminal tool result");
    };
    assert_eq!(result["tool_call_id"], "mcp-call");
    assert_eq!(
        result["content"]
            .as_str()
            .expect("tool result text")
            .matches(MCP_TASK_RESULT)
            .count(),
        1
    );
    let listener = mcp.join().expect("all required MCP requests");
    assert!(
        matches!(listener.accept(), Err(error) if error.kind() == ErrorKind::WouldBlock),
        "the runtime made an extra MCP request"
    );
}

#[test]
fn risk_auto_warns_when_invalid_evaluator_output_requires_manual_approval() {
    let binary = Path::new(env!("CARGO_BIN_EXE_colossus"));
    let directory = tempdir().expect("directory");
    let (origin, server) = risk_auto_network_server(true);
    let config = write_network_config(directory.path(), &origin);
    let output = command(binary, &config)
        .current_dir(directory.path())
        .args([
            "--approval-mode",
            "risk-auto",
            "run",
            "Fetch the configured test resource.",
            "--max-turns",
            "4",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            child
                .stdin
                .take()
                .expect("approval stdin")
                .write_all(b"n\n")?;
            child.wait_with_output()
        })
        .expect("risk-auto fallback run");

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    let warning = stderr.to_ascii_lowercase();
    assert!(
        warning.contains("automatic approval review failed"),
        "{stderr}"
    );
    assert!(
        warning.contains("invalid assessment")
            && warning.contains("manual approval required")
            && warning.contains("approval required"),
        "{stderr}"
    );
    assert!(!warning.contains("not a valid risk assessment"), "{stderr}");
    let requests = server.join().expect("network provider");
    assert_eq!(requests.len(), 2);
    assert!(requests[0].contains(r#""name":"web_fetch""#));
    assert!(requests[1].contains("risk_level"));
}

#[test]
fn every_terminal_mode_preserves_allowed_denied_and_approval_required_tool_semantics() {
    let binary = Path::new(env!("CARGO_BIN_EXE_colossus"));
    let root = tempdir().expect("root directory");
    let modes = ["deny", "ask", "risk-auto", "full-access"];

    for mode in modes {
        let directory = root.path().join(format!("allowed-{mode}"));
        fs::create_dir(&directory).expect("allowed directory");
        let relative_path = format!("allowed-{mode}.txt");
        let (origin, server) = tool_server(&relative_path, 2);
        let config = write_tool_config(&directory, &origin, true, false);
        let output = run_tool_scenario(binary, &directory, &config, mode, false);
        assert!(
            output.status.success(),
            "allowed/{mode}: stdout={}\nstderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            fs::read_to_string(directory.join(&relative_path)).expect("allowed write"),
            "approval-mode-write"
        );
        let requests = server.join().expect("allowed provider");
        assert!(requests[0].contains(r#""name":"filesystem_write""#));
        assert!(requests[1].contains(r#""tool_call_id":"approval-call""#));
        assert!(
            !String::from_utf8_lossy(&output.stderr).contains("approval required"),
            "allowed action prompted under {mode}"
        );
    }

    for mode in modes {
        let directory = root.path().join(format!("denied-{mode}"));
        fs::create_dir(&directory).expect("denied directory");
        let relative_path = format!("denied-{mode}.txt");
        let (origin, server) = tool_server(&relative_path, 1);
        let config = write_tool_config(&directory, &origin, false, false);
        let output = run_tool_scenario(binary, &directory, &config, mode, false);
        assert!(
            !output.status.success(),
            "deterministic deny was bypassed by {mode}"
        );
        assert!(
            !directory.join(&relative_path).exists(),
            "denied write executed under {mode}"
        );
        let requests = server.join().expect("denied provider");
        assert_eq!(requests.len(), 1);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("denied by built-in default"),
            "{mode}: {stderr}"
        );
        assert!(
            !stderr.contains("approval required"),
            "deterministic deny prompted under {mode}: {stderr}"
        );
    }

    for mode in modes {
        let directory = root.path().join(format!("approval-{mode}"));
        fs::create_dir(&directory).expect("approval directory");
        let relative_path = format!("approval-{mode}.txt");
        let should_approve = mode != "deny";
        let (origin, server) = tool_server(&relative_path, usize::from(should_approve) + 1);
        let config = write_tool_config(&directory, &origin, false, true);
        let output = run_tool_scenario(
            binary,
            &directory,
            &config,
            mode,
            matches!(mode, "ask" | "risk-auto"),
        );
        assert_eq!(
            output.status.success(),
            should_approve,
            "approval/{mode}: stdout={}\nstderr={}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            directory.join(&relative_path).exists(),
            should_approve,
            "approval-required write state under {mode}"
        );
        let requests = server.join().expect("approval provider");
        assert_eq!(requests.len(), usize::from(should_approve) + 1);
        let stderr = String::from_utf8_lossy(&output.stderr);
        match mode {
            "deny" => assert!(stderr.contains("operator declined"), "{stderr}"),
            "ask" => assert!(stderr.contains("approval required"), "{stderr}"),
            "risk-auto" => {
                assert!(stderr.contains("approval required"), "{stderr}");
                assert!(!stderr.contains("risk review:"), "{stderr}");
            }
            "full-access" => assert!(!stderr.contains("approval required"), "{stderr}"),
            _ => unreachable!("fixed approval mode"),
        }
    }
}
