use super::*;
use colossus_ports::{CodeModeBroker, CodeModeExecution, CodeModeOperation, CodeModeOutputRelease};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug)]
struct CodeEvaluator {
    tools: Arc<Tools>,
    operations: Vec<Value>,
    replies: Mutex<Vec<Value>>,
    evaluations: Mutex<Vec<CodeModeExecution>>,
    placed: AtomicBool,
    outcome: CellOutcome,
}

#[derive(Clone, Copy, Debug)]
enum CellOutcome {
    Success,
    Failed,
    ComputeLimit,
}

#[async_trait]
impl CodeModeEvaluator for CodeEvaluator {
    async fn verify_placement(&self) -> Result<(), ToolError> {
        if self.placed.load(Ordering::SeqCst) {
            Ok(())
        } else {
            Err(ToolError::Denied("fixture placement lost".into()))
        }
    }

    async fn evaluate(
        &self,
        execution: &CodeModeExecution,
        source: &str,
        broker: &mut dyn CodeModeBroker,
        _control: &RunControl,
    ) -> Result<String, ToolError> {
        assert_eq!(execution.run_id, "research-fixture");
        assert!(Uuid::parse_str(&execution.cell_id).is_ok());
        assert_eq!(source, "return null;");
        self.evaluations
            .lock()
            .expect("evaluations")
            .push(execution.clone());
        for input in &self.operations {
            let operation: CodeModeOperation =
                serde_json::from_value(input.clone()).expect("test operation");
            let reply = broker
                .request(operation)
                .await
                .unwrap_or_else(|_| json!({"rejected": true}));
            assert!(
                self.tools.calls.lock().expect("calls").is_empty(),
                "no effect during evaluation"
            );
            self.replies.lock().expect("replies").push(reply);
        }
        match self.outcome {
            CellOutcome::Success => Ok("null".into()),
            CellOutcome::Failed => Err(ToolError::Failed("fixture stopped after proposing".into())),
            CellOutcome::ComputeLimit => Err(ToolError::CodeComputeBudgetExceeded),
        }
    }
}

impl CodeEvaluator {
    fn new(tools: Arc<Tools>, operations: Vec<Value>) -> Self {
        Self {
            tools,
            operations,
            replies: Mutex::default(),
            evaluations: Default::default(),
            placed: AtomicBool::new(true),
            outcome: CellOutcome::Success,
        }
    }

    fn evaluations(&self) -> usize {
        self.evaluations.lock().expect("evaluations").len()
    }
}

fn cell_selection() -> ProviderEvent {
    selected(CODE_EXEC, json!({"code": "return null;"}))
}

fn proposal(name: &str, arguments: Value) -> Value {
    json!({"op": "call", "name": name, "arguments": arguments})
}

#[tokio::test]
async fn research_projects_the_provider_catalog_and_defers_code_proposals() {
    for interface in [ToolInterface::Hybrid, ToolInterface::CodeOnly] {
        let tools = tools();
        let model = model(vec![cell_selection()]);
        let scratch = AsyncMutex::new(CodeCellState::default());
        scratch
            .lock()
            .await
            .store("prior".into(), json!(17))
            .expect("store");
        let evaluator = CodeEvaluator::new(
            Arc::clone(&tools),
            vec![
                json!({"op": "search", "query": ""}),
                json!({"op": "describe", "name": "research_mcp_0"}),
                json!({"op": "load", "key": "prior"}),
                json!({"op": "store", "key": "latest", "value": true}),
                proposal("research_mcp_0", json!({"query": "evidence"})),
            ],
        );
        let output = collect_using_profile(
            BTreeMap::from([("fixture".into(), server(&["search_events"], Vec::new()))]),
            Arc::clone(&tools),
            Arc::clone(&model),
            true,
            1,
            Profile {
                interface,
                evaluator: Some(&evaluator),
                scratch: &scratch,
            },
        )
        .await;
        assert_eq!(
            output.status,
            ResearchLaneStatus::Completed,
            "{}",
            output.message
        );
        assert_eq!(output.sources[0].uri, "mcp://fixture/search_events");
        assert_eq!(scratch.lock().await.load("latest").expect("load"), true);
        let requests = model.requests.lock().expect("requests");
        let names = requests[0]
            .tools
            .iter()
            .map(|definition| definition.name.as_str())
            .collect::<Vec<_>>();
        if interface == ToolInterface::Hybrid {
            assert_eq!(names, vec!["research_mcp_0", CODE_EXEC]);
        } else {
            assert_eq!(names, vec![CODE_EXEC]);
        }
        let code_definition = requests[0].tools.last().expect("code tool");
        assert_eq!(code_definition.input_schema["required"], json!(["code"]));
        assert!(
            code_definition.input_schema["properties"]
                .get("op")
                .is_none()
        );
        assert!(!code_definition.description.contains('+'));
        let replies = evaluator.replies.lock().expect("replies");
        let search = replies[0].as_array().expect("search");
        assert_eq!(search.len(), 1);
        assert_eq!(search[0]["name"], "research_mcp_0");
        assert_eq!(replies[1]["input_schema"], tools.advertised[0].input_schema);
        assert_eq!(replies[2], 17);
        assert_eq!(replies[4], json!({"proposed": true}));
        assert_eq!(
            tools.calls.lock().expect("calls")[0]["arguments"],
            json!({"query": "evidence"})
        );
        assert_eq!(*tools.discoveries.lock().expect("discoveries"), 2);
        assert_eq!(
            *tools.lineage.lock().expect("lineage"),
            [Some(CodeCellLineage {
                cell_id: evaluator.evaluations.lock().expect("evaluations")[0]
                    .cell_id
                    .clone(),
                outer_call_id: "research-call".into(),
                ordinal: 1,
                child_tool: "mcp.call".into(),
            })]
        );
    }
}

#[tokio::test]
async fn rejected_code_never_dispatches_an_earlier_proposal_or_commits_scratch() {
    let distinct = proposal("research_mcp_1", json!({"query": "other tool"}));
    for (extra, fail, limit) in [
        (vec![], true, 2),
        (vec![proposal("filesystem.search", json!({}))], false, 2),
        (
            vec![proposal(CODE_EXEC, json!({"code": "return 1;"}))],
            false,
            2,
        ),
        (
            vec![proposal("research_mcp_0", json!({"query": "repeat"}))],
            false,
            2,
        ),
        (
            vec![proposal("research_mcp_1", json!({"query": 17}))],
            false,
            2,
        ),
        (vec![distinct], false, 1),
        (
            vec![proposal(
                "research_mcp_1",
                json!({"query": "x".repeat(64 * 1024)}),
            )],
            false,
            2,
        ),
        (vec![json!({"op": "load", "key": "unused"}); 64], false, 2),
    ] {
        let tools = tools();
        let mut operations = vec![
            json!({"op": "store", "key": "pending", "value": true}),
            proposal("research_mcp_0", json!({"query": "evidence"})),
        ];
        operations.extend(extra);
        let mut evaluator = CodeEvaluator::new(Arc::clone(&tools), operations);
        if fail {
            evaluator.outcome = CellOutcome::Failed;
        }
        let scratch = AsyncMutex::new(CodeCellState::default());
        let output = collect_using_profile(
            BTreeMap::from([("fixture".into(), server(&["*"], Vec::new()))]),
            Arc::clone(&tools),
            model(vec![cell_selection()]),
            true,
            limit,
            Profile {
                interface: ToolInterface::CodeOnly,
                evaluator: Some(&evaluator),
                scratch: &scratch,
            },
        )
        .await;
        assert_eq!(
            output.status,
            ResearchLaneStatus::Failed,
            "{}",
            output.message
        );
        assert_eq!(
            scratch.lock().await.load("pending").expect("load"),
            Value::Null
        );
        assert!(tools.calls.lock().expect("calls").is_empty());
    }
}

#[tokio::test]
async fn hybrid_requires_one_family_and_code_only_rejects_hidden_aliases() {
    let direct = selected("research_mcp_0", json!({"query": "evidence"}));
    for (interface, events, expected) in [
        (
            ToolInterface::Hybrid,
            vec![direct.clone()],
            ResearchLaneStatus::Completed,
        ),
        (
            ToolInterface::Hybrid,
            vec![direct.clone(), cell_selection()],
            ResearchLaneStatus::Failed,
        ),
        (
            ToolInterface::Hybrid,
            vec![cell_selection(), cell_selection()],
            ResearchLaneStatus::Failed,
        ),
        (
            ToolInterface::CodeOnly,
            vec![direct],
            ResearchLaneStatus::Failed,
        ),
        (
            ToolInterface::Direct,
            vec![cell_selection()],
            ResearchLaneStatus::Failed,
        ),
    ] {
        let tools = tools();
        let evaluator = CodeEvaluator::new(Arc::clone(&tools), Vec::new());
        let output = collect_using_profile(
            BTreeMap::from([("fixture".into(), server(&["search_events"], Vec::new()))]),
            Arc::clone(&tools),
            model(events),
            true,
            2,
            Profile {
                interface,
                evaluator: Some(&evaluator),
                scratch: &AsyncMutex::default(),
            },
        )
        .await;
        assert_eq!(output.status, expected, "{}", output.message);
        assert_eq!(evaluator.evaluations(), 0);
        assert_eq!(
            tools.calls.lock().expect("calls").len(),
            usize::from(expected == ResearchLaneStatus::Completed)
        );
    }
}

#[tokio::test]
async fn code_selection_rejects_non_one_shot_envelopes_before_evaluation() {
    for arguments in [
        json!({"op": "start", "code": "return null;"}),
        json!({"op": "wait", "cell_id": "another-cell"}),
        json!({"code": "   "}),
        json!({"code": "🌱".repeat(16_385)}),
    ] {
        let tools = tools();
        let evaluator = CodeEvaluator::new(Arc::clone(&tools), Vec::new());
        let output = collect_using_profile(
            BTreeMap::from([("fixture".into(), server(&["search_events"], Vec::new()))]),
            Arc::clone(&tools),
            model(vec![selected(CODE_EXEC, arguments)]),
            true,
            1,
            Profile {
                interface: ToolInterface::CodeOnly,
                evaluator: Some(&evaluator),
                scratch: &AsyncMutex::default(),
            },
        )
        .await;
        assert_eq!(
            output.status,
            ResearchLaneStatus::Failed,
            "{}",
            output.message
        );
        assert_eq!(evaluator.evaluations(), 0);
        assert!(tools.calls.lock().expect("calls").is_empty());
    }
}

#[tokio::test]
async fn unavailable_code_evaluator_preserves_explicit_projections() {
    let projection = McpResearchToolConfig {
        tool: "search_events".into(),
        title: None,
        arguments: json!({"query": "{query}"}),
    };
    for (projections, expected) in [
        (Vec::new(), ResearchLaneStatus::Failed),
        (vec![projection], ResearchLaneStatus::Completed),
    ] {
        let tools = tools();
        let model = model(vec![selected(
            "research_mcp_0",
            json!({"query": "evidence"}),
        )]);
        let output = collect_using_profile(
            BTreeMap::from([("fixture".into(), server(&["search_events"], projections))]),
            Arc::clone(&tools),
            Arc::clone(&model),
            true,
            1,
            Profile {
                interface: ToolInterface::CodeOnly,
                evaluator: None,
                scratch: &AsyncMutex::default(),
            },
        )
        .await;
        assert_eq!(output.status, expected, "{}", output.message);
        assert!(model.requests.lock().expect("requests").is_empty());
        assert_eq!(
            tools.calls.lock().expect("calls").len(),
            usize::from(expected == ResearchLaneStatus::Completed)
        );
    }
}

#[tokio::test]
async fn code_proposals_keep_live_schema_and_gateway_checks() {
    for (changed_schema, allow, expected) in [
        (false, false, ResearchLaneStatus::Denied),
        (true, true, ResearchLaneStatus::Failed),
    ] {
        let mut tools = tools();
        Arc::get_mut(&mut tools).expect("fixture").change_schema = changed_schema;
        let evaluator = CodeEvaluator::new(
            Arc::clone(&tools),
            vec![proposal("research_mcp_0", json!({"query": "evidence"}))],
        );
        let output = collect_using_profile(
            BTreeMap::from([("fixture".into(), server(&["search_events"], Vec::new()))]),
            Arc::clone(&tools),
            model(vec![cell_selection()]),
            allow,
            1,
            Profile {
                interface: ToolInterface::CodeOnly,
                evaluator: Some(&evaluator),
                scratch: &AsyncMutex::default(),
            },
        )
        .await;
        assert_eq!(output.status, expected, "{}", output.message);
        assert_eq!(evaluator.evaluations(), 1);
        assert_eq!(*tools.discoveries.lock().expect("discoveries"), 2);
        assert!(tools.calls.lock().expect("calls").is_empty());
    }
}

#[tokio::test]
async fn compute_limits_and_denied_release_discard_research_scratch_and_proposals() {
    for (outcome, allow_release, expected) in [
        (CellOutcome::Success, false, "code output was not released"),
        (
            CellOutcome::ComputeLimit,
            false,
            "code output was not released",
        ),
        (
            CellOutcome::ComputeLimit,
            true,
            "reached its compute budget",
        ),
    ] {
        let mut tools = tools();
        Arc::get_mut(&mut tools)
            .expect("fixture")
            .allow_code_release = allow_release;
        let mut evaluator = CodeEvaluator::new(
            Arc::clone(&tools),
            vec![
                json!({"op": "store", "key": "pending", "value": true}),
                proposal("research_mcp_0", json!({"query": "evidence"})),
            ],
        );
        evaluator.outcome = outcome;
        let scratch = AsyncMutex::new(CodeCellState::default());
        let output = collect_using_profile(
            BTreeMap::from([("fixture".into(), server(&["search_events"], Vec::new()))]),
            Arc::clone(&tools),
            model(vec![cell_selection()]),
            true,
            1,
            Profile {
                interface: ToolInterface::CodeOnly,
                evaluator: Some(&evaluator),
                scratch: &scratch,
            },
        )
        .await;
        assert_eq!(output.status, ResearchLaneStatus::Failed);
        assert!(output.message.contains(expected), "{}", output.message);
        assert!(tools.calls.lock().expect("calls").is_empty());
        assert_eq!(scratch.lock().await.load("pending").unwrap(), Value::Null);
    }
}

struct YieldingRelease<'a>(Option<&'a AtomicBool>);

#[async_trait]
impl CodeModeOutputRelease for YieldingRelease<'_> {
    async fn release(
        &self,
        _output: &str,
        _context: &ExecutionContext,
        _identity: colossus_ports::CodeModeReleaseIdentity<'_>,
    ) -> Result<(), ToolError> {
        tokio::task::yield_now().await;
        if let Some(placed) = self.0 {
            placed.store(false, Ordering::SeqCst);
        }
        Ok(())
    }
}

fn outer_cell(call_id: &str) -> ToolCall {
    ToolCall {
        call_id: call_id.into(),
        name: CODE_EXEC.into(),
        arguments: json!({"code": "return null;"}),
    }
}

#[tokio::test]
async fn placement_lost_during_release_discards_scratch_and_proposals() {
    let tools = tools();
    let evaluator = CodeEvaluator::new(
        Arc::clone(&tools),
        vec![
            json!({"op": "store", "key": "pending", "value": true}),
            proposal("research_mcp_0", json!({"query": "evidence"})),
        ],
    );
    let release = YieldingRelease(Some(&evaluator.placed));
    let scratch = AsyncMutex::default();
    let result = code_selection::evaluate(
        &evaluator,
        &release,
        &mcp_research_context(&run()),
        &outer_cell("displaced-cell"),
        &[(1, tools.advertised[0].clone())],
        1,
        &scratch,
    )
    .await;
    assert!(matches!(
        result,
        Err("MCP research code evaluator placement changed")
    ));
    assert_eq!(scratch.lock().await.load("pending").unwrap(), Value::Null);
    assert!(tools.calls.lock().expect("calls").is_empty());
}

#[tokio::test]
async fn overlapping_research_cells_preserve_both_successful_stores() {
    let tools = tools();
    let first = CodeEvaluator::new(
        Arc::clone(&tools),
        vec![json!({"op": "store", "key": "first", "value": 1})],
    );
    let second = CodeEvaluator::new(
        Arc::clone(&tools),
        vec![json!({"op": "store", "key": "second", "value": 2})],
    );
    let release = YieldingRelease(None);
    let scratch = AsyncMutex::default();
    let context = mcp_research_context(&run());
    let candidates = [(1, tools.advertised[0].clone())];
    let first_call = outer_cell("first-cell");
    let second_call = outer_cell("second-cell");
    let (first, second) = tokio::join!(
        code_selection::evaluate(
            &first,
            &release,
            &context,
            &first_call,
            &candidates,
            1,
            &scratch
        ),
        code_selection::evaluate(
            &second,
            &release,
            &context,
            &second_call,
            &candidates,
            1,
            &scratch
        ),
    );
    assert!(first.is_ok());
    assert!(second.is_ok());
    let scratch = scratch.lock().await;
    assert_eq!(scratch.load("first").unwrap(), 1);
    assert_eq!(scratch.load("second").unwrap(), 2);
}
