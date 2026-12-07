use super::*;
use colossus_contracts::{
    ProcessSessionPage, ProcessSessionSnapshot, ToolInterface, UserPromptResponse,
};
use colossus_ports::{
    CodeModeBroker, CodeModeEvaluator, CodeModeExecution, CodeModeOperation, ToolError,
};

#[derive(Debug)]
struct ReadAndAsk;

#[tokio::test]
async fn explicit_code_exclusion_masks_even_a_granted_injected_evaluator() {
    for (exclude, expected) in [
        (None, true),
        (Some("code.exec"), false),
        (Some("code.*"), false),
    ] {
        let workspace = crate::test_support::private_tempdir();
        let mut config = RuntimeConfig::offline_template(workspace.path().join("state.redb"));
        config.use_ephemeral_storage();
        config.access.profile = colossus_access::AccessProfile::Pinned;
        config.access.tools.include = vec!["echo".into()];
        config.access.tools.exclude = exclude.into_iter().map(str::to_owned).collect();
        let options = RuntimeOpenOptions::for_workspace(workspace.path())
            .unwrap()
            .with_code_evaluator(Arc::new(ReadAndAsk));
        let runtime =
            Runtime::open_with_options(&config, Arc::new(DenyApproval), None, options).unwrap();
        assert_eq!(runtime.code_mode_available(), expected);
        assert!(
            !runtime
                .access_resolution()
                .active_tool_names()
                .iter()
                .any(|name| name == "code.exec")
        );
        if !expected {
            assert!(
                !runtime
                    .tool_interface_profile("primary", true)
                    .allowed_interfaces
                    .contains(&ToolInterface::CodeOnly)
            );
        }
    }
}

async fn call<T: serde::de::DeserializeOwned>(
    broker: &mut dyn CodeModeBroker,
    name: &str,
    arguments: Value,
) -> Result<T, ToolError> {
    let released = broker
        .request(CodeModeOperation::Call {
            name: name.into(),
            arguments,
        })
        .await?;
    let output = released["output"]
        .as_str()
        .expect("released child observation");
    Ok(serde_json::from_str(output).expect("valid typed child output"))
}

#[async_trait::async_trait]
impl CodeModeEvaluator for ReadAndAsk {
    async fn evaluate(
        &self,
        _: &CodeModeExecution,
        _: &str,
        broker: &mut dyn CodeModeBroker,
        _: &RunControl,
    ) -> Result<String, ToolError> {
        let page: ProcessSessionPage = call(broker, "shell.list", json!({})).await?;
        assert_eq!(
            page.sessions.len(),
            1,
            "foreign workspace sessions stay hidden"
        );
        let snapshot: ProcessSessionSnapshot = call(
            broker,
            "shell.read",
            json!({"session_id": page.sessions[0].id}),
        )
        .await?;
        assert_eq!(snapshot.session.id, page.sessions[0].id);
        assert_eq!(snapshot.chunks[0].stdout, "private intermediate output");
        let answer: UserPromptResponse = call(broker, "user.ask", json!({
            "question": "Choose a runtime", "choices": ["Rust", "Python"], "allow_free_form": false
        })).await?;
        Ok(format!(
            "Selected {} after reading {} chunk.",
            answer.answer,
            snapshot.chunks.len()
        ))
    }
}

#[tokio::test]
async fn code_only_chains_owned_managed_process_handles_and_interactive_answers() {
    let root = private_tempdir();
    let mut config = RuntimeConfig::offline_template(root.path().join("state.redb"));
    config.use_ephemeral_storage();
    config.access.actions.allow = ["shell.list", "shell.read", "code.output.release"]
        .map(str::to_owned)
        .into();
    let runtime = Runtime::open_with_options(
        &config,
        Arc::new(DenyApproval),
        None,
        RuntimeOpenOptions::for_workspace(root.path()).unwrap(),
    )
    .unwrap();
    let session = runtime.create_session(None).unwrap();
    for (chat, bytes) in [
        (session.id.as_str(), &b"private intermediate output"[..]),
        ("another-chat", &b"invisible output"[..]),
    ] {
        crate::process_sessions::seed_released_workspace_output(
            &runtime.process_sessions,
            chat,
            bytes,
        );
    }
    let turn = |event| ProviderTurn {
        profile: "scripted".into(),
        model_profile: "scripted".into(),
        provider_profile: "scripted-provider".into(),
        provider: "test".into(),
        model: "test-model".into(),
        response_id: None,
        events: vec![event],
    };
    let provider = Arc::new(WorkScriptedProvider {
        turns: Mutex::new(VecDeque::from([
            turn(ProviderEvent::ToolCallRequested {
                call_id: "outer-read-and-ask".into(),
                name: "code.exec".into(),
                arguments: json!({"code": "fixture"}),
            }),
            turn(ProviderEvent::FinalOutput {
                text: "done".into(),
            }),
        ])),
        requests: Mutex::default(),
    });
    let tools = Arc::new(
        colossus_tools::StaticToolRegistry::builtins(
            &["shell.list", "shell.read", "user.ask"].map(str::to_owned),
        )
        .unwrap(),
    );
    let executor = InteractiveToolExecutor {
        inner: Arc::new(crate::test_support::gateway_tool_executor(
            &runtime,
            root.path(),
        )),
        prompts: Arc::new(FixedUserPrompt),
    };
    let agent = colossus_agent::AgentService::new(
        runtime.journal.clone(),
        provider.clone(),
        tools,
        Arc::new(executor),
        runtime.sessions.clone(),
    )
    .with_run_lifecycle(runtime.process_sessions.clone())
    .with_code_mode(
        Some(Arc::new(ReadAndAsk)),
        ToolInterface::CodeOnly,
        Default::default(),
        vec![ToolInterface::CodeOnly],
    )
    .with_code_output_release(runtime.gateway.clone());
    let result = agent
        .run_in_session(
            "primary",
            "use code",
            "inspect and ask",
            3,
            Some(&session.id),
        )
        .await
        .unwrap();
    assert_eq!(result.output, "done");
    let requests = provider.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(
        requests
            .iter()
            .all(|request| request.tools.len() == 1 && request.tools[0].name == "code.exec")
    );
    let visible = requests[1]
        .messages
        .iter()
        .find(|message| message.role == ModelMessageRole::Tool)
        .expect("released cell");
    assert!(
        visible
            .content
            .contains("Selected Rust after reading 1 chunk."),
        "{:?}",
        visible.content
    );
    assert!(!visible.content.contains("private intermediate output"));
}
