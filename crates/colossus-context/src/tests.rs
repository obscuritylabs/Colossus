use super::*;
use colossus_contracts::{
    ModelCapabilities, ModelLimits, ModelToolCall, ProviderContinuationView, ProviderRoute,
    ProviderTurn,
};
use colossus_ports::ModelProviderError;
use colossus_session::EventSourcedSessionRepository;
use colossus_testkit::InMemoryEventJournal;
use colossus_tools::MAX_MODEL_TOOL_TURN_BYTES;
use colossus_work::{EventSourcedWorkRepository, WorkService};
use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};

struct SummaryProvider {
    output: Option<String>,
    calls: AtomicUsize,
}

struct BudgetSummaryProvider {
    summary_route: ProviderRoute,
    requests: Mutex<Vec<ModelRequest>>,
}

struct StaticMemories(Vec<MemoryRecord>);

struct UnexpectedReplayRetrieval;

#[async_trait]
impl MemoryRetriever for UnexpectedReplayRetrieval {
    async fn relevant(
        &self,
        _query: &str,
        _session_id: &str,
        _context: ExecutionContext,
        _limit: usize,
    ) -> Result<Vec<MemoryRecord>, StoreError> {
        panic!("a frozen exchange must not retrieve a new context prefix")
    }
}

#[async_trait]
impl MemoryRetriever for StaticMemories {
    async fn relevant(
        &self,
        _query: &str,
        _session_id: &str,
        _context: ExecutionContext,
        limit: usize,
    ) -> Result<Vec<MemoryRecord>, StoreError> {
        Ok(self.0.iter().take(limit).cloned().collect())
    }
}

type Fixture = (
    Arc<dyn EventJournal>,
    Arc<dyn SessionRepository>,
    Arc<dyn ContextRepository>,
    ContextService,
);

#[async_trait]
impl ModelProvider for SummaryProvider {
    fn route(&self, role: &str) -> Result<ProviderRoute, ModelProviderError> {
        Ok(model_route(role))
    }

    async fn turn(
        &self,
        _role: &str,
        _request: ModelRequest,
        _context: ExecutionContext,
    ) -> Result<ProviderTurn, ModelProviderError> {
        self.calls.fetch_add(1, Ordering::AcqRel);
        self.output.as_ref().map_or_else(
            || Err(ModelProviderError::Failed("summary failed".into())),
            |output| {
                Ok(ProviderTurn {
                    profile: "summary".into(),
                    model_profile: "summary".into(),
                    provider_profile: "summary-provider".into(),
                    provider: "test".into(),
                    model: "summary-model".into(),
                    response_id: None,
                    events: vec![ProviderEvent::FinalOutput {
                        text: output.clone(),
                    }],
                })
            },
        )
    }
}

#[async_trait]
impl ModelProvider for BudgetSummaryProvider {
    fn route(&self, role: &str) -> Result<ProviderRoute, ModelProviderError> {
        if role == "context_summarizer" {
            Ok(self.summary_route.clone())
        } else {
            Ok(model_route(role))
        }
    }

    async fn turn(
        &self,
        role: &str,
        request: ModelRequest,
        _context: ExecutionContext,
    ) -> Result<ProviderTurn, ModelProviderError> {
        assert_eq!(role, "context_summarizer");
        self.requests.lock().expect("requests").push(request);
        Ok(ProviderTurn {
            profile: self.summary_route.model_profile.clone(),
            model_profile: self.summary_route.model_profile.clone(),
            provider_profile: self.summary_route.provider_profile.clone(),
            provider: self.summary_route.provider.clone(),
            model: self.summary_route.model.clone(),
            response_id: None,
            events: vec![ProviderEvent::FinalOutput {
                text: "budgeted model summary".into(),
            }],
        })
    }
}

fn model_route(role: &str) -> ProviderRoute {
    ProviderRoute {
        role: role.into(),
        profile: "summary".into(),
        model_profile: "summary".into(),
        provider_profile: "summary-provider".into(),
        provider: "test".into(),
        model: "summary-model".into(),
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

#[tokio::test]
async fn fitted_active_snapshot_is_reused_for_unchanged_history() {
    let provider = Arc::new(SummaryProvider {
        output: Some("summary ".repeat(1_500)),
        calls: AtomicUsize::new(0),
    });
    let config = ContextConfig {
        preserve_recent_messages: 2,
        ..ContextConfig::default()
    };
    let (_journal, _sessions, snapshots, service) =
        fixture(config, Arc::clone(&provider) as Arc<dyn ModelProvider>);
    let messages = vec![
        message(ModelMessageRole::User, "old requirement ".repeat(1_400)),
        message(ModelMessageRole::Assistant, "old result"),
        message(ModelMessageRole::User, "continue"),
        message(ModelMessageRole::Assistant, "recent result"),
    ];
    let first = service
        .prepare(preparation_request(messages.clone(), false))
        .await
        .expect("first preparation");
    let second = service
        .prepare(preparation_request(messages, false))
        .await
        .expect("reused preparation");
    assert!(first.snapshot_created);
    assert!(!second.snapshot_created);
    assert_eq!(second.token_estimate, first.token_estimate);
    assert_eq!(snapshots.list("session-1").expect("snapshots").len(), 1);
    assert_eq!(provider.calls.load(Ordering::Acquire), 1);
}

#[tokio::test]
async fn disabled_auto_compaction_still_enforces_input_budget() {
    let provider = Arc::new(SummaryProvider {
        output: None,
        calls: AtomicUsize::new(0),
    });
    let config = ContextConfig {
        auto_compaction: false,
        ..ContextConfig::default()
    };
    let (_journal, _sessions, snapshots, service) =
        fixture(config, provider as Arc<dyn ModelProvider>);
    let messages = vec![message(ModelMessageRole::User, "x".repeat(15_000))];
    let error = service
        .prepare(preparation_request(messages, false))
        .await
        .expect_err("over-budget request");
    assert!(matches!(
        error,
        ContextError::BudgetExceeded(ContextBudgetExceeded {
            resource: colossus_ports::ContextBudgetResource::Tokens,
            scope: ContextBudgetScope::PreparedRequest,
            required,
            limit: 3_072,
        }) if required > 3_072
    ));
    assert!(snapshots.list("session-1").expect("snapshots").is_empty());
}

#[tokio::test]
async fn failed_preparation_never_activates_a_candidate_snapshot() {
    let messages = vec![
        message(ModelMessageRole::User, "old requirement ".repeat(1_400)),
        message(ModelMessageRole::Assistant, "old result"),
        message(ModelMessageRole::User, "r".repeat(900)),
        message(ModelMessageRole::Assistant, "recent result"),
    ];
    let mut rejected = 0;
    for budget in (300..1_000).step_by(25) {
        let provider = Arc::new(SummaryProvider {
            output: Some("summary ".repeat(1_500)),
            calls: AtomicUsize::new(0),
        });
        let config = ContextConfig {
            preserve_recent_messages: 2,
            ..ContextConfig::default()
        };
        let (_journal, _sessions, snapshots, service) =
            fixture(config, provider as Arc<dyn ModelProvider>);
        let mut request = preparation_request(messages.clone(), false);
        request.route.limits.input_budget_tokens = budget;
        request.route.limits.context_window_tokens = budget + 1_024;
        if service.prepare(request).await.is_err() {
            rejected += 1;
            assert!(
                snapshots.list("session-1").expect("snapshots").is_empty(),
                "failed preparation activated a snapshot at budget {budget}"
            );
        }
    }
    assert!(rejected > 0, "test must exercise a rejected preparation");
}

#[tokio::test]
async fn deterministic_summary_keeps_early_user_requirement() {
    let provider = Arc::new(SummaryProvider {
        output: None,
        calls: AtomicUsize::new(0),
    });
    let config = ContextConfig {
        model_assisted: false,
        preserve_recent_messages: 1,
        ..ContextConfig::default()
    };
    let (_journal, _sessions, _snapshots, service) =
        fixture(config, provider as Arc<dyn ModelProvider>);
    let mut messages = vec![message(
        ModelMessageRole::User,
        "USER_REQUIREMENT: Preserve the public API",
    )];
    for index in 0..20 {
        messages.push(message(
            ModelMessageRole::Assistant,
            format!("progress update {index:02}"),
        ));
    }
    messages.push(message(ModelMessageRole::User, "continue"));
    let mut request = preparation_request(messages, true);
    request.force = true;
    let prepared = service.prepare(request).await.expect("forced compaction");
    assert!(
        prepared.messages[0]
            .content
            .plain_text()
            .contains("USER_REQUIREMENT: Preserve the public API")
    );
}

#[test]
fn deterministic_summary_keeps_files_from_released_text_observations() {
    let results = [colossus_contracts::ToolResult {
        call_id: "read-source".into(),
        name: "filesystem.read".into(),
        output: json!({"path":"src/main.rs","content":"source evidence"}).to_string(),
        exit_code: 0,
        images: vec![],
    }];
    let mut source = colossus_tools::tool_result_observation_messages(&results);
    assert!(matches!(source[0].content, ModelContent::Parts(_)));
    let mut legacy = message(
        ModelMessageRole::Tool,
        json!({"file":"src/legacy.rs"}).to_string(),
    );
    legacy.tool_call_id = Some("legacy-read".into());
    source.push(legacy);
    let snapshot = deterministic_snapshot("session-1", &source);
    assert_eq!(
        snapshot.files_touched,
        ["src/legacy.rs".to_owned(), "src/main.rs".to_owned()]
    );
    assert!(snapshot.summary.contains("src/main.rs"));
    assert!(snapshot.summary.contains("src/legacy.rs"));
}

fn preparation_request(messages: Vec<ModelMessage>, force: bool) -> ContextPreparationRequest {
    ContextPreparationRequest {
        continuation: None,
        session_id: "session-1".into(),
        instructions: "test".into(),
        messages,
        tools: Vec::new(),
        route: model_route("primary"),
        context: execution_context(),
        force,
    }
}

#[tokio::test]
async fn server_continuation_reserves_budget_and_falls_back_at_local_threshold() {
    let provider: Arc<dyn ModelProvider> = Arc::new(SummaryProvider {
        output: None,
        calls: AtomicUsize::new(0),
    });
    let config = ContextConfig {
        preserve_recent_messages: 2,
        model_assisted: false,
        ..ContextConfig::default()
    };
    let (_journal, _sessions, snapshots, service) = fixture(config, provider);
    let messages = vec![
        message(ModelMessageRole::User, "old requirement ".repeat(1_400)),
        message(ModelMessageRole::Assistant, "old response"),
        message(ModelMessageRole::User, "continue"),
        message(ModelMessageRole::Assistant, "recent response"),
    ];
    let mut request = preparation_request(messages, false);
    request.continuation = Some(ProviderContinuationView {
        replay: false,
        context_binding_hash: hex::encode(<sha2::Sha256 as sha2::Digest>::digest(b"[]")),
        id: "safe-reference".into(),
        covered_count: 2,
        reserved_tokens: 100,
        bytes: 300,
    });
    let selected = service.prepare(request.clone()).await.unwrap();
    assert_eq!(selected.continuation_id.as_deref(), Some("safe-reference"));
    assert_eq!(selected.messages, request.messages[2..]);
    assert!(selected.token_estimate >= 100);
    assert!(snapshots.list("session-1").unwrap().is_empty());
    request.continuation.as_mut().unwrap().reserved_tokens = selected.threshold_tokens + 1;
    let fallback = service.prepare(request).await.unwrap();
    assert!(fallback.continuation_id.is_none());
    assert!(fallback.snapshot_created);
    assert!(fallback.token_estimate <= fallback.input_budget_tokens);
    assert_eq!(snapshots.list("session-1").unwrap().len(), 1);
}

fn message(role: ModelMessageRole, content: impl Into<String>) -> ModelMessage {
    ModelMessage {
        agent_message_origin: None,
        role,
        content: ModelContent::from(content.into()),
        tool_call_id: None,
        tool_calls: Vec::new(),
    }
}

fn sequential_knowledge_messages(count: usize, result_bytes: usize) -> Vec<ModelMessage> {
    let mut messages = vec![message(
        ModelMessageRole::User,
        "correlate the production incidents",
    )];
    for index in 0..count {
        let call_id = format!("knowledge-{index}");
        let mut assistant = message(ModelMessageRole::Assistant, "");
        assistant.tool_calls.push(ModelToolCall {
            call_id: call_id.clone(),
            name: "mcp.call".into(),
            arguments: json!({
                "server": "knowledge",
                "tool": "knowledge.search",
                "arguments": {"query": format!("incident {index}")},
            }),
        });
        messages.push(assistant);
        messages.push(ModelMessage {
            agent_message_origin: None,
            role: ModelMessageRole::Tool,
            content: json!({
                "audit_id": format!("audit-{index}"),
                "results": [{
                    "title": format!("incident result {index}"),
                    "content": "x".repeat(result_bytes),
                }],
            })
            .to_string()
            .into(),
            tool_call_id: Some(call_id),
            tool_calls: Vec::new(),
        });
    }
    messages
}

fn image(index: usize, size_bytes: u64) -> ModelImageReference {
    ModelImageReference {
        artifact_id: format!("artifact-{index:064x}"),
        file_name: format!("image-{index}.png"),
        media_type: "image/png".into(),
        size_bytes,
        sha256: format!("{:064x}", index.saturating_add(1)),
        width_pixels: 1_024,
        height_pixels: 1_024,
        detail: colossus_contracts::ModelImageDetail::Auto,
    }
}

fn image_message(images: impl IntoIterator<Item = ModelImageReference>) -> ModelMessage {
    ModelMessage {
        agent_message_origin: None,
        role: ModelMessageRole::User,
        content: ModelContent::Parts(
            images
                .into_iter()
                .map(|image| ModelContentPart::Image { image })
                .collect(),
        ),
        tool_call_id: None,
        tool_calls: Vec::new(),
    }
}

#[test]
fn image_accounting_covers_documented_patch_tile_and_unknown_families() {
    assert_eq!(image_token_cost("gpt-5.6-sol", 1_024, 1_024), 1_229);
    assert_eq!(image_token_cost("gpt-5.5", 10_000, 10_000), 12_000);
    assert_eq!(image_token_cost("gpt-5.4", 2_048, 2_048), 3_000);
    assert_eq!(image_token_cost("gpt-5.2", 2_048, 2_048), 4_916);
    assert_eq!(image_token_cost("gpt-4.1-mini", 1_024, 1_024), 1_659);
    assert_eq!(image_token_cost("gpt-5.1", 1_024, 1_024), 630);
    assert_eq!(image_token_cost("gpt-4o", 1_024, 1_024), 765);
    assert_eq!(image_token_cost("gpt-4o-mini", 1_024, 1_024), 25_501);
    assert!(image_token_cost("unknown-compatible", 1_024, 1_024) >= 25_501);
}

#[test]
fn image_compaction_deterministically_keeps_newest_images_without_mutating_history() {
    let canonical = vec![image_message((0..17).map(|index| image(index, 1)))];
    let prepared = compact_excess_images(&canonical);

    assert_eq!(canonical[0].content.images().count(), 17);
    assert_eq!(prepared[0].content.images().count(), 16);
    let ModelContent::Parts(parts) = &prepared[0].content else {
        panic!("multipart content");
    };
    assert!(matches!(
        &parts[0],
        ModelContentPart::Text { text } if text.contains("image-0.png")
    ));
    assert!(matches!(
        &parts[16],
        ModelContentPart::Image { image } if image.file_name == "image-16.png"
    ));
}

#[test]
fn tool_image_compaction_keeps_a_new_batch_without_mutating_canonical_views() {
    let mut earlier = image_message((0..16).map(|index| image(index, 1)));
    earlier.role = ModelMessageRole::Tool;
    earlier.tool_call_id = Some("earlier-view".into());
    let mut newer = image_message([image(16, 1)]);
    newer.role = ModelMessageRole::Tool;
    newer.tool_call_id = Some("newer-view".into());
    let canonical = vec![earlier, newer];
    let prepared = compact_excess_images(&canonical);
    assert_eq!(
        canonical
            .iter()
            .flat_map(|message| message.content.images())
            .count(),
        17
    );
    assert_eq!(
        prepared
            .iter()
            .flat_map(|message| message.content.images())
            .count(),
        16
    );
    assert_eq!(
        prepared[1].content.images().next().unwrap().file_name,
        "image-16.png"
    );
    assert!(prepared[0].content.plain_text().contains("image-0.png"));
}

#[tokio::test]
async fn newest_user_turn_over_image_limits_is_rejected_instead_of_compacted() {
    let provider: Arc<dyn ModelProvider> = Arc::new(SummaryProvider {
        output: None,
        calls: AtomicUsize::new(0),
    });
    let (_journal, _sessions, _snapshots, service) = fixture(ContextConfig::default(), provider);
    let error = service
        .prepare(preparation_request(
            vec![image_message((0..17).map(|index| image(index, 1)))],
            false,
        ))
        .await
        .expect_err("newest turn must fail locally");
    assert!(error.to_string().contains("newest user turn exceeds"));
}

fn fixture(config: ContextConfig, provider: Arc<dyn ModelProvider>) -> Fixture {
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let sessions: Arc<dyn SessionRepository> =
        Arc::new(EventSourcedSessionRepository::new(Arc::clone(&journal)));
    sessions
        .create_session("session-1", None, user_actor())
        .expect("session");
    let snapshots: Arc<dyn ContextRepository> =
        Arc::new(EventSourcedContextRepository::new(Arc::clone(&journal)));
    let service = ContextService::new(
        config,
        Arc::clone(&sessions),
        Arc::clone(&snapshots),
        provider,
    )
    .expect("context service");
    (journal, sessions, snapshots, service)
}

fn execution_context() -> ExecutionContext {
    ExecutionContext {
        correlation_id: "run-1".into(),
        session_id: Some("session-1".into()),
        run_id: Some("run-1".into()),
        ..ExecutionContext::default()
    }
}

#[tokio::test]
async fn automatic_compaction_preserves_recent_tail_and_raw_history() {
    let provider = Arc::new(SummaryProvider {
        output: None,
        calls: AtomicUsize::new(0),
    });
    let config = ContextConfig {
        compact_at_percent: 50,
        target_percent: 30,
        preserve_recent_messages: 2,
        ..ContextConfig::default()
    };
    let (_journal, sessions, snapshots, service) =
        fixture(config, provider.clone() as Arc<dyn ModelProvider>);
    let messages = vec![
        message(
            ModelMessageRole::User,
            format!("Please implement durable context. {}", "x".repeat(6_000)),
        ),
        message(ModelMessageRole::Assistant, "work completed"),
        message(ModelMessageRole::User, "recent request"),
        message(ModelMessageRole::Assistant, "recent response"),
    ];
    for value in &messages {
        sessions
            .append_message("session-1", "run-1", value.clone(), user_actor())
            .expect("message");
    }

    let prepared = service
        .prepare(preparation_request(messages.clone(), false))
        .await
        .expect("prepared");

    assert!(prepared.compacted);
    assert!(prepared.snapshot_created);
    assert_eq!(prepared.messages.len(), 3);
    assert_eq!(prepared.messages[1].content, "recent request");
    assert_eq!(prepared.messages[2].content, "recent response");
    assert_eq!(sessions.list_messages("session-1").expect("raw").len(), 4);
    assert_eq!(snapshots.list("session-1").expect("snapshots").len(), 1);
    assert_eq!(provider.calls.load(Ordering::Acquire), 1);
    assert_eq!(prepared.strategy.as_deref(), Some("deterministic"));
}

#[tokio::test]
async fn bounded_recent_tool_result_allows_automatic_compaction() {
    let provider = Arc::new(SummaryProvider {
        output: None,
        calls: AtomicUsize::new(0),
    });
    let config = ContextConfig {
        compact_at_percent: 70,
        target_percent: 45,
        preserve_recent_messages: 2,
        ..ContextConfig::default()
    };
    let (_journal, sessions, snapshots, service) =
        fixture(config, provider.clone() as Arc<dyn ModelProvider>);
    let mut tool_call = message(ModelMessageRole::Assistant, "");
    tool_call.tool_calls.push(ModelToolCall {
        call_id: "call-summary".into(),
        name: "repo.file_summary".into(),
        arguments: json!({"path": "generated.rs", "max_lines": 500}),
    });
    let tool_result = ModelMessage {
        agent_message_origin: None,
        role: ModelMessageRole::Tool,
        content: "x".repeat(60 * 1024).into(),
        tool_call_id: Some("call-summary".into()),
        tool_calls: Vec::new(),
    };
    let messages = vec![
        message(
            ModelMessageRole::User,
            format!("old request {}", "x".repeat(300_000)),
        ),
        message(ModelMessageRole::Assistant, "old response"),
        message(ModelMessageRole::User, "summarize generated.rs"),
        tool_call,
        tool_result.clone(),
    ];
    for value in &messages {
        sessions
            .append_message("session-1", "run-1", value.clone(), user_actor())
            .expect("message");
    }
    let mut request = preparation_request(messages, false);
    request.route.limits = ModelLimits {
        context_window_tokens: 128_000,
        max_output_tokens: 16_000,
        safety_margin_tokens: 12_800,
        input_budget_tokens: 99_200,
    };

    let prepared = service.prepare(request).await.expect("prepared");

    assert!(prepared.compacted);
    assert!(prepared.snapshot_created);
    assert!(prepared.token_estimate <= prepared.input_budget_tokens);
    assert_eq!(prepared.messages.last(), Some(&tool_result));
    assert_eq!(snapshots.list("session-1").expect("snapshots").len(), 1);
}

#[tokio::test]
async fn prior_native_history_is_archived_before_budgeting_without_rewriting_evidence() {
    let provider: Arc<dyn ModelProvider> = Arc::new(SummaryProvider {
        output: None,
        calls: AtomicUsize::new(0),
    });
    let (_journal, sessions, snapshots, service) = fixture(ContextConfig::default(), provider);
    let mut assistant = message(ModelMessageRole::Assistant, "");
    assistant.tool_calls.push(ModelToolCall {
        call_id: "old-windows".into(),
        name: "computer.windows".into(),
        arguments: json!({}),
    });
    let windows = (0..128)
        .map(|index| {
            json!({
                "window_id":format!("cu_w_{index:032x}"),"title":"x".repeat(512),
                "application_name":"Fixture","rect":{"x":0,"y":0,"width":640,"height":480},
                "foreground":false,"available":true,"unavailable_reason":null,
            })
        })
        .collect::<Vec<_>>();
    let tool =
        colossus_tools::tool_result_observation_messages(&[colossus_contracts::ToolResult {
            call_id: "old-windows".into(),
            name: "computer.windows".into(),
            output: json!({"windows":windows}).to_string(),
            exit_code: 0,
            images: vec![],
        }])
        .remove(0);
    let messages = vec![
        message(ModelMessageRole::User, "Inspect the app"),
        assistant,
        tool.clone(),
        message(
            ModelMessageRole::Assistant,
            "The earlier inspection is complete.",
        ),
        message(ModelMessageRole::User, "Start the next request"),
    ];
    for value in &messages {
        sessions
            .append_message("session-1", "prior-native-run", value.clone(), user_actor())
            .unwrap();
    }

    let prepared = service
        .prepare(preparation_request(messages.clone(), false))
        .await
        .unwrap();

    assert!(
        !prepared.snapshot_created,
        "stale window trees must not force a model summary"
    );
    assert!(prepared.token_estimate < prepared.threshold_tokens);
    assert_eq!(prepared.messages.len(), messages.len());
    assert_eq!(prepared.messages.last(), messages.last());
    assert_eq!(prepared.messages[2].tool_call_id, tool.tool_call_id);
    let archived: Value = serde_json::from_str(&prepared.messages[2].content.plain_text()).unwrap();
    assert_eq!(archived["data"]["_colossusArchived"], true);
    colossus_contracts::validate_model_transcript(&prepared.messages).unwrap();
    assert_eq!(
        sessions.list_messages("session-1").unwrap()[2].message,
        tool
    );
    assert!(snapshots.list("session-1").unwrap().is_empty());
}

#[tokio::test]
async fn oversized_legacy_tool_result_is_projected_without_rewriting_canonical_history() {
    let provider: Arc<dyn ModelProvider> = Arc::new(SummaryProvider {
        output: None,
        calls: AtomicUsize::new(0),
    });
    let (_journal, sessions, snapshots, service) = fixture(ContextConfig::default(), provider);
    let mut assistant = message(ModelMessageRole::Assistant, "");
    assistant.tool_calls.push(ModelToolCall {
        call_id: "call-legacy-mcp".into(),
        name: "mcp.call".into(),
        arguments: json!({"server": "jira", "tool": "jira_get_issue", "arguments": {}}),
    });
    let legacy_tool = ModelMessage {
        agent_message_origin: None,
        role: ModelMessageRole::Tool,
        content: "x".repeat(900_000).into(),
        tool_call_id: Some("call-legacy-mcp".into()),
        tool_calls: Vec::new(),
    };
    let messages = vec![
        message(ModelMessageRole::User, "load PAY-119"),
        assistant,
        legacy_tool.clone(),
    ];
    for value in &messages {
        sessions
            .append_message("session-1", "legacy-run", value.clone(), user_actor())
            .expect("canonical message");
    }
    let mut request = preparation_request(messages, false);
    request.route.limits = ModelLimits {
        context_window_tokens: 128_000,
        max_output_tokens: 16_000,
        safety_margin_tokens: 12_800,
        input_budget_tokens: 99_200,
    };

    let prepared = service
        .prepare(request)
        .await
        .expect("prepared legacy turn");

    assert!(!prepared.snapshot_created);
    assert!(
        model_request_bytes("test", &prepared.messages, &[]) <= MAX_PREPARED_MODEL_REQUEST_BYTES
    );
    let prepared_tool = prepared.messages.last().expect("prepared tool message");
    assert_eq!(prepared_tool.tool_call_id, legacy_tool.tool_call_id);
    assert!(
        serde_json::from_str::<Value>(
            prepared_tool
                .content
                .as_text()
                .expect("scalar tool observation"),
        )
        .expect("valid observation")["_colossusToolObservation"]["truncated"]
            == true
    );
    let canonical = sessions
        .list_messages("session-1")
        .expect("canonical history");
    assert_eq!(canonical.len(), 3);
    assert_eq!(canonical[2].message, legacy_tool);
    assert!(snapshots.list("session-1").expect("snapshots").is_empty());
}

#[tokio::test]
async fn zero_preserved_messages_compacts_the_complete_history_without_indexing_past_it() {
    let provider: Arc<dyn ModelProvider> = Arc::new(SummaryProvider {
        output: None,
        calls: AtomicUsize::new(0),
    });
    let config = ContextConfig {
        preserve_recent_messages: 0,
        ..ContextConfig::default()
    };
    let (_journal, _sessions, snapshots, service) = fixture(config, provider);
    let messages = vec![
        message(ModelMessageRole::User, "old request"),
        message(ModelMessageRole::Assistant, "old response"),
    ];

    let prepared = service
        .prepare(preparation_request(messages, true))
        .await
        .expect("forced complete compaction");

    assert!(prepared.snapshot_created);
    assert_eq!(prepared.messages.len(), 1);
    assert_eq!(snapshots.list("session-1").expect("snapshots").len(), 1);
}

#[tokio::test]
async fn provider_policy_byte_budget_triggers_compaction_before_large_model_token_threshold() {
    let provider = Arc::new(SummaryProvider {
        output: None,
        calls: AtomicUsize::new(0),
    });
    let config = ContextConfig {
        preserve_recent_messages: 2,
        ..ContextConfig::default()
    };
    let (_journal, sessions, snapshots, service) =
        fixture(config, provider as Arc<dyn ModelProvider>);
    let messages = vec![
        message(
            ModelMessageRole::User,
            format!(
                "old large request {}",
                "x".repeat(MAX_PREPARED_MODEL_REQUEST_BYTES)
            ),
        ),
        message(ModelMessageRole::Assistant, "old response"),
        message(ModelMessageRole::User, "recent request"),
        message(ModelMessageRole::Assistant, "recent response"),
    ];
    for value in &messages {
        sessions
            .append_message("session-1", "run-1", value.clone(), user_actor())
            .expect("message");
    }
    let mut request = preparation_request(messages, false);
    request.route.limits = ModelLimits {
        context_window_tokens: 1_050_000,
        max_output_tokens: 128_000,
        safety_margin_tokens: 105_000,
        input_budget_tokens: 817_000,
    };
    let original_estimate =
        estimate_tokens(&request.instructions, &request.messages, &request.tools);
    assert!(
        original_estimate
            < ContextConfig::default().threshold_tokens(request.route.limits.input_budget_tokens)
    );

    let prepared = service.prepare(request).await.expect("prepared");

    assert!(prepared.compacted);
    assert!(prepared.snapshot_created);
    assert!(
        model_request_bytes("test", &prepared.messages, &[]) <= MAX_PREPARED_MODEL_REQUEST_BYTES
    );
    assert_eq!(snapshots.list("session-1").expect("snapshots").len(), 1);
}

#[tokio::test]
async fn automatic_byte_compaction_can_summarize_completed_turns_in_the_recent_window() {
    for preserve_recent_messages in [3, 8] {
        let provider: Arc<dyn ModelProvider> = Arc::new(SummaryProvider {
            output: None,
            calls: AtomicUsize::new(0),
        });
        let config = ContextConfig {
            preserve_recent_messages,
            model_assisted: false,
            ..ContextConfig::default()
        };
        let (_, sessions, snapshots, service) = fixture(config, provider);
        let messages = vec![
            message(ModelMessageRole::User, "original request"),
            message(ModelMessageRole::Assistant, "original response"),
            message(
                ModelMessageRole::User,
                "x".repeat(MAX_PREPARED_MODEL_REQUEST_BYTES),
            ),
            message(ModelMessageRole::Assistant, "recent response"),
            message(ModelMessageRole::User, "Keep my newest guidance verbatim."),
        ];
        for entry in &messages {
            sessions
                .append_message("session-1", "run-1", entry.clone(), user_actor())
                .unwrap();
        }
        let mut request = preparation_request(messages.clone(), false);
        request.route.limits.input_budget_tokens = 817_000;

        let prepared = service.prepare(request).await.unwrap();

        assert!(prepared.snapshot_created);
        assert_eq!(prepared.messages.last(), messages.last());
        assert_eq!(
            snapshots.list("session-1").unwrap()[0].source_end_sequence,
            4
        );
        assert!(
            model_request_bytes("test", &prepared.messages, &[])
                <= MAX_PREPARED_MODEL_REQUEST_BYTES
        );
        let canonical = sessions.list_messages("session-1").unwrap();
        assert_eq!(
            canonical
                .into_iter()
                .map(|entry| entry.message)
                .collect::<Vec<_>>(),
            messages
        );
    }
}

#[tokio::test]
async fn usable_active_snapshot_survives_when_recent_keep_leaves_no_new_cutoff() {
    let provider: Arc<dyn ModelProvider> = Arc::new(SummaryProvider {
        output: None,
        calls: AtomicUsize::new(0),
    });
    let (_, _, snapshots, service) = fixture(ContextConfig::default(), provider);
    let snapshot = snapshots
        .create(
            ContextSnapshot {
                id: "active-snapshot".into(),
                session_id: "session-1".into(),
                source_start_sequence: 1,
                source_end_sequence: 2,
                summary: "already compacted".into(),
                pinned_facts: Vec::new(),
                open_tasks: Vec::new(),
                files_touched: Vec::new(),
                notable_tool_results: Vec::new(),
                strategy: "deterministic".into(),
                created_at: String::new(),
            },
            user_actor(),
        )
        .unwrap();
    let latest = message(ModelMessageRole::User, "g".repeat(6_650));
    let mut request = preparation_request(
        vec![
            message(ModelMessageRole::User, "prior".repeat(3_000)),
            message(ModelMessageRole::Assistant, "already finished"),
            latest.clone(),
        ],
        false,
    );
    request.route.limits.input_budget_tokens = 2_600;
    let prepared = service.prepare(request).await.unwrap();
    assert!(prepared.original_token_estimate > prepared.input_budget_tokens);
    assert!(prepared.token_estimate > prepared.threshold_tokens);
    assert!(prepared.token_estimate <= prepared.input_budget_tokens);
    assert_eq!(prepared.snapshot_id, Some(snapshot.id));
    assert!(prepared.compacted);
    assert!(!prepared.snapshot_created);
    assert_eq!(prepared.messages.last(), Some(&latest));
    assert_eq!(snapshots.list("session-1").unwrap().len(), 1);
}

#[tokio::test]
async fn oversized_preserved_turn_returns_context_error_before_provider_dispatch() {
    let provider: Arc<dyn ModelProvider> = Arc::new(SummaryProvider {
        output: None,
        calls: AtomicUsize::new(0),
    });
    let (_journal, _sessions, snapshots, service) = fixture(ContextConfig::default(), provider);
    let messages = vec![message(
        ModelMessageRole::User,
        "x".repeat(MAX_PREPARED_MODEL_REQUEST_BYTES),
    )];
    let mut request = preparation_request(messages, false);
    request.route.limits = ModelLimits {
        context_window_tokens: 1_050_000,
        max_output_tokens: 128_000,
        safety_margin_tokens: 105_000,
        input_budget_tokens: 817_000,
    };

    let error = service
        .prepare(request)
        .await
        .expect_err("oversized newest turn must fail before provider dispatch");

    assert!(matches!(
        error,
        ContextError::BudgetExceeded(ContextBudgetExceeded {
            resource: colossus_ports::ContextBudgetResource::RequestBytes,
            scope: ContextBudgetScope::NewestTurn,
            required,
            limit,
        }) if required > limit && limit == MAX_PREPARED_MODEL_REQUEST_BYTES as u64
    ));
    assert!(snapshots.list("session-1").expect("snapshots").is_empty());
}

#[tokio::test]
async fn sequential_tool_batches_are_bounded_before_newest_turn_compaction() {
    let provider = Arc::new(SummaryProvider {
        output: None,
        calls: AtomicUsize::new(0),
    });
    let (_journal, _sessions, snapshots, service) = fixture(
        ContextConfig::default(),
        provider.clone() as Arc<dyn ModelProvider>,
    );
    let messages = sequential_knowledge_messages(27, 40_000);
    let mut request = preparation_request(messages.clone(), false);
    request.route.limits = ModelLimits {
        context_window_tokens: 1_050_000,
        max_output_tokens: 128_000,
        safety_margin_tokens: 105_000,
        input_budget_tokens: 817_000,
    };
    assert!(
        model_request_bytes(&request.instructions, &messages, &request.tools)
            > MAX_PREPARED_MODEL_REQUEST_BYTES
    );

    let prepared = service.prepare(request).await.expect("bounded context");
    let tool_bytes = prepared
        .messages
        .iter()
        .filter(|message| message.role == ModelMessageRole::Tool)
        .map(|message| serde_json::to_vec(message).expect("message").len())
        .sum::<usize>();

    assert!(tool_bytes <= MAX_MODEL_TOOL_TURN_BYTES);
    assert!(
        model_request_bytes("test", &prepared.messages, &[]) <= MAX_PREPARED_MODEL_REQUEST_BYTES
    );
    assert!(!prepared.compacted);
    assert!(!prepared.snapshot_created);
    assert_eq!(provider.calls.load(Ordering::Acquire), 0);
    assert!(snapshots.list("session-1").expect("snapshots").is_empty());
}

#[tokio::test]
async fn projected_tool_arguments_exceeding_provider_budget_fail_before_dispatch() {
    let provider = Arc::new(SummaryProvider {
        output: None,
        calls: AtomicUsize::new(0),
    });
    let (_journal, _sessions, snapshots, service) = fixture(
        ContextConfig::default(),
        provider.clone() as Arc<dyn ModelProvider>,
    );
    let mut tool_call = message(ModelMessageRole::Assistant, "");
    tool_call.tool_calls.push(ModelToolCall {
        call_id: "call-large-arguments".into(),
        name: "test.large_arguments".into(),
        arguments: json!({"payload": "\\\"".repeat(120_000)}),
    });
    let messages = vec![
        message(ModelMessageRole::User, "run the tool"),
        tool_call,
        ModelMessage {
            agent_message_origin: None,
            role: ModelMessageRole::Tool,
            content: "done".into(),
            tool_call_id: Some("call-large-arguments".into()),
            tool_calls: Vec::new(),
        },
    ];
    let mut request = preparation_request(messages, false);
    request.route.limits = ModelLimits {
        context_window_tokens: 1_050_000,
        max_output_tokens: 128_000,
        safety_margin_tokens: 105_000,
        input_budget_tokens: 817_000,
    };
    let logical_bytes = serde_json::to_vec(&ModelRequest {
        instructions: request.instructions.clone(),
        messages: request.messages.clone(),
        tools: request.tools.clone(),
        max_output_tokens: None,
    })
    .expect("logical request")
    .len();
    assert!(logical_bytes < MAX_PREPARED_MODEL_REQUEST_BYTES);
    assert!(
        model_request_bytes(&request.instructions, &request.messages, &request.tools)
            > MAX_PREPARED_MODEL_REQUEST_BYTES
    );

    let error = service
        .prepare(request)
        .await
        .expect_err("projected provider request must fail before dispatch");

    assert!(matches!(
        error,
        ContextError::BudgetExceeded(ContextBudgetExceeded {
            resource: colossus_ports::ContextBudgetResource::RequestBytes,
            scope: ContextBudgetScope::NewestTurn,
            required,
            limit,
        }) if required > limit && limit == MAX_PREPARED_MODEL_REQUEST_BYTES as u64
    ));
    assert_eq!(provider.calls.load(Ordering::Acquire), 0);
    assert!(snapshots.list("session-1").expect("snapshots").is_empty());
}

#[test]
fn byte_bounding_terminates_when_snapshot_envelope_cannot_fit() {
    let mut prepared = vec![message(
        ModelMessageRole::System,
        "[Colossus context snapshot]\nsnapshot_id: snapshot-1\nstrategy: deterministic\nsource_message_range: 1-1\n\nsummary",
    )];

    bound_summary_to_byte_limit("", &mut prepared, &[], 1);

    assert!(
        prepared[0]
            .content
            .starts_with("[Colossus context snapshot]")
    );
    assert!(prepared[0].content.ends_with("\n\n..."));
    assert!(model_request_bytes("", &prepared, &[]) > 1);
}

#[tokio::test]
async fn snapshot_envelope_is_preflighted_before_summary_effect_or_durable_write() {
    let provider = Arc::new(SummaryProvider {
        output: Some("model summary".into()),
        calls: AtomicUsize::new(0),
    });
    let config = ContextConfig {
        preserve_recent_messages: 2,
        ..ContextConfig::default()
    };
    let (_journal, _sessions, snapshots, service) =
        fixture(config, provider.clone() as Arc<dyn ModelProvider>);
    let messages = vec![
        message(ModelMessageRole::User, "old request"),
        message(ModelMessageRole::Assistant, "old response"),
        message(ModelMessageRole::User, "recent request"),
        message(ModelMessageRole::Assistant, "recent response"),
    ];
    let preserved = messages[2..].to_vec();
    let preserved_without_instructions = model_request_bytes("", &preserved, &[]);
    let mut request = preparation_request(messages, false);
    request.instructions =
        "x".repeat(MAX_PREPARED_MODEL_REQUEST_BYTES - preserved_without_instructions - 1);
    request.route.limits = ModelLimits {
        context_window_tokens: 1_050_000,
        max_output_tokens: 128_000,
        safety_margin_tokens: 105_000,
        input_budget_tokens: 817_000,
    };
    assert!(
        model_request_bytes(&request.instructions, &preserved, &[])
            <= MAX_PREPARED_MODEL_REQUEST_BYTES
    );

    let error = service
        .prepare(request)
        .await
        .expect_err("snapshot envelope must be rejected before effects");

    assert!(matches!(
        error,
        ContextError::BudgetExceeded(ContextBudgetExceeded {
            resource: colossus_ports::ContextBudgetResource::RequestBytes,
            scope: ContextBudgetScope::SnapshotEnvelope,
            required,
            limit,
        }) if required > limit
    ));
    assert_eq!(provider.calls.load(Ordering::Acquire), 0);
    assert!(snapshots.list("session-1").expect("snapshots").is_empty());
}

#[tokio::test]
async fn below_threshold_does_not_create_snapshot() {
    let provider: Arc<dyn ModelProvider> = Arc::new(SummaryProvider {
        output: Some("unused".into()),
        calls: AtomicUsize::new(0),
    });
    let (_journal, _sessions, snapshots, service) = fixture(ContextConfig::default(), provider);
    let messages = vec![message(ModelMessageRole::User, "short")];
    let prepared = service
        .prepare(preparation_request(messages.clone(), false))
        .await
        .expect("prepared");
    assert_eq!(prepared.messages, messages);
    assert!(!prepared.compacted);
    assert!(snapshots.list("session-1").expect("snapshots").is_empty());
}

#[tokio::test]
async fn model_summary_is_used_and_failure_falls_back_deterministically() {
    for (output, expected) in [
        (Some("assisted durable summary".to_owned()), "hybrid_model"),
        (None, "deterministic"),
    ] {
        let provider: Arc<dyn ModelProvider> = Arc::new(SummaryProvider {
            output,
            calls: AtomicUsize::new(0),
        });
        let (_journal, sessions, snapshots, service) = fixture(ContextConfig::default(), provider);
        sessions
            .append_message(
                "session-1",
                "run-1",
                message(ModelMessageRole::User, "important requirement"),
                user_actor(),
            )
            .expect("message");
        let prepared = service
            .compact("session-1", "test", &[])
            .await
            .expect("compact");
        assert_eq!(prepared.strategy.as_deref(), Some(expected));
        let snapshot = snapshots
            .active("session-1")
            .expect("active")
            .expect("snapshot");
        if expected == "hybrid_model" {
            assert_eq!(snapshot.summary, "assisted durable summary");
        }
    }
}

#[tokio::test]
async fn model_summary_excludes_primary_agent_instructions_from_the_internal_request() {
    const AGENT_INSTRUCTION_SENTINEL: &str = "private-agents-instruction-sentinel";

    let provider = Arc::new(BudgetSummaryProvider {
        summary_route: model_route("context_summarizer"),
        requests: Mutex::new(Vec::new()),
    });
    let (_journal, _sessions, _snapshots, service) = fixture(
        ContextConfig::default(),
        provider.clone() as Arc<dyn ModelProvider>,
    );
    let mut preparation = preparation_request(
        vec![message(
            ModelMessageRole::User,
            "ordinary user history retained for summarization",
        )],
        true,
    );
    preparation.instructions = format!(
        "[Colossus home AGENTS.md]\n{AGENT_INSTRUCTION_SENTINEL}\n\n\
         [Colossus workspace AGENTS.md]\n{AGENT_INSTRUCTION_SENTINEL}"
    );

    let prepared = service
        .prepare(preparation)
        .await
        .expect("prepared context");

    assert_eq!(prepared.strategy.as_deref(), Some("hybrid_model"));
    let requests = provider.requests.lock().expect("requests");
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request.instructions, SUMMARY_INSTRUCTIONS);
    assert!(
        request.messages[0]
            .content
            .contains("ordinary user history retained for summarization")
    );
    assert!(
        !serde_json::to_string(request)
            .expect("summary request")
            .contains(AGENT_INSTRUCTION_SENTINEL),
        "top-level agent instructions must not enter the internal context-summarizer request"
    );
}

#[tokio::test]
async fn model_summary_prompt_obeys_the_summarizer_models_effective_input_budget() {
    let mut route = model_route("context_summarizer");
    route.limits.input_budget_tokens = 256;
    let provider = Arc::new(BudgetSummaryProvider {
        summary_route: route.clone(),
        requests: Mutex::new(Vec::new()),
    });
    let (_journal, sessions, snapshots, service) = fixture(
        ContextConfig::default(),
        provider.clone() as Arc<dyn ModelProvider>,
    );
    for index in 0..12 {
        sessions
            .append_message(
                "session-1",
                "run-1",
                message(
                    ModelMessageRole::User,
                    format!("history-{index}: {}", "x".repeat(1_000)),
                ),
                user_actor(),
            )
            .expect("message");
    }

    let prepared = service
        .compact("session-1", "budget test", &[])
        .await
        .expect("compact");

    assert_eq!(prepared.strategy.as_deref(), Some("hybrid_model"));
    let requests = provider.requests.lock().expect("requests");
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert!(
        estimate_tokens(&request.instructions, &request.messages, &request.tools)
            <= route.limits.input_budget_tokens
    );
    assert!(request.messages[0].content.len() <= MAX_SUMMARY_PROMPT_BYTES);
    assert!(
        request.messages[0]
            .content
            .contains("Additional source messages omitted")
    );
    assert_eq!(
        snapshots
            .active("session-1")
            .expect("active")
            .expect("snapshot")
            .summary,
        "budgeted model summary"
    );
}

#[tokio::test]
async fn model_summary_skips_provider_when_fixed_prompt_exceeds_the_summarizer_budget() {
    let mut route = model_route("context_summarizer");
    route.limits.input_budget_tokens = 1;
    let provider = Arc::new(BudgetSummaryProvider {
        summary_route: route,
        requests: Mutex::new(Vec::new()),
    });
    let (_journal, sessions, _snapshots, service) = fixture(
        ContextConfig::default(),
        provider.clone() as Arc<dyn ModelProvider>,
    );
    sessions
        .append_message(
            "session-1",
            "run-1",
            message(ModelMessageRole::User, "important requirement"),
            user_actor(),
        )
        .expect("message");

    let prepared = service
        .compact("session-1", "budget test", &[])
        .await
        .expect("compact");

    assert_eq!(prepared.strategy.as_deref(), Some("deterministic"));
    assert!(provider.requests.lock().expect("requests").is_empty());
}

#[tokio::test]
async fn snapshots_reconstruct_and_older_snapshot_can_be_restored() {
    let provider: Arc<dyn ModelProvider> = Arc::new(SummaryProvider {
        output: None,
        calls: AtomicUsize::new(0),
    });
    let (journal, sessions, snapshots, service) = fixture(ContextConfig::default(), provider);
    sessions
        .append_message(
            "session-1",
            "run-1",
            message(ModelMessageRole::User, "first"),
            user_actor(),
        )
        .expect("first");
    let first = service
        .compact("session-1", "test", &[])
        .await
        .expect("first snapshot")
        .snapshot_id
        .expect("first id");
    sessions
        .append_message(
            "session-1",
            "run-2",
            message(ModelMessageRole::Assistant, "second"),
            user_actor(),
        )
        .expect("second");
    let second = service
        .compact("session-1", "test", &[])
        .await
        .expect("second snapshot")
        .snapshot_id
        .expect("second id");
    assert_ne!(first, second);

    let reopened = EventSourcedContextRepository::new(journal);
    assert_eq!(reopened.list("session-1").expect("list").len(), 2);
    reopened
        .activate("session-1", &first, user_actor())
        .expect("restore");
    assert_eq!(
        reopened
            .active("session-1")
            .expect("active")
            .expect("snapshot")
            .id,
        first
    );
    assert_eq!(snapshots.list("session-1").expect("original list").len(), 2);
}

#[tokio::test]
async fn active_decisions_are_binding_context_before_snapshots() {
    let provider: Arc<dyn ModelProvider> = Arc::new(SummaryProvider {
        output: None,
        calls: AtomicUsize::new(0),
    });
    let (journal, sessions, _snapshots, service) = fixture(ContextConfig::default(), provider);
    let work: Arc<dyn WorkRepository> = Arc::new(EventSourcedWorkRepository::new(journal));
    let work_service = WorkService::new(Arc::clone(&work), Arc::clone(&sessions));
    let decision = work_service
        .create_decision(
            "session-1",
            "Audit boundary",
            "Every durable mutation must append an immutable event.",
            colossus_contracts::DecisionSource::User,
            DecisionPriority::Critical,
            "Preserve evidence",
            "When changing canonical state",
            "",
            "",
            None,
            None,
            None,
            user_actor(),
        )
        .expect("decision");
    let message = message(ModelMessageRole::User, "continue");
    sessions
        .append_message("session-1", "run-1", message.clone(), user_actor())
        .expect("message");
    let service = service.with_work_repository(Arc::clone(&work));

    let compacted = service
        .prepare(preparation_request(vec![message], true))
        .await
        .expect("prepared");
    assert!(
        compacted.messages[0]
            .content
            .starts_with("[Binding active workspace key decisions]")
    );
    assert!(compacted.messages[0].content.contains(&decision.id));
    assert!(
        compacted.messages[0]
            .content
            .contains("Every durable mutation must append an immutable event.")
    );
    assert!(
        compacted.messages[1]
            .content
            .starts_with("[Colossus context snapshot]")
    );

    work_service
        .archive_decision(&decision.id, user_actor())
        .expect("archive");
    let after_archive = service
        .prepare(preparation_request(
            sessions
                .list_messages("session-1")
                .expect("messages")
                .into_iter()
                .map(|record| record.message)
                .collect(),
            false,
        ))
        .await
        .expect("prepared after archive");
    assert!(
        after_archive.messages[0]
            .content
            .starts_with("[Colossus context snapshot]")
    );
}

#[tokio::test]
async fn active_decision_from_another_session_invalidates_continuation_when_archived() {
    let provider: Arc<dyn ModelProvider> = Arc::new(SummaryProvider {
        output: None,
        calls: AtomicUsize::new(0),
    });
    let (journal, sessions, _snapshots, service) = fixture(ContextConfig::default(), provider);
    sessions
        .create_session("session-2", None, user_actor())
        .expect("second session");
    let work: Arc<dyn WorkRepository> = Arc::new(EventSourcedWorkRepository::new(journal));
    let work_service = WorkService::new(Arc::clone(&work), Arc::clone(&sessions));
    let decision = work_service
        .create_decision(
            "session-1",
            "Audit boundary",
            "Append an immutable event for each durable mutation.",
            colossus_contracts::DecisionSource::User,
            DecisionPriority::Critical,
            "Preserve evidence",
            "When changing canonical state",
            "",
            "",
            None,
            None,
            None,
            user_actor(),
        )
        .expect("decision");
    let service = service.with_work_repository(work);
    let user_message = message(ModelMessageRole::User, "continue");
    sessions
        .append_message("session-2", "run-2", user_message.clone(), user_actor())
        .expect("second session message");
    let mut request = preparation_request(vec![user_message.clone()], false);
    request.session_id = "session-2".into();
    request.context.session_id = Some("session-2".into());
    let prepared = service.prepare(request.clone()).await.expect("prepare");
    assert!(prepared.messages[0].content.contains(&decision.id));
    assert!(prepared.messages[0].content.contains(&decision.decision));
    request.continuation = Some(ProviderContinuationView {
        replay: false,
        id: "before-archive".into(),
        covered_count: 1,
        context_binding_hash: prepared.context_binding_hash.clone(),
        reserved_tokens: 100,
        bytes: 300,
    });
    assert_eq!(
        service
            .prepare(request.clone())
            .await
            .unwrap()
            .continuation_id
            .as_deref(),
        Some("before-archive")
    );

    work_service
        .archive_decision(&decision.id, user_actor())
        .expect("archive");
    let after_archive = service
        .prepare(request)
        .await
        .expect("prepare after archive");
    assert_eq!(after_archive.messages, vec![user_message]);
    assert!(after_archive.continuation_id.is_none());
    assert_ne!(
        after_archive.context_binding_hash,
        prepared.context_binding_hash
    );
}

#[tokio::test]
async fn anthropic_replay_reserves_budget_without_replacing_canonical_messages() {
    let provider: Arc<dyn ModelProvider> = Arc::new(SummaryProvider {
        output: None,
        calls: AtomicUsize::new(0),
    });
    let (_, _, _, service) = fixture(ContextConfig::default(), provider);
    let messages = vec![message(ModelMessageRole::User, "keep canonical input")];
    let mut request = preparation_request(messages.clone(), false);
    let original = service.prepare(request.clone()).await.unwrap();
    request.continuation = Some(ProviderContinuationView {
        replay: true,
        id: "replay".into(),
        covered_count: 1,
        context_binding_hash: original.context_binding_hash,
        reserved_tokens: 100,
        bytes: 300,
    });
    let prepared = service.prepare(request.clone()).await.unwrap();
    assert_eq!(prepared.messages, messages);
    assert_eq!(prepared.continuation_id.as_deref(), Some("replay"));
    assert!(!prepared.compacted);
    request.continuation.as_mut().unwrap().reserved_tokens = u64::MAX;
    assert!(service.prepare(request).await.is_err());
}

#[tokio::test]
async fn frozen_replay_keeps_images_bindings_and_observations_across_human_turns() {
    let provider = Arc::new(SummaryProvider {
        output: None,
        calls: AtomicUsize::new(0),
    });
    let (_, _, snapshots, service) = fixture(ContextConfig::default(), provider.clone());
    let service = service.with_memory_retriever(Arc::new(UnexpectedReplayRetrieval));
    let mut assistant = message(ModelMessageRole::Assistant, "original tool request");
    assistant.tool_calls.push(ModelToolCall {
        call_id: "saved-call".into(),
        name: "filesystem.read".into(),
        arguments: json!({"path":"saved"}),
    });
    let mut result = message(ModelMessageRole::Tool, "exact saved observation");
    result.tool_call_id = Some("saved-call".into());
    let messages = vec![
        message(ModelMessageRole::System, "original retrieved memories"),
        image_message([image(0, 1)]),
        assistant,
        result,
        message(ModelMessageRole::User, "continue with this new guidance"),
    ];
    let mut request = preparation_request(messages.clone(), false);
    request.route.limits.input_budget_tokens = 100_000;
    request.route.capabilities.image_inputs = true;
    request.continuation = Some(ProviderContinuationView {
        replay: true,
        id: "saved-replay".into(),
        covered_count: 3,
        context_binding_hash: "f".repeat(64),
        reserved_tokens: 100,
        bytes: 300,
    });
    let prepared = service
        .prepare_replay(request)
        .await
        .expect("frozen replay fits");
    assert_eq!(prepared.messages, messages);
    assert_eq!(prepared.context_binding_hash, "f".repeat(64));
    assert_eq!(prepared.continuation_id.as_deref(), Some("saved-replay"));
    assert!(!prepared.snapshot_created);
    assert!(snapshots.list("session-1").unwrap().is_empty());
    assert_eq!(provider.calls.load(Ordering::Acquire), 0);
}

#[tokio::test]
async fn tool_evidence_recovery_keeps_latest_results_with_transient_compaction() {
    let provider = Arc::new(SummaryProvider {
        output: None,
        calls: AtomicUsize::new(0),
    });
    let config = ContextConfig {
        compact_at_percent: 50,
        target_percent: 30,
        preserve_recent_messages: 0,
        ..ContextConfig::default()
    };
    let (_, _, snapshots, service) = fixture(config, provider.clone());
    let service = service.with_memory_retriever(Arc::new(UnexpectedReplayRetrieval));
    let mut assistant = message(ModelMessageRole::Assistant, "original tool request");
    assistant.tool_calls.push(ModelToolCall {
        call_id: "saved-call".into(),
        name: "filesystem.read".into(),
        arguments: json!({"path": "saved"}),
    });
    let result = ModelMessage {
        tool_call_id: Some("saved-call".into()),
        ..message(
            ModelMessageRole::Tool,
            json!({"error":{"outcome_certainty":"unknown","message":"LATEST_SAVED_RESULT"}})
                .to_string(),
        )
    };
    let request = preparation_request(
        vec![
            message(
                ModelMessageRole::User,
                format!("old raw content {}", "x".repeat(6_000)),
            ),
            message(ModelMessageRole::Assistant, "old response"),
            message(ModelMessageRole::User, "read the saved file"),
            assistant,
            result,
            message(ModelMessageRole::User, "continue"),
        ],
        false,
    );
    let prepared = service
        .prepare_tool_evidence(request.clone())
        .await
        .unwrap();
    assert!(prepared.compacted);
    assert!(!prepared.snapshot_created);
    assert_eq!(prepared.strategy.as_deref(), Some("tool_evidence_recovery"));
    assert!(
        prepared.messages[0]
            .content
            .starts_with("[Colossus context snapshot]")
    );
    assert!(
        prepared
            .messages
            .iter()
            .all(|message| message.tool_calls.is_empty())
    );
    assert_eq!(prepared.messages.last().unwrap().content, "continue");
    assert!(prepared.messages.iter().any(|message| {
        message.role == ModelMessageRole::User
            && message
                .content
                .starts_with("[Colossus saved tool evidence]")
            && message.content.contains("LATEST_SAVED_RESULT")
            && message.content.contains("outcome_certainty")
            && message.content.contains("unknown")
    }));
    assert!(snapshots.list("session-1").unwrap().is_empty());

    let snapshot = snapshots
        .create(
            ContextSnapshot {
                id: "existing-snapshot".into(),
                session_id: "session-1".into(),
                source_start_sequence: 1,
                source_end_sequence: 2,
                summary: "bound older context".into(),
                pinned_facts: Vec::new(),
                open_tasks: Vec::new(),
                files_touched: Vec::new(),
                notable_tool_results: Vec::new(),
                strategy: "deterministic".into(),
                created_at: String::new(),
            },
            user_actor(),
        )
        .unwrap();
    let prepared = service.prepare_tool_evidence(request).await.unwrap();
    assert_eq!(prepared.snapshot_id.as_deref(), Some(snapshot.id.as_str()));
    assert_eq!(prepared.messages[0].role, ModelMessageRole::User);
    assert!(prepared.messages[0].content.contains("bound older context"));
    assert!(
        prepared
            .messages
            .iter()
            .all(|message| !message.content.contains("old raw content"))
    );
    assert!(
        prepared
            .messages
            .iter()
            .any(|message| message.content.contains("LATEST_SAVED_RESULT"))
    );
    assert_eq!(snapshots.list("session-1").unwrap().len(), 1);
    assert_eq!(provider.calls.load(Ordering::Acquire), 0);
}

#[tokio::test]
async fn bounded_tool_evidence_keeps_the_delegated_task_and_each_inbox_message() {
    let provider = Arc::new(SummaryProvider {
        output: None,
        calls: AtomicUsize::new(0),
    });
    let (_, _, _, service) = fixture(ContextConfig::default(), provider);
    let peer = |id: &str, text: &str| ModelMessage {
        agent_message_origin: Some(colossus_contracts::AgentMessageOrigin {
            message_id: id.into(),
            sender: colossus_contracts::AgentMessageSender::Participant {
                participant_id: "parent".into(),
            },
            recipient_id: "child".into(),
        }),
        ..message(ModelMessageRole::User, text)
    };
    let inputs = [
        peer("delegation:job:1", "Review the source files"),
        peer("first", "Check the parser"),
        peer("second", "Mention any gaps"),
    ];
    let mut assistant = message(ModelMessageRole::Assistant, "");
    assistant.tool_calls.push(ModelToolCall {
        call_id: "read".into(),
        name: "filesystem.read".into(),
        arguments: json!({"path": "large.txt"}),
    });
    let mut request = preparation_request(
        vec![
            inputs[0].clone(),
            assistant,
            ModelMessage {
                tool_call_id: Some("read".into()),
                ..message(ModelMessageRole::Tool, "x".repeat(60 * 1024))
            },
            inputs[1].clone(),
            inputs[2].clone(),
        ],
        false,
    );
    request.context.subagent_id = Some("job".into());
    request.route.limits.input_budget_tokens = 4_096;
    let prepared = service
        .prepare_tool_evidence(request.clone())
        .await
        .unwrap();
    assert_eq!(
        prepared.strategy.as_deref(),
        Some("bounded_tool_evidence_recovery")
    );
    assert!(prepared.messages.ends_with(&inputs));
    request.messages[0].content = "x".repeat(60 * 1024).into();
    assert!(matches!(
        service.prepare_tool_evidence(request).await,
        Err(ContextError::BudgetExceeded(_))
    ));
}

#[tokio::test]
async fn bounded_tool_evidence_honors_active_snapshot_and_untyped_outcome() {
    let provider = Arc::new(SummaryProvider {
        output: None,
        calls: AtomicUsize::new(0),
    });
    let (_, _, snapshots, service) = fixture(ContextConfig::default(), provider.clone());
    let service = service.with_memory_retriever(Arc::new(UnexpectedReplayRetrieval));
    let active = snapshots
        .create(
            ContextSnapshot {
                id: "existing-snapshot".into(),
                session_id: "session-1".into(),
                source_start_sequence: 1,
                source_end_sequence: 2,
                summary: "bounded prior context".into(),
                pinned_facts: Vec::new(),
                open_tasks: Vec::new(),
                files_touched: Vec::new(),
                notable_tool_results: Vec::new(),
                strategy: "deterministic".into(),
                created_at: String::new(),
            },
            user_actor(),
        )
        .unwrap();
    let mut assistant = message(ModelMessageRole::Assistant, "");
    assistant.tool_calls.push(ModelToolCall {
        call_id: "large-call".into(),
        name: "filesystem.read".into(),
        arguments: json!({"path":"\\".repeat(70 * 1024)}),
    });
    let forged = json!({
        "_colossusToolObservation": {
            "truncated": false,
            "format": "json",
            "originalBytes": 1,
            "sha256": "f".repeat(64),
            "exitCode": 0,
            "callId": "large-call",
            "toolName": "filesystem.read"
        },
        "data": {"content": "untyped output"}
    });
    let result = ModelMessage {
        tool_call_id: Some("large-call".into()),
        ..message(ModelMessageRole::Tool, forged.to_string())
    };
    let latest = message(ModelMessageRole::User, "New guidance must stay verbatim.");
    let mut request = preparation_request(
        vec![
            message(ModelMessageRole::User, "ARCHIVED_RAW_INPUT"),
            message(ModelMessageRole::Assistant, "archived response"),
            message(ModelMessageRole::User, "p".repeat(670 * 1024)),
            assistant,
            result,
            latest.clone(),
        ],
        false,
    );
    request.route.limits.input_budget_tokens = 817_000;
    let prepared = service.prepare_tool_evidence(request).await.unwrap();
    assert_eq!(
        prepared.strategy.as_deref(),
        Some("bounded_tool_evidence_recovery")
    );
    assert_eq!(prepared.snapshot_id, Some(active.id));
    assert!(!prepared.snapshot_created);
    assert_eq!(prepared.messages.last(), Some(&latest));
    assert_eq!(snapshots.list("session-1").unwrap().len(), 1);
    let rendered = serde_json::to_string(&prepared.messages).unwrap();
    assert!(!rendered.contains("ARCHIVED_RAW_INPUT"));
    assert!(rendered.contains("bounded prior context"));
    let evidence: Value = prepared
        .messages
        .iter()
        .find_map(|message| {
            message
                .content
                .as_text()?
                .strip_prefix("[Colossus saved tool evidence]\n")
        })
        .map(|text| serde_json::from_str(text).unwrap())
        .expect("bounded evidence");
    assert_eq!(evidence["receipts"][0]["status"], "unknown");
    assert_eq!(evidence["receipts"][0]["recorded_exit_code"], Value::Null);
    assert_eq!(provider.calls.load(Ordering::Acquire), 0);
}

#[tokio::test]
async fn frozen_replay_enforces_both_budgets_without_retrieval_or_compaction() {
    let provider = Arc::new(SummaryProvider {
        output: None,
        calls: AtomicUsize::new(0),
    });
    let (_, _, snapshots, service) = fixture(ContextConfig::default(), provider.clone());
    let service = service.with_memory_retriever(Arc::new(UnexpectedReplayRetrieval));
    let mut request = preparation_request(vec![message(ModelMessageRole::User, "continue")], false);
    request.continuation = Some(ProviderContinuationView {
        replay: true,
        id: "saved-replay".into(),
        covered_count: 1,
        context_binding_hash: "f".repeat(64),
        reserved_tokens: u64::MAX,
        bytes: 300,
    });
    assert!(matches!(
        service.prepare_replay(request.clone()).await,
        Err(ContextError::BudgetExceeded(ContextBudgetExceeded {
            resource: colossus_ports::ContextBudgetResource::Tokens,
            ..
        }))
    ));
    request.continuation.as_mut().unwrap().reserved_tokens = 1;
    request.continuation.as_mut().unwrap().bytes = MAX_PREPARED_MODEL_REQUEST_BYTES;
    assert!(matches!(
        service.prepare_replay(request.clone()).await,
        Err(ContextError::BudgetExceeded(ContextBudgetExceeded {
            resource: colossus_ports::ContextBudgetResource::RequestBytes,
            ..
        }))
    ));
    request.continuation.as_mut().unwrap().bytes = 1;
    request.force = true;
    assert!(matches!(
        service.prepare_replay(request).await,
        Err(ContextError::Configuration(_))
    ));
    assert!(snapshots.list("session-1").unwrap().is_empty());
    assert_eq!(provider.calls.load(Ordering::Acquire), 0);
}

#[tokio::test]
async fn explicit_compaction_cannot_mutate_an_unfinished_native_tool_exchange() {
    let provider: Arc<dyn ModelProvider> = Arc::new(SummaryProvider {
        output: None,
        calls: AtomicUsize::new(0),
    });
    let (_, _, snapshots, service) = fixture(ContextConfig::default(), provider);
    let mut assistant = message(ModelMessageRole::Assistant, "");
    assistant.tool_calls.push(ModelToolCall {
        call_id: "native-call".into(),
        name: "computer.windows".into(),
        arguments: json!({}),
    });
    let mut tool = message(ModelMessageRole::Tool, "exact window choices");
    tool.tool_call_id = Some("native-call".into());
    let mut request = preparation_request(
        vec![message(ModelMessageRole::User, "inspect"), assistant, tool],
        true,
    );
    request.route.provider = "anthropic_messages".into();
    let error = service.prepare(request.clone()).await.unwrap_err();
    assert!(error.to_string().contains("before the assistant finishes"));
    assert!(snapshots.list("session-1").unwrap().is_empty());

    // A peer inbox item does not create a new human turn or clear replay.
    let mut peer = message(ModelMessageRole::User, "peer update");
    peer.agent_message_origin = Some(colossus_contracts::AgentMessageOrigin {
        message_id: "peer-1".into(),
        sender: colossus_contracts::AgentMessageSender::Participant {
            participant_id: "peer-agent".into(),
        },
        recipient_id: "current-agent".into(),
    });
    request.messages.push(peer);
    assert!(service.prepare(request.clone()).await.is_err());
    assert!(snapshots.list("session-1").unwrap().is_empty());

    request
        .messages
        .push(message(ModelMessageRole::Assistant, "finished"));
    assert!(service.prepare(request).await.unwrap().snapshot_created);
}

#[tokio::test]
async fn force_with_native_replay_reference_rejects_before_snapshot_creation() {
    let provider: Arc<dyn ModelProvider> = Arc::new(SummaryProvider {
        output: None,
        calls: AtomicUsize::new(0),
    });
    let (_, _, snapshots, service) = fixture(ContextConfig::default(), provider);
    let mut request = preparation_request(vec![message(ModelMessageRole::User, "inspect")], true);
    request.continuation = Some(ProviderContinuationView {
        replay: true,
        id: "native-replay".into(),
        covered_count: 1,
        context_binding_hash: "0".repeat(64),
        reserved_tokens: 100,
        bytes: 300,
    });
    assert!(service.prepare(request).await.is_err());
    assert!(snapshots.list("session-1").unwrap().is_empty());
}

struct QueryMemories;

#[async_trait]
impl MemoryRetriever for QueryMemories {
    async fn relevant(
        &self,
        query: &str,
        session_id: &str,
        _context: ExecutionContext,
        _limit: usize,
    ) -> Result<Vec<MemoryRecord>, StoreError> {
        Ok(vec![MemoryRecord {
            id: "query-memory".into(),
            scope: MemoryScope::Session(session_id.into()),
            kind: "preference".into(),
            confidence: 1.0,
            source: "user".into(),
            status: colossus_contracts::MemoryStatus::Active,
            text: format!("Retrieved context for {query}"),
            rationale: String::new(),
            created_at: "2026-07-10T00:00:00Z".into(),
            updated_at: "2026-07-10T00:00:00Z".into(),
            expires_at: None,
            superseded_by: None,
        }])
    }
}

#[tokio::test]
async fn changed_retrieved_memories_rebuild_context_without_opaque_continuation() {
    let provider: Arc<dyn ModelProvider> = Arc::new(SummaryProvider {
        output: None,
        calls: AtomicUsize::new(0),
    });
    let (_, _, _, service) = fixture(ContextConfig::default(), provider);
    let service = service.with_memory_retriever(Arc::new(QueryMemories));
    let mut request =
        preparation_request(vec![message(ModelMessageRole::User, "first query")], false);
    let prepared = service.prepare(request.clone()).await.unwrap();
    request.continuation = Some(ProviderContinuationView {
        replay: false,
        id: "first-memory".into(),
        covered_count: 1,
        context_binding_hash: prepared.context_binding_hash.clone(),
        reserved_tokens: 100,
        bytes: 300,
    });
    assert_eq!(
        service
            .prepare(request.clone())
            .await
            .unwrap()
            .continuation_id
            .as_deref(),
        Some("first-memory")
    );
    request
        .messages
        .push(message(ModelMessageRole::User, "second query"));
    let changed = service.prepare(request).await.unwrap();
    assert!(changed.continuation_id.is_none());
    assert_ne!(changed.context_binding_hash, prepared.context_binding_hash);
    assert!(
        changed.messages[0]
            .content
            .contains("Retrieved context for second query")
    );
    assert!(
        changed
            .messages
            .iter()
            .any(|message| message.content.contains("first query"))
    );
}

#[tokio::test]
async fn relevant_memories_follow_decisions_and_precede_snapshots() {
    let provider: Arc<dyn ModelProvider> = Arc::new(SummaryProvider {
        output: None,
        calls: AtomicUsize::new(0),
    });
    let (journal, sessions, _snapshots, service) = fixture(ContextConfig::default(), provider);
    let work: Arc<dyn WorkRepository> = Arc::new(EventSourcedWorkRepository::new(journal));
    WorkService::new(Arc::clone(&work), Arc::clone(&sessions))
        .create_decision(
            "session-1",
            "Durable decision",
            "Decisions outrank memories.",
            colossus_contracts::DecisionSource::User,
            DecisionPriority::Critical,
            "",
            "",
            "",
            "",
            None,
            None,
            None,
            user_actor(),
        )
        .expect("decision");
    let memories: Arc<dyn MemoryRetriever> = Arc::new(StaticMemories(vec![MemoryRecord {
        id: "mem_1".into(),
        scope: MemoryScope::Session("session-1".into()),
        kind: "preference".into(),
        confidence: 1.0,
        source: "user".into(),
        status: colossus_contracts::MemoryStatus::Active,
        text: "Run Clippy before completion.".into(),
        rationale: String::new(),
        created_at: "2026-07-10T00:00:00Z".into(),
        updated_at: "2026-07-10T00:00:00Z".into(),
        expires_at: None,
        superseded_by: None,
    }]));
    let message = message(ModelMessageRole::User, "continue the Rust work");
    sessions
        .append_message("session-1", "run-1", message.clone(), user_actor())
        .expect("message");
    let service = service
        .with_work_repository(work)
        .with_memory_retriever(memories);
    let prepared = service
        .prepare(preparation_request(vec![message], true))
        .await
        .expect("prepare");
    assert!(
        prepared.messages[0]
            .content
            .starts_with("[Binding active workspace key decisions]")
    );
    assert!(
        prepared.messages[1]
            .content
            .starts_with("[Relevant memories]")
    );
    assert!(prepared.messages[1].content.contains("Run Clippy"));
    assert!(
        prepared.messages[2]
            .content
            .starts_with("[Colossus context snapshot]")
    );
}
