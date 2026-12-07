//! Run agent-authored helpers on the actual OS and verify what the provider sees.
use super::*;
use std::path::PathBuf;

const PRIVATE_ROW: &str = "discard,workspace-fixture-data-8d73a9";
const FIRST: &str = "ticket-13ba";
const SECOND: &str = "ticket-af42";

struct Helper {
    main: &'static str,
    module: &'static str,
    main_source: &'static str,
    first_revision: &'static str,
    second_revision: &'static str,
}

#[cfg(unix)]
const HELPER: Helper = Helper {
    main: "group.sh",
    module: "rules.sh",
    main_source: "set -eu\n. ./rules.sh\ngroup_records < input.csv > report.txt\nprintf 'grouped\\n'\n",
    first_revision: "group_records() { printf ready > \"$HOME/group-state\"; while IFS=, read -r kind id; do if [ \"$kind\" = hold ]; then printf '%s\\n' \"$id\"; break; fi; done; }\n",
    second_revision: "group_records() { test -f \"$HOME/group-state\" || return 1; while IFS=, read -r kind id; do if [ \"$kind\" = hold ]; then printf '%s\\n' \"$id\"; fi; done; }\n",
};

#[cfg(windows)]
const HELPER: Helper = Helper {
    main: "group.cmd",
    module: "rules.cmd",
    main_source: "@echo off\r\ncall rules.cmd >report.txt\r\nif errorlevel 1 exit /b 1\r\necho grouped\r\n",
    first_revision: "@echo off\r\nif not defined HOME exit /b 1\r\n>\"%HOME%\\group-state\" echo ready\r\nfor /f \"usebackq tokens=1,2 delims=,\" %%A in (\"input.csv\") do if \"%%A\"==\"hold\" (\r\necho %%B\r\nexit /b 0\r\n)\r\n",
    second_revision: "@echo off\r\nif not exist \"%HOME%\\group-state\" exit /b 1\r\nfor /f \"usebackq tokens=1,2 delims=,\" %%A in (\"input.csv\") do if \"%%A\"==\"hold\" echo %%B\r\n",
};

#[cfg(unix)]
fn shell() -> PathBuf {
    PathBuf::from("/bin/sh")
}

#[cfg(windows)]
fn shell() -> PathBuf {
    PathBuf::from(std::env::var_os("SystemRoot").expect("system root"))
        .join("System32")
        .join("cmd.exe")
}

fn script_argv() -> Value {
    if cfg!(windows) {
        json!([shell(), "/d", "/c", HELPER.main])
    } else {
        json!([shell(), HELPER.main])
    }
}

fn command_argv(script: &str) -> Value {
    if cfg!(windows) {
        json!([shell(), "/d", "/c", script])
    } else {
        json!([shell(), "-c", script])
    }
}

fn configure(root: &Path, origin: &str, host: bool) -> PathBuf {
    let config = write_tool_config(root, origin, false, false);
    let mut settings: Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
    settings["access"]["tools"]["include"] =
        json!(["filesystem.read", "filesystem.write", "shell.run"]);
    settings["access"]["actions"]["allow"] = json!([
        "provider.openai.chat",
        "code.output.release",
        "filesystem.read",
        "filesystem.write",
        "shell.run"
    ]);
    let sandbox = &mut settings["sandbox"];
    if host {
        sandbox["backend"] = json!("danger_full_access");
        sandbox["acknowledgeDangerFullAccess"] = json!(true);
    } else {
        sandbox["backend"] = json!(if cfg!(windows) {
            "windows_job"
        } else {
            "native"
        });
        sandbox["profile"] = json!("workspace-development");
        sandbox["acknowledgeDangerFullAccess"] = json!(false);
    }
    sandbox["executables"] = json!([fs::canonicalize(shell()).expect("system shell")]);
    sandbox["timeoutMs"] = json!(30000);
    sandbox["maxProcesses"] = json!(8);
    sandbox["maxMemoryBytes"] = json!(268435456);
    settings["agent"]["maxTurns"] = json!(6);
    fs::write(&config, serde_json::to_vec_pretty(&settings).unwrap()).unwrap();
    config
}

fn run(config: &Path, turns: &str) -> Output {
    command(Path::new(env!("CARGO_BIN_EXE_colossus")), config)
        .env("SHELL", shell())
        .args([
            "--tool-interface",
            "code-only",
            "run",
            "Run the workspace fixture.",
            "--max-turns",
            turns,
        ])
        .output()
        .expect("run installed CLI")
}

fn workspace_call(id: &str, arguments: Value) -> Value {
    provider_calls(vec![function_call(0, id, "code_exec", arguments)])
}

fn returned(request: &Value, id: &str) -> String {
    let message = request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|msg| msg["role"] == "tool" && msg["tool_call_id"] == id)
        .unwrap_or_else(|| panic!("missing model-facing result for {id}"));
    message["content"].as_str().unwrap().to_owned()
}

fn prepare_helper() -> String {
    format!(
        r#"
        await workspace.importFile('project-input.csv', 'input.csv');
        await workspace.writeText({}, {}, 'create');
        await workspace.writeText({}, {}, 'create');
        await workspace.exec({{argv:{}, justification:'Check the initial grouping rule.'}});
        return (await workspace.readText('report.txt')).trim();
    "#,
        json!(HELPER.main),
        json!(HELPER.main_source),
        json!(HELPER.module),
        json!(HELPER.first_revision),
        script_argv()
    )
}

#[test]
fn reuses_a_saved_helper_and_module_and_exports_only_the_selected_records() {
    let directory = tempdir().expect("workspace");
    let root = directory.path();
    let dataset = format!(
        "hold,{FIRST}\n{}hold,{SECOND}\n",
        format!("{PRIVATE_ROW}\n").repeat(200)
    );
    fs::write(root.join("project-input.csv"), &dataset).unwrap();
    let revise = format!(
        "await workspace.writeText({}, {}, 'overwrite'); return 'revised';",
        json!(HELPER.module),
        json!(HELPER.second_revision)
    );
    let export = r#"
        const report = (await workspace.readText('report.txt')).trim().split(/\r?\n/).join('\n') + '\n';
        await tools.call('filesystem.write', {path:'published.txt', content:report, mode:'create'});
        return report;
    "#;
    let (origin, provider) = scripted_provider(5, move |turn, request| {
        only_cell_tool(request);
        assert!(
            !request.to_string().contains(PRIVATE_ROW),
            "intermediate input reached the provider"
        );
        match turn {
            0 => workspace_call("prepare", json!({"op":"workspace","code":prepare_helper()})),
            1 => {
                let first = returned(request, "prepare");
                assert!(
                    first.contains(FIRST) && !first.contains(SECOND),
                    "first revision: {first}"
                );
                workspace_call("revise", json!({"op":"workspace","code":revise}))
            }
            2 => {
                assert!(returned(request, "revise").contains("revised"));
                workspace_call(
                    "rerun",
                    json!({"op":"workspace","argv":script_argv(),
                    "justification":"Run the saved helper with its revised module."}),
                )
            }
            3 => {
                let output = returned(request, "rerun");
                assert!(output.contains("grouped"), "helper stdout: {output}");
                workspace_call("export", json!({"op":"workspace","code":export}))
            }
            4 => {
                let report = returned(request, "export");
                assert!(
                    report.contains(FIRST) && report.contains(SECOND),
                    "report: {report}"
                );
                provider_answer("published two matching records")
            }
            _ => unreachable!(),
        }
    });
    let config = configure(root, &origin, false);
    let result: Value = successful_json(&run(&config, "6"));
    provider.join().unwrap();
    assert_eq!(result["output"], "published two matching records");
    assert_eq!(
        fs::read_to_string(root.join("project-input.csv")).unwrap(),
        dataset
    );
    assert_eq!(
        fs::read_to_string(root.join("published.txt")).unwrap(),
        format!("{FIRST}\n{SECOND}\n")
    );
    for name in [HELPER.main, HELPER.module, "input.csv", "report.txt"] {
        assert!(
            !root.join(name).exists(),
            "private working file leaked into project: {name}"
        );
    }
}

#[test]
fn host_target_writes_to_the_project_only_with_ambient_authority() {
    for host in [false, true] {
        let directory = tempdir().expect("project");
        let root = directory.path();
        let marker = root.join("host-result.txt");
        let script = if cfg!(windows) {
            "echo host-wrote>host-result.txt"
        } else {
            "printf 'host-wrote\\n' > host-result.txt"
        };
        let request = workspace_call(
            "host",
            json!({"op":"workspace", "target":"host",
            "argv":command_argv(script), "justification":"Create a marker in this temporary project."}),
        );
        let (origin, provider) = provider(vec![request]);
        let config = configure(root, &origin, host);
        // A single model turn suffices to observe whether the command was dispatched.
        let output = run(&config, "1");
        let requests = provider.join().unwrap();
        only_cell_tool(&requests[0].body);
        let advertised = &requests[0].body["tools"][0]["function"];
        assert_eq!(
            advertised["parameters"]["properties"]["target"]["enum"],
            json!([if host { "host" } else { "isolated" }])
        );
        if host {
            assert!(
                advertised["description"]
                    .as_str()
                    .unwrap()
                    .contains("target:'host'")
            );
        }
        if host {
            assert_eq!(
                fs::read_to_string(marker).ok().as_deref().map(str::trim),
                Some("host-wrote"),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        } else {
            assert!(
                !marker.exists(),
                "the isolated runtime dispatched a host command"
            );
        }
    }
}

#[test]
fn transfers_complete_binary_files_and_rejects_missing_text_in_the_previous_staging_recipe() {
    use sha2::{Digest, Sha256};
    let directory = tempdir().unwrap();
    let project = directory.path();
    let binary: Vec<u8> = (0_u8..=255).cycle().take(600 * 1024).collect();
    let expected = hex::encode(Sha256::digest(&binary));
    fs::write(project.join("input.bin"), &binary).unwrap();
    fs::write(project.join("input.txt"), PRIVATE_ROW.repeat(20_000)).unwrap();
    fs::File::create(project.join("oversized.bin"))
        .unwrap()
        .set_len(1_048_577)
        .unwrap();
    let copy = r#"
        const staged = await workspace.importFile('input.bin','private.bin');
        const published = await workspace.exportFile('private.bin','published.bin');
        if (published.sha256 !== staged.sha256) throw Error('mismatch');
        return published;
    "#;
    let try_previous = r#"
        const input = await tools.call('filesystem.read', {path:'input.txt'});
        if (!input.output_omitted) throw Error('expected an omitted read');
        await workspace.writeText('prior.txt','preserved');
        try { await workspace.writeText('prior.txt',input.output,'overwrite'); } catch {}
        try { await workspace.importFile('oversized.bin','prior.txt','overwrite'); } catch {}
        return await workspace.readText('prior.txt');
    "#;
    let (origin, provider) = scripted_provider(3, move |turn, request| {
        assert!(!request.to_string().contains(PRIVATE_ROW));
        match turn {
            0 => workspace_call("transfer", json!({"op":"workspace","code":copy})),
            1 => {
                let receipt = returned(request, "transfer");
                assert!(
                    receipt.contains(&expected) && receipt.contains("614400"),
                    "{receipt}"
                );
                workspace_call("previous", json!({"op":"workspace","code":try_previous}))
            }
            2 => {
                assert!(returned(request, "previous").contains("preserved"));
                provider_answer("verified both files")
            }
            _ => unreachable!(),
        }
    });
    let config = configure(project, &origin, false);
    let result: Value = successful_json(&run(&config, "3"));
    provider.join().unwrap();
    assert_eq!(result["output"], "verified both files");
    assert_eq!(fs::read(project.join("published.bin")).unwrap(), binary);
    assert!(!project.join("private.bin").exists());
}

#[test]
fn a_host_session_can_correct_an_implicit_target_on_the_next_turn() {
    let directory = tempdir().unwrap();
    let (origin, provider) = scripted_provider(3, |turn, request| match turn {
        0 => workspace_call(
            "implicit",
            json!({"op":"workspace","code":"await workspace.writeText('unexpected.txt','implicit');"}),
        ),
        1 => {
            let feedback = returned(request, "implicit");
            assert!(feedback.contains("host"), "{feedback}");
            workspace_call(
                "explicit",
                json!({"op":"workspace","target":"host","code":"await workspace.writeText('explicit.txt','chosen'); return 'saved';"}),
            )
        }
        2 => {
            assert!(returned(request, "explicit").contains("saved"));
            provider_answer("saved the chosen file")
        }
        _ => unreachable!(),
    });
    let config = configure(directory.path(), &origin, true);
    let result: Value = successful_json(&run(&config, "3"));
    provider.join().unwrap();
    assert_eq!(result["output"], "saved the chosen file");
    assert_eq!(
        fs::read(directory.path().join("explicit.txt")).unwrap(),
        b"chosen"
    );
    assert!(!directory.path().join("unexpected.txt").exists());
}

#[test]
fn selecting_an_authorized_host_target_preserves_file_tool_visibility() {
    let directory = tempdir().expect("project");
    let root = directory.path();
    fs::write(root.join("available.txt"), PRIVATE_ROW).unwrap();
    let probe = r#"
        let reads = 'read allowed', writes = 'write allowed';
        try { await workspace.readText('available.txt'); } catch { reads = 'read unavailable'; }
        try { await workspace.writeText('unexpected.txt', 'effect'); } catch { writes = 'write unavailable'; }
        return reads + ', ' + writes;
    "#;
    let (origin, provider) = scripted_provider(2, move |turn, request| {
        only_cell_tool(request);
        assert!(!request.to_string().contains(PRIVATE_ROW));
        if turn == 0 {
            workspace_call(
                "scoped",
                json!({"op":"workspace","target":"host","code":probe}),
            )
        } else {
            let text = returned(request, "scoped");
            assert!(
                text.contains("read unavailable, write unavailable"),
                "{text}"
            );
            provider_answer("checked the available workspace operations")
        }
    });
    let config = configure(root, &origin, true);
    let mut settings: Value = serde_json::from_slice(&fs::read(&config).unwrap()).unwrap();
    settings["access"]["tools"]["include"] = json!(["shell.run"]);
    fs::write(&config, serde_json::to_vec(&settings).unwrap()).unwrap();
    let result: Value = successful_json(&run(&config, "3"));
    provider.join().unwrap();
    assert_eq!(
        result["output"],
        "checked the available workspace operations"
    );
    assert!(!root.join("unexpected.txt").exists());
}

#[test]
fn isolated_process_cannot_open_the_project_input_without_explicit_staging() {
    let directory = tempdir().expect("project");
    let root = directory.path();
    let source = root.join("source.txt");
    fs::write(&source, PRIVATE_ROW).unwrap();
    #[cfg(unix)]
    let probe = format!(
        "if ( : < '{}' ) 2>/dev/null; then printf sibling-opened; else printf sibling-denied; fi",
        source.to_str().unwrap().replace('\'', "'\\''")
    );
    #[cfg(windows)]
    let probe = format!(
        r#"type "{}" >nul 2>nul && echo sibling-opened || echo sibling-denied"#,
        source.display()
    );
    let (origin, provider) = scripted_provider(2, move |turn, request| {
        only_cell_tool(request);
        if turn == 0 {
            workspace_call(
                "check",
                json!({
                "op":"workspace","argv":command_argv(&probe),
                    "justification":"Verify the source file is outside the run directory."
                }),
            )
        } else {
            let result = returned(request, "check");
            assert!(
                result.contains("sibling-denied") && !result.contains("sibling-opened"),
                "{result}"
            );
            provider_answer("verified the workspace boundary")
        }
    });
    let config = configure(root, &origin, false);
    let result: Value = successful_json(&run(&config, "3"));
    provider.join().unwrap();
    assert_eq!(result["output"], "verified the workspace boundary");
}
