use super::*;
use colossus_contracts::{CodeWorkspaceTarget, ModelToolDefinition};
use colossus_ports::ProviderReplayToolScope;
use sha2::{Digest as _, Sha256};
mod replay;

struct Placement(CodeWorkspaceTarget);

#[async_trait]
impl colossus_ports::CodeWorkspaceOwner for Placement {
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
        json!({"op":"workspace","argv":["a"],"justification":"test"}),
        json!({"op":"workspace","argv":["a"],"justification":"test","network":true}),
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
        json!({"op":"workspace","target":"ambient","code":"x"}),
        json!({"op":"workspace","argv":["a"]}),
        json!({"op":"workspace","argv":["a"],"justification":"  "}),
        json!({"op":"workspace","code":"x","argv":["a"],"justification":"test"}),
        json!({"op":"workspace","command":"x","argv":["a"],"justification":"test"}),
        json!({"op":"workspace","command":"x","justification":"test","lifetime":"workspace"}),
        json!({"op":"workspace","target":"host","command":"x","justification":"test","network":true}),
        json!({"op":"workspace","command":"x","justification":"test","network":"true"}),
        json!({"op":"workspace","argv":["a"],"justification":"test","yield_time_ms":0}),
        json!({"op":"start","code":"x","target":"host"}),
    ];
    for arguments in invalid {
        assert!(colossus_tools::code_cell_request(&outer(arguments)).is_err());
    }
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
