use super::*;
use colossus_contracts::{
    AgentMessageOrigin, AgentMessageSender, ModelToolCall, PendingSessionToolTurn,
    WorkflowAgentOptions,
};
use colossus_journal_redb::StaticKeyProvider;
use colossus_ports::{ProviderContinuationRepository as _, RuntimeExecutionFence};
use colossus_testkit::InMemoryProjectionStore;
use tokio::{
    io::{AsyncReadExt as _, AsyncWriteExt as _},
    net::{TcpListener, TcpStream},
};

mod peer_input;

struct LiveFence;

impl RuntimeExecutionFence for LiveFence {
    fn verify(&self) -> Result<(), StoreError> {
        Ok(())
    }
}

async fn read_request(socket: &mut TcpStream) -> Value {
    let mut bytes = Vec::new();
    loop {
        let mut buffer = [0; 4096];
        let count = socket.read(&mut buffer).await.unwrap();
        assert!(count > 0, "provider request ended before its body");
        bytes.extend_from_slice(&buffer[..count]);
        assert!(bytes.len() < 2 * 1024 * 1024);
        if let Some(at) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
            let header = String::from_utf8_lossy(&bytes[..at]);
            assert!(header.starts_with("POST /v1/messages HTTP/1.1"));
            let length = header
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                })
                .unwrap();
            if bytes.len() >= at + 4 + length {
                return serde_json::from_slice(&bytes[at + 4..at + 4 + length]).unwrap();
            }
        }
    }
}

fn signed_title(step: usize) -> Vec<Value> {
    vec![
        json!({"type":"thinking","thinking":format!("PRIVATE_RECOVERY_THOUGHT_{step}"),
            "signature":format!("EXACT_RECOVERY_SIGNATURE_{step}")}),
        json!({"type":"tool_use","id":format!("title-{step}"),"name":"session_set_title",
            "input":{"title":format!("Recovery title {step}")}}),
    ]
}

fn response_body(step: usize, content: &[Value], stop: &str, streamed: bool) -> String {
    if !streamed {
        return json!({"id":format!("msg-recovery-{step}"),"type":"message",
            "role":"assistant","model":"native-recovery","content":content,
            "stop_reason":stop,"usage":{"input_tokens":10,"output_tokens":3}})
        .to_string();
    }
    let mut events = vec![json!({"type":"message_start","message":{
        "id":format!("msg-recovery-{step}"),"type":"message","role":"assistant",
        "usage":{"input_tokens":10,"output_tokens":1}}})];
    for (index, block) in content.iter().enumerate() {
        if block["type"] == "tool_use" && block["input"] == "PRIVATE_INVALID_ARGUMENT" {
            let mut initial = block.clone();
            initial["input"] = json!({});
            events
                .push(json!({"type":"content_block_start","index":index,"content_block":initial}));
            events.push(json!({"type":"content_block_delta","index":index,
                "delta":{"type":"input_json_delta","partial_json":"{\"PRIVATE_INVALID_ARGUMENT\":"}}));
            events.push(json!({"type":"content_block_stop","index":index}));
            continue;
        }
        events.push(json!({"type":"content_block_start","index":index,"content_block":block}));
        events.push(json!({"type":"content_block_stop","index":index}));
    }
    events.push(json!({"type":"message_delta","delta":{"stop_reason":stop},
        "usage":{"output_tokens":3}}));
    events.push(json!({"type":"message_stop"}));
    events
        .into_iter()
        .map(|event| format!("data: {event}\n\n"))
        .collect()
}

async fn scripted_messages_server(
    steps: usize,
    response: impl Fn(usize) -> (u16, &'static str, String) + Send + 'static,
) -> (String, tokio::task::JoinHandle<Vec<Value>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut requests = Vec::new();
        for step in 0..steps {
            let (mut socket, _) = tokio::time::timeout(Duration::from_secs(20), listener.accept())
                .await
                .expect("expected the next bounded provider request")
                .unwrap();
            requests.push(read_request(&mut socket).await);
            let (status, mime, body) = response(step);
            socket.write_all(format!("HTTP/1.1 {status} Response\r\ncontent-type: {mime}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
        }
        requests
    });
    (base, server)
}

async fn scripted_server(
    streamed: bool,
    malformed: bool,
) -> (String, tokio::task::JoinHandle<Vec<Value>>) {
    scripted_messages_server(if malformed { 5 } else { 7 }, move |step| {
        if !malformed && matches!(step, 2 | 3) {
            (
                404,
                "application/json",
                json!({"error":"fixture unavailable"}).to_string(),
            )
        } else {
            let invalid = malformed && matches!(step, 0 | 2);
            let tools = if malformed {
                step < 4
            } else {
                matches!(step, 0 | 1 | 4)
            };
            let content = if invalid {
                vec![json!({"type":"tool_use","id":format!("invalid-{step}"),
                    "name":"session_set_title","input":"PRIVATE_INVALID_ARGUMENT"})]
            } else if tools {
                signed_title(step)
            } else {
                vec![
                    json!({"type":"text","text":if step == 5 || malformed {"recovered"} else {"normal turn"}}),
                ]
            };
            (
                200,
                if streamed {
                    "text/event-stream"
                } else {
                    "application/json"
                },
                response_body(
                    step,
                    &content,
                    if tools { "tool_use" } else { "end_turn" },
                    streamed,
                ),
            )
        }
    })
    .await
}

fn recovery_config(
    workspace: &Path,
    base: String,
    streamed: bool,
    protected: bool,
) -> RuntimeConfig {
    let mut config = RuntimeConfig::controlled_chat_template(workspace.join("state.redb"));
    if protected {
        // The injected host storage owns keys. These references select protected
        // continuation persistence without reading or mutating process environment.
        config.storage.keys = KeyConfig::Environment {
            journal_variable: "COLOSSUS_UNUSED_RECOVERY_JOURNAL".into(),
            journal_key_id: "recovery-test".into(),
            signing_variable: "COLOSSUS_UNUSED_RECOVERY_SIGNER".into(),
            anchor_path: workspace.join("unused-anchor.json"),
        };
    } else {
        config.use_ephemeral_storage();
    }
    let origin = canonical_network_origin(&base).unwrap();
    config.sandbox.network_destinations = vec![origin];
    config.providers.profiles.insert(
        "native".into(),
        ProviderProfileConfig {
            kind: ProviderKind::AnthropicMessages,
            base_url: Some(base),
            credential_reference: None,
            timeout_ms: Some(10_000),
            generation_timeout_ms: None,
            chat_completions_output_token_parameter: None,
        },
    );
    let model = config.models.profiles.get_mut("echo").unwrap();
    model.provider_profile = "native".into();
    model.model = "native-recovery".into();
    model.capabilities = ModelFeatureSettings::default();
    model.capabilities.streaming = streamed.into();
    config.memory.index_enabled = false;
    config
}

fn open_runtime(
    config: &RuntimeConfig,
    workspace: &Path,
    keys: Option<&Arc<StaticKeyProvider>>,
) -> Runtime {
    let mut options = RuntimeOpenOptions::for_controlled_chat(workspace).unwrap();
    if let Some(keys) = keys {
        let journal = Arc::new(
            RedbEventJournal::open(
                &config.storage.path,
                keys.clone(),
                Arc::new(Ed25519CheckpointSigner::new("recovery-signer", [9; 32])),
            )
            .unwrap(),
        );
        let storage = RuntimeSharedStorage::new(
            "anthropic-recovery".into(),
            journal,
            Arc::new(InMemoryProjectionStore::default()),
            keys.clone(),
            Arc::new(LiveFence),
        )
        .unwrap();
        options = options.with_shared_storage(storage).unwrap();
    }
    Runtime::open_with_options(config, Arc::new(DenyApproval), None, options).unwrap()
}

struct RecoveryProviderEvents;

#[async_trait]
impl ProviderEventObserver for RecoveryProviderEvents {
    async fn observe(&mut self, _event: ProviderEvent) -> Result<(), ModelProviderError> {
        Ok(())
    }
}

#[tokio::test]
async fn session_recovery_settles_exact_protected_results_after_restart() {
    protected_session_recovery_after_restart(false).await;
}

#[tokio::test]
async fn session_recovery_settles_oversized_protected_results_and_resumes_without_tools() {
    protected_session_recovery_after_restart(true).await;
}

fn fill_protected_observation_budget(messages: &mut Vec<ModelMessage>) {
    use colossus_tools::{MAX_MODEL_TOOL_MESSAGE_BYTES, MAX_MODEL_TOOL_TURN_BYTES};

    let calls = (0..MAX_MODEL_TOOL_TURN_BYTES / MAX_MODEL_TOOL_MESSAGE_BYTES)
        .map(|index| ModelToolCall {
            call_id: format!("prior-title-{index}"),
            name: "session.set_title".into(),
            arguments: json!({"title":format!("Earlier title {index}")}),
        })
        .collect::<Vec<_>>();
    let results = calls
        .iter()
        .map(|call| {
            let mut result = ModelMessage {
                role: ModelMessageRole::Tool,
                content: "".into(),
                tool_calls: Vec::new(),
                tool_call_id: Some(call.call_id.clone()),
                agent_message_origin: None,
            };
            let overhead = serde_json::to_vec(&result).unwrap().len();
            result.content = "x".repeat(MAX_MODEL_TOOL_MESSAGE_BYTES - overhead).into();
            result
        })
        .collect::<Vec<_>>();
    messages.push(ModelMessage {
        role: ModelMessageRole::Assistant,
        content: "".into(),
        tool_calls: calls,
        tool_call_id: None,
        agent_message_origin: None,
    });
    messages.extend(results);
    messages.extend([
        ModelMessage {
            role: ModelMessageRole::Assistant,
            content: "Earlier results recorded".into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            agent_message_origin: None,
        },
        // The earlier exchange is complete. Peer input resumes generation
        // within the same human observation budget.
        ModelMessage {
            role: ModelMessageRole::User,
            content: "One more check".into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            agent_message_origin: Some(AgentMessageOrigin {
                message_id: "peer-inbox-item".into(),
                sender: AgentMessageSender::Participant {
                    participant_id: "peer-agent".into(),
                },
                recipient_id: "current-agent".into(),
            }),
        },
    ]);
}

async fn protected_session_recovery_after_restart(oversized: bool) {
    let (base, server) = scripted_messages_server(3, |step| {
        if step == 0 {
            return (
                200,
                "application/json",
                response_body(step, &signed_title(step), "tool_use", false),
            );
        }
        (
            200,
            "application/json",
            response_body(
                step,
                &[json!({"type":"text","text":"continued"})],
                "end_turn",
                false,
            ),
        )
    })
    .await;
    let workspace = crate::test_support::private_tempdir();
    let config = recovery_config(workspace.path(), base, false, true);
    let keys = Arc::new(StaticKeyProvider::new("recovery-test", [8; 32]));
    let runtime = open_runtime(&config, workspace.path(), Some(&keys));
    let session = runtime.create_session(Some("Recovered title")).unwrap().id;
    let run_id = "interrupted-tool-run";
    let context = ExecutionContext {
        correlation_id: run_id.into(),
        session_id: Some(session.clone()),
        run_id: Some(run_id.into()),
        ..ExecutionContext::default()
    };
    let actor = system_actor("agent");
    let user = ModelMessage {
        role: ModelMessageRole::User,
        content: "Preserve my conversation".into(),
        tool_calls: Vec::new(),
        tool_call_id: None,
        agent_message_origin: None,
    };
    let mut source = vec![user];
    if oversized {
        // The final released result crosses the aggregate cap. The prefix the
        // Messages provider actually signed still fits within it.
        fill_protected_observation_budget(&mut source);
    }
    assert!(colossus_tools::model_tool_observations_within_bounds(
        &source
    ));
    for message in &source {
        let message_actor = if message.begins_user_turn() {
            terminal_actor()
        } else {
            actor.clone()
        };
        runtime
            .sessions
            .append_message(&session, run_id, message.clone(), message_actor)
            .unwrap();
    }
    let stream_id = format!("run:{run_id}");
    runtime.journal.append(NewEvent {
        event_version: 1,
        stream_id: stream_id.clone(),
        expected_stream_version: 0,
        classification: EventClassification::System,
        event_type: "run.started.v1".into(),
        actor: actor.clone(),
        context: context.clone(),
        payload: json!({"role":"primary", "model_profile":"echo", "mode":AgentRunMode::Execute}),
    }).unwrap();
    let requests_tools = colossus_tools::model_definitions(runtime.tools.as_ref())
        .into_iter()
        .filter(|tool| tool.name == "session.set_title")
        .collect::<Vec<_>>();
    assert_eq!(requests_tools.len(), 1);
    let request = ModelRequest {
        instructions: "fixture instructions".into(),
        messages: colossus_tools::project_model_tool_observations_preserving_current_turn(&source),
        tools: requests_tools,
        max_output_tokens: None,
    };
    let provider = &runtime.recovery_provider;
    let plan = provider
        .continuation_plan("primary", &request, &context)
        .unwrap()
        .unwrap();
    let options = WorkflowAgentOptions::default();
    let turn = provider
        .turn_stream_with_options(
            "primary",
            request.clone(),
            context.clone(),
            ProviderTurnOptions {
                continuation: Some(plan),
                agent_options: options.clone(),
                ..ProviderTurnOptions::default()
            },
            &mut RecoveryProviderEvents,
        )
        .await
        .unwrap();
    assert!(turn.events.iter().any(|event| matches!(
        event, ProviderEvent::ToolCallRequested { call_id, .. } if call_id == "title-0"
    )));
    let events = provider.tool_turn_admission_events(&context).unwrap();
    let pending = PendingSessionToolTurn {
        run_id: run_id.into(),
        turn: if oversized { 2 } else { 1 },
        call_ids: vec!["title-0".into()],
    };
    runtime
        .sessions
        .begin_tool_turn_with_events(&session, pending, actor.clone(), events)
        .unwrap();
    let titled = runtime
        .sessions
        .set_title(&session, "Recovery title 0", actor.clone())
        .unwrap();
    runtime
        .journal
        .append(NewEvent {
            event_version: 1,
            stream_id: stream_id.clone(),
            expected_stream_version: 1,
            classification: EventClassification::System,
            event_type: "tool.call.completed.v1".into(),
            actor,
            context,
            payload: json!({
                "call_id":"title-0",
                "name":"session.set_title",
                "output":serde_json::to_string(&titled).unwrap(),
                "exit_code":0,
                "images":[],
            }),
        })
        .unwrap();
    assert_eq!(
        runtime.session_messages(&session).unwrap().len(),
        source.len()
    );
    drop(runtime);

    let runtime = open_runtime(&config, workspace.path(), Some(&keys));
    let SessionRecoveryStatus::Settle { confirmation, .. } = runtime
        .recover_session(&session, SessionRecoveryAction::Inspect {})
        .unwrap()
    else {
        panic!("protected admitted candidate and released result should support settlement");
    };
    let apply = SessionRecoveryAction::Apply { confirmation };
    let settlement = if oversized {
        SessionRecoveryAction::PrepareSend {}
    } else {
        apply.clone()
    };
    assert_eq!(
        runtime.recover_session(&session, settlement).unwrap(),
        SessionRecoveryStatus::Settled
    );
    assert!(runtime.recover_session(&session, apply).is_err());
    assert!(
        runtime
            .sessions
            .pending_tool_turn(&session)
            .unwrap()
            .is_none()
    );
    let evidence = runtime.journal.read_stream(&stream_id).unwrap();
    assert_eq!(evidence.len(), 2);
    let settled = runtime
        .session_messages(&session)
        .unwrap()
        .into_iter()
        .map(|record| record.message)
        .collect::<Vec<_>>();
    assert!(settled.starts_with(&source));
    assert_eq!(settled.len(), source.len() + 2);
    assert_eq!(
        settled.last().unwrap().tool_call_id.as_deref(),
        Some("title-0")
    );
    assert_eq!(
        colossus_tools::model_tool_observations_within_bounds(&settled),
        !oversized
    );
    let visible = serde_json::to_string(&settled).unwrap();
    assert!(!visible.contains("PRIVATE_RECOVERY_THOUGHT"));
    assert!(!visible.contains("EXACT_RECOVERY_SIGNATURE"));
    assert_eq!(
        runtime
            .recover_session(&session, SessionRecoveryAction::PrepareSend {})
            .unwrap(),
        SessionRecoveryStatus::Healthy,
        "Send preserves the runtime's existing provider replay path"
    );
    let mut replay = request;
    replay.messages.clone_from(&settled);
    let resumed = ExecutionContext {
        session_id: Some(session.clone()),
        ..ExecutionContext::default()
    };
    if oversized {
        assert!(matches!(
            runtime.recovery_provider.continuation_request("primary", &replay, &resumed, &options, false, None),
            Err(ModelProviderError::Configuration(message)) if message.contains("observation or image bounds prevent continuation")
        ));
    }
    replay.tools.clear();
    assert!(matches!(
        runtime.recovery_provider.continuation_request("primary", &replay, &resumed, &options, true, None),
        Err(ModelProviderError::ReplaySetupChanged(change)) if change.tools_changed && !change.route_changed
    ));
    let SessionRecoveryStatus::Link {
        confirmation,
        evidence,
        review_required: false,
        ..
    } = runtime
        .recover_session(&session, SessionRecoveryAction::Inspect {})
        .unwrap()
    else {
        panic!("a narrowed continuation must have a linked fallback");
    };
    assert_eq!(evidence.calls[0].name.as_deref(), Some("session.set_title"));
    let SessionRecoveryStatus::Linked {
        link,
        review_required: false,
    } = runtime
        .recover_session(&session, SessionRecoveryAction::Apply { confirmation })
        .unwrap()
    else {
        panic!("applying linked fallback must create a safe continuation");
    };
    drop(runtime);

    let runtime = open_runtime(&config, workspace.path(), Some(&keys));
    let result = runtime
        .run_model_in_session(
            "primary",
            "fixture instructions",
            "Continue now",
            Some(1),
            &session,
        )
        .await
        .unwrap();
    assert_eq!(result.output, "continued");
    assert_eq!(result.session_id.as_deref(), Some(session.as_str()));
    assert!(
        runtime
            .session_messages(&session)
            .unwrap()
            .into_iter()
            .map(|record| record.message)
            .collect::<Vec<_>>()
            .starts_with(&settled)
    );
    let result = runtime
        .run_model_in_session(
            "primary",
            "fixture instructions",
            "Continue in the linked conversation",
            Some(1),
            &link.session_id,
        )
        .await
        .unwrap();
    assert_eq!(result.output, "continued");
    let sent = server.await.unwrap();
    assert_eq!(sent.len(), 3);
    let resumed_wire = sent[1].to_string();
    if oversized {
        assert!(sent[1]["tools"].as_array().is_none_or(Vec::is_empty));
        assert!(resumed_wire.contains("Colossus saved tool evidence"));
        assert!(resumed_wire.contains("Continue now"));
        assert!(!resumed_wire.contains("PRIVATE_RECOVERY_THOUGHT"));
        assert!(!resumed_wire.contains("EXACT_RECOVERY_SIGNATURE"));
    } else {
        assert!(resumed_wire.contains("EXACT_RECOVERY_SIGNATURE_0"));
    }
    assert!(resumed_wire.contains("Recovery title 0"));
    assert!(
        sent[2]["tools"]
            .as_array()
            .is_some_and(|tools| { tools.iter().any(|tool| tool["name"] == "session_set_title") })
    );
    assert!(!sent[2].to_string().contains("EXACT_RECOVERY_SIGNATURE_0"));
    let title_changes = runtime
        .journal
        .read_stream(&format!("session:{session}"))
        .unwrap();
    assert_eq!(
        title_changes
            .iter()
            .filter(|event| event.event_type == "session.title.set.v1")
            .count(),
        1
    );
    assert_eq!(
        runtime
            .get_session(&session)
            .unwrap()
            .unwrap()
            .title
            .as_deref(),
        Some("Recovery title 0")
    );
}

fn flattened_blocks(request: &Value) -> Vec<(Value, Value)> {
    request["messages"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|message| {
            message["content"]
                .as_array()
                .unwrap()
                .iter()
                .map(|block| (message["role"].clone(), block.clone()))
        })
        .collect()
}

fn assert_private_blocks_absent(runtime: &Runtime, session: &str, tool_count: usize) {
    let messages = runtime.session_messages(session).unwrap();
    let visible = serde_json::to_string(&messages).unwrap();
    assert!(!visible.contains("PRIVATE_RECOVERY_THOUGHT"));
    assert!(!visible.contains("EXACT_RECOVERY_SIGNATURE"));
    assert_eq!(
        messages
            .iter()
            .map(|record| record.message.tool_calls.len())
            .sum::<usize>(),
        tool_count
    );
    assert_eq!(
        messages
            .iter()
            .filter(|record| record.message.role == ModelMessageRole::Tool)
            .count(),
        tool_count
    );
    let titles = runtime
        .journal
        .read_stream(&format!("session:{session}"))
        .unwrap();
    assert_eq!(
        titles
            .iter()
            .filter(|event| event.event_type == "session.title.set.v1")
            .count(),
        tool_count
    );
}

async fn repeated_failure_round_trip(streamed: bool, protected_restart: bool) {
    let (base, server) = scripted_server(streamed, false).await;
    let workspace = crate::test_support::private_tempdir();
    let config = recovery_config(workspace.path(), base, streamed, protected_restart);
    let keys =
        protected_restart.then(|| Arc::new(StaticKeyProvider::new("recovery-test", [7; 32])));
    let mut runtime = open_runtime(&config, workspace.path(), keys.as_ref());
    let result = runtime
        .run_model_with_max_turns(
            "primary",
            "test instructions",
            "Set up this recovery session",
            5,
        )
        .await;
    assert!(result.unwrap_err().to_string().contains("404"));
    let session = runtime.latest_session().unwrap().id;
    assert_private_blocks_absent(&runtime, &session, 2);
    let message_count = runtime.session_messages(&session).unwrap().len();
    let oversized_guidance = "g".repeat(896 * 1024);
    let guidance_error = runtime
        .run_model_in_session(
            "primary",
            "test instructions",
            &oversized_guidance,
            Some(5),
            &session,
        )
        .await
        .unwrap_err();
    assert!(
        guidance_error.to_string().contains("input budget"),
        "{guidance_error}"
    );
    assert_eq!(
        runtime.session_messages(&session).unwrap().len(),
        message_count,
        "rejected guidance must not poison the canonical recovery prefix"
    );

    if protected_restart {
        drop(runtime);
        runtime = open_runtime(&config, workspace.path(), keys.as_ref());
    }
    let result = runtime
        .run_model_in_session(
            "primary",
            "test instructions",
            "Continue",
            Some(5),
            &session,
        )
        .await;
    assert!(result.unwrap_err().to_string().contains("404"));
    assert_private_blocks_absent(&runtime, &session, 2);
    if protected_restart {
        drop(runtime);
        runtime = open_runtime(&config, workspace.path(), keys.as_ref());
    }
    let result = runtime
        .run_model_in_session(
            "primary",
            "test instructions",
            "Continue",
            Some(5),
            &session,
        )
        .await
        .unwrap();
    assert_eq!(result.output, "recovered");
    assert_private_blocks_absent(&runtime, &session, 3);
    assert_eq!(
        runtime
            .get_session(&session)
            .unwrap()
            .unwrap()
            .title
            .as_deref(),
        Some("Recovery title 4")
    );
    if protected_restart {
        let continuations =
            colossus_context::EventSourcedProviderContinuations::new(runtime.journal.clone(), true);
        assert!(
            continuations.load(&session).unwrap().is_none(),
            "final output must retire durable private replay"
        );
    }
    let result = runtime
        .run_model_in_session(
            "primary",
            "test instructions",
            "Normal new user turn",
            Some(1),
            &session,
        )
        .await
        .unwrap();
    assert_eq!(result.output, "normal turn");
    assert_private_blocks_absent(&runtime, &session, 3);
    let requests = server.await.unwrap();
    assert_eq!(requests.len(), 7);
    assert!(requests.iter().all(|request| request["stream"] == streamed));
    assert!(
        requests[0]["system"]
            .to_string()
            .contains("[Colossus session title]")
    );
    for request in requests.iter().take(6).skip(1) {
        assert_eq!(
            request["system"], requests[0]["system"],
            "recovery changed signed system instructions"
        );
        assert_eq!(
            request["tools"], requests[0]["tools"],
            "recovery changed tool definitions"
        );
        assert!(request.to_string().contains("EXACT_RECOVERY_SIGNATURE_0"));
    }
    let failed_prefix = flattened_blocks(&requests[2]);
    for request in &requests[3..6] {
        assert!(
            flattened_blocks(request).starts_with(&failed_prefix),
            "recovery changed the accepted tool/result prefix"
        );
        assert!(request.to_string().contains("EXACT_RECOVERY_SIGNATURE_1"));
    }
    assert!(
        requests[5]
            .to_string()
            .contains("EXACT_RECOVERY_SIGNATURE_4")
    );
    assert!(!requests[6].to_string().contains("EXACT_RECOVERY_SIGNATURE"));
    assert!(
        !requests[6]["system"]
            .to_string()
            .contains("[Colossus session title]")
    );
}

#[tokio::test]
async fn anthropic_recovery_repeated_http_failures_keep_keyless_signed_replay() {
    for streamed in [false, true] {
        repeated_failure_round_trip(streamed, false).await;
    }
}

#[tokio::test]
async fn anthropic_recovery_repeated_http_failures_keep_protected_signed_replay_after_restart() {
    for streamed in [false, true] {
        repeated_failure_round_trip(streamed, true).await;
    }
}

async fn oversized_replay_round_trip(protected_restart: bool) {
    const LARGE_USER_INPUT: usize = 640 * 1024;
    const LARGE_PRIVATE_BLOCK: usize = 300 * 1024;
    const REPLAY_BYTE_BUDGET: usize = 896 * 1024;
    let (base, server) = scripted_messages_server(3, |step| {
        let content = if step == 0 {
            let mut content = signed_title(step);
            content[0]["thinking"] = json!(format!(
                "PRIVATE_RECOVERY_THOUGHT_{}",
                "t".repeat(LARGE_PRIVATE_BLOCK)
            ));
            content
        } else {
            vec![json!({"type":"text","text":if step == 1 {
                "Recovered without running tools again."
            } else {
                "Normal next turn."
            }})]
        };
        (
            200,
            "application/json",
            response_body(
                step,
                &content,
                if step == 0 { "tool_use" } else { "end_turn" },
                false,
            ),
        )
    })
    .await;
    let workspace = crate::test_support::private_tempdir();
    let mut config = recovery_config(workspace.path(), base, false, protected_restart);
    config
        .models
        .profiles
        .get_mut("echo")
        .unwrap()
        .context_window_tokens = 1_000_000;
    config.context.model_assisted = false;
    let keys =
        protected_restart.then(|| Arc::new(StaticKeyProvider::new("recovery-test", [7; 32])));
    let runtime = open_runtime(&config, workspace.path(), keys.as_ref());
    let prompt = format!(
        "Keep the original request. {}",
        "x".repeat(LARGE_USER_INPUT)
    );
    let result = if protected_restart {
        let error = runtime
            .run_model_with_max_turns("primary", "test instructions", &prompt, 1)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("turn limit exhausted"),
            "{error}"
        );
        let session = runtime.latest_session().unwrap().id;
        let before = runtime.session_messages(&session).unwrap();
        assert_private_blocks_absent(&runtime, &session, 1);
        drop(runtime);
        let runtime = open_runtime(&config, workspace.path(), keys.as_ref());
        let recovered = runtime
            .run_model_in_session(
                "primary",
                "test instructions",
                "Use this new guidance and the saved result.",
                Some(2),
                &session,
            )
            .await
            .unwrap();
        assert!(
            runtime
                .session_messages(&session)
                .unwrap()
                .starts_with(&before),
            "recovery must preserve the committed canonical prefix"
        );
        (runtime, session, recovered)
    } else {
        let recovered = runtime
            .run_model_with_max_turns("primary", "test instructions", &prompt, 2)
            .await
            .unwrap();
        let session = runtime.latest_session().unwrap().id;
        (runtime, session, recovered)
    };
    let (runtime, session, recovered) = result;
    assert_eq!(recovered.output, "Recovered without running tools again.");
    assert_private_blocks_absent(&runtime, &session, 1);
    let next = runtime
        .run_model_in_session(
            "primary",
            "test instructions",
            "Normal follow-up.",
            Some(1),
            &session,
        )
        .await
        .unwrap();
    assert_eq!(next.output, "Normal next turn.");
    assert_private_blocks_absent(&runtime, &session, 1);

    let requests = server.await.unwrap();
    let initial_bytes = serde_json::to_vec(&requests[0]).unwrap().len();
    assert!(initial_bytes < REPLAY_BYTE_BUDGET);
    assert!(initial_bytes.saturating_add(LARGE_PRIVATE_BLOCK) > REPLAY_BYTE_BUDGET);
    let recovery = &requests[1];
    assert!(recovery["tools"].as_array().is_none_or(Vec::is_empty));
    let recovery_body = recovery.to_string();
    assert!(recovery_body.len() <= REPLAY_BYTE_BUDGET);
    assert!(recovery_body.contains("Keep the original request."));
    assert!(recovery_body.contains("Colossus saved tool evidence"));
    assert!(recovery_body.contains("Recovery title 0"));
    assert!(!recovery_body.contains("EXACT_RECOVERY_SIGNATURE"));
    if protected_restart {
        assert!(recovery_body.contains("Use this new guidance and the saved result."));
    }
    assert!(
        requests[2]["tools"]
            .as_array()
            .is_some_and(|tools| !tools.is_empty())
    );
}

#[tokio::test]
async fn anthropic_oversized_replay_continues_in_the_same_run_without_repeating_tools() {
    oversized_replay_round_trip(false).await;
}

#[tokio::test]
async fn anthropic_oversized_replay_continues_the_same_protected_session_after_restart() {
    oversized_replay_round_trip(true).await;
}

#[tokio::test]
async fn anthropic_recovery_bounds_oversized_canonical_tool_arguments_in_the_same_session() {
    const LARGE_USER_INPUT: usize = 670 * 1024;
    const ESCAPED_ARGUMENT_INPUT: usize = 70 * 1024;
    let (base, server) = scripted_messages_server(2, |step| {
        let content = if step == 0 {
            let mut content = signed_title(step);
            content.push(json!({
                "type": "tool_use",
                "id": "rejected-long-title",
                "name": "session_set_title",
                "input": { "title": "\\".repeat(ESCAPED_ARGUMENT_INPUT) },
            }));
            content
        } else {
            vec![json!({"type":"text","text":"Recovered from bounded saved results."})]
        };
        (
            200,
            "application/json",
            response_body(
                step,
                &content,
                if step == 0 { "tool_use" } else { "end_turn" },
                false,
            ),
        )
    })
    .await;
    let workspace = crate::test_support::private_tempdir();
    let mut config = recovery_config(workspace.path(), base, false, false);
    config
        .models
        .profiles
        .get_mut("echo")
        .unwrap()
        .context_window_tokens = 1_000_000;
    config.context.model_assisted = false;
    let runtime = open_runtime(&config, workspace.path(), None);
    let original = format!("Original large request. {}", "x".repeat(LARGE_USER_INPUT));
    let error = runtime
        .run_model_with_max_turns("primary", "test instructions", &original, 1)
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("turn limit exhausted"),
        "{error}"
    );
    let session = runtime.latest_session().unwrap().id;
    let committed = runtime.session_messages(&session).unwrap();
    assert_eq!(
        committed
            .iter()
            .filter(|entry| entry.message.role == ModelMessageRole::Tool)
            .count(),
        2
    );
    let latest = "Preserve this new guidance verbatim.";
    let recovered = runtime
        .run_model_in_session("primary", "test instructions", latest, Some(2), &session)
        .await
        .unwrap();
    assert_eq!(recovered.output, "Recovered from bounded saved results.");
    let after = runtime.session_messages(&session).unwrap();
    assert!(after.starts_with(&committed));
    assert_eq!(after.len(), committed.len() + 2);
    assert_eq!(after[committed.len()].message.content, latest);
    let title_changes = runtime
        .journal()
        .read_stream(&format!("session:{session}"))
        .unwrap()
        .iter()
        .filter(|event| event.event_type == "session.title.set.v1")
        .count();
    assert_eq!(title_changes, 1);
    let prepared = runtime
        .journal()
        .read_stream(&format!("run:{}", recovered.run_id))
        .unwrap()
        .into_iter()
        .find(|event| event.event_type == "context.prepared.v1")
        .unwrap();
    assert_eq!(
        runtime.journal().decrypt_payload(&prepared).unwrap()["strategy"],
        "bounded_tool_evidence_recovery"
    );

    let requests = server.await.unwrap();
    assert!(requests[1]["tools"].as_array().is_none_or(Vec::is_empty));
    let blocks = flattened_blocks(&requests[1]);
    assert!(
        blocks
            .iter()
            .any(|(role, block)| role == "user" && block["text"] == latest)
    );
    let evidence: Value = blocks
        .iter()
        .filter_map(|(_, block)| block["text"].as_str())
        .find_map(|text| text.strip_prefix("[Colossus saved tool evidence]\n"))
        .map(|text| serde_json::from_str(text).unwrap())
        .expect("bounded saved result receipts");
    assert_eq!(evidence["receipt_count"], 2);
    assert_eq!(evidence["recorded_nonzero_count"], 1);
    assert_eq!(evidence["receipts"][1]["call_id"], "rejected-long-title");
    assert_eq!(evidence["receipts"][1]["status"], "nonzero_exit");
    assert_eq!(evidence["receipts"][1]["recorded_exit_code"], 1);
    assert!(
        evidence["prior_prompt_preview"]
            .as_str()
            .is_some_and(
                |text| text.starts_with("Original large request.") && text.ends_with("...")
            )
    );
    assert!(!requests[1].to_string().contains("EXACT_RECOVERY_SIGNATURE"));
    assert!(!requests[1].to_string().contains(&original));
}

async fn keyless_restart_round_trip(streamed: bool) {
    let (base, server) = scripted_messages_server(6, move |step| {
        if step == 2 {
            return (
                404,
                "application/json",
                json!({"error":"fixture unavailable"}).to_string(),
            );
        }
        let calls_tools = matches!(step, 0 | 1 | 3);
        let content = if calls_tools {
            // Step 3 deliberately requests an unoffered tool during recovery.
            signed_title(step)
        } else {
            let text = if step == 4 {
                "Recovered from saved results."
            } else {
                "Normal next turn."
            };
            vec![json!({"type":"text","text":text})]
        };
        (
            200,
            if streamed {
                "text/event-stream"
            } else {
                "application/json"
            },
            response_body(
                step,
                &content,
                if calls_tools { "tool_use" } else { "end_turn" },
                streamed,
            ),
        )
    })
    .await;
    let workspace = crate::test_support::private_tempdir();
    let mut config = recovery_config(workspace.path(), base, streamed, false);
    config.storage.adapter = StorageAdapter::Redb;
    let runtime = open_runtime(&config, workspace.path(), None);
    let error = runtime
        .run_model_with_max_turns("primary", "test instructions", "Set up this session", 5)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("404"), "{error}");
    let session = runtime.latest_session().unwrap().id;
    let before = runtime.session_messages(&session).unwrap();
    assert_private_blocks_absent(&runtime, &session, 2);
    drop(runtime);

    let runtime = open_runtime(&config, workspace.path(), None);
    // A delegated run needs a verified checkpoint even when it may recover
    // from an oversized replay. Ordinary Execute can recover without one.
    let child = ExecutionContext {
        session_id: Some(session.clone()),
        subagent_id: Some("child".into()),
        ..ExecutionContext::default()
    };
    let request = ModelRequest {
        instructions: "test instructions".into(),
        messages: before.iter().map(|row| row.message.clone()).collect(),
        tools: Vec::new(),
        max_output_tokens: None,
    };
    assert!(matches!(
        runtime.recovery_provider.continuation_request(
            "primary", &request, &child, &WorkflowAgentOptions::default(), true, None,
        ),
        Err(ModelProviderError::Configuration(message)) if message.contains("no recoverable private replay")
    ));
    let error = runtime
        .run_model_in_session(
            "primary",
            "test instructions",
            &"g".repeat(896 * 1024),
            Some(5),
            &session,
        )
        .await
        .unwrap_err();
    assert!(error.to_string().contains("input budget"), "{error}");
    assert_eq!(runtime.session_messages(&session).unwrap(), before);

    let error = runtime
        .run_model_in_session(
            "primary",
            "test instructions",
            "Continue",
            Some(5),
            &session,
        )
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("private replay storage"),
        "{error}"
    );
    assert_private_blocks_absent(&runtime, &session, 2);
    let recovered = runtime
        .run_model_in_session(
            "primary",
            "test instructions",
            "Continue using saved results",
            Some(5),
            &session,
        )
        .await
        .unwrap();
    assert_eq!(recovered.output, "Recovered from saved results.");
    assert!(
        runtime
            .session_messages(&session)
            .unwrap()
            .starts_with(&before)
    );
    let prepared = runtime
        .journal
        .read_stream(&format!("run:{}", recovered.run_id))
        .unwrap()
        .into_iter()
        .find(|event| event.event_type == "model.request.prepared.v1")
        .unwrap();
    let prepared = runtime.journal.decrypt_payload(&prepared).unwrap();
    assert_eq!(prepared["tool_count"], 0);
    assert_eq!(prepared["tool_evidence_recovery"], true);

    let next = runtime
        .run_model_in_session(
            "primary",
            "test instructions",
            "Normal follow-up",
            Some(5),
            &session,
        )
        .await
        .unwrap();
    assert_eq!(next.output, "Normal next turn.");
    assert_private_blocks_absent(&runtime, &session, 2);

    let requests = server.await.unwrap();
    assert!(
        requests[2]
            .to_string()
            .contains("EXACT_RECOVERY_SIGNATURE_1")
    );
    for request in &requests[3..5] {
        assert!(request.get("tools").is_none());
        let blocks = flattened_blocks(request);
        assert!(blocks.iter().all(|(_, block)| block["type"] == "text"));
        for title in ["Recovery title 0", "Recovery title 1"] {
            assert!(blocks.iter().any(|(role, block)| {
                role == "user"
                    && block["text"].as_str().is_some_and(|text| {
                        text.starts_with("[Colossus saved tool evidence]")
                            && text.contains("tool_observation")
                            && text.contains(title)
                    })
            }));
        }
        assert!(!request["system"].to_string().contains("Recovery title"));
        assert!(!request.to_string().contains("PRIVATE_RECOVERY_THOUGHT"));
        assert!(!request.to_string().contains("EXACT_RECOVERY_SIGNATURE"));
    }
    assert!(
        requests[5]["tools"]
            .as_array()
            .is_some_and(|tools| !tools.is_empty())
    );
    assert!(
        flattened_blocks(&requests[5])
            .iter()
            .any(|(_, block)| block["type"] == "tool_result")
    );
}

#[tokio::test]
async fn anthropic_recovery_keyless_restart_uses_saved_results_without_tools() {
    for streamed in [false, true] {
        keyless_restart_round_trip(streamed).await;
    }
}

#[tokio::test]
async fn anthropic_recovery_invalid_arguments_before_and_after_a_signed_tool_checkpoint() {
    for streamed in [false, true] {
        let (base, server) = scripted_server(streamed, true).await;
        let workspace = crate::test_support::private_tempdir();
        let config = recovery_config(workspace.path(), base, streamed, false);
        let runtime = open_runtime(&config, workspace.path(), None);
        let result = runtime
            .run_model_with_max_turns(
                "primary",
                "test instructions",
                "Set up this recovery session",
                6,
            )
            .await
            .unwrap();
        assert_eq!(result.output, "recovered");
        let session = result.session_id.as_deref().unwrap();
        assert_private_blocks_absent(&runtime, session, 2);
        let canonical = serde_json::to_string(&runtime.session_messages(session).unwrap()).unwrap();
        assert!(!canonical.contains("invalid-"));
        assert!(!canonical.contains("PRIVATE_INVALID_ARGUMENT"));
        let requests = server.await.unwrap();
        assert_eq!(requests.len(), 5);
        for request in &requests {
            assert_eq!(request["system"], requests[0]["system"]);
            assert_eq!(request["tools"], requests[0]["tools"]);
        }
        assert!(
            requests[1]["messages"]
                .to_string()
                .contains("No tool was executed")
        );
        let prefix = flattened_blocks(&requests[2]);
        for request in &requests[3..] {
            assert!(flattened_blocks(request).starts_with(&prefix));
            assert!(request.to_string().contains("EXACT_RECOVERY_SIGNATURE_1"));
        }
        assert!(
            requests[4]
                .to_string()
                .contains("EXACT_RECOVERY_SIGNATURE_3")
        );
    }
}

async fn plan_recovery_server(streamed: bool) -> (String, tokio::task::JoinHandle<Vec<Value>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut requests = Vec::new();
        for step in 0..4 {
            let (mut socket, _) = tokio::time::timeout(Duration::from_secs(20), listener.accept())
                .await
                .expect("expected Plan recovery provider request")
                .unwrap();
            requests.push(read_request(&mut socket).await);
            let (status, mime, body) = if step == 2 {
                (
                    404,
                    "application/json",
                    json!({"error":"fixture unavailable"}).to_string(),
                )
            } else {
                let content = if step == 1 {
                    vec![
                        json!({"type":"thinking","thinking":"PRIVATE_PLAN_THOUGHT",
                            "signature":"EXACT_PLAN_SIGNATURE"}),
                        json!({"type":"tool_use","id":"plan-create-once","name":"plan_create",
                            "input":{"prompt":"Plan the recovery fix","content":"# Recovery plan",
                                "steps":[{"title":"Verify","detail":"Run the focused gate",
                                    "requires_mutation":false}]}}),
                    ]
                } else {
                    vec![
                        json!({"type":"text","text":if step == 0 {"Premature final"} else {"Plan is ready"}}),
                    ]
                };
                (
                    200,
                    if streamed {
                        "text/event-stream"
                    } else {
                        "application/json"
                    },
                    response_body(
                        step,
                        &content,
                        if step == 1 { "tool_use" } else { "end_turn" },
                        streamed,
                    ),
                )
            };
            socket.write_all(format!("HTTP/1.1 {status} Response\r\ncontent-type: {mime}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
        }
        requests
    });
    (base, server)
}

#[tokio::test]
async fn anthropic_recovery_plan_keeps_a_narrowed_create_catalog_after_a_committed_write() {
    for streamed in [false, true] {
        let (base, server) = plan_recovery_server(streamed).await;
        let workspace = crate::test_support::private_tempdir();
        let config = recovery_config(workspace.path(), base, streamed, false);
        let runtime = open_runtime(&config, workspace.path(), None);
        let error = runtime
            .run_plan_with_skills(
                "primary",
                "test instructions",
                "Plan the recovery fix",
                Some(5),
                None,
                &[],
                &[],
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("404"), "{error}");
        let session = runtime.latest_session().unwrap().id;
        let plans = runtime.work.list_plans(Some(&session), None, 10).unwrap();
        assert_eq!(plans.len(), 1);
        let original = plans[0].clone();
        assert_eq!(original.revision, 1);
        let result = runtime
            .run_plan_target_with_skills(
                "primary",
                "test instructions",
                "Continue",
                Some(5),
                Some(&session),
                &[],
                &[],
                PlanDraftTarget::Update {
                    plan_id: original.id.clone(),
                    revision: original.revision,
                },
            )
            .await
            .unwrap();
        assert_eq!(result.output, "Plan is ready");
        assert_eq!(result.plan.as_ref(), Some(&original));
        assert_eq!(
            runtime.work.list_plans(Some(&session), None, 10).unwrap(),
            vec![original]
        );
        let canonical = runtime.session_messages(&session).unwrap();
        assert_eq!(
            canonical
                .iter()
                .flat_map(|record| &record.message.tool_calls)
                .map(|call| call.name.as_str())
                .collect::<Vec<_>>(),
            ["plan.create"]
        );
        assert_eq!(
            canonical
                .iter()
                .filter(|record| record.message.role == ModelMessageRole::Tool)
                .count(),
            1
        );
        let visible = serde_json::to_string(&canonical).unwrap();
        assert!(!visible.contains("PRIVATE_PLAN_THOUGHT"));
        assert!(!visible.contains("EXACT_PLAN_SIGNATURE"));
        let requests = server.await.unwrap();
        assert_eq!(requests.len(), 4);
        assert!(requests[0]["tools"].as_array().unwrap().len() > 1);
        assert_eq!(
            requests[1]["tools"]
                .as_array()
                .unwrap()
                .iter()
                .map(|tool| tool["name"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["plan_create"]
        );
        for request in &requests[2..] {
            assert_eq!(request["system"], requests[1]["system"]);
            assert_eq!(request["tools"], requests[1]["tools"]);
            assert!(request.to_string().contains("EXACT_PLAN_SIGNATURE"));
        }
        assert!(flattened_blocks(&requests[3]).starts_with(&flattened_blocks(&requests[2])));
    }
}
