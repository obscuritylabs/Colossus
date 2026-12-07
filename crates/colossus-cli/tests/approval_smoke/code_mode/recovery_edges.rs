use super::*;

const CELL: &str = "restart-write-cell";
const ORIGINAL_PROMPT: &str = "Request the isolated workspace writes.";
const RECOVERY_PROMPT: &str = "Inspect the recovered evidence with tools paused.";
const PENDING_WRITE: &str = r#"
    await tools.call("filesystem.write", {
        path: "pending.txt", content: "must not be written", mode: "create"
    });
"#;
const TWO_WRITES: &str = r#"
    await tools.call("filesystem.write", {
        path: "completed.txt", content: "approved bytes\n", mode: "append"
    });
    await tools.call("filesystem.write", {
        path: "pending.txt", content: "must not be written", mode: "create"
    });
"#;

#[test]
fn restart_discards_a_nested_write_waiting_for_approval() {
    interrupt_and_recover(PENDING_WRITE, false);
}

#[test]
fn restart_retains_a_released_nested_write_without_replaying_either_child() {
    interrupt_and_recover(TWO_WRITES, true);
}

fn interrupt_and_recover(source: &'static str, approve_first: bool) {
    let binary = Path::new(env!("CARGO_BIN_EXE_colossus"));
    let directory = tempdir().expect("isolated workspace");
    let root = directory.path();
    let completed_path = root.join("completed.txt");
    if approve_first {
        fs::write(&completed_path, b"original bytes\n").expect("seed append fixture");
    }
    let (origin, provider) = scripted_provider(2, move |turn, request| {
        if turn == 0 {
            only_cell_tool(request);
            cell_call(CELL, source)
        } else {
            assert!(
                request
                    .get("tools")
                    .is_none_or(|tools| tools.as_array().is_some_and(Vec::is_empty)),
                "recovery offered tools before review"
            );
            let messages = request["messages"].as_array().expect("provider history");
            assert!(messages.iter().all(|message| {
                message["role"] != "tool"
                    && message.get("tool_calls").is_none_or(|calls| {
                        calls.is_null() || calls.as_array().is_some_and(Vec::is_empty)
                    })
            }));
            assert!(request.to_string().contains(ORIGINAL_PROMPT));
            assert!(request.to_string().contains(RECOVERY_PROMPT));
            provider_answer("The recorded evidence is ready for review.")
        }
    });
    let config = workspace_tool_config(root, &origin);
    stop_at_write_approval(binary, &config, approve_first);
    assert_physical_writes(root, approve_first);

    let restarted = audit(binary, &config);
    let source_session = assert_write_evidence(&restarted, approve_first);
    let refused = command(binary, &config)
        .current_dir(root)
        .args([
            "--tool-interface",
            "code-only",
            "run",
            "--resume",
            RECOVERY_PROMPT,
        ])
        .output()
        .expect("attempt direct continuation");
    assert!(!refused.status.success());
    let refusal = String::from_utf8_lossy(&refused.stderr);
    assert!(
        refusal.contains(CELL) && refusal.contains("/session recover"),
        "{refusal}"
    );

    recover_in_linked_session(binary, &config, source_session);
    let resumed = audit(binary, &config);
    assert_eq!(
        assert_write_evidence(&resumed, approve_first),
        source_session
    );
    assert_physical_writes(root, approve_first);
    assert_eq!(
        provider
            .join()
            .expect("initial and linked provider turns")
            .len(),
        2
    );
}

fn stop_at_write_approval(binary: &Path, config: &Path, approve_first: bool) {
    let mut cli = command(binary, config);
    cli.current_dir(config.parent().expect("workspace"))
        .args([
            "--tool-interface",
            "code-only",
            "--approval-mode",
            "ask",
            "run",
            ORIGINAL_PROMPT,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut process = cli.spawn().expect("launch strict CLI");
    let stderr = BufReader::new(process.stderr.take().expect("approval output"));
    let (seen, approvals) = mpsc::channel();
    let transcript = thread::spawn(move || {
        let mut lines = Vec::new();
        for line in stderr.split(b'\n') {
            let line = String::from_utf8_lossy(&line.expect("read approval output")).into_owned();
            if line.contains("Approval requested for filesystem.write") {
                let _ = seen.send(line.clone());
            }
            lines.push(line);
        }
        lines.join("\n")
    });
    let wait_for_child = |ordinal| -> Result<(), String> {
        let line = approvals
            .recv_timeout(PROVIDER_STARTUP_TIMEOUT)
            .map_err(|error| error.to_string())?;
        if line.contains(CELL) && line.contains(&format!("child {ordinal}")) {
            Ok(())
        } else {
            Err(format!("unexpected approval for child {ordinal}: {line}"))
        }
    };
    let observed = wait_for_child(1).and_then(|()| {
        if approve_first {
            let input = process.stdin.as_mut().ok_or("approval input closed")?;
            input
                .write_all(b"yes\n")
                .map_err(|error| error.to_string())?;
            wait_for_child(2)?;
        }
        Ok(())
    });
    let killed = process.kill();
    let outcome = process.wait().expect("reap interrupted CLI");
    let stderr = transcript.join().expect("collect interrupted CLI output");
    observed.unwrap_or_else(|error| panic!("missing expected nested approval: {error}\n{stderr}"));
    killed.expect("interrupt at the unanswered approval");
    assert!(!outcome.success());
}

fn assert_physical_writes(root: &Path, approved_first: bool) {
    assert!(
        !root.join("pending.txt").exists(),
        "the unanswered effect wrote to disk"
    );
    if approved_first {
        assert_eq!(
            fs::read(root.join("completed.txt")).expect("released append remains"),
            b"original bytes\napproved bytes\n",
            "the approved append was lost, changed or repeated"
        );
    } else {
        assert!(!root.join("completed.txt").exists());
    }
}

fn assert_write_evidence(events: &[Value], approved_first: bool) -> &str {
    let is_write = |event: &Value| {
        let lineage = &event["context"]["code_cell"];
        lineage["outer_call_id"] == CELL && lineage["child_tool"] == "filesystem.write"
    };
    let requests = events
        .iter()
        .filter(|event| is_write(event) && event["event_type"] == "effect.requested.v1")
        .collect::<Vec<_>>();
    let expected_count = 1 + usize::from(approved_first);
    assert_eq!(
        requests.len(),
        expected_count,
        "unexpected write requests: {requests:#?}"
    );
    for (index, request) in requests.iter().enumerate() {
        let lineage = &request["context"]["code_cell"];
        assert_eq!(lineage["ordinal"].as_u64(), Some((index + 1) as u64));
        assert_eq!(
            lineage["cell_id"],
            requests[0]["context"]["code_cell"]["cell_id"]
        );
        let stream = request["stream_id"].as_str().expect("effect stream");
        let release_stream = format!("{stream}:post");
        let count = |kind| {
            events
                .iter()
                .filter(|event| {
                    (event["stream_id"] == stream || event["stream_id"] == release_stream)
                        && event["event_type"] == kind
                })
                .count()
        };
        let settled = usize::from(approved_first && index == 0);
        for kind in [
            "approval.granted.v1",
            "effect.started.v1",
            "effect.release_requested.v1",
            "effect.completed.v1",
        ] {
            assert_eq!(
                count(kind),
                settled,
                "child {} has unexpected {kind} evidence",
                index + 1
            );
        }
        for kind in [
            "effect.outcome_unknown.v1",
            "effect.failed.v1",
            "effect.release_denied.v1",
        ] {
            assert_eq!(
                count(kind),
                0,
                "child {} has unexpected {kind} evidence",
                index + 1
            );
        }
    }
    assert_eq!(
        events
            .iter()
            .filter(|event| is_write(event) && event["event_type"] == "code.child.completed.v1")
            .count(),
        usize::from(approved_first),
        "recovery invented or lost a released child result"
    );
    requests[0]["context"]["session_id"]
        .as_str()
        .expect("source session")
}

fn recover_in_linked_session(binary: &Path, config: &Path, source_session: &str) {
    let root = config.parent().expect("workspace");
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
        source_session,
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
    assert!(
        review.contains(CELL) && review.contains("filesystem.write"),
        "{review}"
    );
    terminal.send(b"\r");
    terminal.wait_until("recovery review closes", |screen| {
        !screen.contains("Recovery · Review tool effects")
    });
    terminal.command(RECOVERY_PROMPT, "Send with tools paused");
    terminal.send(b"\r");
    terminal.wait("The recorded evidence is ready for review.");
    terminal.send(b"/exit\r");
    assert!(terminal.wait_for_exit().success());
}
