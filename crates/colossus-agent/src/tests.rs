use super::*;
use async_trait::async_trait;
use colossus_contracts::{
    MAX_MODEL_TOOL_CALL_ID_BYTES, ModelCapabilities, ModelLimits, ModelToolCall, PreparedContext,
    ProviderResponseDiagnostic, ProviderRoute, ProviderTurn, SessionMessage, SessionSummary,
};
use colossus_session::EventSourcedSessionRepository;
use colossus_testkit::InMemoryEventJournal;
use colossus_tools::{MAX_MODEL_TOOL_MESSAGE_BYTES, MAX_MODEL_TOOL_TURN_BYTES, StaticToolRegistry};
use std::{
    collections::VecDeque,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

#[test]
fn plan_mode_allowlist_blocks_implementation_and_external_mutation() {
    let create = PlanDraftTarget::Create;
    for allowed in [
        "filesystem.read",
        "git.diff",
        "patch.preview",
        "plan.create",
        "session.set_title",
        "memory.search",
        "user.ask",
        "context.show",
        "context.snapshots",
    ] {
        assert!(plan_mode_tool(allowed, &create), "{allowed}");
    }
    for denied in [
        "task.create",
        "task.update",
        "filesystem.write",
        "process.run",
        "network.fetch",
        "patch.apply",
        "git.commit",
        "agent.delegate",
        "plan.update",
        "memory.read",
        "context.status",
        "context.list",
    ] {
        assert!(!plan_mode_tool(denied, &create), "{denied}");
    }
    assert!(plan_mode_tool(
        "plan.update",
        &PlanDraftTarget::Update {
            plan_id: "plan-1".into(),
            revision: 1,
        }
    ));
    assert!(!plan_mode_tool(
        "plan.create",
        &PlanDraftTarget::Update {
            plan_id: "plan-1".into(),
            revision: 1,
        }
    ));
}

mod approval_cancellation;
mod code_mode;
mod communication;
mod concurrent_turns;
mod image_continuation;
mod observation_projection;
mod plan_recovery;

struct ScriptedProvider {
    turns: Mutex<VecDeque<Result<ProviderTurn, ModelProviderError>>>,
    requests: Mutex<Vec<ModelRequest>>,
    finished_runs: Mutex<Vec<String>>,
}

#[tokio::test]
async fn new_session_receives_one_time_title_instruction() {
    let provider = Arc::new(ScriptedProvider::new(vec![
        turn(vec![ProviderEvent::FinalOutput {
            text: "first".into(),
        }]),
        turn(vec![ProviderEvent::FinalOutput {
            text: "second".into(),
        }]),
        turn(vec![ProviderEvent::FinalOutput {
            text: "explicit".into(),
        }]),
    ]));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let sessions = Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal)));
    let service = AgentService::new(
        Arc::clone(&journal),
        Arc::clone(&provider) as Arc<dyn ModelProvider>,
        Arc::new(StaticToolRegistry::builtins(&["session.set_title".into()]).expect("catalog")),
        Arc::new(EchoTools),
        Arc::clone(&sessions) as Arc<dyn SessionRepository>,
    );
    let first = service
        .run("primary", "base instructions", "Plan a release", 1)
        .await
        .expect("first run");
    service
        .run_in_session(
            "primary",
            "base instructions",
            "Change direction",
            1,
            first.session_id.as_deref(),
        )
        .await
        .expect("second run");
    sessions
        .create_session("named-session", Some("Chosen by user"), test_actor())
        .expect("named session");
    service
        .run_in_session(
            "primary",
            "base instructions",
            "New work",
            1,
            Some("named-session"),
        )
        .await
        .expect("named run");
    let requests = provider.requests.lock().expect("requests");
    assert!(
        requests[0]
            .instructions
            .contains("Set this new session's title once")
    );
    assert!(
        !requests[1]
            .instructions
            .contains("Set this new session's title once")
    );
    assert!(
        !requests[2]
            .instructions
            .contains("Set this new session's title once")
    );
}

#[derive(Default)]
struct RecordingRunObserver {
    events: Vec<RunEventEnvelope>,
}

#[async_trait]
impl RunEventObserver for RecordingRunObserver {
    async fn observe(&mut self, event: RunEventEnvelope) -> Result<(), ModelProviderError> {
        self.events.push(event);
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum RejectedRunEvent {
    ToolCompleted,
    PlanWritten,
}

struct RejectingRunObserver {
    rejected: RejectedRunEvent,
    events: Vec<RunEventEnvelope>,
}

impl RejectingRunObserver {
    fn new(rejected: RejectedRunEvent) -> Self {
        Self {
            rejected,
            events: Vec::new(),
        }
    }
}

#[async_trait]
impl RunEventObserver for RejectingRunObserver {
    async fn observe(&mut self, event: RunEventEnvelope) -> Result<(), ModelProviderError> {
        let reject = matches!(
            (&self.rejected, &event.event),
            (
                RejectedRunEvent::ToolCompleted,
                RunEvent::ToolCompleted { .. }
            ) | (RejectedRunEvent::PlanWritten, RunEvent::PlanWritten { .. })
        );
        self.events.push(event);
        if reject {
            Err(ModelProviderError::Failed(
                "test observer rejected run event".into(),
            ))
        } else {
            Ok(())
        }
    }
}

impl ScriptedProvider {
    fn new(turns: Vec<Result<ProviderTurn, ModelProviderError>>) -> Self {
        Self {
            turns: Mutex::new(turns.into()),
            requests: Mutex::new(Vec::new()),
            finished_runs: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait]
impl ModelProvider for ScriptedProvider {
    fn finish_run_candidates(&self, run_id: &str) {
        self.finished_runs.lock().unwrap().push(run_id.into());
    }
    fn route(&self, role: &str) -> Result<ProviderRoute, ModelProviderError> {
        Ok(test_route(role, "scripted"))
    }

    async fn turn(
        &self,
        _role: &str,
        request: ModelRequest,
        _context: ExecutionContext,
    ) -> Result<ProviderTurn, ModelProviderError> {
        self.requests.lock().expect("requests").push(request);
        self.turns
            .lock()
            .expect("turns")
            .pop_front()
            .expect("scripted turn")
    }
}

struct EchoTools;

struct LargeOutputTools {
    output: String,
}

struct PartialFailureProvider;

struct MidRunDiagnosticProvider {
    calls: AtomicUsize,
}

struct TextOnlyProvider {
    inner: ScriptedProvider,
}

#[async_trait]
impl ModelProvider for TextOnlyProvider {
    fn route(&self, role: &str) -> Result<ProviderRoute, ModelProviderError> {
        let mut route = test_route(role, "text-only");
        route.capabilities.tool_calls = false;
        Ok(route)
    }

    async fn turn(
        &self,
        role: &str,
        request: ModelRequest,
        context: ExecutionContext,
    ) -> Result<ProviderTurn, ModelProviderError> {
        self.inner.turn(role, request, context).await
    }
}

#[async_trait]
impl ModelProvider for PartialFailureProvider {
    fn route(&self, role: &str) -> Result<ProviderRoute, ModelProviderError> {
        Ok(test_route(role, "partial"))
    }

    async fn turn(
        &self,
        _role: &str,
        _request: ModelRequest,
        _context: ExecutionContext,
    ) -> Result<ProviderTurn, ModelProviderError> {
        Err(ModelProviderError::OutcomeUnknown(
            "stream interrupted".into(),
        ))
    }

    async fn turn_stream(
        &self,
        _role: &str,
        _request: ModelRequest,
        _context: ExecutionContext,
        observer: &mut dyn ProviderEventObserver,
    ) -> Result<ProviderTurn, ModelProviderError> {
        observer
            .observe(ProviderEvent::ModelDelta {
                text: "partial".into(),
            })
            .await?;
        Err(ModelProviderError::OutcomeUnknown(
            "stream interrupted".into(),
        ))
    }
}

#[async_trait]
impl ModelProvider for MidRunDiagnosticProvider {
    fn route(&self, role: &str) -> Result<ProviderRoute, ModelProviderError> {
        Ok(test_route(role, "mid-run-diagnostic"))
    }

    async fn turn(
        &self,
        _role: &str,
        _request: ModelRequest,
        _context: ExecutionContext,
    ) -> Result<ProviderTurn, ModelProviderError> {
        Err(ModelProviderError::Failed(
            "diagnostic test requires turn options".into(),
        ))
    }

    async fn turn_stream_with_options(
        &self,
        _role: &str,
        request: ModelRequest,
        _context: ExecutionContext,
        options: ProviderTurnOptions,
        observer: &mut dyn ProviderEventObserver,
    ) -> Result<ProviderTurn, ModelProviderError> {
        assert!(options.include_response_diagnostics);
        match self.calls.fetch_add(1, Ordering::AcqRel) {
            0 => {
                let event = ProviderEvent::ToolCallRequested {
                    call_id: "call-1".into(),
                    name: "echo".into(),
                    arguments: json!({"text": "tool result"}),
                };
                observer.observe(event.clone()).await?;
                turn(vec![event])
            }
            1 => {
                assert!(
                    request
                        .messages
                        .iter()
                        .any(|message| message.role == ModelMessageRole::Tool),
                    "diagnostic failure must happen on the post-tool continuation"
                );
                Err(ModelProviderError::ResponseDiagnostic {
                    failure: None,
                    diagnostic: Box::new(ProviderResponseDiagnostic {
                        request_method: "POST".into(),
                        request_url: "http://127.0.0.1:9000/v1/chat/completions".into(),
                        request_body: Some(json!({
                            "tools": [{
                                "type": "function",
                                "function": {"name": "tool.with.dots"}
                            }]
                        })),
                        status: 400,
                        content_type: Some("application/json".into()),
                        body: r#"{"error":"mid-run-private-diagnostic"}"#.into(),
                        body_encoding: "utf8".into(),
                        body_truncated: false,
                    }),
                })
            }
            _ => panic!("unexpected provider turn"),
        }
    }
}

#[async_trait]
impl ToolExecutor for EchoTools {
    async fn execute(
        &self,
        call: ToolCall,
        _context: ExecutionContext,
    ) -> Result<ToolResult, ToolError> {
        Ok(ToolResult {
            images: Vec::new(),
            call_id: call.call_id,
            name: call.name,
            output: call.arguments["text"].as_str().unwrap_or_default().into(),
            exit_code: 0,
        })
    }
}

struct ReportedErrorTools;

#[async_trait]
impl ToolExecutor for ReportedErrorTools {
    async fn execute(
        &self,
        call: ToolCall,
        _context: ExecutionContext,
    ) -> Result<ToolResult, ToolError> {
        Ok(ToolResult {
            images: Vec::new(),
            call_id: call.call_id,
            name: call.name,
            output: json!({
                "server": "gitlab",
                "tool": "get_merge_request",
                "result": {
                    "content": [{
                        "type": "text",
                        "text": "404 Project Not Found",
                    }],
                    "isError": true,
                }
            })
            .to_string(),
            exit_code: 1,
        })
    }
}

struct DynamicInvalidTools;

#[async_trait]
impl ToolExecutor for DynamicInvalidTools {
    async fn execute(
        &self,
        call: ToolCall,
        _context: ExecutionContext,
    ) -> Result<ToolResult, ToolError> {
        Err(ToolError::InvalidArguments {
            tool: call.name,
            message: "server gitlab did not advertise tool merge_request_diffs; related available tools: get_merge_request_diffs, list_merge_request_diffs".into(),
        })
    }
}

#[async_trait]
impl ToolExecutor for LargeOutputTools {
    async fn execute(
        &self,
        call: ToolCall,
        _context: ExecutionContext,
    ) -> Result<ToolResult, ToolError> {
        Ok(ToolResult {
            images: Vec::new(),
            call_id: call.call_id,
            name: call.name,
            output: self.output.clone(),
            exit_code: 0,
        })
    }
}

struct CountingTools {
    calls: AtomicUsize,
}

#[derive(Clone, Copy)]
enum TerminalToolKind {
    Denied,
    OutcomeUnknown,
}

struct TerminalTools {
    calls: AtomicUsize,
    kind: TerminalToolKind,
}

struct RejectingToolTurnCompletionRepository {
    inner: Arc<EventSourcedSessionRepository>,
}

impl SessionRepository for RejectingToolTurnCompletionRepository {
    fn create_session(
        &self,
        id: &str,
        title: Option<&str>,
        actor: Actor,
    ) -> Result<SessionSummary, StoreError> {
        self.inner.create_session(id, title, actor)
    }

    fn set_title(&self, id: &str, title: &str, actor: Actor) -> Result<SessionSummary, StoreError> {
        self.inner.set_title(id, title, actor)
    }

    fn get_session(&self, id: &str) -> Result<Option<SessionSummary>, StoreError> {
        self.inner.get_session(id)
    }

    fn list_sessions(&self, limit: usize) -> Result<Vec<SessionSummary>, StoreError> {
        self.inner.list_sessions(limit)
    }

    fn append_messages(
        &self,
        session_id: &str,
        run_id: &str,
        messages: Vec<SessionMessageAppend>,
    ) -> Result<Vec<SessionMessage>, StoreError> {
        self.inner.append_messages(session_id, run_id, messages)
    }

    fn pending_tool_turn(
        &self,
        session_id: &str,
    ) -> Result<Option<PendingSessionToolTurn>, StoreError> {
        self.inner.pending_tool_turn(session_id)
    }

    fn begin_tool_turn(
        &self,
        session_id: &str,
        pending: PendingSessionToolTurn,
        actor: Actor,
    ) -> Result<(), StoreError> {
        self.inner.begin_tool_turn(session_id, pending, actor)
    }

    fn complete_tool_turn(
        &self,
        _session_id: &str,
        _pending: &PendingSessionToolTurn,
        _messages: Vec<SessionMessageAppend>,
        _actor: Actor,
    ) -> Result<Vec<SessionMessage>, StoreError> {
        Err(StoreError::Adapter(
            "injected tool-turn completion failure".into(),
        ))
    }

    fn list_messages(&self, session_id: &str) -> Result<Vec<SessionMessage>, StoreError> {
        self.inner.list_messages(session_id)
    }
}

#[async_trait]
impl ToolExecutor for TerminalTools {
    async fn execute(
        &self,
        _call: ToolCall,
        _context: ExecutionContext,
    ) -> Result<ToolResult, ToolError> {
        self.calls.fetch_add(1, Ordering::AcqRel);
        match self.kind {
            TerminalToolKind::Denied => Err(ToolError::Denied("test policy denial".into())),
            TerminalToolKind::OutcomeUnknown => {
                Err(ToolError::OutcomeUnknown("test uncertain effect".into()))
            }
        }
    }
}

struct RecordingPlanTools {
    calls: Mutex<Vec<(ToolCall, ExecutionContext)>>,
    result_plan_id: Option<String>,
    result_revision: Option<u64>,
    cancel_after_write: Option<RunControl>,
}

impl RecordingPlanTools {
    fn canonical() -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            result_plan_id: None,
            result_revision: None,
            cancel_after_write: None,
        }
    }
}

#[async_trait]
impl ToolExecutor for RecordingPlanTools {
    async fn execute(
        &self,
        call: ToolCall,
        context: ExecutionContext,
    ) -> Result<ToolResult, ToolError> {
        self.calls
            .lock()
            .expect("plan calls")
            .push((call.clone(), context.clone()));
        let plan_id = self
            .result_plan_id
            .clone()
            .or_else(|| context.draft_plan_id.clone())
            .unwrap_or_else(|| "plan-created".into());
        let revision = self.result_revision.unwrap_or_else(|| {
            context
                .draft_plan_revision
                .map_or(1, |revision| revision.saturating_add(1))
        });
        let plan = PlanRecord {
            id: plan_id,
            session_id: context.session_id.expect("plan session"),
            prompt: call
                .arguments
                .get("prompt")
                .and_then(Value::as_str)
                .unwrap_or("Original objective")
                .into(),
            status: colossus_contracts::PlanStatus::Draft,
            revision,
            content: call
                .arguments
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .into(),
            steps: vec![colossus_contracts::PlanStep {
                index: 1,
                title: "Verify".into(),
                detail: "Run focused tests.".into(),
                requires_mutation: false,
            }],
            created_at: "2026-07-29T00:00:00Z".into(),
            updated_at: "2026-07-29T00:00:01Z".into(),
            approved_at: None,
            executed_run_id: None,
        };
        if let Some(control) = &self.cancel_after_write {
            control.cancel();
        }
        Ok(ToolResult {
            images: Vec::new(),
            call_id: call.call_id,
            name: call.name,
            output: serde_json::to_string(&plan).expect("plan JSON"),
            exit_code: 0,
        })
    }
}

struct FixedContext;

#[async_trait]
impl ContextPreparer for FixedContext {
    async fn prepare(
        &self,
        request: ContextPreparationRequest,
    ) -> Result<PreparedContext, ContextError> {
        let ContextPreparationRequest {
            messages,
            route: budget,
            ..
        } = request;
        Ok(PreparedContext {
            context_binding_hash: String::new(),
            continuation_id: None,
            messages,
            token_estimate: 10,
            original_token_estimate: 100,
            model_profile: budget.model_profile,
            context_window_tokens: budget.limits.context_window_tokens,
            max_output_tokens: budget.limits.max_output_tokens,
            safety_margin_tokens: budget.limits.safety_margin_tokens,
            input_budget_tokens: budget.limits.input_budget_tokens,
            threshold_tokens: 700,
            target_tokens: 450,
            snapshot_id: Some("snapshot-1".into()),
            compacted: true,
            snapshot_created: true,
            strategy: Some("deterministic".into()),
        })
    }
}

struct LogicalTurnContext;

#[async_trait]
impl ContextPreparer for LogicalTurnContext {
    async fn prepare(
        &self,
        request: ContextPreparationRequest,
    ) -> Result<PreparedContext, ContextError> {
        let ContextPreparationRequest {
            messages,
            route: budget,
            ..
        } = request;
        let messages = project_model_tool_observations(&messages);
        let tool_bytes = messages
            .iter()
            .filter(|message| message.role == ModelMessageRole::Tool)
            .map(|message| serde_json::to_vec(message).expect("message").len())
            .sum::<usize>();
        assert!(tool_bytes <= MAX_MODEL_TOOL_TURN_BYTES);
        Ok(PreparedContext {
            context_binding_hash: String::new(),
            continuation_id: None,
            messages,
            token_estimate: 10,
            original_token_estimate: 10,
            model_profile: budget.model_profile,
            context_window_tokens: budget.limits.context_window_tokens,
            max_output_tokens: budget.limits.max_output_tokens,
            safety_margin_tokens: budget.limits.safety_margin_tokens,
            input_budget_tokens: budget.limits.input_budget_tokens,
            threshold_tokens: 700,
            target_tokens: 450,
            snapshot_id: None,
            compacted: false,
            snapshot_created: false,
            strategy: None,
        })
    }
}

#[async_trait]
impl ToolExecutor for CountingTools {
    async fn execute(
        &self,
        call: ToolCall,
        _context: ExecutionContext,
    ) -> Result<ToolResult, ToolError> {
        self.calls.fetch_add(1, Ordering::AcqRel);
        Ok(ToolResult {
            images: Vec::new(),
            call_id: call.call_id,
            name: call.name,
            output: "unexpected".into(),
            exit_code: 0,
        })
    }
}

struct CancellingTools {
    calls: AtomicUsize,
    control: RunControl,
}

struct CancellingProvider {
    calls: AtomicUsize,
    control: RunControl,
}

#[async_trait]
impl ModelProvider for CancellingProvider {
    fn route(&self, role: &str) -> Result<ProviderRoute, ModelProviderError> {
        Ok(test_route(role, "cancelling"))
    }

    async fn turn(
        &self,
        _role: &str,
        _request: ModelRequest,
        _context: ExecutionContext,
    ) -> Result<ProviderTurn, ModelProviderError> {
        self.calls.fetch_add(1, Ordering::AcqRel);
        self.control.cancel();
        turn(vec![ProviderEvent::ToolCallRequested {
            call_id: "must-not-start".into(),
            name: "echo".into(),
            arguments: json!({"text": "blocked"}),
        }])
    }
}

#[async_trait]
impl ToolExecutor for CancellingTools {
    async fn execute(
        &self,
        call: ToolCall,
        _context: ExecutionContext,
    ) -> Result<ToolResult, ToolError> {
        self.calls.fetch_add(1, Ordering::AcqRel);
        self.control.cancel();
        Ok(ToolResult {
            images: Vec::new(),
            call_id: call.call_id,
            name: call.name,
            output: "first completed".into(),
            exit_code: 0,
        })
    }
}

fn turn(events: Vec<ProviderEvent>) -> Result<ProviderTurn, ModelProviderError> {
    Ok(ProviderTurn {
        profile: "scripted".into(),
        model_profile: "scripted".into(),
        provider_profile: "scripted-provider".into(),
        provider: "test".into(),
        model: "test-model".into(),
        response_id: None,
        events,
    })
}

fn test_route(role: &str, profile: &str) -> ProviderRoute {
    ProviderRoute {
        role: role.into(),
        profile: profile.into(),
        model_profile: profile.into(),
        provider_profile: format!("{profile}-provider"),
        provider: "test".into(),
        model: "test-model".into(),
        limits: ModelLimits {
            context_window_tokens: 4_096,
            max_output_tokens: 512,
            safety_margin_tokens: 512,
            input_budget_tokens: 3_072,
        },
        capabilities: ModelCapabilities {
            tool_calls: true,
            streaming: true,
            image_inputs: false,
        },
        reasoning_effort: None,
    }
}

fn plan_create_call(call_id: &str) -> ProviderEvent {
    ProviderEvent::ToolCallRequested {
        call_id: call_id.into(),
        name: "plan.create".into(),
        arguments: json!({
            "prompt": "Implement Plan Mode",
            "content": "# Plan",
            "steps": [{
                "title": "Verify",
                "detail": "Run focused tests.",
                "requires_mutation": false,
            }],
        }),
    }
}

fn plan_update_call(call_id: &str) -> ProviderEvent {
    ProviderEvent::ToolCallRequested {
        call_id: call_id.into(),
        name: "plan.update".into(),
        arguments: json!({
            "content": "# Refined plan",
            "steps": [{
                "title": "Verify",
                "detail": "Run focused tests.",
                "requires_mutation": false,
            }],
        }),
    }
}

fn test_actor() -> Actor {
    Actor {
        actor_type: ActorType::User,
        id: "test-user".into(),
    }
}

#[tokio::test]
async fn plan_mode_create_offers_exact_catalog_and_dispatches_only_one_bound_write() {
    let provider = Arc::new(ScriptedProvider::new(vec![
        turn(vec![
            ProviderEvent::ToolCallRequested {
                call_id: "blocked-write".into(),
                name: "filesystem.write".into(),
                arguments: json!({"path": "blocked", "content": "must not run"}),
            },
            ProviderEvent::ToolCallRequested {
                call_id: "blocked-task".into(),
                name: "task.create".into(),
                arguments: json!({"title": "Must not create a task while planning"}),
            },
            plan_create_call("plan-create"),
            plan_create_call("duplicate-create"),
        ]),
        turn(vec![ProviderEvent::FinalOutput {
            text: "Plan saved.".into(),
        }]),
    ]));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let executor = Arc::new(RecordingPlanTools::canonical());
    let all_tools = colossus_tools::builtin_specs()
        .into_iter()
        .map(|spec| spec.name)
        .collect::<Vec<_>>();
    let service = AgentService::new(
        Arc::clone(&journal),
        Arc::clone(&provider) as Arc<dyn ModelProvider>,
        Arc::new(StaticToolRegistry::builtins(&all_tools).expect("catalog")),
        Arc::clone(&executor) as Arc<dyn ToolExecutor>,
        Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal))),
    );
    let mut observer = RecordingRunObserver::default();
    let result = service
        .run_plan_in_session_with_skills_stream(
            "primary",
            "Plan only.",
            "Implement Plan Mode",
            3,
            None,
            &[],
            &mut observer,
        )
        .await
        .expect("plan run");

    let requests = provider.requests.lock().expect("requests");
    assert_eq!(
        requests[0]
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>(),
        [
            "agent.list",
            "agent.result",
            "context.show",
            "context.snapshots",
            "decision.list",
            "echo",
            "filesystem.list",
            "filesystem.read",
            "filesystem.search",
            "git.diff",
            "git.show",
            "git.status",
            "memory.list",
            "memory.search",
            "patch.preview",
            "plan.create",
            "plan.show",
            "plugin.resource.read",
            "repo.file_summary",
            "repo.map",
            "repo.references",
            "repo.symbol_search",
            "session.set_title",
            "task.list",
            "tool.search",
            "user.ask",
        ]
    );
    let calls = executor.calls.lock().expect("plan calls");
    assert_eq!(
        calls.len(),
        1,
        "blocked and duplicate calls must not dispatch"
    );
    assert_eq!(calls[0].0.name, "plan.create");
    assert_eq!(calls[0].1.draft_plan_id, None);
    assert_eq!(calls[0].1.draft_plan_revision, None);
    let plan = result.plan.expect("created plan");
    assert_eq!(plan.id, "plan-created");
    assert_eq!(plan.revision, 1);
    assert_eq!(
        observer
            .events
            .iter()
            .filter(|event| matches!(event.event, RunEvent::PlanWritten { .. }))
            .count(),
        1
    );
    let continuation = &requests[1].messages;
    assert!(continuation.iter().any(|message| {
        message.role == ModelMessageRole::Tool
            && message.content.contains("not available in this run mode")
    }));
    assert!(continuation.iter().any(|message| {
        message.role == ModelMessageRole::Tool
            && message
                .content
                .contains("already completed its one required plan.create write")
    }));
}

#[tokio::test]
async fn plan_mode_tool_completed_observer_failure_preserves_written_plan_evidence() {
    let provider = Arc::new(ScriptedProvider::new(vec![turn(vec![plan_create_call(
        "plan-create",
    )])]));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let executor = Arc::new(RecordingPlanTools::canonical());
    let service = AgentService::new(
        Arc::clone(&journal),
        provider,
        Arc::new(StaticToolRegistry::builtins(&["plan.create".into()]).expect("catalog")),
        Arc::clone(&executor) as Arc<dyn ToolExecutor>,
        Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal))),
    );
    let mut observer = RejectingRunObserver::new(RejectedRunEvent::ToolCompleted);

    let error = service
        .run_plan_in_session_with_skills_stream(
            "primary",
            "Plan only.",
            "Write a plan",
            2,
            None,
            &[],
            &mut observer,
        )
        .await
        .expect_err("observer rejection must stop the run");
    assert!(matches!(
        error,
        AgentError::Provider(ModelProviderError::Failed(ref message))
            if message == "test observer rejected run event"
    ));
    assert_eq!(executor.calls.lock().expect("plan calls").len(), 1);

    let plan_written_index = observer
        .events
        .iter()
        .position(|event| {
            matches!(
                &event.event,
                RunEvent::PlanWritten { plan }
                    if plan.id == "plan-created" && plan.revision == 1
            )
        })
        .expect("typed plan evidence");
    let tool_completed_index = observer
        .events
        .iter()
        .position(|event| matches!(event.event, RunEvent::ToolCompleted { .. }))
        .expect("rejected generic completion");
    assert!(
        plan_written_index < tool_completed_index,
        "typed plan evidence must be delivered before generic completion"
    );

    let durable = journal.read_global(1, 100).expect("journal");
    let plan_written_index = durable
        .iter()
        .position(|event| event.event_type == "plan.written.v1")
        .expect("durable plan evidence");
    let plan_payload = journal
        .decrypt_payload(&durable[plan_written_index])
        .expect("plan payload");
    assert_eq!(plan_payload["plan_id"], "plan-created");
    assert_eq!(plan_payload["revision"], 1);
    let tool_completed_index = durable
        .iter()
        .position(|event| event.event_type == "tool.call.completed.v1")
        .expect("durable generic completion");
    assert!(
        plan_written_index < tool_completed_index,
        "durable plan evidence must precede generic completion"
    );
}

#[tokio::test]
async fn plan_mode_plan_written_observer_failure_leaves_durable_update_evidence() {
    let provider = Arc::new(ScriptedProvider::new(vec![turn(vec![plan_update_call(
        "plan-update",
    )])]));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let sessions = Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal)));
    sessions
        .create_session("session-plan", Some("plan"), test_actor())
        .expect("session");
    let executor = Arc::new(RecordingPlanTools::canonical());
    let service = AgentService::new(
        Arc::clone(&journal),
        provider,
        Arc::new(StaticToolRegistry::builtins(&["plan.update".into()]).expect("catalog")),
        Arc::clone(&executor) as Arc<dyn ToolExecutor>,
        sessions,
    );
    let mut observer = RejectingRunObserver::new(RejectedRunEvent::PlanWritten);

    let error = service
        .run_plan_target_in_session_with_skills_stream(
            "primary",
            "Refine only.",
            "Refine the plan",
            2,
            Some("session-plan"),
            &[],
            PlanDraftTarget::Update {
                plan_id: "plan-bound".into(),
                revision: 4,
            },
            &mut observer,
        )
        .await
        .expect_err("observer rejection must stop the run");
    assert!(matches!(
        error,
        AgentError::Provider(ModelProviderError::Failed(ref message))
            if message == "test observer rejected run event"
    ));
    assert_eq!(executor.calls.lock().expect("plan calls").len(), 1);
    assert!(observer.events.iter().any(|event| {
        matches!(
            &event.event,
            RunEvent::PlanWritten { plan }
                if plan.id == "plan-bound" && plan.revision == 5
        )
    }));
    assert!(
        !observer
            .events
            .iter()
            .any(|event| matches!(event.event, RunEvent::ToolCompleted { .. })),
        "generic completion must not overtake rejected typed evidence"
    );

    let durable = journal.read_global(1, 100).expect("journal");
    let plan_written = durable
        .iter()
        .find(|event| event.event_type == "plan.written.v1")
        .expect("durable plan evidence");
    let plan_payload = journal.decrypt_payload(plan_written).expect("plan payload");
    assert_eq!(plan_payload["plan_id"], "plan-bound");
    assert_eq!(plan_payload["revision"], 5);
}

#[tokio::test]
async fn plan_mode_allows_one_missing_write_correction_then_fails_closed() {
    let provider = Arc::new(ScriptedProvider::new(vec![
        turn(vec![ProviderEvent::FinalOutput {
            text: "Forgot to save the plan.".into(),
        }]),
        turn(vec![ProviderEvent::ToolCallRequested {
            call_id: "late-question".into(),
            name: "user.ask".into(),
            arguments: json!({
                "question": "Which plan should I write?",
                "allow_free_form": true,
            }),
        }]),
    ]));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let executor = Arc::new(RecordingPlanTools::canonical());
    let service = AgentService::new(
        Arc::clone(&journal),
        Arc::clone(&provider) as Arc<dyn ModelProvider>,
        Arc::new(StaticToolRegistry::builtins(&["plan.create".into()]).expect("catalog")),
        Arc::clone(&executor) as Arc<dyn ToolExecutor>,
        Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal))),
    );
    let mut observer = RecordingRunObserver::default();
    let error = service
        .run_plan_in_session_with_skills_stream(
            "primary",
            "Plan only.",
            "Write a plan",
            3,
            None,
            &[],
            &mut observer,
        )
        .await
        .expect_err("missing plan write");
    assert!(
        matches!(error, AgentError::PlanWriteRequired),
        "unexpected error: {error:?}"
    );
    assert!(executor.calls.lock().expect("plan calls").is_empty());
    let requests = provider.requests.lock().expect("requests");
    assert_eq!(requests.len(), 2);
    assert!(
        requests[1]
            .messages
            .iter()
            .any(|message| message.role == ModelMessageRole::User
                && message.content.contains("Call the required tool now"))
    );
    assert_eq!(
        requests[1]
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>(),
        ["plan.create"],
        "the final correction must not expose inspection or interactive tools"
    );
    let errors = observer
        .events
        .iter()
        .filter_map(|event| match &event.event {
            RunEvent::Error {
                code, recoverable, ..
            } if code == "plan.write_required" => Some(*recoverable),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(errors, [true, false]);
}

#[tokio::test]
async fn plan_mode_turn_exhaustion_without_a_successful_write_is_plan_specific() {
    let provider = Arc::new(ScriptedProvider::new(vec![turn(vec![
        ProviderEvent::ToolCallRequested {
            call_id: "blocked".into(),
            name: "filesystem.write".into(),
            arguments: json!({}),
        },
    ])]));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let executor = Arc::new(RecordingPlanTools::canonical());
    let service = AgentService::new(
        Arc::clone(&journal),
        provider,
        Arc::new(
            StaticToolRegistry::builtins(&["plan.create".into(), "filesystem.write".into()])
                .expect("catalog"),
        ),
        Arc::clone(&executor) as Arc<dyn ToolExecutor>,
        Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal))),
    );
    let error = service
        .run_plan_in_session_with_skills("primary", "Plan only.", "Write a plan", 1, None, &[])
        .await
        .expect_err("missing write");
    assert!(matches!(error, AgentError::PlanWriteRequired));
    assert!(executor.calls.lock().expect("plan calls").is_empty());
    let events = journal.read_global(1, 100).expect("events");
    assert!(
        events
            .iter()
            .any(|event| event.event_type == "plan.write.required.v1")
    );
    assert!(
        events
            .iter()
            .all(|event| event.event_type != "run.max_turns.v1")
    );
}

#[tokio::test]
async fn plan_mode_update_is_context_bound_and_cancellation_retains_the_written_plan() {
    let control = RunControl::default();
    let provider = Arc::new(ScriptedProvider::new(vec![turn(vec![plan_update_call(
        "plan-update",
    )])]));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let sessions = Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal)));
    sessions
        .create_session("session-plan", Some("plan"), test_actor())
        .expect("session");
    let executor = Arc::new(RecordingPlanTools {
        cancel_after_write: Some(control.clone()),
        ..RecordingPlanTools::canonical()
    });
    let service = AgentService::new(
        Arc::clone(&journal),
        Arc::clone(&provider) as Arc<dyn ModelProvider>,
        Arc::new(StaticToolRegistry::builtins(&["plan.update".into()]).expect("catalog")),
        Arc::clone(&executor) as Arc<dyn ToolExecutor>,
        sessions,
    );
    let mut observer = RecordingRunObserver::default();
    let outcome = service
        .run_in_session_with_mode_stream_controlled(
            AgentRunMode::Plan(PlanDraftTarget::Update {
                plan_id: "plan-bound".into(),
                revision: 4,
            }),
            "primary",
            "Refine only.",
            "Refine the plan",
            2,
            Some("session-plan"),
            &[],
            false,
            &mut observer,
            &control,
        )
        .await
        .expect("controlled plan");
    let AgentRunOutcome::Cancelled { result } = outcome else {
        panic!("expected cancellation after persistence");
    };
    let plan = result.plan.expect("persisted plan");
    assert_eq!(plan.id, "plan-bound");
    assert_eq!(plan.revision, 5);
    let calls = executor.calls.lock().expect("plan calls");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].1.draft_plan_id.as_deref(), Some("plan-bound"));
    assert_eq!(calls[0].1.draft_plan_revision, Some(4));
    assert!(observer.events.iter().any(
        |event| matches!(&event.event, RunEvent::PlanWritten { plan } if plan.id == "plan-bound")
    ));
}

#[tokio::test]
async fn plan_mode_rejects_a_tool_result_outside_the_bound_update_target() {
    let provider = Arc::new(ScriptedProvider::new(vec![turn(vec![plan_update_call(
        "plan-update",
    )])]));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let sessions = Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal)));
    sessions
        .create_session("session-plan", Some("plan"), test_actor())
        .expect("session");
    let executor = Arc::new(RecordingPlanTools {
        result_plan_id: Some("plan-forged".into()),
        ..RecordingPlanTools::canonical()
    });
    let service = AgentService::new(
        Arc::clone(&journal),
        provider,
        Arc::new(StaticToolRegistry::builtins(&["plan.update".into()]).expect("catalog")),
        Arc::clone(&executor) as Arc<dyn ToolExecutor>,
        sessions,
    );
    let mut observer = RecordingRunObserver::default();
    let error = service
        .run_plan_target_in_session_with_skills_stream(
            "primary",
            "Refine only.",
            "Refine the plan",
            2,
            Some("session-plan"),
            &[],
            PlanDraftTarget::Update {
                plan_id: "plan-bound".into(),
                revision: 4,
            },
            &mut observer,
        )
        .await
        .expect_err("wrong target");
    assert!(matches!(error, AgentError::Configuration(_)));
    assert_eq!(executor.calls.lock().expect("plan calls").len(), 1);
    assert!(
        !observer
            .events
            .iter()
            .any(|event| matches!(event.event, RunEvent::PlanWritten { .. }))
    );
}

#[tokio::test]
async fn plan_mode_cancellation_before_provider_has_no_plan_evidence() {
    let provider = Arc::new(ScriptedProvider::new(vec![turn(vec![plan_create_call(
        "must-not-run",
    )])]));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let executor = Arc::new(RecordingPlanTools::canonical());
    let service = AgentService::new(
        Arc::clone(&journal),
        Arc::clone(&provider) as Arc<dyn ModelProvider>,
        Arc::new(StaticToolRegistry::builtins(&["plan.create".into()]).expect("catalog")),
        Arc::clone(&executor) as Arc<dyn ToolExecutor>,
        Arc::new(EventSourcedSessionRepository::new(journal)),
    );
    let control = RunControl::default();
    control.cancel();
    let mut observer = RecordingRunObserver::default();
    let outcome = service
        .run_in_session_with_mode_stream_controlled(
            AgentRunMode::Plan(PlanDraftTarget::Create),
            "primary",
            "Plan only.",
            "Create a plan",
            2,
            None,
            &[],
            false,
            &mut observer,
            &control,
        )
        .await
        .expect("cancelled plan");
    let AgentRunOutcome::Cancelled { result } = outcome else {
        panic!("expected cancellation");
    };
    assert!(result.plan.is_none());
    assert!(provider.requests.lock().expect("requests").is_empty());
    assert!(executor.calls.lock().expect("plan calls").is_empty());
    assert!(
        !observer
            .events
            .iter()
            .any(|event| matches!(event.event, RunEvent::PlanWritten { .. }))
    );
}

#[tokio::test]
async fn text_only_models_omit_tools_and_reject_structured_tool_history() {
    let provider = Arc::new(TextOnlyProvider {
        inner: ScriptedProvider::new(vec![turn(vec![ProviderEvent::FinalOutput {
            text: "done".into(),
        }])]),
    });
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let sessions = Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal)));
    let service = AgentService::new(
        Arc::clone(&journal),
        Arc::clone(&provider) as Arc<dyn ModelProvider>,
        Arc::new(StaticToolRegistry::builtins(&["echo".into()]).expect("catalog")),
        Arc::new(EchoTools),
        Arc::clone(&sessions) as Arc<dyn SessionRepository>,
    );

    service
        .run("primary", "test", "plain text", 1)
        .await
        .expect("text-only run");
    assert!(
        provider.inner.requests.lock().expect("requests")[0]
            .tools
            .is_empty()
    );

    let actor = Actor {
        actor_type: ActorType::User,
        id: "terminal-user".into(),
    };
    sessions
        .create_session("structured-session", None, actor.clone())
        .expect("session");
    sessions
        .append_message(
            "structured-session",
            "earlier-run",
            ModelMessage {
                agent_message_origin: None,
                role: ModelMessageRole::Assistant,
                content: String::new().into(),
                tool_call_id: None,
                tool_calls: vec![ModelToolCall {
                    call_id: "call-1".into(),
                    name: "echo".into(),
                    arguments: json!({"text": "hello"}),
                }],
            },
            actor.clone(),
        )
        .expect("structured history");
    sessions
        .append_message(
            "structured-session",
            "earlier-run",
            ModelMessage {
                agent_message_origin: None,
                role: ModelMessageRole::Tool,
                content: "hello".into(),
                tool_call_id: Some("call-1".into()),
                tool_calls: Vec::new(),
            },
            actor,
        )
        .expect("settled structured history");
    let error = service
        .run_in_session("primary", "test", "continue", 1, Some("structured-session"))
        .await
        .expect_err("structured history must be rejected");
    assert!(matches!(error, AgentError::Configuration(_)));
    assert_eq!(
        provider.inner.requests.lock().expect("requests").len(),
        1,
        "rejected history must not reach the provider"
    );
}

#[tokio::test]
async fn authenticated_application_is_the_immutable_run_initiator() {
    let provider = Arc::new(ScriptedProvider::new(vec![turn(vec![
        ProviderEvent::FinalOutput {
            text: "done".into(),
        },
    ])]));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let service = AgentService::new(
        Arc::clone(&journal),
        Arc::clone(&provider) as Arc<dyn ModelProvider>,
        Arc::new(StaticToolRegistry::builtins(&[]).expect("catalog")),
        Arc::new(EchoTools),
        Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal))),
    );
    let mut observer = RecordingRunObserver::default();
    let outcome = service
        .run_in_session_with_skills_stream_controlled_as(
            "primary",
            "test",
            "hello",
            1,
            None,
            &[],
            Actor {
                actor_type: ActorType::Application,
                id: "app:test-ui".into(),
            },
            &mut observer,
            &RunControl::default(),
        )
        .await
        .expect("application run");
    let result = match outcome {
        AgentRunOutcome::Completed { result } => result,
        AgentRunOutcome::Cancelled { .. } => panic!("run unexpectedly cancelled"),
    };
    let events = journal.read_global(1, 100).expect("journal events");
    for event_type in [
        "session.created.v1",
        "session.message.appended.v1",
        "model.request.prepared.v1",
    ] {
        let event = events
            .iter()
            .find(|event| event.event_type == event_type)
            .unwrap_or_else(|| panic!("missing {event_type}"));
        assert_eq!(event.actor.actor_type, ActorType::Application);
        assert_eq!(event.actor.id, "app:test-ui");
    }
    assert!(events.iter().any(|event| {
        event.stream_id == format!("run:{}", result.run_id)
            && event.actor.actor_type == ActorType::Model
    }));
}

#[derive(Default)]
struct RecordedRunAuthority(std::sync::Mutex<Vec<(ExecutionContext, Actor)>>);
#[async_trait]
impl colossus_ports::AgentRunLifecycle for RecordedRunAuthority {
    fn begin_run(
        &self,
        context: &ExecutionContext,
        initiator: &Actor,
        _: RunControl,
    ) -> Result<(), ToolError> {
        self.0
            .lock()
            .unwrap()
            .push((context.clone(), initiator.clone()));
        Ok(())
    }
    fn cancel_run(&self, _: &str) {}
    async fn finish_run(&self, _: &str) {}
}

#[tokio::test]
async fn public_run_registers_authenticated_actor_and_exact_offered_tools_before_first_model() {
    let provider = Arc::new(ScriptedProvider::new(vec![turn(vec![
        ProviderEvent::FinalOutput {
            text: "done".into(),
        },
    ])]));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let authority = Arc::new(RecordedRunAuthority::default());
    let service = AgentService::new(
        journal.clone(),
        provider.clone(),
        Arc::new(
            StaticToolRegistry::builtins(&[
                "browser.open".into(),
                "shell.run".into(),
                "echo".into(),
            ])
            .unwrap(),
        ),
        Arc::new(EchoTools),
        Arc::new(EventSourcedSessionRepository::new(journal)),
    )
    .with_run_lifecycle(authority.clone());
    let mut observer = RecordingRunObserver::default();
    service
        .run_public_with_skills_stream_controlled(
            "primary",
            "test",
            "hello",
            1,
            "public-native-run",
            "public-native-session",
            true,
            &[],
            &["browser.open".into(), "shell.run".into()],
            false,
            Actor {
                actor_type: ActorType::Application,
                id: "app:native-ui".into(),
            },
            &mut observer,
            &RunControl::default(),
        )
        .await
        .unwrap();
    let registered = authority.0.lock().unwrap();
    assert_eq!(registered.len(), 1);
    assert_eq!(
        registered[0].1,
        Actor {
            actor_type: ActorType::Application,
            id: "app:native-ui".into()
        }
    );
    assert_eq!(registered[0].0.offered_tools, ["browser.open", "shell.run"]);
    assert_eq!(registered[0].0.run_id.as_deref(), Some("public-native-run"));
    let requests = provider.requests.lock().unwrap();
    assert_eq!(
        requests[0]
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>(),
        ["browser.open", "shell.run"]
    );
}

#[tokio::test]
async fn public_tool_ceiling_offers_delegation_only_when_explicitly_granted() {
    let provider = Arc::new(ScriptedProvider::new(vec![turn(vec![
        ProviderEvent::FinalOutput {
            text: "done".into(),
        },
    ])]));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let service = AgentService::new(
        Arc::clone(&journal),
        Arc::clone(&provider) as Arc<dyn ModelProvider>,
        Arc::new(
            StaticToolRegistry::builtins(&["agent.delegate".into(), "echo".into()])
                .expect("catalog"),
        ),
        Arc::new(EchoTools),
        Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal))),
    );
    let mut observer = RecordingRunObserver::default();
    service
        .run_public_with_skills_stream_controlled(
            "primary",
            "test",
            "hello",
            1,
            "public-run-1",
            "public-session-1",
            true,
            &[],
            &["agent.delegate".into(), "echo".into()],
            false,
            Actor {
                actor_type: ActorType::Application,
                id: "app:test-ui".into(),
            },
            &mut observer,
            &RunControl::default(),
        )
        .await
        .expect("public application run");

    let requests = provider.requests.lock().expect("requests");
    assert_eq!(
        requests[0]
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>(),
        ["agent.delegate", "echo"]
    );
}

#[tokio::test]
async fn an_unoffered_tool_call_is_returned_to_the_model_as_a_recoverable_result() {
    let provider = Arc::new(ScriptedProvider::new(vec![
        turn(vec![ProviderEvent::ToolCallRequested {
            call_id: "call-delegate".into(),
            name: "agent.delegate".into(),
            arguments: json!({"task": "say hi"}),
        }]),
        turn(vec![ProviderEvent::FinalOutput {
            text: "Delegation is unavailable in this run.".into(),
        }]),
    ]));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let service = AgentService::new(
        Arc::clone(&journal),
        Arc::clone(&provider) as Arc<dyn ModelProvider>,
        Arc::new(
            StaticToolRegistry::builtins(&["agent.delegate".into(), "echo".into()])
                .expect("catalog"),
        ),
        Arc::new(EchoTools),
        Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal))),
    );
    let mut observer = RecordingRunObserver::default();
    service
        .run_public_with_skills_stream_controlled(
            "primary",
            "test",
            "delegate",
            2,
            "public-run-unoffered",
            "public-session-unoffered",
            true,
            &[],
            &["echo".into()],
            false,
            Actor {
                actor_type: ActorType::Application,
                id: "app:test-ui".into(),
            },
            &mut observer,
            &RunControl::default(),
        )
        .await
        .expect("model must be allowed to recover from an unoffered call");

    let requests = provider.requests.lock().expect("requests");
    assert_eq!(requests.len(), 2);
    let recovery = requests[1]
        .messages
        .iter()
        .find(|message| message.role == ModelMessageRole::Tool)
        .expect("tool recovery message");
    assert!(recovery.content.contains("unknown_tool"));
    assert!(recovery.content.contains("not available in this run mode"));
    assert!(!observer.events.iter().any(|event| {
        matches!(
            event.event,
            RunEvent::Error {
                recoverable: false,
                ..
            }
        )
    }));
}

#[tokio::test]
async fn reported_tool_errors_reach_the_next_model_turn_without_ending_the_run() {
    let provider = Arc::new(ScriptedProvider::new(vec![
        turn(vec![ProviderEvent::ToolCallRequested {
            call_id: "call-mcp".into(),
            name: "echo".into(),
            arguments: json!({"text": "lookup"}),
        }]),
        turn(vec![ProviderEvent::FinalOutput {
            text: "recovered after inspecting the tool error".into(),
        }]),
    ]));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let service = AgentService::new(
        Arc::clone(&journal),
        Arc::clone(&provider) as Arc<dyn ModelProvider>,
        Arc::new(StaticToolRegistry::builtins(&["echo".into()]).expect("catalog")),
        Arc::new(ReportedErrorTools),
        Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal))),
    );

    let result = service
        .run("primary", "test", "recover from a reported tool error", 2)
        .await
        .expect("reported tool error must remain recoverable");

    assert_eq!(result.output, "recovered after inspecting the tool error");
    let requests = provider.requests.lock().expect("requests");
    let recovery = requests[1]
        .messages
        .iter()
        .find(|message| message.role == ModelMessageRole::Tool)
        .expect("reported error observation");
    assert!(recovery.content.contains("404 Project Not Found"));
    assert!(recovery.content.contains("isError"));
}

#[tokio::test]
async fn dynamically_invalid_tool_arguments_reach_the_next_model_turn() {
    let provider = Arc::new(ScriptedProvider::new(vec![
        turn(vec![ProviderEvent::ToolCallRequested {
            call_id: "call-mcp".into(),
            name: "echo".into(),
            arguments: json!({"text": "lookup"}),
        }]),
        turn(vec![ProviderEvent::FinalOutput {
            text: "retried with the advertised tool name".into(),
        }]),
    ]));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let service = AgentService::new(
        Arc::clone(&journal),
        Arc::clone(&provider) as Arc<dyn ModelProvider>,
        Arc::new(StaticToolRegistry::builtins(&["echo".into()]).expect("catalog")),
        Arc::new(DynamicInvalidTools),
        Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal))),
    );

    let result = service
        .run("primary", "test", "correct a dynamic tool argument", 2)
        .await
        .expect("dynamic argument errors must remain recoverable");

    assert_eq!(result.output, "retried with the advertised tool name");
    let requests = provider.requests.lock().expect("requests");
    let recovery = requests[1]
        .messages
        .iter()
        .find(|message| message.role == ModelMessageRole::Tool)
        .expect("invalid argument observation");
    assert!(recovery.content.contains("invalid_arguments"));
    assert!(recovery.content.contains("get_merge_request_diffs"));
    assert!(recovery.content.contains("list_merge_request_diffs"));
}

#[tokio::test]
async fn every_provider_turn_records_context_preparation() {
    let provider = Arc::new(ScriptedProvider::new(vec![turn(vec![
        ProviderEvent::FinalOutput {
            text: "done".into(),
        },
    ])]));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let service = AgentService::new(
        Arc::clone(&journal),
        Arc::clone(&provider) as Arc<dyn ModelProvider>,
        Arc::new(StaticToolRegistry::builtins(&[]).expect("catalog")),
        Arc::new(EchoTools),
        Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal))),
    )
    .with_context_preparer(Arc::new(FixedContext));

    let result = service
        .run("primary", "test", "hello", 1)
        .await
        .expect("run");
    let events = journal
        .read_stream(&format!("run:{}", result.run_id))
        .expect("events");
    let prepared = events
        .iter()
        .find(|event| event.event_type == "context.prepared.v1")
        .expect("context event");
    let payload = journal.decrypt_payload(prepared).expect("payload");
    assert_eq!(payload["snapshot_id"], "snapshot-1");
    assert_eq!(payload["original_token_estimate"], 100);
    assert_eq!(payload["token_estimate"], 10);
}

#[tokio::test]
async fn goal_tools_are_visible_only_on_goal_lineage_runs() {
    let provider = Arc::new(ScriptedProvider::new(vec![
        turn(vec![ProviderEvent::FinalOutput {
            text: "plain".into(),
        }]),
        turn(vec![ProviderEvent::FinalOutput {
            text: "goal".into(),
        }]),
        turn(vec![ProviderEvent::FinalOutput {
            text: "child".into(),
        }]),
    ]));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let service = AgentService::new(
        Arc::clone(&journal),
        Arc::clone(&provider) as Arc<dyn ModelProvider>,
        Arc::new(
            StaticToolRegistry::builtins(&[
                "echo".into(),
                "agent.delegate".into(),
                "goal.show".into(),
                "goal.update".into(),
            ])
            .expect("catalog"),
        ),
        Arc::new(EchoTools),
        Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal))),
    );
    let plain = service
        .run("primary", "test", "plain", 1)
        .await
        .expect("plain");
    service
        .run_goal_iteration(
            "primary",
            "goal instructions",
            "goal turn",
            1,
            plain.session_id.as_deref().expect("session"),
            "goal-1",
            Some("plan-1"),
        )
        .await
        .expect("goal");
    service
        .run_subagent(
            "primary",
            "child instructions",
            "child task",
            1,
            plain.session_id.as_deref().expect("session"),
            "agent-1",
            None,
        )
        .await
        .expect("subagent");
    let requests = provider.requests.lock().expect("requests");
    assert_eq!(
        requests[0]
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>(),
        ["agent.delegate", "echo"]
    );
    assert_eq!(
        requests[1]
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>(),
        ["agent.delegate", "echo", "goal.show", "goal.update"]
    );
    assert_eq!(
        requests[2]
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect::<Vec<_>>(),
        ["echo"]
    );
}

async fn assert_terminal_tool_turn_is_settled(kind: TerminalToolKind, call_count: usize) {
    let provider = Arc::new(ScriptedProvider::new(vec![turn(
        (0..call_count)
            .map(|index| ProviderEvent::ToolCallRequested {
                call_id: format!("call-{}", index + 1),
                name: "echo".into(),
                arguments: json!({"text": format!("value-{index}")}),
            })
            .collect(),
    )]));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let sessions = Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal)));
    sessions
        .create_session("terminal-session", Some("terminal"), test_actor())
        .expect("session");
    let executor = Arc::new(TerminalTools {
        calls: AtomicUsize::new(0),
        kind,
    });
    let service = AgentService::new(
        Arc::clone(&journal),
        Arc::clone(&provider) as Arc<dyn ModelProvider>,
        Arc::new(StaticToolRegistry::builtins(&["echo".into()]).expect("catalog")),
        Arc::clone(&executor) as Arc<dyn ToolExecutor>,
        Arc::clone(&sessions) as Arc<dyn SessionRepository>,
    );

    let mut observer = RecordingRunObserver::default();
    let error = service
        .run_in_session_with_skills_stream(
            "primary",
            "test",
            "run terminal tool",
            2,
            Some("terminal-session"),
            &[],
            &mut observer,
        )
        .await
        .expect_err("terminal tool error");
    match kind {
        TerminalToolKind::Denied => assert!(matches!(
            error,
            AgentError::Tool(ToolError::Denied(ref message)) if message == "test policy denial"
        )),
        TerminalToolKind::OutcomeUnknown => {
            assert!(error.outcome_unknown());
            assert!(matches!(
                error,
                AgentError::Tool(ToolError::OutcomeUnknown(ref message))
                    if message == "test uncertain effect"
            ));
        }
    }
    assert_eq!(executor.calls.load(Ordering::Acquire), 1);
    let completed = observer
        .events
        .iter()
        .filter_map(|event| match &event.event {
            RunEvent::ToolCompleted { result, .. } => Some(result),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        completed.len(),
        1,
        "terminal failures must finish their activity row"
    );
    assert_eq!(completed[0].call_id, "call-1");
    assert_ne!(completed[0].exit_code, 0);
    assert_eq!(
        observer
            .events
            .iter()
            .filter(|event| matches!(event.event, RunEvent::ToolCancelled { .. }))
            .count(),
        call_count - 1
    );

    let durable = sessions
        .list_messages("terminal-session")
        .expect("durable messages")
        .into_iter()
        .map(|record| record.message)
        .collect::<Vec<_>>();
    assert_eq!(durable.len(), call_count + 2);
    validate_model_transcript(&durable).expect("settled durable transcript");
    let results = durable
        .iter()
        .filter(|message| message.role == ModelMessageRole::Tool)
        .collect::<Vec<_>>();
    assert_eq!(results.len(), call_count);
    match kind {
        TerminalToolKind::Denied => {
            assert!(results[0].content.contains("\"type\":\"denied\""));
            assert!(
                results[0]
                    .content
                    .contains("\"outcome_certainty\":\"not_executed\"")
            );
        }
        TerminalToolKind::OutcomeUnknown => {
            assert!(results[0].content.contains("\"type\":\"outcome_unknown\""));
            assert!(
                results[0]
                    .content
                    .contains("\"outcome_certainty\":\"unknown\"")
            );
        }
    }
    for result in results.iter().skip(1) {
        assert!(result.content.contains("\"type\":\"not_executed\""));
        assert!(
            result
                .content
                .contains("\"outcome_certainty\":\"not_executed\"")
        );
    }

    if matches!(kind, TerminalToolKind::OutcomeUnknown) && call_count > 1 {
        let resumed_provider = Arc::new(ScriptedProvider::new(vec![turn(vec![
            ProviderEvent::FinalOutput {
                text: "session recovered".into(),
            },
        ])]));
        let resumed = AgentService::new(
            journal,
            Arc::clone(&resumed_provider) as Arc<dyn ModelProvider>,
            Arc::new(StaticToolRegistry::builtins(&["echo".into()]).expect("catalog")),
            Arc::new(EchoTools),
            sessions,
        )
        .run_in_session(
            "primary",
            "test",
            "continue after restart",
            2,
            Some("terminal-session"),
        )
        .await
        .expect("same session continues after restart");
        assert_eq!(resumed.output, "session recovered");
        let requests = resumed_provider.requests.lock().expect("requests");
        assert_eq!(requests.len(), 1);
        validate_model_transcript(&requests[0].messages).expect("provider-visible transcript");
    }
}

#[tokio::test]
async fn duplicate_tool_call_ids_are_rejected_before_any_tool_executes() {
    let provider = Arc::new(ScriptedProvider::new(vec![turn(vec![
        ProviderEvent::ToolCallRequested {
            call_id: "call-1".into(),
            name: "echo".into(),
            arguments: json!({"text": "first"}),
        },
        ProviderEvent::ToolCallRequested {
            call_id: "call-1".into(),
            name: "echo".into(),
            arguments: json!({"text": "second"}),
        },
    ])]));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let sessions = Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal)));
    sessions
        .create_session("duplicate-session", Some("duplicate"), test_actor())
        .expect("session");
    let executor = Arc::new(CountingTools {
        calls: AtomicUsize::new(0),
    });
    let service = AgentService::new(
        Arc::clone(&journal),
        Arc::clone(&provider) as Arc<dyn ModelProvider>,
        Arc::new(StaticToolRegistry::builtins(&["echo".into()]).expect("catalog")),
        Arc::clone(&executor) as Arc<dyn ToolExecutor>,
        Arc::clone(&sessions) as Arc<dyn SessionRepository>,
    );

    let error = service
        .run_in_session(
            "primary",
            "test",
            "run duplicate calls",
            2,
            Some("duplicate-session"),
        )
        .await
        .expect_err("duplicate call ids are rejected");
    assert!(matches!(
        error,
        AgentError::Configuration(ref message)
            if message.contains("invalid tool transcript") && message.contains("reused")
    ));
    assert_eq!(executor.calls.load(Ordering::Acquire), 0);

    let durable = sessions
        .list_messages("duplicate-session")
        .expect("durable messages")
        .into_iter()
        .map(|record| record.message)
        .collect::<Vec<_>>();
    assert!(
        durable
            .iter()
            .all(|message| message.role != ModelMessageRole::Assistant)
    );
    validate_model_transcript(&durable).expect("settled durable transcript");
}

#[tokio::test]
async fn oversized_tool_call_id_is_rejected_before_any_tool_executes() {
    let provider = Arc::new(ScriptedProvider::new(vec![turn(vec![
        ProviderEvent::ToolCallRequested {
            call_id: "x".repeat(MAX_MODEL_TOOL_CALL_ID_BYTES + 1),
            name: "echo".into(),
            arguments: json!({"text": "must not execute"}),
        },
    ])]));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let sessions = Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal)));
    sessions
        .create_session("oversized-call-id", None, test_actor())
        .expect("session");
    let executor = Arc::new(CountingTools {
        calls: AtomicUsize::new(0),
    });
    let service = AgentService::new(
        journal,
        provider,
        Arc::new(StaticToolRegistry::builtins(&["echo".into()]).expect("catalog")),
        Arc::clone(&executor) as Arc<dyn ToolExecutor>,
        Arc::clone(&sessions) as Arc<dyn SessionRepository>,
    );

    let error = service
        .run_in_session(
            "primary",
            "test",
            "reject an oversized provider call id",
            2,
            Some("oversized-call-id"),
        )
        .await
        .expect_err("oversized call id is rejected");
    assert!(matches!(
        error,
        AgentError::Configuration(ref message)
            if message.contains("invalid tool transcript") && message.contains("exceeding")
    ));
    assert_eq!(executor.calls.load(Ordering::Acquire), 0);
    assert_eq!(
        sessions
            .list_messages("oversized-call-id")
            .expect("messages")
            .len(),
        1
    );
    assert_eq!(
        sessions
            .pending_tool_turn("oversized-call-id")
            .expect("no write-ahead marker"),
        None
    );
}

#[tokio::test]
async fn denied_single_tool_call_is_durably_settled() {
    assert_terminal_tool_turn_is_settled(TerminalToolKind::Denied, 1).await;
}

#[tokio::test]
async fn denied_multi_tool_call_settles_every_remaining_call() {
    assert_terminal_tool_turn_is_settled(TerminalToolKind::Denied, 2).await;
}

#[tokio::test]
async fn outcome_unknown_single_tool_call_is_durably_settled() {
    assert_terminal_tool_turn_is_settled(TerminalToolKind::OutcomeUnknown, 1).await;
}

#[tokio::test]
async fn outcome_unknown_multi_tool_call_survives_restart_in_same_session() {
    assert_terminal_tool_turn_is_settled(TerminalToolKind::OutcomeUnknown, 2).await;
}

#[tokio::test]
async fn duplicate_provider_call_ids_fail_before_any_tool_execution() {
    let provider = Arc::new(ScriptedProvider::new(vec![turn(vec![
        ProviderEvent::ToolCallRequested {
            call_id: "duplicate".into(),
            name: "echo".into(),
            arguments: json!({"text": "one"}),
        },
        ProviderEvent::ToolCallRequested {
            call_id: "duplicate".into(),
            name: "echo".into(),
            arguments: json!({"text": "two"}),
        },
    ])]));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let sessions = Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal)));
    sessions
        .create_session("duplicate-calls", None, test_actor())
        .expect("session");
    let tools = Arc::new(CountingTools {
        calls: AtomicUsize::new(0),
    });
    let service = AgentService::new(
        journal,
        provider,
        Arc::new(StaticToolRegistry::builtins(&["echo".into()]).expect("catalog")),
        Arc::clone(&tools) as Arc<dyn ToolExecutor>,
        Arc::clone(&sessions) as Arc<dyn SessionRepository>,
    );

    let error = service
        .run_in_session(
            "primary",
            "test",
            "reject duplicate calls",
            2,
            Some("duplicate-calls"),
        )
        .await
        .expect_err("duplicate call ids");
    assert!(matches!(
        error,
        AgentError::Configuration(ref message) if message.contains("reused tool call id duplicate")
    ));
    assert_eq!(tools.calls.load(Ordering::Acquire), 0);
    assert_eq!(
        sessions
            .list_messages("duplicate-calls")
            .expect("messages")
            .len(),
        1
    );
    assert_eq!(
        sessions
            .pending_tool_turn("duplicate-calls")
            .expect("no write-ahead marker"),
        None
    );
}

#[tokio::test]
async fn failed_tool_turn_commit_leaves_a_durable_replay_guard() {
    let provider = Arc::new(ScriptedProvider::new(vec![turn(vec![
        ProviderEvent::ToolCallRequested {
            call_id: "effect-call".into(),
            name: "echo".into(),
            arguments: json!({"text": "mutate"}),
        },
    ])]));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let sessions = Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal)));
    sessions
        .create_session("guarded-effect", None, test_actor())
        .expect("session");
    let rejecting = Arc::new(RejectingToolTurnCompletionRepository {
        inner: Arc::clone(&sessions),
    });
    let tools = Arc::new(CountingTools {
        calls: AtomicUsize::new(0),
    });
    let service = AgentService::new(
        Arc::clone(&journal),
        provider,
        Arc::new(StaticToolRegistry::builtins(&["echo".into()]).expect("catalog")),
        Arc::clone(&tools) as Arc<dyn ToolExecutor>,
        rejecting,
    );

    let error = service
        .run_in_session(
            "primary",
            "test",
            "perform one effect",
            2,
            Some("guarded-effect"),
        )
        .await
        .expect_err("injected completion failure");
    assert!(matches!(
        error,
        AgentError::Store(StoreError::Adapter(ref message))
            if message == "injected tool-turn completion failure"
    ));
    assert_eq!(tools.calls.load(Ordering::Acquire), 1);
    let pending = sessions
        .pending_tool_turn("guarded-effect")
        .expect("pending turn")
        .expect("durable replay guard");
    assert_eq!(pending.call_ids, ["effect-call"]);
    assert_eq!(
        sessions
            .list_messages("guarded-effect")
            .expect("messages")
            .len(),
        1,
        "assistant calls are not partially committed"
    );

    let resumed_provider = Arc::new(ScriptedProvider::new(Vec::new()));
    let resumed = AgentService::new(
        journal,
        Arc::clone(&resumed_provider) as Arc<dyn ModelProvider>,
        Arc::new(StaticToolRegistry::builtins(&["echo".into()]).expect("catalog")),
        Arc::new(EchoTools),
        Arc::clone(&sessions) as Arc<dyn SessionRepository>,
    )
    .run_in_session(
        "primary",
        "test",
        "must not replay",
        2,
        Some("guarded-effect"),
    )
    .await
    .expect_err("pending effect blocks continuation");
    assert!(matches!(resumed, AgentError::SessionIntegrity { .. }));
    assert!(
        resumed_provider
            .requests
            .lock()
            .expect("requests")
            .is_empty()
    );
    assert_eq!(
        sessions
            .list_messages("guarded-effect")
            .expect("messages")
            .len(),
        1,
        "blocked continuation does not append another user message"
    );
}

#[tokio::test]
async fn legacy_dangling_session_fails_locally_before_appending_new_input() {
    let provider = Arc::new(ScriptedProvider::new(vec![turn(vec![
        ProviderEvent::FinalOutput {
            text: "must not dispatch".into(),
        },
    ])]));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let sessions = Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal)));
    sessions
        .create_session("legacy-corrupt", Some("legacy"), test_actor())
        .expect("session");
    sessions
        .append_message(
            "legacy-corrupt",
            "legacy-run",
            ModelMessage {
                agent_message_origin: None,
                role: ModelMessageRole::User,
                content: "old input".into(),
                tool_call_id: None,
                tool_calls: Vec::new(),
            },
            test_actor(),
        )
        .expect("old user message");
    sessions
        .append_message(
            "legacy-corrupt",
            "legacy-run",
            ModelMessage {
                agent_message_origin: None,
                role: ModelMessageRole::Assistant,
                content: String::new().into(),
                tool_call_id: None,
                tool_calls: vec![ModelToolCall {
                    call_id: "dangling".into(),
                    name: "echo".into(),
                    arguments: json!({}),
                }],
            },
            test_actor(),
        )
        .expect("legacy dangling call");
    let service = AgentService::new(
        journal,
        Arc::clone(&provider) as Arc<dyn ModelProvider>,
        Arc::new(StaticToolRegistry::builtins(&["echo".into()]).expect("catalog")),
        Arc::new(EchoTools),
        Arc::clone(&sessions) as Arc<dyn SessionRepository>,
    );

    let error = service
        .run_in_session("primary", "test", "new input", 2, Some("legacy-corrupt"))
        .await
        .expect_err("legacy corruption must fail locally");
    assert!(matches!(
        error,
        AgentError::SessionIntegrity {
            ref session_id,
            ref message,
        } if session_id == "legacy-corrupt" && message.contains("dangling")
    ));
    assert!(provider.requests.lock().expect("requests").is_empty());
    assert_eq!(
        sessions
            .list_messages("legacy-corrupt")
            .expect("messages")
            .len(),
        2,
        "new input must not be appended to a corrupt transcript"
    );
}

#[tokio::test]
async fn tool_turn_preserves_call_and_result_before_final_turn() {
    let provider = Arc::new(ScriptedProvider::new(vec![
        turn(vec![ProviderEvent::ToolCallRequested {
            call_id: "call-1".into(),
            name: "echo".into(),
            arguments: json!({"text": "tool output"}),
        }]),
        turn(vec![
            ProviderEvent::ModelDelta {
                text: "done".into(),
            },
            ProviderEvent::FinalOutput {
                text: "done".into(),
            },
        ]),
    ]));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let tools: Arc<dyn ToolRegistry> =
        Arc::new(StaticToolRegistry::builtins(&["echo".into()]).expect("tool catalog"));
    let service = AgentService::new(
        Arc::clone(&journal),
        Arc::clone(&provider) as Arc<dyn ModelProvider>,
        tools,
        Arc::new(EchoTools),
        Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal))),
    );
    let mut observer = RecordingRunObserver::default();
    let result = service
        .run_in_session_with_skills_stream(
            "primary",
            "test",
            "use echo",
            4,
            None,
            &[],
            &mut observer,
        )
        .await
        .expect("agent run");
    assert_eq!(result.output, "done");
    let requests = provider.requests.lock().expect("requests");
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[1].messages[1].tool_calls[0].call_id, "call-1");
    assert_eq!(
        requests[1].messages[2].tool_call_id.as_deref(),
        Some("call-1")
    );
    assert_eq!(requests[1].messages[2].content, "tool output");
    assert!(observer.events.iter().all(|event| {
        event.schema_version == 1
            && event.run_id == result.run_id
            && Some(event.session_id.as_str()) == result.session_id.as_deref()
    }));
    assert!(matches!(
        observer.events.first().map(|event| &event.event),
        Some(RunEvent::Phase {
            phase: RunPhase::Preparing,
            turn: Some(1),
            ..
        })
    ));
    let started_index = observer
            .events
            .iter()
            .position(
                |event| matches!(&event.event, RunEvent::ToolStarted { call, .. } if call.name == "echo"),
            )
            .expect("tool started event");
    let completed_index = observer
            .events
            .iter()
            .position(|event| matches!(&event.event, RunEvent::ToolCompleted { result, .. } if result.output == "tool output"))
            .expect("tool completed event");
    assert!(started_index < completed_index);
    assert!(matches!(
        observer.events.last().map(|event| &event.event),
        Some(RunEvent::Phase {
            phase: RunPhase::Completed,
            turn: Some(2),
            ..
        })
    ));
    let events = journal
        .read_stream(&format!("run:{}", result.run_id))
        .expect("run events");
    assert!(
        events
            .iter()
            .any(|event| event.event_type == "tool.call.completed.v1")
    );
    assert_eq!(
        events.first().map(|event| event.event_type.as_str()),
        Some("run.started.v1")
    );
    assert!(
        events
            .iter()
            .any(|event| event.event_type == "tool.call.started.v1")
    );
    assert_eq!(
        events.last().map(|event| event.event_type.as_str()),
        Some("run.completed.v1")
    );
}

#[tokio::test]
async fn oversized_tool_result_remains_complete_in_run_events_but_session_is_bounded() {
    let full_output = format!(
        "{{\"id\":\"large-result\",\"status\":\"ok\",\"payload\":\"{}\"}}",
        "x".repeat(900_000)
    );
    let provider = Arc::new(ScriptedProvider::new(vec![
        turn(vec![ProviderEvent::ToolCallRequested {
            call_id: "call-large".into(),
            name: "web.search".into(),
            arguments: json!({"query": "shipping label alarm", "limit": 1}),
        }]),
        turn(vec![ProviderEvent::FinalOutput {
            text: "done".into(),
        }]),
    ]));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let sessions = Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal)));
    let service = AgentService::new(
        Arc::clone(&journal),
        Arc::clone(&provider) as Arc<dyn ModelProvider>,
        Arc::new(StaticToolRegistry::builtins(&["web.search".into()]).expect("catalog")),
        Arc::new(LargeOutputTools {
            output: full_output.clone(),
        }),
        Arc::clone(&sessions) as Arc<dyn SessionRepository>,
    );
    let mut observer = RecordingRunObserver::default();

    let result = service
        .run_in_session_with_skills_stream("primary", "test", "search", 4, None, &[], &mut observer)
        .await
        .expect("agent run");

    let requests = provider.requests.lock().expect("requests");
    let observation_message = requests[1]
        .messages
        .iter()
        .find(|message| message.role == ModelMessageRole::Tool)
        .expect("provider tool observation");
    assert!(
        serde_json::to_vec(observation_message)
            .expect("serialized observation")
            .len()
            <= MAX_MODEL_TOOL_MESSAGE_BYTES
    );
    let observation: Value = serde_json::from_str(
        observation_message
            .content
            .as_text()
            .expect("tool observation text"),
    )
    .expect("valid observation JSON");
    assert_eq!(
        observation["_colossusToolObservation"]["originalBytes"],
        full_output.len()
    );
    assert_eq!(observation["data"]["id"], "large-result");
    let observation_content = observation_message.content.clone();
    drop(requests);

    assert!(observer.events.iter().any(|event| {
        matches!(
            &event.event,
            RunEvent::ToolCompleted { result, .. } if result.output == full_output
        )
    }));
    let run_events = journal
        .read_stream(&format!("run:{}", result.run_id))
        .expect("run events");
    let completed = run_events
        .iter()
        .find(|event| event.event_type == "tool.call.completed.v1")
        .expect("completed tool event");
    let completed_payload = journal.decrypt_payload(completed).expect("tool payload");
    assert_eq!(completed_payload["output"], full_output);
    let session_messages = sessions
        .list_messages(result.session_id.as_deref().expect("session id"))
        .expect("session messages");
    let stored_tool = session_messages
        .iter()
        .find(|record| record.message.role == ModelMessageRole::Tool)
        .expect("stored observation");
    assert_eq!(stored_tool.message.content, observation_content);
}

#[tokio::test]
async fn long_sequential_tool_run_reaches_final_output_with_bounded_provider_context() {
    let mut turns = (0..27)
        .map(|index| {
            turn(vec![ProviderEvent::ToolCallRequested {
                call_id: format!("knowledge-{index}"),
                name: "web.search".into(),
                arguments: json!({
                    "query": format!("production incident {index}"),
                    "limit": 10,
                }),
            }])
        })
        .collect::<Vec<_>>();
    turns.push(turn(vec![ProviderEvent::FinalOutput {
        text: "correlation complete".into(),
    }]));
    let provider = Arc::new(ScriptedProvider::new(turns));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let service = AgentService::new(
        Arc::clone(&journal),
        Arc::clone(&provider) as Arc<dyn ModelProvider>,
        Arc::new(StaticToolRegistry::builtins(&["web.search".into()]).expect("catalog")),
        Arc::new(LargeOutputTools {
            output: json!({
                "audit_id": "knowledge-audit",
                "results": [{
                    "title": "incident evidence",
                    "content": "x".repeat(40_000),
                }],
            })
            .to_string(),
        }),
        Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal))),
    )
    .with_context_preparer(Arc::new(LogicalTurnContext));

    let result = service
        .run_in_session("primary", "test", "correlate incidents", 30, None)
        .await
        .expect("long sequential run");

    assert_eq!(result.output, "correlation complete");
    let requests = provider.requests.lock().expect("requests");
    assert_eq!(requests.len(), 28);
    let final_request = requests.last().expect("final request");
    validate_model_transcript(&final_request.messages).expect("provider transcript");
    assert_eq!(
        final_request
            .messages
            .iter()
            .filter(|message| message.role == ModelMessageRole::Tool)
            .count(),
        27
    );
    let tool_bytes = final_request
        .messages
        .iter()
        .filter(|message| message.role == ModelMessageRole::Tool)
        .map(|message| serde_json::to_vec(message).expect("message").len())
        .sum::<usize>();
    assert!(tool_bytes <= MAX_MODEL_TOOL_TURN_BYTES);
}

#[tokio::test]
async fn cancellation_before_provider_call_starts_no_external_effect() {
    let provider = Arc::new(ScriptedProvider::new(vec![turn(vec![
        ProviderEvent::FinalOutput {
            text: "must not run".into(),
        },
    ])]));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let service = AgentService::new(
        Arc::clone(&journal),
        Arc::clone(&provider) as Arc<dyn ModelProvider>,
        Arc::new(StaticToolRegistry::builtins(&[]).expect("catalog")),
        Arc::new(EchoTools),
        Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal))),
    );
    let control = RunControl::default();
    control.cancel();
    let mut observer = RecordingRunObserver::default();
    let outcome = service
        .run_in_session_with_skills_stream_controlled(
            "primary",
            "test",
            "cancel now",
            2,
            None,
            &[],
            &mut observer,
            &control,
        )
        .await
        .expect("controlled outcome");
    assert!(matches!(outcome, AgentRunOutcome::Cancelled { .. }));
    assert!(provider.requests.lock().expect("requests").is_empty());
    assert!(observer.events.iter().any(|event| matches!(
        event.event,
        RunEvent::Phase {
            phase: RunPhase::Cancelled,
            ..
        }
    )));
}

#[tokio::test]
async fn cancellation_between_tools_finishes_active_effect_and_skips_remaining_calls() {
    let provider = Arc::new(ScriptedProvider::new(vec![turn(vec![
        ProviderEvent::ToolCallRequested {
            call_id: "call-1".into(),
            name: "echo".into(),
            arguments: json!({"text": "one"}),
        },
        ProviderEvent::ToolCallRequested {
            call_id: "call-2".into(),
            name: "echo".into(),
            arguments: json!({"text": "two"}),
        },
    ])]));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let control = RunControl::default();
    let tools = Arc::new(CancellingTools {
        calls: AtomicUsize::new(0),
        control: control.clone(),
    });
    let sessions = Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal)));
    let service = AgentService::new(
        Arc::clone(&journal),
        Arc::clone(&provider) as Arc<dyn ModelProvider>,
        Arc::new(StaticToolRegistry::builtins(&["echo".into()]).expect("catalog")),
        Arc::clone(&tools) as Arc<dyn ToolExecutor>,
        Arc::clone(&sessions) as Arc<dyn SessionRepository>,
    );
    let mut observer = RecordingRunObserver::default();
    let outcome = service
        .run_in_session_with_skills_stream_controlled(
            "primary",
            "test",
            "two calls",
            2,
            None,
            &[],
            &mut observer,
            &control,
        )
        .await
        .expect("controlled outcome");
    let AgentRunOutcome::Cancelled { result } = outcome else {
        panic!("expected cancellation");
    };
    assert_eq!(tools.calls.load(Ordering::Acquire), 1);
    assert_eq!(provider.requests.lock().expect("requests").len(), 1);
    assert!(observer.events.iter().any(
            |event| matches!(&event.event, RunEvent::ToolCancelled { call, .. } if call.call_id == "call-2")
        ));
    let messages = sessions
        .list_messages(&result.session_id)
        .expect("session messages");
    let tool_messages = messages
        .iter()
        .filter(|message| message.message.role == ModelMessageRole::Tool)
        .collect::<Vec<_>>();
    assert_eq!(tool_messages.len(), 2);
    assert!(
        tool_messages[1]
            .message
            .content
            .contains("operator_cancelled")
    );
    let run_events = journal
        .read_stream(&format!("run:{}", result.run_id))
        .expect("run events");
    assert!(
        run_events
            .iter()
            .any(|event| event.event_type == "tool.call.cancelled.v1")
    );
    assert_eq!(
        run_events.last().map(|event| event.event_type.as_str()),
        Some("run.cancelled.v1")
    );
}

#[tokio::test]
async fn cancellation_during_provider_effect_settles_it_before_starting_no_tool_effect() {
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let control = RunControl::default();
    let provider = Arc::new(CancellingProvider {
        calls: AtomicUsize::new(0),
        control: control.clone(),
    });
    let tools = Arc::new(CountingTools {
        calls: AtomicUsize::new(0),
    });
    let service = AgentService::new(
        Arc::clone(&journal),
        Arc::clone(&provider) as Arc<dyn ModelProvider>,
        Arc::new(StaticToolRegistry::builtins(&["echo".into()]).expect("catalog")),
        Arc::clone(&tools) as Arc<dyn ToolExecutor>,
        Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal))),
    );
    let mut observer = RecordingRunObserver::default();
    let outcome = service
        .run_in_session_with_skills_stream_controlled(
            "primary",
            "test",
            "cancel provider",
            2,
            None,
            &[],
            &mut observer,
            &control,
        )
        .await
        .expect("controlled outcome");
    assert!(matches!(outcome, AgentRunOutcome::Cancelled { .. }));
    assert_eq!(provider.calls.load(Ordering::Acquire), 1);
    assert_eq!(tools.calls.load(Ordering::Acquire), 0);
    assert!(observer.events.iter().all(|event| !matches!(
        &event.event,
        RunEvent::ToolStarted { call, .. } if call.call_id == "must-not-start"
    )));
}

#[tokio::test]
async fn malformed_arguments_retry_twice_without_tool_execution() {
    let provider = Arc::new(ScriptedProvider::new(vec![
        Err(ModelProviderError::Recoverable {
            code: INVALID_TOOL_ARGUMENTS_CODE.into(),
            message: "call-1 arguments were not an object".into(),
            http_status: None,
            retry_after_ms: None,
        }),
        Err(ModelProviderError::Recoverable {
            code: INVALID_TOOL_ARGUMENTS_CODE.into(),
            message: "call-2 arguments were invalid JSON".into(),
            http_status: None,
            retry_after_ms: None,
        }),
        turn(vec![ProviderEvent::FinalOutput {
            text: "recovered".into(),
        }]),
    ]));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let service = AgentService::new(
        Arc::clone(&journal),
        Arc::clone(&provider) as Arc<dyn ModelProvider>,
        Arc::new(StaticToolRegistry::builtins(&[]).expect("empty catalog")),
        Arc::new(EchoTools),
        Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal))),
    );
    let mut observer = RecordingRunObserver::default();
    let result = service
        .run_in_session_with_skills_stream(
            "primary",
            "test",
            "recover",
            4,
            None,
            &[],
            &mut observer,
        )
        .await
        .expect("recovered run");
    assert_eq!(result.output, "recovered");
    let recoverable_errors = observer
        .events
        .iter()
        .filter(|envelope| {
            matches!(
                &envelope.event,
                RunEvent::Error {
                    code,
                    recoverable: true,
                    ..
                } if code == INVALID_TOOL_ARGUMENTS_CODE
            )
        })
        .count();
    assert_eq!(recoverable_errors, 2);
    let events = journal
        .read_stream(&format!("run:{}", result.run_id))
        .expect("run events");
    assert_eq!(
        events
            .iter()
            .filter(|event| event.event_type == "error.v1")
            .count(),
        2
    );
    let requests = provider.requests.lock().expect("requests");
    assert!(
        requests[1]
            .messages
            .last()
            .expect("correction")
            .content
            .contains("No tool was executed")
    );
}

#[tokio::test]
async fn transient_provider_failure_stays_recoverable_without_implicit_retry() {
    let provider = Arc::new(ScriptedProvider::new(vec![Err(
        ModelProviderError::Recoverable {
            code: "provider.temporarily_unavailable".into(),
            message: "provider endpoint returned HTTP 503; retry after the endpoint reports ready"
                .into(),
            http_status: Some(503),
            retry_after_ms: Some(7_000),
        },
    )]));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let service = AgentService::new(
        Arc::clone(&journal),
        Arc::clone(&provider) as Arc<dyn ModelProvider>,
        Arc::new(StaticToolRegistry::builtins(&[]).expect("empty catalog")),
        Arc::new(EchoTools),
        Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal))),
    );
    let mut observer = RecordingRunObserver::default();
    let error = service
        .run_in_session_with_skills_stream(
            "primary",
            "test",
            "recover later",
            4,
            None,
            &[],
            &mut observer,
        )
        .await
        .expect_err("unavailable provider must stop the current run");
    assert!(matches!(
        error,
        AgentError::Provider(ModelProviderError::Recoverable { ref code, .. })
            if code == "provider.temporarily_unavailable"
    ));
    assert_eq!(provider.requests.lock().expect("requests").len(), 1);
    assert!(observer.events.iter().any(|envelope| matches!(
        &envelope.event,
        RunEvent::Error {
            code,
            recoverable: true,
            http_status: Some(503),
            ..
        } if code == "provider.temporarily_unavailable"
    )));
    let events = journal.read_global(1, 50).expect("events");
    let error_event = events
        .iter()
        .find(|event| event.event_type == "error.v1")
        .expect("durable error");
    let payload = journal.decrypt_payload(error_event).expect("error payload");
    assert_eq!(payload["code"], "provider.temporarily_unavailable");
    assert_eq!(payload["recoverable"], true);
    assert_eq!(payload["http_status"], 503);
}

#[tokio::test]
async fn schema_invalid_tool_call_returns_error_without_reaching_executor() {
    let provider = Arc::new(ScriptedProvider::new(vec![
        turn(vec![ProviderEvent::ToolCallRequested {
            call_id: "call-1".into(),
            name: "echo".into(),
            arguments: json!({"text": "hello", "unknown": true}),
        }]),
        turn(vec![ProviderEvent::FinalOutput {
            text: "handled".into(),
        }]),
    ]));
    let executor = Arc::new(CountingTools {
        calls: AtomicUsize::new(0),
    });
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let service = AgentService::new(
        Arc::clone(&journal),
        Arc::clone(&provider) as Arc<dyn ModelProvider>,
        Arc::new(StaticToolRegistry::builtins(&["echo".into()]).expect("catalog")),
        Arc::clone(&executor) as Arc<dyn ToolExecutor>,
        Arc::new(EventSourcedSessionRepository::new(journal)),
    );
    let result = service
        .run("primary", "test", "invalid tool", 3)
        .await
        .expect("agent recovers from validation error");
    assert_eq!(result.output, "handled");
    assert_eq!(executor.calls.load(Ordering::Acquire), 0);
    let requests = provider.requests.lock().expect("requests");
    assert!(
        requests[1].messages[2]
            .content
            .contains("invalid_arguments")
    );
    assert_eq!(
        requests[1].messages[2].tool_call_id.as_deref(),
        Some("call-1")
    );
}

#[tokio::test]
async fn default_budget_allows_a_tool_run_to_finish_after_one_hundred_rounds() {
    let mut turns: Vec<_> = (1..=100)
        .map(|round| {
            turn(vec![ProviderEvent::ToolCallRequested {
                call_id: format!("call-{round}"),
                name: "echo".into(),
                arguments: json!({"text": format!("step {round}")}),
            }])
        })
        .collect();
    turns.push(turn(vec![ProviderEvent::FinalOutput {
        text: "finished".into(),
    }]));
    let provider = Arc::new(ScriptedProvider::new(turns));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let service = AgentService::new(
        Arc::clone(&journal),
        provider.clone(),
        Arc::new(StaticToolRegistry::builtins(&["echo".into()]).expect("catalog")),
        Arc::new(EchoTools),
        Arc::new(EventSourcedSessionRepository::new(journal)),
    );
    let result = service
        .run("primary", "test", "long run", DEFAULT_MAX_TURNS)
        .await
        .expect("final response on round 101");
    assert_eq!(result.output, "finished");
    assert_eq!(provider.requests.lock().expect("requests").len(), 101);
}

#[tokio::test]
async fn max_turns_is_a_distinct_terminal_event() {
    let provider = Arc::new(ScriptedProvider::new(vec![turn(vec![
        ProviderEvent::ToolCallRequested {
            call_id: "call-1".into(),
            name: "echo".into(),
            arguments: json!({"text": "again"}),
        },
    ])]));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let service = AgentService::new(
        Arc::clone(&journal),
        provider,
        Arc::new(StaticToolRegistry::builtins(&["echo".into()]).expect("catalog")),
        Arc::new(EchoTools),
        Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal))),
    );
    let error = service
        .run("primary", "test", "loop", 1)
        .await
        .expect_err("turn limit");
    assert!(matches!(error, AgentError::MaxTurns { max_turns: 1 }));
    assert!(
        journal
            .read_global(1, 20)
            .expect("events")
            .iter()
            .any(|event| event.event_type == "run.max_turns.v1")
    );
}

#[tokio::test]
async fn resumed_session_restores_prior_messages_and_persists_new_turn() {
    let provider = Arc::new(ScriptedProvider::new(vec![
        turn(vec![ProviderEvent::FinalOutput {
            text: "first answer".into(),
        }]),
        turn(vec![ProviderEvent::FinalOutput {
            text: "second answer".into(),
        }]),
    ]));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let sessions = Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal)));
    let service = AgentService::new(
        journal,
        Arc::clone(&provider) as Arc<dyn ModelProvider>,
        Arc::new(StaticToolRegistry::builtins(&[]).expect("catalog")),
        Arc::new(EchoTools),
        Arc::clone(&sessions) as Arc<dyn SessionRepository>,
    );
    let first = service
        .run("primary", "test", "first question", 3)
        .await
        .expect("first run");
    let session_id = first.session_id.expect("session id");
    let second = service
        .run_in_session("primary", "test", "second question", 3, Some(&session_id))
        .await
        .expect("resumed run");
    assert_eq!(second.session_id.as_deref(), Some(session_id.as_str()));
    let requests = provider.requests.lock().expect("requests");
    assert_eq!(requests[1].messages.len(), 3);
    assert_eq!(requests[1].messages[0].content, "first question");
    assert_eq!(requests[1].messages[1].content, "first answer");
    assert_eq!(requests[1].messages[2].content, "second question");
    let summary = sessions
        .get_session(&session_id)
        .expect("summary")
        .expect("session");
    assert_eq!(summary.message_count, 4);
    assert_eq!(summary.last_run_id.as_deref(), Some(second.run_id.as_str()));
}

#[tokio::test]
async fn resumed_legacy_session_projects_oversized_tool_history_without_a_context_service() {
    assert_legacy_tool_history_projection("echo", false).await;
}

#[tokio::test]
async fn resumed_native_history_archives_before_provider_dispatch_without_a_context_service() {
    for tool_name in ["computer.windows", "browser.snapshot"] {
        assert_legacy_tool_history_projection(tool_name, true).await;
    }
}

#[tokio::test]
async fn resumed_legacy_native_history_keeps_unknown_outcomes_without_a_context_service() {
    for tool_name in ["computer.windows", "browser.snapshot"] {
        assert_legacy_tool_history_projection(tool_name, false).await;
    }
}

async fn assert_legacy_tool_history_projection(tool_name: &str, archived: bool) {
    let provider = Arc::new(ScriptedProvider::new(vec![turn(vec![
        ProviderEvent::FinalOutput {
            text: "continued".into(),
        },
    ])]));
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let sessions = Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal)));
    sessions
        .create_session("legacy-large", Some("legacy"), test_actor())
        .expect("session");
    let mut legacy_messages = [
        ModelMessage {
            agent_message_origin: None,
            role: ModelMessageRole::User,
            content: "old request".into(),
            tool_call_id: None,
            tool_calls: Vec::new(),
        },
        ModelMessage {
            agent_message_origin: None,
            role: ModelMessageRole::Assistant,
            content: String::new().into(),
            tool_call_id: None,
            tool_calls: vec![ModelToolCall {
                call_id: "legacy-large-call".into(),
                name: tool_name.into(),
                arguments: json!({"text": "old"}),
            }],
        },
        ModelMessage {
            agent_message_origin: None,
            role: ModelMessageRole::Tool,
            content: "x".repeat(900_000).into(),
            tool_call_id: Some("legacy-large-call".into()),
            tool_calls: Vec::new(),
        },
    ];
    if archived {
        legacy_messages[2] = tool_result_observation_messages(&[ToolResult {
            call_id: "legacy-large-call".into(),
            name: tool_name.into(),
            output: "x".repeat(900_000),
            exit_code: 0,
            images: Vec::new(),
        }])
        .remove(0);
    }
    let canonical_result = legacy_messages[2].clone();
    for message in legacy_messages {
        sessions
            .append_message("legacy-large", "legacy-run", message, test_actor())
            .expect("legacy message");
    }
    let service = AgentService::new(
        Arc::clone(&journal),
        Arc::clone(&provider) as Arc<dyn ModelProvider>,
        Arc::new(StaticToolRegistry::builtins(&["echo".into()]).expect("catalog")),
        Arc::new(EchoTools),
        Arc::clone(&sessions) as Arc<dyn SessionRepository>,
    );

    service
        .run_in_session("primary", "test", "continue", 1, Some("legacy-large"))
        .await
        .expect("resumed run");

    let requests = provider.requests.lock().expect("requests");
    let projected = requests[0]
        .messages
        .iter()
        .find(|message| message.role == ModelMessageRole::Tool)
        .expect("projected legacy tool result");
    assert!(serde_json::to_vec(projected).expect("message").len() <= MAX_MODEL_TOOL_MESSAGE_BYTES);
    let output: Value = serde_json::from_str(projected.content.plain_text().as_ref()).unwrap();
    assert_eq!(
        output
            .pointer("/data/_colossusArchived")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        archived
    );
    colossus_contracts::validate_model_transcript(&requests[0].messages).unwrap();
    drop(requests);
    let canonical = sessions
        .list_messages("legacy-large")
        .expect("canonical messages");
    assert_eq!(canonical[2].message, canonical_result);
}

#[tokio::test]
async fn released_partial_stream_is_durable_before_unknown_outcome() {
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let service = AgentService::new(
        Arc::clone(&journal),
        Arc::new(PartialFailureProvider),
        Arc::new(StaticToolRegistry::builtins(&[]).expect("catalog")),
        Arc::new(EchoTools),
        Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal))),
    );
    let error = service
        .run("primary", "test", "interrupt", 1)
        .await
        .expect_err("interrupted stream");
    assert!(error.outcome_unknown());
    assert!(matches!(
        error,
        AgentError::Provider(ModelProviderError::OutcomeUnknown(_))
    ));
    let events = journal.read_global(1, 30).expect("events");
    let delta = events
        .iter()
        .find(|event| event.event_type == "model.delta.v1")
        .expect("durable partial delta");
    assert_eq!(
        journal.decrypt_payload(delta).expect("payload")["text"],
        "partial"
    );
    assert!(events.iter().any(|event| event.event_type == "error.v1"));
}

#[tokio::test]
async fn explicit_diagnostics_capture_a_post_tool_failure_without_persisting_the_body() {
    let provider = Arc::new(MidRunDiagnosticProvider {
        calls: AtomicUsize::new(0),
    });
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let service = AgentService::new(
        Arc::clone(&journal),
        Arc::clone(&provider) as Arc<dyn ModelProvider>,
        Arc::new(StaticToolRegistry::builtins(&["echo".into()]).expect("catalog")),
        Arc::new(EchoTools),
        Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal))),
    );
    let mut observer = RecordingRunObserver::default();
    let error = service
        .run_in_session_with_skills_stream_controlled_with_provider_diagnostics(
            "primary",
            "test",
            "call a tool",
            3,
            None,
            &[],
            &mut observer,
            &RunControl::default(),
        )
        .await
        .expect_err("second provider turn must fail");
    let AgentError::Provider(ModelProviderError::ResponseDiagnostic { diagnostic, .. }) = error
    else {
        panic!("expected typed provider response diagnostic");
    };
    assert_eq!(diagnostic.status, 400);
    assert!(diagnostic.body.contains("mid-run-private-diagnostic"));
    assert_eq!(provider.calls.load(Ordering::Acquire), 2);

    let events = journal.read_global(1, 100).expect("events");
    assert!(
        events
            .iter()
            .any(|event| event.event_type == "tool.call.completed.v1")
    );
    assert!(events.iter().any(|event| event.event_type == "error.v1"));
    for event in &events {
        let payload = journal.decrypt_payload(event).expect("event payload");
        assert!(!payload.to_string().contains("mid-run-private-diagnostic"));
    }
    assert!(
        observer
            .events
            .iter()
            .all(|event| !format!("{event:?}").contains("mid-run-private-diagnostic"))
    );
}

struct RejectRunOwnership(AtomicUsize);

#[derive(Default)]
struct PendingCleanupProvider {
    started: AtomicUsize,
    finished: Mutex<Vec<String>>,
}

#[async_trait]
impl ModelProvider for PendingCleanupProvider {
    fn route(&self, role: &str) -> Result<ProviderRoute, ModelProviderError> {
        Ok(test_route(role, "pending-cleanup"))
    }
    fn finish_run_candidates(&self, run_id: &str) {
        self.finished.lock().unwrap().push(run_id.into());
    }
    async fn turn(
        &self,
        _role: &str,
        _request: ModelRequest,
        _context: ExecutionContext,
    ) -> Result<ProviderTurn, ModelProviderError> {
        self.started.fetch_add(1, Ordering::SeqCst);
        std::future::pending().await
    }
}

#[tokio::test]
async fn dropping_an_owned_run_without_lifecycle_releases_provider_candidates() {
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let provider = Arc::new(PendingCleanupProvider::default());
    let service = AgentService::new(
        journal.clone(),
        provider.clone(),
        Arc::new(StaticToolRegistry::builtins(&["echo".into()]).unwrap()),
        Arc::new(EchoTools),
        Arc::new(EventSourcedSessionRepository::new(journal)),
    );
    let mut running = Box::pin(service.run("primary", "test", "pending", 1));
    tokio::select! {
        result = &mut running => panic!("pending provider unexpectedly finished: {result:?}"),
        () = tokio::task::yield_now() => {}
    }
    assert_eq!(provider.started.load(Ordering::SeqCst), 1);
    drop(running);
    let finished = provider.finished.lock().unwrap();
    assert_eq!(finished.len(), 1);
    assert!(!finished[0].is_empty());
}

#[async_trait]
impl colossus_ports::AgentRunLifecycle for RejectRunOwnership {
    fn begin_run(
        &self,
        _context: &ExecutionContext,
        _initiator: &Actor,
        _control: RunControl,
    ) -> Result<(), ToolError> {
        Err(ToolError::Failed("duplicate active run".into()))
    }
    fn cancel_run(&self, _run_id: &str) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
    async fn finish_run(&self, _run_id: &str) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}
#[tokio::test]
async fn rejected_run_registration_never_cancels_another_owners_sessions() {
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let lifecycle = Arc::new(RejectRunOwnership(AtomicUsize::new(0)));
    let provider = Arc::new(ScriptedProvider::new(vec![]));
    let service = AgentService::new(
        Arc::clone(&journal),
        provider.clone(),
        Arc::new(StaticToolRegistry::builtins(&["echo".into()]).expect("catalog")),
        Arc::new(EchoTools),
        Arc::new(EventSourcedSessionRepository::new(journal)),
    )
    .with_run_lifecycle(lifecycle.clone());
    assert!(service.run("primary", "test", "test", 1).await.is_err());
    assert_eq!(lifecycle.0.load(Ordering::SeqCst), 0);
    assert!(
        provider.finished_runs.lock().unwrap().is_empty(),
        "rejected duplicate registration cannot release another run's provider state"
    );
}
