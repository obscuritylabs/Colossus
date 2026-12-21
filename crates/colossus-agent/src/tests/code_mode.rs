use super::*;
mod catalog;
mod compute;
mod denial;
mod placement;
mod workspace;
use colossus_contracts::ToolInterface;
use colossus_ports::{CodeModeBroker, CodeModeEvaluator, CodeModeOperation};

#[test]
fn scratch_counts_encoded_bytes_and_can_replace_full_entries_without_mutating_snapshots() {
    let mut state = CodeCellState::default();
    let key = "nested\"\\λ";
    let value = json!(["a\n", {"λ":"🧩"}]);
    state.store(key.into(), value.clone()).unwrap();
    let baseline = state.clone();
    let room = 65_536
        - serde_json::to_vec(&json!({(key):value,"b":""}))
            .unwrap()
            .len();
    state.store("b".into(), json!("x".repeat(room))).unwrap();
    let full = state.clone();
    assert!(
        state
            .store("b".into(), json!("x".repeat(room + 1)))
            .is_err()
    );
    assert_eq!(state.load("b").unwrap(), json!("x".repeat(room)));
    assert!(state.store("c".into(), Value::Null).is_err());
    state.store("b".into(), Value::Null).unwrap();
    state.store("c".into(), json!(42)).unwrap();
    assert_eq!(state.load(key).unwrap(), value);
    assert_eq!(baseline.load("b").unwrap(), Value::Null);
    assert_eq!(full.load("b").unwrap(), json!("x".repeat(room)));
    assert_eq!(full.load("c").unwrap(), Value::Null);
    for n in 3..64 {
        state.store(n.to_string(), json!(n)).unwrap();
    }
    assert!(state.store("extra".into(), Value::Null).is_err());
    state.store("63".into(), json!(42)).unwrap();
    assert_eq!(state.load("63").unwrap(), json!(42));
}

#[derive(Debug)]
struct ScriptedCells;

struct TestRelease;

struct StopOnRelease(RunControl);

#[async_trait]
impl colossus_ports::CodeModeOutputRelease for StopOnRelease {
    async fn release(
        &self,
        _output: &str,
        _context: &ExecutionContext,
        _identity: colossus_ports::CodeModeReleaseIdentity<'_>,
    ) -> Result<(), ToolError> {
        self.0.cancel();
        Ok(())
    }
}

#[async_trait]
impl colossus_ports::CodeModeOutputRelease for TestRelease {
    async fn release(
        &self,
        _output: &str,
        _context: &ExecutionContext,
        _identity: colossus_ports::CodeModeReleaseIdentity<'_>,
    ) -> Result<(), ToolError> {
        Ok(())
    }
}

#[async_trait]
impl CodeModeEvaluator for ScriptedCells {
    async fn evaluate(
        &self,
        _execution: &colossus_ports::CodeModeExecution,
        source: &str,
        broker: &mut dyn CodeModeBroker,
        _control: &RunControl,
    ) -> Result<String, ToolError> {
        use CodeModeOperation::*;
        let visual_input = visual_fixture_input(source, broker).await?;
        let source = visual_input
            .as_ref()
            .map_or(source, |input| input["code"].as_str().unwrap());
        match source {
            "no_request_exception" => Err(ToolError::Failed("unreleased input text".into())),
            "withhold" | "withhold_after_write" => {
                if source == "withhold_after_write" {
                    broker
                        .request(Call {
                            name: "filesystem.write".into(),
                            arguments: json!({"path":"marker","content":"data","mode":"create"}),
                        })
                        .await?;
                }
                broker
                    .request(Store {
                        key: "staged".into(),
                        value: json!("not committed"),
                    })
                    .await?;
                Ok("protected output sentinel".into())
            }
            "check_discarded" => {
                assert!(
                    broker
                        .request(Load {
                            key: "staged".into()
                        })
                        .await?
                        .is_null()
                );
                Ok("fresh result".into())
            }
            "after_child_exception" => {
                for _ in 0..4 {
                    broker
                        .request(Call {
                            name: "echo".into(),
                            arguments: json!({"text":"unreleased child text"}),
                        })
                        .await?;
                }
                Err(ToolError::Failed("unreleased property error".into()))
            }
            "unknown_descriptor" | "wrong_arguments" => {
                let operation = if source == "unknown_descriptor" {
                    Describe {
                        name: "unreleased-catalog-name".into(),
                    }
                } else {
                    Call {
                        name: "echo".into(),
                        arguments: json!({"unreleased-argument":"private"}),
                    }
                };
                assert!(broker.request(operation).await.is_err());
                Err(ToolError::Failed("unreleased guest error".into()))
            }
            "select" => {
                let names = broker.request(Search { query: "".into() }).await?;
                assert_eq!(names.as_array().unwrap().len(), 1);
                assert_eq!(names[0]["name"], "echo");
                let help = broker
                    .request(Describe {
                        name: colossus_tools::CODE_EXEC.into(),
                    })
                    .await?;
                assert_eq!(help["background"]["start"]["op"], "start");
                assert_eq!(help["background"]["wait"]["op"], "wait");
                assert_eq!(help["background"]["cancel"]["op"], "cancel");
                let spec = broker
                    .request(Describe {
                        name: "echo".into(),
                    })
                    .await?;
                assert_eq!(spec["input_schema"]["type"], "object");
                assert!(
                    broker
                        .request(Describe {
                            name: "filesystem.write".into()
                        })
                        .await
                        .is_err()
                );
                assert!(
                    broker
                        .request(Call {
                            name: "code.exec".into(),
                            arguments: json!({})
                        })
                        .await
                        .is_err()
                );
                assert!(
                    broker
                        .request(Call {
                            name: "echo".into(),
                            arguments: json!({})
                        })
                        .await
                        .is_err()
                );
                let released = broker
                    .request(Call {
                        name: "echo".into(),
                        arguments: json!({"text":"intermediate-first-value"}),
                    })
                    .await?;
                broker
                    .request(Store {
                        key: "length".into(),
                        value: json!(released["output"].as_str().unwrap().len()),
                    })
                    .await?;
                Ok("selected first".into())
            }
            "rollback" => {
                broker
                    .request(Store {
                        key: "length".into(),
                        value: json!("discarded"),
                    })
                    .await?;
                Err(ToolError::Failed("script exception".into()))
            }
            "finish" => {
                let stored = broker
                    .request(Load {
                        key: "length".into(),
                    })
                    .await?;
                assert_eq!(stored, json!("intermediate-first-value".len()));
                Ok(format!("selected {stored}"))
            }
            "catch" => {
                for _ in 0..2 {
                    let _ = broker
                        .request(Call {
                            name: "echo".into(),
                            arguments: json!({"text":"attempt"}),
                        })
                        .await;
                }
                Ok("attempt to replace terminal".into())
            }
            "park" => {
                let value = broker
                    .request(Call {
                        name: "echo".into(),
                        arguments: json!({"text":"polled"}),
                    })
                    .await?;
                Ok(value["output"].as_str().unwrap().to_owned())
            }
            "pure" => {
                assert_eq!(
                    broker.request(Search { query: "".into() }).await?,
                    json!([])
                );
                Ok("42".into())
            }
            "many" => {
                let mut completed = 0;
                for _ in 0..60 {
                    if broker
                        .request(Call {
                            name: "echo".into(),
                            arguments: json!({"text":"small"}),
                        })
                        .await
                        .is_ok()
                    {
                        completed += 1;
                    }
                }
                Ok(completed.to_string())
            }
            "catalog" => {
                let found = broker
                    .request(Search {
                        query: String::new(),
                    })
                    .await?;
                let names = found
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|item| item["name"].as_str().unwrap())
                    .collect::<Vec<_>>();
                Ok(names.join(","))
            }
            "return_image" | "ignore_image" => {
                let result = broker
                    .request(Call {
                        name: "browser.screenshot".into(),
                        arguments: super::image_continuation::capture_arguments(
                            "browser.screenshot",
                        ),
                    })
                    .await?;
                if source == "return_image" {
                    return Ok(json!({"colossus_image_handle":result["images"][0],"output":"selected image"}).to_string());
                }
                Ok("text only".into())
            }
            "foreign_image" => {
                Ok(json!({"colossus_image_handle":"unknown","output":"not released"}).to_string())
            }
            "visual_pair" | "visual_pair_invalid" | "visual_pair_duplicate" => {
                assert_eq!(
                    visual_input.as_ref().unwrap()["namespaces"],
                    json!({"browser":["screenshot"],"computer":["screenshot"]})
                );
                let mut handles = Vec::new();
                for name in ["browser.screenshot", "computer.screenshot"] {
                    let result = broker
                        .request(Call {
                            name: name.into(),
                            arguments: super::image_continuation::capture_arguments(name),
                        })
                        .await?;
                    handles.push(result["images"][0].clone());
                }
                handles.reverse();
                match source {
                    "visual_pair_invalid" => handles[1] = json!("unknown"),
                    "visual_pair_duplicate" => handles[1] = handles[0].clone(),
                    _ => {}
                }
                Ok(
                    json!({"colossus_image_handles": handles, "output": "selected pair"})
                        .to_string(),
                )
            }
            "plan" => {
                let ProviderEvent::ToolCallRequested {
                    name, arguments, ..
                } = plan_create_call("ignored")
                else {
                    unreachable!()
                };
                assert!(
                    broker
                        .request(Call {
                            name: "filesystem.write".into(),
                            arguments: json!({"path":"x","content":"bad"})
                        })
                        .await
                        .is_err()
                );
                broker
                    .request(Call {
                        name: name.clone(),
                        arguments: arguments.clone(),
                    })
                    .await?;
                assert!(broker.request(Call { name, arguments }).await.is_err());
                Ok("written".into())
            }
            _ => panic!("unknown script"),
        }
    }
}

async fn visual_fixture_input(
    source: &str,
    broker: &mut dyn CodeModeBroker,
) -> Result<Option<Value>, ToolError> {
    if source != include_str!("../code_mode/visual.js") {
        return Ok(None);
    }
    broker
        .request(CodeModeOperation::Describe {
            name: colossus_ports::CODE_VISUAL_INPUT.into(),
        })
        .await
        .map(Some)
}

fn cell(id: &str, source: &str) -> ProviderEvent {
    ProviderEvent::ToolCallRequested {
        call_id: id.into(),
        name: colossus_tools::CODE_EXEC.into(),
        arguments: json!({"code":source}),
    }
}
fn done() -> Result<ProviderTurn, ModelProviderError> {
    turn(vec![ProviderEvent::FinalOutput {
        text: "done".into(),
    }])
}
fn with_cells(
    provider: Arc<dyn ModelProvider>,
    executor: Arc<dyn ToolExecutor>,
    names: &[&str],
    interface: ToolInterface,
) -> AgentService {
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let names = names
        .iter()
        .map(|name| (*name).to_owned())
        .collect::<Vec<_>>();
    AgentService::new(
        journal.clone(),
        provider,
        Arc::new(StaticToolRegistry::builtins(&names).unwrap()),
        executor,
        Arc::new(EventSourcedSessionRepository::new(journal)),
    )
    .with_code_mode(
        Some(Arc::new(ScriptedCells)),
        interface,
        Default::default(),
        vec![interface],
    )
    .with_code_output_release(Arc::new(TestRelease))
}

#[tokio::test]
async fn code_only_recovery_budgets_the_same_tool_free_instructions_sent_to_the_provider() {
    #[derive(Default)]
    struct RecoveryFixture {
        prepared: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl ModelProvider for RecoveryFixture {
        fn route(&self, role: &str) -> Result<ProviderRoute, ModelProviderError> {
            Ok(test_route(role, "recovery"))
        }

        fn continuation_request_with_options(
            &self,
            _: &str,
            request: &ModelRequest,
            _: &ExecutionContext,
            _: &colossus_contracts::WorkflowAgentOptions,
            allow_tool_evidence: bool,
        ) -> Result<Option<colossus_ports::ProviderContinuationRequest>, ModelProviderError>
        {
            assert!(allow_tool_evidence);
            assert!(request.instructions.contains("tools.search"));
            Ok(Some(
                colossus_ports::ProviderContinuationRequest::ToolEvidence,
            ))
        }

        async fn turn(
            &self,
            _: &str,
            request: ModelRequest,
            _: ExecutionContext,
        ) -> Result<ProviderTurn, ModelProviderError> {
            assert!(request.tools.is_empty());
            assert!(request.instructions.contains("[Colossus tool recovery]"));
            assert!(!request.instructions.contains("tools.search"));
            let prepared = self.prepared.lock().unwrap();
            assert_eq!(prepared.len(), 2, "preflight and the actual recovery turn");
            assert!(prepared.iter().all(|text| text == &request.instructions));
            done()
        }
    }

    #[async_trait]
    impl ContextPreparer for RecoveryFixture {
        async fn prepare_tool_evidence(
            &self,
            request: ContextPreparationRequest,
        ) -> Result<PreparedContext, ContextError> {
            assert!(request.tools.is_empty());
            self.prepared
                .lock()
                .unwrap()
                .push(request.instructions.clone());
            FixedContext.prepare(request).await
        }

        async fn prepare(
            &self,
            _: ContextPreparationRequest,
        ) -> Result<PreparedContext, ContextError> {
            panic!("the recovery turn must use evidence-only preparation")
        }
    }

    let fixture = Arc::new(RecoveryFixture::default());
    with_cells(
        fixture.clone(),
        Arc::new(EchoTools),
        &["echo"],
        ToolInterface::CodeOnly,
    )
    .with_context_preparer(fixture)
    .run(
        "primary",
        "base instructions",
        "Recover the saved result",
        1,
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn code_only_uses_the_filtered_catalog_and_commits_only_successful_scratch() {
    let provider = Arc::new(ScriptedProvider::new(vec![
        turn(vec![cell("outer-one", "select")]),
        turn(vec![cell("outer-two", "rollback")]),
        turn(vec![cell("outer-three", "finish")]),
        done(),
    ]));
    let service = with_cells(
        provider.clone(),
        Arc::new(EchoTools),
        &["echo", "goal.show"],
        ToolInterface::CodeOnly,
    );
    let mut observer = RecordingRunObserver::default();
    service
        .run_in_session_with_skills_stream(
            "primary",
            "instructions",
            "test",
            4,
            None,
            &[],
            &mut observer,
        )
        .await
        .unwrap();
    let requests = provider.requests.lock().unwrap();
    assert!(
        requests.iter().all(|request| request.tools.len() == 1
            && request.tools[0].name == colossus_tools::CODE_EXEC)
    );
    assert!(requests.iter().all(|request| {
        request.tools[0].description.contains("echo({text:string})")
            && !request.tools[0].description.contains("goal.show")
    }));
    assert!(
        requests
            .iter()
            .all(|request| request.instructions.contains("return await tools.search"))
    );
    let history = &requests.last().unwrap().messages;
    let outputs = history
        .iter()
        .filter(|message| message.role == ModelMessageRole::Tool)
        .map(|message| message.content.plain_text())
        .collect::<Vec<_>>();
    assert_eq!(outputs.len(), 3);
    assert_eq!(outputs[0], "selected first");
    assert!(outputs[1].contains("code cell execution failed"));
    assert!(!outputs[1].contains("script exception"));
    assert_eq!(
        outputs[2],
        format!("selected {}", "intermediate-first-value".len())
    );
    assert!(
        !serde_json::to_string(history)
            .unwrap()
            .contains("intermediate-first-value")
    );
    let nested = observer
        .events
        .iter()
        .filter(|event| event.code_cell.is_some())
        .collect::<Vec<_>>();
    assert_eq!(nested.len(), 2);
    assert!(
        matches!(&nested[0].event,RunEvent::ToolStarted {call,..} if call.name=="echo" && call.arguments==json!({}))
    );
    assert!(
        matches!(&nested[1].event,RunEvent::ToolCompleted {result,..} if result.output=="success")
    );
    for event in nested {
        let lineage = event.code_cell.as_ref().unwrap();
        assert_eq!(lineage.outer_call_id, "outer-one");
        assert_eq!(lineage.ordinal, 1);
        assert_eq!(lineage.child_tool, "echo");
    }
}

struct DeniedChild {
    calls: AtomicUsize,
    unknown: bool,
}

#[tokio::test]
async fn uncaught_catalog_errors_release_actionable_fixed_hints() {
    let provider = Arc::new(ScriptedProvider::new(vec![
        turn(vec![
            cell("unknown", "unknown_descriptor"),
            cell("invalid", "wrong_arguments"),
            cell("no-request", "no_request_exception"),
            cell("after-child", "after_child_exception"),
        ]),
        done(),
    ]));
    with_cells(
        provider.clone(),
        Arc::new(EchoTools),
        &["echo"],
        ToolInterface::CodeOnly,
    )
    .run("primary", "instructions", "test", 2)
    .await
    .unwrap();
    let requests = provider.requests.lock().unwrap();
    assert!(
        requests[0].tools[0]
            .description
            .contains("return await tools.search")
    );
    let outputs: Vec<_> = requests[1]
        .messages
        .iter()
        .filter(|m| m.role == ModelMessageRole::Tool)
        .map(|m| m.content.plain_text())
        .collect();
    assert_eq!(outputs.len(), 4);
    assert!(outputs[0].contains("last requested tool was unavailable"));
    assert!(outputs[1].contains("last tool request had invalid arguments"));
    assert!(outputs[2].contains("stopped before requesting any tools"));
    assert!(outputs[2].contains("Node.js require, fs, and console.log are unavailable"));
    assert!(outputs[2].contains("await tools.call(name, args); return r.output;"));
    assert!(outputs[3].contains("{output: string, exit_code, images}"));
    assert!(outputs[3].contains("File text is r.output"));
    assert!(outputs[3].contains("explicitly return"));
    assert!(outputs[3].contains("(4 completed)"));
    assert!(outputs.iter().all(|output| !output.contains("unreleased")));
}

#[async_trait]
impl ToolExecutor for DeniedChild {
    async fn execute(
        &self,
        call: ToolCall,
        context: ExecutionContext,
    ) -> Result<ToolResult, ToolError> {
        assert_eq!(context.offered_tools, [call.name.as_str()]);
        assert_eq!(context.code_cell.unwrap().ordinal, 1);
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.unknown {
            Err(ToolError::OutcomeUnknown(
                "private diagnostic sentinel".into(),
            ))
        } else {
            Err(ToolError::Denied("private diagnostic sentinel".into()))
        }
    }
}

#[tokio::test]
async fn denied_and_unknown_children_terminate_a_cell_even_when_the_guest_catches_them() {
    for unknown in [false, true] {
        let provider = Arc::new(ScriptedProvider::new(vec![turn(vec![cell(
            "outer", "catch",
        )])]));
        let executor = Arc::new(DeniedChild {
            calls: AtomicUsize::new(0),
            unknown,
        });
        let service = with_cells(
            provider.clone(),
            executor.clone(),
            &["echo"],
            ToolInterface::Hybrid,
        );
        let error = service
            .run("primary", "instructions", "test", 2)
            .await
            .unwrap_err();
        assert!(!error.to_string().contains("private diagnostic sentinel"));
        let session = service.sessions.list_sessions(1).unwrap().remove(0);
        let messages = service.sessions.list_messages(&session.id).unwrap();
        assert!(messages.iter().all(|entry| {
            !entry
                .message
                .content
                .contains("private diagnostic sentinel")
        }));
        assert!(matches!(
            (unknown, error),
            (true, AgentError::Tool(ToolError::OutcomeUnknown(_)))
                | (false, AgentError::Tool(ToolError::Denied(_)))
        ));
        assert_eq!(executor.calls.load(Ordering::SeqCst), 1);
        let requests = provider.requests.lock().unwrap();
        assert_eq!(requests.len(), 1);
        assert_eq!(
            requests[0]
                .tools
                .iter()
                .map(|tool| tool.name.as_str())
                .collect::<Vec<_>>(),
            ["echo", "code.exec"]
        );
    }
}

#[tokio::test]
async fn strict_plan_captures_one_canonical_nested_plan_and_refuses_duplicate_writes() {
    let provider = Arc::new(ScriptedProvider::new(vec![
        turn(vec![cell("outer-plan", "plan")]),
        done(),
    ]));
    let executor = Arc::new(RecordingPlanTools::canonical());
    let service = with_cells(
        provider,
        executor.clone(),
        &["plan.create", "filesystem.write"],
        ToolInterface::CodeOnly,
    );
    let mut observer = RecordingRunObserver::default();
    let run = service
        .run_plan_in_session_with_skills_stream(
            "primary",
            "plan",
            "implement",
            2,
            None,
            &[],
            &mut observer,
        )
        .await
        .unwrap();
    assert!(run.plan.is_some());
    assert_eq!(executor.calls.lock().unwrap().len(), 1);
    assert!(
        observer.events.iter().any(|event| event.code_cell.is_some()
            && matches!(event.event, RunEvent::PlanWritten { .. }))
    );
}

/// Echo the real owner-bound identifier returned in the tool observation. This
/// exercises lifecycle dispatch through actual provider turns and session settlement.
struct LifecycleProvider {
    cancel: bool,
    requests: Mutex<Vec<ModelRequest>>,
}

#[async_trait]
impl ModelProvider for LifecycleProvider {
    fn route(&self, role: &str) -> Result<ProviderRoute, ModelProviderError> {
        Ok(test_route(role, "lifecycle"))
    }
    async fn turn(
        &self,
        _role: &str,
        request: ModelRequest,
        _context: ExecutionContext,
    ) -> Result<ProviderTurn, ModelProviderError> {
        assert_eq!(request.tools.len(), 1);
        assert_eq!(request.tools[0].name, "code.exec");
        let mut seen = self.requests.lock().unwrap();
        let response = match seen.len() {
            0 => json!({"op":"start","code":"park"}),
            1 => {
                seen.push(request);
                return turn(vec![
                    ProviderEvent::ToolCallRequested {
                        call_id: "cell1".into(),
                        name: "code.exec".into(),
                        arguments: json!({"op":"wait","cell_id":"00000000-0000-0000-0000-000000000000"}),
                    },
                    cell("conflict", "unreleased-conflicting-source"),
                ]);
            }
            2 => {
                // Recover the arguments from the conflict even if the model
                // no longer has the original start response in context.
                let message = request
                    .messages
                    .iter()
                    .find(|message| message.tool_call_id.as_deref() == Some("conflict"))
                    .unwrap();
                let error: Value = serde_json::from_str(&message.content.plain_text()).unwrap();
                let hint = error["data"]["error"]["message"].as_str().unwrap();
                let (_, arguments) = hint.rsplit_once("send ").unwrap();
                let mut recovered: Value = serde_json::from_str(arguments).unwrap();
                assert_eq!(recovered["op"], "wait");
                if self.cancel {
                    recovered["op"] = json!("cancel");
                }
                recovered
            }
            _ => {
                seen.push(request);
                return done();
            }
        };
        let id = format!("cell{}", seen.len());
        seen.push(request);
        turn(vec![ProviderEvent::ToolCallRequested {
            call_id: id,
            name: "code.exec".into(),
            arguments: response,
        }])
    }
}

#[tokio::test]
async fn outstanding_cells_are_owner_bound_and_wait_or_cancel_without_duplicate_dispatch() {
    #[derive(Default)]
    struct WaitRelease(Mutex<Vec<String>>);

    #[async_trait]
    impl colossus_ports::CodeModeOutputRelease for WaitRelease {
        async fn release(
            &self,
            _: &str,
            _: &ExecutionContext,
            identity: colossus_ports::CodeModeReleaseIdentity<'_>,
        ) -> Result<(), ToolError> {
            assert_eq!(identity.outer_call_id, "cell0");
            assert_eq!(identity.delivery_call_id, "cell2");
            self.0.lock().unwrap().push(identity.cell_id.to_owned());
            Ok(())
        }
    }
    for cancel in [true, false] {
        let provider = Arc::new(LifecycleProvider {
            cancel,
            requests: Mutex::new(Vec::new()),
        });
        let release = Arc::new(WaitRelease::default());
        let service = with_cells(
            provider.clone(),
            Arc::new(EchoTools),
            &["echo"],
            ToolInterface::CodeOnly,
        )
        .with_code_output_release(release.clone());
        let mut observer = RecordingRunObserver::default();
        service
            .run_in_session_with_skills_stream(
                "primary",
                "instructions",
                "test",
                4,
                None,
                &[],
                &mut observer,
            )
            .await
            .unwrap();
        let requests = provider.requests.lock().unwrap();
        let outputs = requests[3]
            .messages
            .iter()
            .filter(|m| m.role == ModelMessageRole::Tool)
            .map(|m| m.content.plain_text())
            .collect::<Vec<_>>();
        assert!(outputs[1].contains("no outstanding cell"));
        let started: Value = serde_json::from_str(&outputs[0]).unwrap();
        let id = started["cell_id"].as_str().unwrap();
        assert_eq!(started["status"], "running");
        assert!(!outputs[1].contains(id));
        assert!(outputs[2].contains(id));
        assert!(!outputs[2].contains("unreleased-conflicting-source"));
        let settled: Value = serde_json::from_str(&outputs[3]).unwrap();
        assert_eq!(settled["cell_id"], id);
        assert_eq!(
            settled["status"],
            if cancel { "cancelled" } else { "completed" }
        );
        if !cancel {
            assert_eq!(settled["output"], "polled");
            assert_eq!(
                release.0.lock().unwrap().as_slice(),
                &[settled["cell_id"].as_str().unwrap()]
            );
        } else {
            assert!(release.0.lock().unwrap().is_empty());
        }
        let children = observer
            .events
            .iter()
            .filter_map(|e| e.code_cell.as_ref())
            .collect::<Vec<_>>();
        assert_eq!(children.len(), if cancel { 0 } else { 2 });
        assert!(children.iter().all(|child| child.outer_call_id == "cell0"));
    }
}

#[tokio::test]
async fn code_only_computes_with_no_child_grants_and_rejects_an_unsupported_route() {
    let provider = Arc::new(ScriptedProvider::new(vec![
        turn(vec![cell("one", "pure")]),
        done(),
    ]));
    with_cells(
        provider.clone(),
        Arc::new(EchoTools),
        &[],
        ToolInterface::CodeOnly,
    )
    .run("primary", "instructions", "test", 2)
    .await
    .unwrap();
    assert_eq!(
        provider.requests.lock().unwrap()[0].tools[0].name,
        "code.exec"
    );
    let text = Arc::new(TextOnlyProvider {
        inner: ScriptedProvider::new(vec![]),
    });
    let failure = with_cells(
        text.clone(),
        Arc::new(EchoTools),
        &[],
        ToolInterface::CodeOnly,
    )
    .run("primary", "instructions", "test", 1)
    .await
    .unwrap_err();
    assert!(matches!(failure, AgentError::Configuration(_)));
    assert!(text.inner.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn multiple_cells_share_the_provider_turn_call_budget() {
    let provider = Arc::new(ScriptedProvider::new(vec![
        turn(vec![
            cell("first", "many"),
            cell("second", "many"),
            cell("third", "many"),
        ]),
        done(),
    ]));
    let service = with_cells(
        provider.clone(),
        Arc::new(EchoTools),
        &["echo"],
        ToolInterface::Hybrid,
    );
    service
        .run("primary", "instructions", "test", 2)
        .await
        .unwrap();
    let requests = provider.requests.lock().unwrap();
    let outputs = requests[1]
        .messages
        .iter()
        .filter(|m| m.role == ModelMessageRole::Tool)
        .map(|m| m.content.plain_text())
        .collect::<Vec<_>>();
    assert_eq!(outputs, ["60", "60", "5"]);
}

#[tokio::test]
async fn strict_goal_subagent_and_workflow_cells_consume_their_own_tool_ceilings() {
    let provider = Arc::new(ScriptedProvider::new(vec![
        turn(vec![cell("goal-cell", "catalog")]),
        done(),
        turn(vec![cell("child-cell", "catalog")]),
        done(),
        turn(vec![cell("step-cell", "catalog")]),
        done(),
    ]));
    let service = with_cells(
        provider.clone(),
        Arc::new(EchoTools),
        &["echo", "filesystem.write", "agent.delegate", "goal.show"],
        ToolInterface::CodeOnly,
    );
    for id in ["goal-session", "child-session"] {
        service
            .sessions
            .create_session(id, Some("scoped"), test_actor())
            .unwrap();
    }
    service
        .run_public_goal_iteration_stream_controlled(
            "run-goal",
            "primary",
            "instructions",
            "test",
            2,
            "goal-session",
            "goal-1",
            &[],
            &["code.exec".into(), "goal.show".into(), "echo".into()],
            None,
            None,
            test_actor(),
            &mut RecordingRunObserver::default(),
            &RunControl::default(),
        )
        .await
        .unwrap();
    service
        .run_subagent(
            "child",
            "instructions",
            "task",
            2,
            "child-session",
            "agent-1",
            Some(&["agent.delegate".into(), "echo".into()]),
        )
        .await
        .unwrap();
    service
        .run_workflow_step(
            "workflow_agent",
            "instructions",
            "task",
            2,
            "workflow-1",
            "hash",
            "step-1",
            1,
            &["filesystem.write".into()],
        )
        .await
        .unwrap();
    let requests = provider.requests.lock().unwrap();
    for (index, expected) in [(1, "echo,goal.show"), (3, "echo"), (5, "filesystem.write")] {
        let selected = requests[index]
            .messages
            .iter()
            .find(|m| m.role == ModelMessageRole::Tool)
            .unwrap();
        assert_eq!(selected.content.plain_text(), expected);
        assert_eq!(requests[index].tools.len(), 1);
        assert_eq!(requests[index].tools[0].name, "code.exec");
    }
}

#[tokio::test]
async fn cancellation_during_final_policy_release_prevents_publishing_the_selected_output() {
    let control = RunControl::default();
    let service = with_cells(
        Arc::new(ScriptedProvider::new(vec![turn(vec![cell(
            "cell", "select",
        )])])),
        Arc::new(EchoTools),
        &["echo"],
        ToolInterface::CodeOnly,
    )
    .with_code_output_release(Arc::new(StopOnRelease(control.clone())));
    let mut observer = RecordingRunObserver::default();
    let outcome = service
        .run_in_session_with_skills_stream_controlled(
            "primary",
            "instructions",
            "test",
            1,
            None,
            &[],
            &mut observer,
            &control,
        )
        .await
        .unwrap();
    assert!(matches!(outcome, AgentRunOutcome::Cancelled { .. }));
    let id = service.sessions.list_sessions(1).unwrap().remove(0).id;
    let history = service.sessions.list_messages(&id).unwrap();
    assert!(
        history
            .iter()
            .filter(|m| m.message.role == ModelMessageRole::Tool)
            .all(|m| !m.message.content.contains("selected first"))
    );
}

#[tokio::test]
async fn only_an_explicit_cell_local_image_handle_promotes_a_typed_artifact() {
    use super::image_continuation::{ImageProvider, ReleasedScreenshot};
    let provider = Arc::new(ImageProvider {
        images: true,
        inner: ScriptedProvider::new(vec![
            turn(vec![
                cell("selected", "return_image"),
                cell("ignored", "ignore_image"),
                cell("foreign", "foreign_image"),
            ]),
            done(),
        ]),
    });
    let screenshot = Arc::new(ReleasedScreenshot {
        name: "browser.screenshot",
        size_bytes: 128,
    });
    with_cells(
        provider.clone(),
        screenshot,
        &["browser.screenshot"],
        ToolInterface::CodeOnly,
    )
    .run("primary", "instructions", "test", 2)
    .await
    .unwrap();
    let requests = provider.inner.requests.lock().unwrap();
    let media = requests[1]
        .messages
        .iter()
        .filter(|m| m.role == ModelMessageRole::ToolObservation)
        .collect::<Vec<_>>();
    assert_eq!(media.len(), 1);
    assert_eq!(media[0].tool_call_id.as_deref(), Some("selected"));
    assert_eq!(media[0].content.images().count(), 1);
    assert!(
        requests[1]
            .messages
            .iter()
            .any(|m| m.tool_call_id.as_deref() == Some("foreign")
                && m.content.contains("not released to this cell"))
    );
}

#[tokio::test]
async fn code_only_returns_ordered_browser_and_computer_images_or_rejects_the_whole_selection() {
    use super::image_continuation::{ImageProvider, ReleasedScreenshot};

    struct MixedScreenshots;

    #[async_trait]
    impl ToolExecutor for MixedScreenshots {
        async fn execute(
            &self,
            call: ToolCall,
            context: ExecutionContext,
        ) -> Result<ToolResult, ToolError> {
            let name = match call.name.as_str() {
                "browser.screenshot" => "browser.screenshot",
                "computer.screenshot" => "computer.screenshot",
                _ => panic!("unexpected visual child"),
            };
            ReleasedScreenshot {
                name,
                size_bytes: 128,
            }
            .execute(call, context)
            .await
        }
    }

    let provider = Arc::new(ImageProvider {
        images: true,
        inner: ScriptedProvider::new(vec![
            turn(vec![
                cell("pair", "visual_pair"),
                cell("invalid", "visual_pair_invalid"),
                cell("duplicate", "visual_pair_duplicate"),
            ]),
            done(),
        ]),
    });
    with_cells(
        provider.clone(),
        Arc::new(MixedScreenshots),
        &["browser.screenshot", "computer.screenshot"],
        ToolInterface::CodeOnly,
    )
    .run("primary", "instructions", "compare screenshots", 2)
    .await
    .unwrap();

    let requests = provider.inner.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].tools.len(), 1);
    let media: Vec<_> = requests[1]
        .messages
        .iter()
        .filter(|message| message.role == ModelMessageRole::ToolObservation)
        .collect();
    assert_eq!(media.len(), 1);
    assert_eq!(media[0].tool_call_id.as_deref(), Some("pair"));
    assert_eq!(
        media[0]
            .content
            .images()
            .map(|image| image.file_name.as_str())
            .collect::<Vec<_>>(),
        ["computer-screenshot.png", "browser-screenshot.png"]
    );
    assert!(requests[1].messages.iter().any(|message| {
        message.tool_call_id.as_deref() == Some("duplicate")
            && message
                .content
                .contains("select each image handle only once")
    }));
    assert!(requests[1].messages.iter().any(|message| {
        message.tool_call_id.as_deref() == Some("invalid")
            && message.content.contains("not released to this cell")
    }));
}
