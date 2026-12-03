use super::*;
use std::io::{BufRead as _, BufReader, ErrorKind};

const PRESS_BOUND: Duration = Duration::from_secs(6);
const CALL_ID: &str = "stalled-tool-call";

#[test]
fn windows_terminal_interrupts_stalled_turns_and_reopens_the_session() {
    exercise_interrupt(false);
    exercise_interrupt(true);
}

fn exercise_interrupt(worker_host: bool) {
    let directory = process_support::tempdir().expect("isolated fixture directory");
    let workspace = directory.path().canonicalize().unwrap();
    let home = process_support::isolated_user_home(&workspace);
    let binary = workspace.join("colossus-interrupt-test.exe");
    fs::copy(env!("CARGO_BIN_EXE_colossus"), &binary).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let mut config = provider_config(&workspace, &origin);
    config.access = serde_json::from_value(json!({
        "profile": "pinned",
        "tools": {"include": ["web.fetch"]},
        "actions": {"allow": [
            "provider.openai.chat", "presentation.history.append", "network.http",
            "context.show", "plugin.list"
        ]}
    }))
    .unwrap();
    fs::write(
        workspace.join("config.json"),
        serde_json::to_vec_pretty(&config).unwrap(),
    )
    .unwrap();
    let (_worker, mut terminal) = start_tui(&binary, &workspace, &home, worker_host);
    terminal.resize(40, 140);

    submit_prompt(&terminal, "STALL_PROVIDER");
    let (mut generation, request) = accept_request(&listener);
    assert!(request["messages"].to_string().contains("STALL_PROVIDER"));
    let _remaining = start_stream(&mut generation, "PARTIAL_GENERATION", "UNREAD_FINISH");
    terminal.wait("PARTIAL_GENERATION");
    interrupt(&terminal, &mut generation);

    submit_prompt(&terminal, "STALL_TOOL");
    let (mut generation, request) = accept_request(&listener);
    assert!(request["tools"].to_string().contains("web_fetch"));
    let arguments = json!({"url": format!("{origin}/stall-tool")}).to_string();
    let event = json!({
        "id": "fixture-tool-turn",
        "choices": [{
            "index": 0,
            "delta": {"tool_calls": [{
                "index": 0, "id": CALL_ID, "type": "function",
                "function": {"name": "web_fetch", "arguments": arguments}
            }]},
            "finish_reason": "tool_calls"
        }]
    });
    let body = format!("data: {event}\n\ndata: [DONE]\n\n");
    write!(
        generation,
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    generation.flush().unwrap();
    drop(generation);

    let mut tool = accept_connection(&listener);
    let mut headers = BufReader::new(&mut tool);
    let mut line = String::new();
    headers.read_line(&mut line).unwrap();
    assert!(line.starts_with("GET /stall-tool "), "{line}");
    loop {
        line.clear();
        assert_ne!(headers.read_line(&mut line).unwrap(), 0);
        if line == "\r\n" {
            break;
        }
    }
    drop(headers);
    interrupt(&terminal, &mut tool);

    submit_prompt(&terminal, "CONTINUE_IN_PLACE");
    complete(&listener, "CONTINUE_IN_PLACE", "CONTINUED_IN_PLACE");
    terminal.wait_until("same conversation settles", |screen| {
        screen.contains("CONTINUED_IN_PLACE") && screen.contains("Enter sends")
    });
    terminal.send(&[3]);
    assert!(terminal.wait_for_exit().success());
    drop(terminal);

    let mut reopened = open_terminal(&binary, &workspace, &home, worker_host, true);
    reopened.resize(40, 140);
    reopened.wait("CONTINUED_IN_PLACE");
    submit_prompt(&reopened, "CONTINUE_AFTER_REOPEN");
    complete(&listener, "CONTINUE_AFTER_REOPEN", "CONTINUED_AFTER_REOPEN");
    reopened.wait_until("reopened conversation settles", |screen| {
        screen.contains("CONTINUED_AFTER_REOPEN") && screen.contains("Enter sends")
    });
    reopened.send(&[3]);
    assert!(reopened.wait_for_exit().success());
    println!(
        "Windows Ctrl+C verified with {}",
        if worker_host {
            "the worker"
        } else {
            "the embedded runtime"
        }
    );
}

fn submit_prompt(terminal: &Terminal, prompt: &str) {
    assert!(prompt.is_ascii());
    terminal.wait("Enter sends");
    let visible_draft_len = |text: &str| {
        // The PTY exposes rendered cells. The welcome hint is not editable
        // draft content and disappears when we type the first input.
        if text == "Implement {feature}" {
            0
        } else {
            text.chars().count()
        }
    };
    let draft_len = std::cell::Cell::new(0);
    terminal.wait_for_composer("inspect the idle composer", |text| {
        draft_len.set(visible_draft_len(text));
        true
    });
    if draft_len.get() > 0 {
        // A failed turn can leave a draft available for inspection. Clear it
        // with editing keys so the preparation cannot request a stop or exit.
        terminal.send(&[1]); // Ctrl+A moves to the start of the draft.
        for expected in (0..draft_len.get()).rev() {
            terminal.send(b"\x1b[3~");
            terminal.wait_for_composer("remove retained draft text", |text| {
                visible_draft_len(text) == expected
            });
        }
    }
    terminal.wait_for_composer("empty composer before typing", |text| {
        visible_draft_len(text) == 0
    });
    // Windows projects native input as individual console key records. Observe
    // each key before sending another so this fixture tests interruption even
    // when ConPTY is busy producing startup or resize output.
    for (offset, byte) in prompt.bytes().enumerate() {
        terminal.send(&[byte]);
        let prefix = &prompt[..=offset];
        terminal.wait_for_composer(prefix, |draft| draft == prefix);
    }
    terminal.send(b"\r");
}

fn interrupt(terminal: &Terminal, connection: &mut TcpStream) {
    terminal.send(&[3]);
    terminal.wait("cancelling after the current effect settles");
    connection
        .set_read_timeout(Some(Duration::from_millis(200)))
        .unwrap();
    let mut probe = [0_u8; 1];
    let error = connection
        .read(&mut probe)
        .expect_err("the cooperative stop waits for the effect");
    assert!(matches!(
        error.kind(),
        ErrorKind::WouldBlock | ErrorKind::TimedOut
    ));
    terminal.send(&[3]);
    terminal.wait_until_observed("interrupt settles inside the TUI", PRESS_BOUND, |screen| {
        screen.contains("Enter sends") && screen.contains("outcome is unknown")
    });
}

fn complete(listener: &TcpListener, prompt: &str, output: &str) {
    let (mut stream, request) = accept_request(listener);
    let messages = request["messages"].as_array().expect("provider messages");
    assert!(
        messages.last().unwrap()["content"]
            .to_string()
            .contains(prompt),
        "{messages:?}"
    );
    let tool = messages
        .iter()
        .find(|message| message["tool_call_id"] == CALL_ID)
        .expect("one matching, settled tool observation");
    assert_eq!(tool["role"], "tool");
    assert!(
        tool["content"].to_string().contains("outcome_unknown"),
        "{tool}"
    );
    let remaining = start_stream(&mut stream, "", output);
    stream.write_all(remaining.as_bytes()).unwrap();
}
