use super::*;
use colossus_contracts::{CodeWorkspaceTarget, ModelToolDefinition};
use colossus_ports::ProviderReplayToolScope;
use colossus_tools::CODE_EXEC;
use sha2::{Digest as _, Sha256};
mod replay;

struct Placement(CodeWorkspaceTarget);

#[async_trait]
impl colossus_ports::CodeWorkspaceOwner for Placement {
    fn runtimes(&self, _: &ExecutionContext) -> Vec<String> {
        vec![
            "node".into(),
            "python3.12".into(),
            "private-path/ignore".into(),
        ]
    }

    fn target(&self, _: &ExecutionContext) -> Option<CodeWorkspaceTarget> {
        Some(self.0)
    }
    async fn read(&self, _: &ToolCall, _: ExecutionContext) -> Result<Vec<u8>, ToolError> {
        panic!("unexpected transfer read")
    }
    async fn write(&self, _: &ToolCall, _: ExecutionContext, _: Vec<u8>) -> Result<(), ToolError> {
        panic!("unexpected transfer write")
    }
}

fn outer(arguments: Value) -> ToolCall {
    ToolCall {
        call_id: "workspace-call".into(),
        name: colossus_tools::CODE_EXEC.into(),
        arguments,
    }
}

#[test]
fn workspace_envelopes_preserve_the_js_limit_and_exclude_background_and_research() {
    let valid = [
        json!({"op":"workspace","code":"x".repeat(65536)}),
        json!({"op":"workspace","code":"return workspace.inputs[0];","inputs":["quote \" and backslash \\ then\nnew line"]}),
        json!({"op":"workspace","argv":["a"],"justification":"test"}),
        json!({"op":"workspace","argv":["a"],"justification":"test","network":true}),
        json!({"op":"workspace","file":{"action":"writeText","path":"a","content":"print(42)"}}),
        json!({"op":"workspace","file":{"action":"importFile","from":"d/a","to":"d/a"}}),
        json!({"op":"workspace","file":{"action":"exportFile","from":"d/a","to":"d/a","mode":"overwrite"}}),
        json!({"op":"workspace","target":"host","command":"test","justification":"test"}),
    ];
    for arguments in valid {
        let call = outer(arguments);
        let colossus_tools::CodeCellRequest::Workspace(request) =
            colossus_tools::code_cell_request(&call).unwrap()
        else {
            panic!("expected workspace")
        };
        assert_eq!(
            request.target == CodeWorkspaceTarget::Host,
            call.arguments["target"] == "host"
        );
        assert!(colossus_tools::validate_code_mode_call(&call).is_err());
    }
    let invalid = [
        json!({"op":"workspace","code":"é".repeat(32769)}),
        json!({"op":"workspace","code":"x","inputs":[0]}),
        json!({"op":"workspace","code":"x","inputs":["é".repeat(32768), "x"]}),
        json!({"op":"workspace","code":format!("/*{}*/", "\r\n".repeat(16000)),"inputs":["\r\n".repeat(14000)]}),
        json!({"op":"workspace","code":"x","inputs":vec![""; 17]}),
        json!({"op":"workspace","target":"ambient","code":"x"}),
        json!({"op":"workspace","target":"host","file":{"action":"exportFile","from":"x","to":"y"}}),
        json!({"op":"workspace","file":{"action":"writeText","path":"x","content":"é".repeat(32769)}}),
        json!({"op":"workspace","file":{"action":"readText","path":"x","content":"bad"}}),
        json!({"op":"workspace","file":{"action":"exportFile","from":"x","to":"y","mode":"append"}}),
        json!({"op":"workspace","file":{"action":"exec","argv":["a"],"justification":"test"}}),
        json!({"op":"workspace","file":{"action":"readText","path":"x"},"network":true}),
        json!({"op":"workspace","file":{"action":"readText","path":"x"},"code":"return 1"}),
        json!({"op":"workspace","argv":["a"]}),
        json!({"op":"workspace","argv":["a"],"justification":"test","inputs":["x"]}),
        json!({"op":"workspace","argv":["a"],"justification":"  "}),
        json!({"op":"workspace","code":"x","argv":["a"],"justification":"test"}),
        json!({"op":"workspace","command":"x","argv":["a"],"justification":"test"}),
        json!({"op":"workspace","command":"x","justification":"test","lifetime":"workspace"}),
        json!({"op":"workspace","target":"host","command":"x","justification":"test","network":true}),
        json!({"op":"workspace","command":"x","justification":"test","network":"true"}),
        json!({"op":"workspace","argv":["a"],"justification":"test","yield_time_ms":0}),
        json!({"op":"start","code":"x","target":"host"}),
        json!({"op":"start","code":"x","inputs":["x"]}),
    ];
    for arguments in invalid {
        assert!(colossus_tools::code_cell_request(&outer(arguments)).is_err());
    }
}

#[test]
fn workspace_file_schema_and_interpreters_are_caller_and_replay_scoped() {
    let interface = ToolInterface::WorkspaceOnly;
    let target = CodeWorkspaceTarget::Isolated;
    let service = with_cells(
        Arc::new(ScriptedProvider::new(vec![])),
        Arc::new(WorkspaceChildren::default()),
        &["shell.run", "filesystem.read"],
        interface,
    )
    .with_code_workspace(Arc::new(Placement(target)));
    assert!(
        service
            .workspace_capabilities(|name| name != CODE_EXEC)
            .is_empty()
    );
    assert_eq!(
        service.workspace_capabilities(|name| name != "shell.run"),
        ["tools.workspace.compute.v1"]
    );
    assert_eq!(
        service.workspace_capabilities(|_| true),
        [
            "tools.workspace.isolated.v1",
            "tools.workspace.read.v1",
            "tools.workspace.node.v1",
            "tools.workspace.python.v1"
        ]
    );
    let eligible = colossus_tools::model_definitions(service.tools.as_ref());
    let current = service.project_run_tools(&eligible, interface, &ExecutionContext::default());
    let mut prior = current.clone();
    prior[0].input_schema["properties"]
        .as_object_mut()
        .unwrap()
        .remove("file");
    assert!(crate::replay_tools_match(
        &current,
        &prior,
        Some(ProviderReplayToolScope {
            interface,
            eligible: &eligible
        })
    ));
    let accepts = |definitions: &[ModelToolDefinition], file: Value| {
        crate::code_mode::validate_offered_cell(
            &outer(json!({"op":"workspace","file":file})),
            crate::code_mode::offered_workspace(definitions, || Some(target)),
        )
        .is_ok()
    };
    let read = json!({"action":"readText","path":"a"});
    assert!(accepts(&current, read.clone()));
    assert!(!accepts(&prior, read));
    assert!(
        crate::code_mode::validate_offered_cell(
            &outer(
                json!({"op":"workspace","code":"return workspace.inputs[0];","inputs":["literal"]})
            ),
            crate::code_mode::offered_workspace(&prior, || Some(target)),
        )
        .is_ok()
    );
    assert!(!accepts(
        &current,
        json!({"action":"writeText","path":"x","content":"x"})
    ));
    assert!(!accepts(
        &current,
        json!({"action":"importFile","from":"x","to":"x"})
    ));
}

#[tokio::test]
async fn foreground_file_actions_skip_js_and_use_authorized_scoped_children() {
    let request = |id: &str, file: Value| {
        turn(vec![ProviderEvent::ToolCallRequested {
            call_id: id.into(),
            name: CODE_EXEC.into(),
            arguments: json!({"op":"workspace","file":file}),
        }])
    };
    let provider = Arc::new(ScriptedProvider::new(vec![
        request(
            "write",
            json!({"action":"writeText","path":"x","content":"print(42)"}),
        ),
        request("read", json!({"action":"readText","path":"x"})),
        done(),
    ]));
    let children = Arc::new(WorkspaceChildren::default());
    let target = CodeWorkspaceTarget::Isolated;
    with_cells(
        provider.clone(),
        children.clone(),
        &["shell.run", "filesystem.read", "filesystem.write"],
        ToolInterface::WorkspaceOnly,
    )
    .with_code_workspace(Arc::new(Placement(target)))
    .run("primary", "", "Make a file", 3)
    .await
    .unwrap();
    let requests = provider.requests.lock().unwrap();
    assert!(requests[0].instructions.contains("node, python3.12"));
    assert!(!requests[0].instructions.contains("private-path"));
    for hint in [
        "--preserve-symlinks-main",
        "Piped child I/O",
        "--test-isolation=none",
    ] {
        assert_eq!(requests[0].instructions.contains(hint), cfg!(windows));
    }
    let result = requests[2]
        .messages
        .iter()
        .find(|m| m.tool_call_id.as_deref() == Some("read"))
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&result.content.plain_text()).unwrap(),
        json!({"text":"file"})
    );
    assert_eq!(
        *children.0.lock().unwrap(),
        [
            ("filesystem.write".into(), Some(target)),
            ("filesystem.read".into(), Some(target))
        ]
    );
}

#[test]
fn workspace_text_inputs_require_the_actual_scoped_declaration() {
    let interface = ToolInterface::WorkspaceOnly;
    let registry = StaticToolRegistry::builtins(&["shell.run".into()]).unwrap();
    let eligible = colossus_tools::model_definitions(&registry);
    let scope = Some(ProviderReplayToolScope {
        interface,
        eligible: &eligible,
    });
    let definitions = |target| {
        with_cells(
            Arc::new(ScriptedProvider::new(vec![])),
            Arc::new(WorkspaceChildren::default()),
            &["shell.run"],
            interface,
        )
        .with_code_workspace(Arc::new(Placement(target)))
        .project_run_tools(&eligible, interface, &ExecutionContext::default())
    };
    let target = CodeWorkspaceTarget::Isolated;
    let current = definitions(target);
    let previous = crate::code_mode::replay_declarations(&current);
    assert_ne!(current, previous);
    let host = definitions(CodeWorkspaceTarget::Host);
    assert!(crate::replay_tools_match(&current, &previous, scope));
    assert!(crate::replay_tools_match(&previous, &current, scope));
    assert!(!crate::replay_tools_match(&host, &previous, scope));
    assert!(crate::legacy_code_tools_recoverable(
        &eligible, &current, interface
    ));
    let args = outer(json!({
        "op": "workspace",
        "code": "return workspace.inputs[0];",
        "inputs": ["literal text"],
    }));
    let validate = |definitions| {
        crate::code_mode::validate_offered_cell(
            &args,
            crate::code_mode::offered_workspace(definitions, || Some(target)),
        )
    };
    assert!(validate(&current).is_ok());
    assert!(validate(&previous).is_err());
}

fn previous_shell_declaration(
    eligible: &[ModelToolDefinition],
    interface: ToolInterface,
) -> Vec<ModelToolDefinition> {
    let hash = hex::encode(Sha256::digest(serde_json::to_vec(eligible).unwrap()));
    let mut frozen = if interface == ToolInterface::Hybrid {
        eligible.to_vec()
    } else {
        vec![]
    };
    let mut cell = colossus_tools::agent_code_mode_definition();
    cell.description.push_str(&format!(
        "\nTool interface {}. Catalog binding {hash}.",
        interface.as_str()
    ));
    if interface == ToolInterface::CodeOnly {
        cell.description.push_str(" Search returns records. Example: `const [t] = await tools.search('read'); const r = await tools.call(t.name, args); return r.output;`.");
    }
    frozen.push(cell);
    frozen
}

#[test]
fn previous_shell_declarations_replay_only_with_the_same_eligible_catalog() {
    let registry = StaticToolRegistry::builtins(&["shell.run".into(), "echo".into()]).unwrap();
    let eligible = colossus_tools::model_definitions(&registry);
    for interface in [ToolInterface::Hybrid, ToolInterface::CodeOnly] {
        let frozen = previous_shell_declaration(&eligible, interface);
        let current = crate::code_mode::legacy_workspace_projection(&eligible, interface);
        assert_ne!(current, frozen);
        let call = outer(json!({"op":"workspace","code":"return 1"}));
        assert!(
            crate::code_mode::validate_offered_cell(
                &call,
                crate::code_mode::offered_workspace(&current, || Some(
                    CodeWorkspaceTarget::Isolated
                ))
            )
            .is_ok()
        );
        assert!(
            crate::code_mode::validate_offered_cell(
                &call,
                crate::code_mode::offered_workspace(&frozen, || Some(
                    CodeWorkspaceTarget::Isolated
                ))
            )
            .is_err()
        );
        let scope = Some(ProviderReplayToolScope {
            interface,
            eligible: &eligible,
        });
        assert!(crate::replay_tools_match(&current, &frozen, scope));
        assert!(crate::replay_tools_match(&frozen, &frozen, scope));
        assert!(crate::legacy_code_tools_recoverable(
            &eligible, &current, interface
        ));
        let narrower: Vec<_> = eligible
            .iter()
            .filter(|tool| tool.name == "echo")
            .cloned()
            .collect();
        let narrowed = project_tool_interface(&narrower, interface);
        assert!(narrowed.last().unwrap().input_schema["properties"]["target"].is_null());
        assert!(!crate::replay_tools_match(
            &narrowed,
            &frozen,
            Some(ProviderReplayToolScope {
                interface,
                eligible: &narrower
            })
        ));
        assert!(!crate::legacy_code_tools_recoverable(
            &narrower, &current, interface
        ));
    }
}

#[test]
fn previous_dual_target_turn_replays_under_the_live_boundary_and_never_defaults_to_host() {
    let registry = StaticToolRegistry::builtins(&["shell.run".into()]).unwrap();
    let eligible = colossus_tools::model_definitions(&registry);
    for interface in [ToolInterface::Hybrid, ToolInterface::CodeOnly] {
        let previous = crate::code_mode::legacy_workspace_projection(&eligible, interface);
        let service = with_cells(
            Arc::new(ScriptedProvider::new(vec![])),
            Arc::new(WorkspaceChildren::default()),
            &["shell.run"],
            interface,
        );
        let context = ExecutionContext::default();
        let no_workspace = service.project_run_tools(&eligible, interface, &context);
        assert!(!crate::code_mode::workspace_offered(&no_workspace));
        let service = service.with_code_workspace(Arc::new(Placement(CodeWorkspaceTarget::Host)));
        let current = service.project_run_tools(&eligible, interface, &context);
        let scope = Some(ProviderReplayToolScope {
            interface,
            eligible: &eligible,
        });
        assert!(crate::replay_tools_match(&current, &previous, scope));
        let offered =
            crate::code_mode::offered_workspace(&previous, || Some(CodeWorkspaceTarget::Host));
        let implicit =
            outer(json!({"op":"workspace","command":"pwd","justification":"Locate project"}));
        assert!(crate::code_mode::validate_offered_cell(&implicit, offered).is_err());
        let explicit = outer(
            json!({"op":"workspace","target":"host","command":"pwd","justification":"Locate project"}),
        );
        assert!(crate::code_mode::validate_offered_cell(&explicit, offered).is_ok());
        assert!(
            crate::code_mode::validate_offered_cell(
                &explicit,
                crate::code_mode::offered_workspace(&previous, || None)
            )
            .is_err()
        );
        assert!(!crate::replay_tools_match(&no_workspace, &current, scope));
    }
}

#[derive(Default)]
struct WorkspaceChildren(Mutex<Vec<(String, Option<CodeWorkspaceTarget>)>>);

#[async_trait]
impl ToolExecutor for WorkspaceChildren {
    async fn execute(
        &self,
        call: ToolCall,
        context: ExecutionContext,
    ) -> Result<ToolResult, ToolError> {
        assert_eq!(context.code_cell.as_ref().unwrap().child_tool, call.name);
        self.0
            .lock()
            .unwrap()
            .push((call.name.clone(), context.code_workspace));
        let output = match call.name.as_str() {
            "filesystem.read" => "file".into(),
            "filesystem.write" => "written".into(),
            "shell.run" => json!({"stdout":"é".repeat(2050),"stderr":"test stderr","exit_code":7,"truncated":false,"cwd":"unreleased cwd"}).to_string(),
            _ => panic!("unexpected child"),
        };
        Ok(ToolResult {
            call_id: call.call_id,
            name: call.name.clone(),
            exit_code: if call.name == "shell.run" { 7 } else { 0 },
            output,
            images: vec![],
        })
    }
}

#[tokio::test]
async fn foreground_workspace_command_skips_javascript_and_keeps_child_output() {
    for interface in [ToolInterface::CodeOnly, ToolInterface::WorkspaceOnly] {
        for target in [CodeWorkspaceTarget::Isolated, CodeWorkspaceTarget::Host] {
            let provider = Arc::new(ScriptedProvider::new(vec![
                turn(vec![ProviderEvent::ToolCallRequested {
                    call_id: "foreground-command".into(),
                    name: CODE_EXEC.into(),
                    arguments: json!({
                        "op":"workspace", "target":target, "argv":["helper"],
                        "justification":"Verify the workspace command."
                    }),
                }]),
                done(),
            ]));
            let children = Arc::new(WorkspaceChildren::default());
            // The ordinary test evaluator never handles a foreground command.
            // A fallback to the evaluator would therefore yield no shell result.
            with_cells(
                provider.clone(),
                children.clone(),
                &["shell.run", "filesystem.read", "filesystem.write"],
                interface,
            )
            .with_code_workspace(Arc::new(Placement(target)))
            .run("primary", "", "Run the check", 2)
            .await
            .unwrap();

            let requests = provider.requests.lock().unwrap();
            let result = requests[1]
                .messages
                .iter()
                .find(|message| message.tool_call_id.as_deref() == Some("foreground-command"))
                .expect("command result")
                .content
                .plain_text();
            let result: Value = serde_json::from_str(&result).expect("structured process preview");
            assert_eq!(result["stdout"], "é".repeat(2048));
            assert_eq!(result["stderr"], "test stderr");
            assert_eq!(result["exit_code"], 7);
            assert_eq!(result["truncated"], true);
            assert!(result.get("cwd").is_none());
            assert_eq!(
                *children.0.lock().unwrap(),
                [("shell.run".into(), Some(target))]
            );

            let guidance = &requests[0].instructions;
            let isolated = target == CodeWorkspaceTarget::Isolated;
            assert_eq!(guidance.contains("workspace.importFile"), isolated);
            assert_eq!(guidance.contains("workspace.exportFile"), isolated);
            assert_eq!(
                guidance.contains("tools.search"),
                interface == ToolInterface::CodeOnly
            );
        }
    }
}

#[test]
fn batch_guidance_requires_the_offered_isolated_workspace_and_both_file_grants() {
    let interface = ToolInterface::WorkspaceOnly;
    let service = with_cells(
        Arc::new(ScriptedProvider::new(vec![])),
        Arc::new(WorkspaceChildren::default()),
        &["shell.run", "filesystem.read"],
        interface,
    )
    .with_code_workspace(Arc::new(Placement(CodeWorkspaceTarget::Isolated)));
    let eligible = colossus_tools::model_definitions(service.tools.as_ref());
    let definitions = service.project_run_tools(&eligible, interface, &ExecutionContext::default());
    let workspace =
        crate::code_mode::offered_workspace(&definitions, || Some(CodeWorkspaceTarget::Isolated));
    assert!(workspace.is_some());
    assert!(
        crate::code_mode::isolated_workspace_instructions(
            "base",
            ToolInterface::WorkspaceOnly,
            workspace,
            &eligible,
        )
        .is_none()
    );
    assert!(
        crate::code_mode::isolated_workspace_instructions(
            "base",
            ToolInterface::CodeOnly,
            None,
            &eligible,
        )
        .is_none()
    );
}

#[derive(Debug)]
struct WorkspaceDriver;

#[async_trait]
impl CodeModeEvaluator for WorkspaceDriver {
    async fn evaluate(
        &self,
        _: &colossus_ports::CodeModeExecution,
        source: &str,
        broker: &mut dyn CodeModeBroker,
        _: &RunControl,
    ) -> Result<String, ToolError> {
        let call = |name: &str, arguments: Value| CodeModeOperation::Call {
            name: name.into(),
            arguments,
        };
        let reason = json!({"command":"my-command","justification":"Exercise a workspace helper."});
        if source == "describe-frozen" {
            let help = broker
                .request(CodeModeOperation::Describe {
                    name: colossus_tools::CODE_EXEC.into(),
                })
                .await?;
            assert!(help.get("workspace").is_none());
            let child = broker
                .request(CodeModeOperation::Describe {
                    name: "shell.run".into(),
                })
                .await?;
            assert_eq!(child["name"], "shell.run");
            return Ok("protected cell ran".into());
        }
        if source == "ordinary" {
            assert!(
                broker
                    .request(call("@colossus/workspace.exec", reason))
                    .await
                    .is_err()
            );
            return Ok("ordinary".into());
        }
        assert_eq!(source, include_str!("../../code_mode/workspace.js"));
        let input = broker
            .request(call("@colossus/workspace.input", json!({})))
            .await?;
        if input == "catch" {
            let _ = broker
                .request(call("@colossus/workspace.exec", reason))
                .await;
            return Ok("attempt to replace terminal".into());
        }
        assert_eq!(input, "work");
        assert!(
            broker
                .request(call("@colossus/workspace.input", json!({})))
                .await
                .is_err()
        );
        assert!(
            broker
                .request(call("shell.run", reason.clone()))
                .await
                .is_err()
        );
        assert!(
            broker
                .request(call(
                    "@colossus/workspace.exec",
                    json!({"command":"x","justification":"test","yield_time_ms":1})
                ))
                .await
                .is_err()
        );
        let origin = broker
            .request(call("filesystem.read", json!({"path":"project.txt"})))
            .await?;
        assert_eq!(origin["output"], "file");
        let file = broker
            .request(call(
                "@colossus/workspace.readText",
                json!({"path":"private.txt"}),
            ))
            .await?;
        assert_eq!(file, "file");
        broker
            .request(call(
                "@colossus/workspace.writeText",
                json!({"path":"copy","content":file,"mode":"create"}),
            ))
            .await?;
        let preview = broker
            .request(call("@colossus/workspace.exec", reason))
            .await?;
        assert_eq!(preview["exit_code"], 7);
        assert_eq!(preview["truncated"], true);
        assert_eq!(preview["stdout"].as_str().unwrap().len(), 4096);
        assert_eq!(preview["stderr"], "test stderr");
        assert!(preview.get("cwd").is_none());
        Ok("user-selected summary".into())
    }
}

#[derive(Debug)]
struct WorkspaceOnlyDriver;

#[async_trait]
impl CodeModeEvaluator for WorkspaceOnlyDriver {
    async fn evaluate(
        &self,
        _: &colossus_ports::CodeModeExecution,
        source: &str,
        broker: &mut dyn CodeModeBroker,
        _: &RunControl,
    ) -> Result<String, ToolError> {
        assert_eq!(source, include_str!("../../code_mode/workspace.js"));
        let operation = |name: &str, arguments: Value| CodeModeOperation::Call {
            name: name.into(),
            arguments,
        };
        assert_eq!(
            broker
                .request(operation("@colossus/workspace.input", json!({})))
                .await?,
            "run workspace"
        );
        assert_eq!(
            broker
                .request(CodeModeOperation::Search { query: "".into() })
                .await?,
            json!([])
        );
        for name in ["filesystem.read", CODE_EXEC] {
            assert!(matches!(
                broker
                    .request(CodeModeOperation::Describe { name: name.into() })
                    .await,
                Err(ToolError::Unknown(_))
            ));
        }
        assert!(matches!(
            broker
                .request(operation("filesystem.read", json!({"path":"fixture.txt"})))
                .await,
            Err(ToolError::Unknown(_))
        ));
        assert_eq!(
            broker
                .request(operation(
                    "@colossus/workspace.readText",
                    json!({"path":"fixture.txt"})
                ))
                .await?,
            "file"
        );
        let process = broker
            .request(operation(
                "@colossus/workspace.exec",
                json!({"argv":["helper"],"justification":"Check workspace-only execution."}),
            ))
            .await?;
        assert_eq!(process["exit_code"], 7);
        Ok("workspace-only verified".into())
    }
}

#[tokio::test]
async fn workspace_only_keeps_registered_calls_sealed_but_runs_workspace_effects() {
    let interface = ToolInterface::WorkspaceOnly;
    let target = CodeWorkspaceTarget::Isolated;
    let provider = Arc::new(ScriptedProvider::new(vec![
        turn(vec![ProviderEvent::ToolCallRequested {
            call_id: "forged".into(),
            name: "filesystem.read".into(),
            arguments: json!({"path":"fixture.txt"}),
        }]),
        turn(vec![ProviderEvent::ToolCallRequested {
            call_id: "workspace".into(),
            name: CODE_EXEC.into(),
            arguments: json!({"op":"workspace","code":"run workspace"}),
        }]),
        done(),
    ]));
    let children = Arc::new(WorkspaceChildren::default());
    with_cells(
        provider.clone(),
        children.clone(),
        &["filesystem.read", "shell.run", "echo"],
        interface,
    )
    .with_code_workspace(Arc::new(Placement(target)))
    .with_code_mode(
        Some(Arc::new(WorkspaceOnlyDriver)),
        interface,
        Default::default(),
        vec![interface],
    )
    .run("primary", "", "work", 3)
    .await
    .unwrap();

    let requests = provider.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    for request in requests.iter() {
        let [cell] = request.tools.as_slice() else {
            panic!("only the code cell should be offered");
        };
        assert_eq!(cell.name, CODE_EXEC);
        assert!(cell.description.contains("workspace.readText"));
        assert!(cell.description.contains("workspace.exec"));
        for forbidden in [
            "tools.search",
            "tools.describe",
            "tools.call",
            "filesystem.read",
            "echo",
        ] {
            assert!(!cell.description.contains(forbidden));
        }
    }
    assert!(requests[2].messages.iter().any(|message| {
        message.role == ModelMessageRole::Tool
            && message
                .content
                .plain_text()
                .contains("workspace-only verified")
    }));
    assert_eq!(
        *children.0.lock().unwrap(),
        [
            ("filesystem.read".into(), Some(target)),
            ("shell.run".into(), Some(target)),
        ]
    );
}

#[test]
fn workspace_only_replay_binds_workspace_grants_and_the_modern_projection() {
    let registry = StaticToolRegistry::builtins(&["shell.run".into(), "echo".into()]).unwrap();
    let eligible = colossus_tools::model_definitions(&registry);
    let workspace_grants = eligible
        .iter()
        .filter(|tool| tool.name == "shell.run")
        .cloned()
        .collect::<Vec<_>>();
    let service = with_cells(
        Arc::new(ScriptedProvider::new(vec![])),
        Arc::new(WorkspaceChildren::default()),
        &["shell.run", "echo"],
        ToolInterface::WorkspaceOnly,
    )
    .with_code_workspace(Arc::new(Placement(CodeWorkspaceTarget::Isolated)));
    let definitions = |eligible: &[ModelToolDefinition], interface| {
        service.project_run_tools(eligible, interface, &ExecutionContext::default())
    };
    let interface = ToolInterface::WorkspaceOnly;
    let current = definitions(&eligible, interface);
    let scope = Some(ProviderReplayToolScope {
        interface,
        eligible: &workspace_grants,
    });
    assert!(crate::replay_tools_match(
        &current,
        &definitions(&workspace_grants, interface),
        scope
    ));
    assert!(crate::legacy_code_tools_recoverable(
        &eligible, &current, interface
    ));
    let generic = definitions(&eligible, ToolInterface::CodeOnly);
    assert!(!crate::replay_tools_match(&current, &generic, scope));
    assert!(!crate::legacy_code_tools_recoverable(
        &eligible, &generic, interface
    ));
    assert!(!crate::replay_tools_match(
        &definitions(&[], interface),
        &current,
        scope
    ));
}

#[tokio::test]
async fn workspace_requires_an_original_shell_grant_and_aborts_on_non_release() {
    let iface = ToolInterface::CodeOnly;
    for (grants, unknown) in [
        (&[][..], false),
        (&["shell.run"][..], false),
        (&["shell.run"][..], true),
    ] {
        let provider = Arc::new(ScriptedProvider::new(vec![
            turn(vec![ProviderEvent::ToolCallRequested {
                call_id: "outer".into(),
                name: colossus_tools::CODE_EXEC.into(),
                arguments: json!({"op":"workspace","code":"catch"}),
            }]),
            done(),
        ]));
        let executor = Arc::new(DeniedChild {
            calls: AtomicUsize::new(0),
            unknown,
        });
        let result = with_cells(provider.clone(), executor.clone(), grants, iface)
            .with_code_workspace(Arc::new(Placement(CodeWorkspaceTarget::Isolated)))
            .with_code_mode(
                Some(Arc::new(WorkspaceDriver)),
                iface,
                Default::default(),
                vec![iface],
            )
            .run("primary", "", "test", 2)
            .await;
        assert_eq!(executor.calls.load(Ordering::SeqCst), grants.len());
        let requests = provider.requests.lock().unwrap();
        if grants.is_empty() {
            result.unwrap();
            assert_eq!(requests.len(), 2);
            assert!(requests[1].messages.iter().any(|message| {
                message.role == ModelMessageRole::Tool
                    && message
                        .content
                        .plain_text()
                        .contains("workspace was not offered on this turn")
            }));
        } else {
            assert!(matches!(
                (unknown, result.unwrap_err()),
                (true, AgentError::Tool(ToolError::OutcomeUnknown(_)))
                    | (false, AgentError::Tool(ToolError::Denied(_)))
            ));
            assert_eq!(requests.len(), 1);
        }
    }
}

#[tokio::test]
async fn workspace_calls_keep_their_canonical_child_lineage_and_selected_target() {
    let iface = ToolInterface::CodeOnly;
    for target in [CodeWorkspaceTarget::Host, CodeWorkspaceTarget::Isolated] {
        let provider = Arc::new(ScriptedProvider::new(vec![
            turn(vec![cell("ordinary", "ordinary")]),
            turn(vec![ProviderEvent::ToolCallRequested {
                call_id: "scoped".into(),
                name: colossus_tools::CODE_EXEC.into(),
                arguments: json!({"op":"workspace","code":"work","target":target}),
            }]),
            done(),
        ]));
        let children = Arc::new(WorkspaceChildren::default());
        with_cells(
            provider.clone(),
            children.clone(),
            &["filesystem.read", "filesystem.write", "shell.run"],
            iface,
        )
        .with_code_workspace(Arc::new(Placement(target)))
        .with_code_mode(
            Some(Arc::new(WorkspaceDriver)),
            iface,
            Default::default(),
            vec![iface],
        )
        .run("primary", "", "work", 3)
        .await
        .unwrap();
        assert_eq!(
            *children.0.lock().unwrap(),
            vec![
                ("filesystem.read".into(), None),
                ("filesystem.read".into(), Some(target)),
                ("filesystem.write".into(), Some(target)),
                ("shell.run".into(), Some(target)),
            ]
        );
        let requests = provider.requests.lock().unwrap();
        assert_eq!(requests[0].tools.len(), 1);
        assert_eq!(
            requests[0].tools[0].input_schema["properties"]["target"]["enum"],
            json!([target])
        );
        let transcript = serde_json::to_string(&requests.last().unwrap().messages).unwrap();
        assert!(transcript.contains("user-selected summary"));
        assert!(!transcript.contains("test stderr"));
    }
}
