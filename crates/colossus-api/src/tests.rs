use super::*;
use crate::repository::RUN_INDEXED_EVENT;
use colossus_contracts::{
    Actor, ActorType, EventClassification, EventEnvelope, ExecutionContext, NewEvent,
    ProjectionWorkItem, SignedCheckpoint,
};
use colossus_ports::{EventJournal, StoreError, VerificationReport};
use colossus_testkit::InMemoryEventJournal;
mod thread_catalog;
use std::{
    collections::BTreeSet,
    sync::{
        Arc, Barrier,
        atomic::{AtomicUsize, Ordering},
    },
};

#[derive(Default)]
struct ReadCountingJournal {
    inner: InMemoryEventJournal,
    full_stream_reads: AtomicUsize,
    ranged_stream_reads: AtomicUsize,
    ranged_events_returned: AtomicUsize,
    backwards_stream_reads: AtomicUsize,
    backwards_events_returned: AtomicUsize,
    global_reads: AtomicUsize,
    largest_ranged_limit: AtomicUsize,
    decrypted_payloads: AtomicUsize,
}

impl ReadCountingJournal {
    fn reset_read_counts(&self) {
        self.full_stream_reads.store(0, Ordering::Release);
        self.ranged_stream_reads.store(0, Ordering::Release);
        self.ranged_events_returned.store(0, Ordering::Release);
        self.backwards_stream_reads.store(0, Ordering::Release);
        self.backwards_events_returned.store(0, Ordering::Release);
        self.global_reads.store(0, Ordering::Release);
        self.largest_ranged_limit.store(0, Ordering::Release);
        self.decrypted_payloads.store(0, Ordering::Release);
    }
}

impl EventJournal for ReadCountingJournal {
    fn append(&self, event: NewEvent) -> Result<EventEnvelope, StoreError> {
        self.inner.append(event)
    }

    fn append_batch(&self, events: Vec<NewEvent>) -> Result<Vec<EventEnvelope>, StoreError> {
        self.inner.append_batch(events)
    }

    fn read_stream(&self, stream_id: &str) -> Result<Vec<EventEnvelope>, StoreError> {
        self.full_stream_reads.fetch_add(1, Ordering::AcqRel);
        self.inner.read_stream(stream_id)
    }

    fn read_stream_from(
        &self,
        stream_id: &str,
        after_version: u64,
        limit: usize,
    ) -> Result<Vec<EventEnvelope>, StoreError> {
        self.ranged_stream_reads.fetch_add(1, Ordering::AcqRel);
        self.largest_ranged_limit.fetch_max(limit, Ordering::AcqRel);
        let events = self
            .inner
            .read_stream_from(stream_id, after_version, limit)?;
        self.ranged_events_returned
            .fetch_add(events.len(), Ordering::AcqRel);
        Ok(events)
    }

    fn read_stream_backwards(
        &self,
        stream_id: &str,
        before_version: Option<u64>,
        limit: usize,
    ) -> Result<Vec<EventEnvelope>, StoreError> {
        self.backwards_stream_reads.fetch_add(1, Ordering::AcqRel);
        let events = self
            .inner
            .read_stream_backwards(stream_id, before_version, limit)?;
        self.backwards_events_returned
            .fetch_add(events.len(), Ordering::AcqRel);
        Ok(events)
    }

    fn list_stream_ids(
        &self,
        prefix: &str,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<String>, StoreError> {
        self.inner.list_stream_ids(prefix, after, limit)
    }

    fn read_global(
        &self,
        from_sequence: u64,
        limit: usize,
    ) -> Result<Vec<EventEnvelope>, StoreError> {
        self.global_reads.fetch_add(1, Ordering::AcqRel);
        self.inner.read_global(from_sequence, limit)
    }

    fn read_projection_work(
        &self,
        from_sequence: u64,
        limit: usize,
    ) -> Result<Vec<ProjectionWorkItem>, StoreError> {
        self.inner.read_projection_work(from_sequence, limit)
    }

    fn head(&self) -> Result<(u64, String), StoreError> {
        self.inner.head()
    }

    fn decrypt_payload(&self, event: &EventEnvelope) -> Result<serde_json::Value, StoreError> {
        self.decrypted_payloads.fetch_add(1, Ordering::AcqRel);
        self.inner.decrypt_payload(event)
    }

    fn verify(&self) -> Result<VerificationReport, StoreError> {
        self.inner.verify()
    }

    fn is_recovery_mode(&self) -> bool {
        self.inner.is_recovery_mode()
    }

    fn checkpoint(&self) -> Result<Option<SignedCheckpoint>, StoreError> {
        self.inner.checkpoint()
    }
}

fn scope(name: &str) -> ApiScope {
    ApiScope::new(name).expect("valid scope")
}

fn principal(application_id: &str, granted: &[&str]) -> ApplicationPrincipal {
    ApplicationPrincipal::authenticated(
        application_id,
        format!("credential-{application_id}"),
        ApplicationKind::Enrolled,
        granted.iter().map(|value| scope(value)),
        ["assistant".to_owned()],
        std::iter::empty(),
    )
    .expect("authenticated principal")
}

fn caller_context(application_id: &str, request_id: &str, granted: &[&str]) -> CallerContext {
    CallerContext::authenticated(
        principal(application_id, granted),
        RequestId::new(request_id).expect("request id"),
    )
}

fn create_request(key: &str, text: &str) -> CreateRunRequest {
    CreateRunRequest {
        tool_interface: None,
        model_profile: None,
        reasoning_effort: None,
        input: vec![ContentPart::Text { text: text.into() }],
        session_id: None,
        end_user_id: None,
        role: Some("assistant".into()),
        mode: RunMode::Execute,
        goal_max_iterations: 0,
        research_depth: None,
        research_sources: Vec::new(),
        skill_ids: Vec::new(),
        plan_action: None,
        branch: None,
        max_turns: 24,
        idempotency_key: IdempotencyKey::new(key).expect("idempotency key"),
    }
}

fn fixture() -> (
    Arc<InMemoryEventJournal>,
    EventSourcedRunRepository,
    CallerContext,
) {
    let journal = Arc::new(InMemoryEventJournal::default());
    let durable: Arc<dyn EventJournal> = journal.clone();
    let repository = EventSourcedRunRepository::new(durable);
    let caller = caller_context(
        "app:desktop-ui",
        "request-1",
        &[
            scopes::RUNS_EXECUTE,
            scopes::RUNS_READ,
            scopes::RUNS_CONTROL,
            scopes::PROMPTS_RESPOND,
            scopes::APPROVALS_RESPOND,
        ],
    );
    (journal, repository, caller)
}

fn create_run(
    repository: &EventSourcedRunRepository,
    caller: &CallerContext,
    request: &CreateRunRequest,
    run_id: &str,
    session_id: &str,
) -> Run {
    let new_run = NewRun::from_request(run_id, session_id, "assistant", request).expect("new run");
    repository
        .create_run(caller, request, &new_run)
        .expect("create run")
        .value
}

#[test]
fn run_views_follow_the_canonical_session_title() {
    let (journal, repository, caller) = fixture();
    let request = create_request("title-key", "Opening request words");
    let run = create_run(&repository, &caller, &request, "run-title", "session-title");
    assert_eq!(run.title, "Opening request words");
    assert_eq!(run.title_revision, 0);
    assert!(
        serde_json::to_value(&run)
            .expect("encode unversioned run")
            .get("title_revision")
            .is_none()
    );
    journal
        .append(NewEvent {
            event_version: 1,
            stream_id: "session:session-title".into(),
            expected_stream_version: 0,
            classification: EventClassification::Domain,
            event_type: "session.created.v1".into(),
            actor: caller.actor(),
            context: ExecutionContext {
                correlation_id: "session-title".into(),
                session_id: Some("session-title".into()),
                ..ExecutionContext::default()
            },
            payload: serde_json::json!({"title": "Opening request words"}),
        })
        .expect("session created");
    journal
        .append(NewEvent {
            event_version: 1,
            stream_id: "session-title:session-title".into(),
            expected_stream_version: 0,
            classification: EventClassification::Domain,
            event_type: "session.title.indexed.v1".into(),
            actor: Actor {
                actor_type: ActorType::Model,
                id: "assistant".into(),
            },
            context: ExecutionContext {
                correlation_id: "run-title".into(),
                session_id: Some("session-title".into()),
                ..ExecutionContext::default()
            },
            payload: serde_json::json!({"title": "Prepare release checklist"}),
        })
        .expect("title set");
    assert_eq!(
        repository
            .get_run(&caller, "run-title")
            .expect("read")
            .expect("run")
            .title,
        "Prepare release checklist"
    );
    let listed = repository
        .list_runs(
            &caller,
            &ListRunsRequest {
                session_id: Some("session-title".into()),
                statuses: Vec::new(),
                page_size: 10,
                page_token: None,
                include_archived: false,
            },
        )
        .expect("list");
    assert_eq!(listed.runs[0].title, "Prepare release checklist");
    assert_eq!(listed.runs[0].title_revision, 1);
    assert_eq!(listed.runs[0].last_sequence, run.last_sequence);
    journal
        .append(NewEvent {
            event_version: 1,
            stream_id: "session-title:session-title".into(),
            expected_stream_version: 1,
            classification: EventClassification::Domain,
            event_type: "session.title.indexed.v1".into(),
            actor: caller.actor(),
            context: ExecutionContext {
                correlation_id: "run-title".into(),
                session_id: Some("session-title".into()),
                ..ExecutionContext::default()
            },
            payload: serde_json::json!({"title": "Ship release checklist"}),
        })
        .expect("second title set");
    let revised = repository
        .get_run(&caller, "run-title")
        .expect("read revised title")
        .expect("run");
    assert_eq!(revised.title, "Ship release checklist");
    assert_eq!(revised.title_revision, 2);
    assert_eq!(revised.last_sequence, run.last_sequence);
    assert_eq!(revised.etag, run.etag);
    let mut followup = create_request("followup-title-key", "Continue this conversation");
    followup.session_id = Some("session-title".into());
    let next = create_run(
        &repository,
        &caller,
        &followup,
        "run-next-title",
        "session-title",
    );
    assert_eq!(next.title, "Ship release checklist");
    assert_eq!(next.title_revision, 2);
}

#[test]
fn caller_context_is_exact_scope_deny_by_default_and_application_attributed() {
    let principal = principal("app:desktop-ui", &[scopes::RUNS_READ]);
    assert!(principal.has_scope(scopes::RUNS_READ));
    assert!(!principal.has_scope(scopes::RUNS_EXECUTE));
    assert!(principal.allows_role("assistant"));
    assert!(!principal.allows_role("assistant-admin"));
    assert!(!principal.allows_tool("process.run"));

    let caller = CallerContext::authenticated(
        principal,
        RequestId::new("request-attribution").expect("request"),
    );
    assert_eq!(
        caller.actor(),
        colossus_contracts::Actor {
            actor_type: ActorType::Application,
            id: "app:desktop-ui".into(),
        }
    );
    let denial = caller
        .require_scope(scopes::RUNS_EXECUTE)
        .expect_err("scope must deny");
    assert_eq!(denial.code, ApiErrorCode::PermissionDenied);
    assert_eq!(denial.reason, ApiErrorReason::ScopeDenied);
    assert_eq!(
        denial.correlation_id.as_ref().map(RequestId::as_str),
        Some("request-attribution")
    );
}

#[test]
fn identity_values_validate_and_idempotency_debug_is_redacted() {
    assert!(
        ApplicationPrincipal::authenticated(
            " bad",
            "credential",
            ApplicationKind::Enrolled,
            std::iter::empty(),
            std::iter::empty(),
            std::iter::empty(),
        )
        .is_err()
    );
    assert!(
        ApplicationPrincipal::authenticated(
            "desktop-ui",
            "credential",
            ApplicationKind::Enrolled,
            std::iter::empty(),
            std::iter::empty(),
            std::iter::empty(),
        )
        .is_err()
    );
    assert!(
        ApplicationPrincipal::authenticated(
            "app:",
            "credential",
            ApplicationKind::Enrolled,
            std::iter::empty(),
            std::iter::empty(),
            std::iter::empty(),
        )
        .is_err()
    );
    assert!(RequestId::new("has a space").is_err());
    assert!(ApiScope::new("runs:*").is_err());
    let key = IdempotencyKey::new("private-retry-key").expect("key");
    assert_eq!(format!("{key:?}"), "IdempotencyKey([REDACTED])");
    let decoded: Result<IdempotencyKey, _> = serde_json::from_str("\" invalid\"");
    assert!(decoded.is_err());
}

#[test]
fn run_result_reads_pre_profile_split_durable_payloads() {
    let result: RunResult = serde_json::from_value(serde_json::json!({
        "output": "legacy result",
        "profile": "legacy-provider",
        "model": "legacy-model",
        "elapsed_seconds": 1.25
    }))
    .expect("legacy run result");

    assert_eq!(result.profile, "legacy-provider");
    assert_eq!(result.model_profile, "legacy-provider");
    assert_eq!(result.provider_profile, "legacy-provider");
    assert_eq!(result.model, "legacy-model");
    assert_eq!(result.plan_id, None);
    assert!(
        serde_json::to_value(&result)
            .expect("serialize legacy run result")
            .get("plan_id")
            .is_none()
    );
}

#[test]
fn run_result_preserves_optional_plan_identity() {
    let result: RunResult = serde_json::from_value(serde_json::json!({
        "output": "Plan saved",
        "plan_id": "plan-1",
        "profile": "default",
        "model_profile": "default",
        "provider_profile": "default-provider",
        "model": "model",
        "elapsed_seconds": 1.25
    }))
    .expect("plan run result");

    assert_eq!(result.plan_id.as_deref(), Some("plan-1"));
    let value = serde_json::to_value(&result).expect("serialize run result");
    assert_eq!(value["plan_id"], "plan-1");
}

#[test]
fn run_cancellation_preserves_optional_plan_identity_and_reads_legacy_payloads() {
    let legacy: RunCancellation = serde_json::from_value(serde_json::json!({
        "turn": 1,
        "message": "cancelled"
    }))
    .expect("legacy run cancellation");
    assert_eq!(legacy.plan_id, None);
    assert!(
        serde_json::to_value(&legacy)
            .expect("serialize legacy cancellation")
            .get("plan_id")
            .is_none()
    );

    let cancellation: RunCancellation = serde_json::from_value(serde_json::json!({
        "turn": 2,
        "message": "cancelled after persistence",
        "plan_id": "plan-1"
    }))
    .expect("plan run cancellation");
    assert_eq!(cancellation.plan_id.as_deref(), Some("plan-1"));
}

#[test]
fn run_failure_reads_payloads_from_before_response_metadata_was_added() {
    let failure: RunFailure = serde_json::from_value(serde_json::json!({
        "code": "runtime.failed",
        "message": "the run failed with a known outcome",
        "outcome": "known"
    }))
    .expect("legacy run failure");

    assert_eq!(failure.code, "runtime.failed");
    assert!(!failure.recoverable);
    assert_eq!(failure.http_status, None);
    assert_eq!(failure.retry_after_ms, None);
}

#[test]
fn create_is_atomic_application_attributed_and_replays_exact_request() {
    let (journal, repository, caller) = fixture();
    let request = create_request("create-key", "Build the UI");
    let first = create_run(&repository, &caller, &request, "run-1", "session-1");
    assert_eq!(first.status, RunStatus::Queued);
    assert_eq!(first.last_sequence, 1);
    assert_eq!(first.title, "Build the UI");

    let retry_caller = caller_context(
        "app:desktop-ui",
        "request-2",
        &[
            scopes::RUNS_EXECUTE,
            scopes::RUNS_READ,
            scopes::RUNS_CONTROL,
        ],
    );
    let retry_new = NewRun::from_request("run-ignored", "session-ignored", "assistant", &request)
        .expect("retry run");
    let replay = repository
        .create_run(&retry_caller, &request, &retry_new)
        .expect("idempotent replay");
    assert!(replay.replayed);
    assert_eq!(replay.value.id, "run-1");
    assert_eq!(replay.value.session_id, "session-1");

    let events = journal.read_global(1, 32).expect("events");
    assert_eq!(
        events
            .iter()
            .filter(|event| event.event_type == "api.run.created.v1")
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event.event_type == "api.run.indexed.v1")
            .count(),
        1
    );
    assert!(events.iter().all(|event| {
        event.actor.actor_type == ActorType::Application && event.actor.id == "app:desktop-ui"
    }));
}

#[test]
fn run_title_is_safe_bounded_and_derived_from_visible_input() {
    let (_, repository, caller) = fixture();
    let mut request = create_request(
        "title-key",
        &format!("  Review\n\u{202e}{}  ", "workspace ".repeat(20)),
    );
    request.input.push(ContentPart::Text {
        text: "ignored continuation".into(),
    });

    let run = create_run(&repository, &caller, &request, "run-title", "session-title");

    assert!(run.title.starts_with("Review workspace workspace"));
    assert!(!run.title.contains('\n'));
    assert!(!run.title.contains('\u{202e}'));
    assert!(run.title.ends_with('…'));
    assert!(run.title.chars().count() <= 80);
}

#[test]
fn unicode_opening_titles_fit_sdk_and_cloud_byte_limits_on_create_and_replay() {
    for (prompt, expected) in [
        ("🦀".repeat(80), format!("{}…", "🦀".repeat(63))),
        (
            format!("a{}", "🦀".repeat(80)),
            format!("a{}…", "🦀".repeat(63)),
        ),
        ("界".repeat(80), "界".repeat(80)),
        ("a".repeat(80), "a".repeat(80)),
    ] {
        let (_, repository, caller) = fixture();
        let request = create_request("unicode-title", &prompt);
        let run = create_run(&repository, &caller, &request, "run-title", "session-title");
        assert_eq!(run.title, expected);
        assert!(run.title.len() <= 256);
        assert!(run.title.chars().count() <= 80);
        assert_eq!(run.title_revision, 0);
        let restored = repository
            .get_run(&caller, &run.id)
            .expect("read bounded title")
            .expect("run");
        assert_eq!(restored.title, expected);
        let listed = repository
            .list_runs(
                &caller,
                &ListRunsRequest {
                    session_id: Some(run.session_id),
                    statuses: Vec::new(),
                    page_size: 10,
                    page_token: None,
                    include_archived: false,
                },
            )
            .expect("list bounded title");
        assert_eq!(listed.runs[0].title, expected);
    }
}

#[test]
fn concurrent_distinct_creates_serialize_into_one_complete_owner_index() {
    let journal = Arc::new(InMemoryEventJournal::default());
    let durable: Arc<dyn EventJournal> = journal.clone();
    let repository = Arc::new(EventSourcedRunRepository::new(durable));
    let caller = caller_context(
        "app:desktop-ui",
        "request-concurrent-create",
        &[scopes::RUNS_EXECUTE, scopes::RUNS_READ],
    );
    let barrier = Arc::new(Barrier::new(8));
    let mut workers = Vec::new();
    for index in 0..8 {
        let repository = Arc::clone(&repository);
        let caller = caller.clone();
        let barrier = Arc::clone(&barrier);
        workers.push(std::thread::spawn(move || {
            let request =
                create_request(&format!("concurrent-key-{index}"), &format!("Run {index}"));
            let new_run = NewRun::from_request(
                format!("run-concurrent-{index}"),
                format!("session-concurrent-{index}"),
                "assistant",
                &request,
            )
            .expect("new run");
            barrier.wait();
            repository
                .create_run(&caller, &request, &new_run)
                .expect("concurrent create")
                .value
                .id
        }));
    }
    let created = workers
        .into_iter()
        .map(|worker| worker.join().expect("create worker"))
        .collect::<BTreeSet<_>>();
    assert_eq!(created.len(), 8);

    let indexed = journal
        .read_global(1, 128)
        .expect("journal")
        .into_iter()
        .filter(|event| event.event_type == "api.run.indexed.v1")
        .count();
    assert_eq!(indexed, 8);

    let mut listed = BTreeSet::new();
    let mut page_token = None;
    loop {
        let response = repository
            .list_runs(
                &caller,
                &ListRunsRequest {
                    session_id: None,
                    statuses: Vec::new(),
                    page_size: 3,
                    page_token,
                    include_archived: false,
                },
            )
            .expect("indexed list");
        listed.extend(response.runs.into_iter().map(|run| run.id));
        let Some(next) = response.next_page_token else {
            break;
        };
        page_token = Some(next);
    }
    assert_eq!(listed, created);
}

#[test]
fn concurrent_idempotent_create_commits_exactly_one_index_entry() {
    let journal = Arc::new(InMemoryEventJournal::default());
    let durable: Arc<dyn EventJournal> = journal.clone();
    let repository = Arc::new(EventSourcedRunRepository::new(durable));
    let caller = caller_context(
        "app:desktop-ui",
        "request-concurrent-replay",
        &[scopes::RUNS_EXECUTE, scopes::RUNS_READ],
    );
    let request = create_request("same-concurrent-key", "Create exactly once");
    let barrier = Arc::new(Barrier::new(2));
    let mut workers = Vec::new();
    for index in 0..2 {
        let repository = Arc::clone(&repository);
        let caller = caller.clone();
        let request = request.clone();
        let barrier = Arc::clone(&barrier);
        workers.push(std::thread::spawn(move || {
            let new_run = NewRun::from_request(
                format!("run-idempotent-{index}"),
                format!("session-idempotent-{index}"),
                "assistant",
                &request,
            )
            .expect("new run");
            barrier.wait();
            repository
                .create_run(&caller, &request, &new_run)
                .expect("idempotent concurrent create")
        }));
    }
    let results = workers
        .into_iter()
        .map(|worker| worker.join().expect("create worker"))
        .collect::<Vec<_>>();
    assert_eq!(results[0].value.id, results[1].value.id);
    assert_ne!(results[0].replayed, results[1].replayed);
    let events = journal.read_global(1, 16).expect("journal");
    assert_eq!(
        events
            .iter()
            .filter(|event| event.event_type == "api.run.created.v1")
            .count(),
        1
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| event.event_type == "api.run.indexed.v1")
            .count(),
        1
    );
}

#[test]
fn idempotency_key_reuse_with_different_request_fails_closed() {
    let (_, repository, caller) = fixture();
    let first = create_request("same-key", "First request");
    create_run(&repository, &caller, &first, "run-1", "session-1");

    let changed = create_request("same-key", "Different request");
    let new_run =
        NewRun::from_request("run-2", "session-2", "assistant", &changed).expect("new run");
    let error = repository
        .create_run(&caller, &changed, &new_run)
        .expect_err("key reuse must conflict");
    assert_eq!(error.code, ApiErrorCode::Conflict);
    assert_eq!(error.reason, ApiErrorReason::IdempotencyKeyReused);
}

#[test]
fn tool_interface_freezes_the_role_default_and_binds_explicit_overrides() {
    let (_, repository, caller) = fixture();
    let request = create_request("profile-choice", "Run with the configured role");
    let wire = serde_json::to_value(&request).unwrap();
    assert!(wire.get("tool_interface").is_none());
    let new_run = NewRun::from_request("run-interface", "session-interface", "assistant", &request)
        .unwrap()
        .with_tool_interface(ToolInterface::Hybrid);
    let created = repository
        .create_run(&caller, &request, &new_run)
        .unwrap()
        .value;
    assert_eq!(created.tool_interface, ToolInterface::Hybrid);
    assert_eq!(
        repository
            .resolve_create_run(&caller, &request)
            .unwrap()
            .unwrap()
            .tool_interface,
        ToolInterface::Hybrid
    );
    let (recovered, accepted) = repository
        .recoverable_run(&caller, &created.id)
        .unwrap()
        .unwrap();
    assert_eq!(recovered.tool_interface, ToolInterface::Hybrid);
    assert_eq!(accepted.request, request);
    let mut explicit = request.clone();
    explicit.tool_interface = Some(ToolInterface::CodeOnly);
    assert_create_idempotency_conflict(request, explicit.clone());
    let mut direct = explicit.clone();
    direct.tool_interface = Some(ToolInterface::Direct);
    assert_create_idempotency_conflict(explicit, direct);
}

fn assert_create_idempotency_conflict(first: CreateRunRequest, changed: CreateRunRequest) {
    first.validate().expect("first request");
    changed.validate().expect("changed request");
    let (_, repository, caller) = fixture();
    let first_session = first.session_id.as_deref().unwrap_or("session-first");
    create_run(&repository, &caller, &first, "run-first", first_session);
    let changed_session = changed.session_id.as_deref().unwrap_or("session-changed");
    let new_run = NewRun::from_request("run-changed", changed_session, "assistant", &changed)
        .expect("changed run");
    let error = repository
        .create_run(&caller, &changed, &new_run)
        .expect_err("semantic request changes must not replay an idempotency key");
    assert_eq!(error.reason, ApiErrorReason::IdempotencyKeyReused);
}

#[test]
fn create_idempotency_binds_research_plan_and_branch_options() {
    let research_request = |key: &str| {
        let mut request = create_request(key, "What changed?");
        request.mode = RunMode::Research;
        request.research_depth = Some(ResearchDepth::Standard);
        request.research_sources = vec![ResearchSourceKind::Repo];
        request
    };

    let first = research_request("research-depth-key");
    let mut changed = first.clone();
    changed.research_depth = Some(ResearchDepth::Deep);
    assert_create_idempotency_conflict(first, changed);

    let first = research_request("research-sources-key");
    let mut changed = first.clone();
    changed.research_sources = vec![ResearchSourceKind::Web];
    assert_create_idempotency_conflict(first, changed);

    let mut first = create_request("plan-action-key", "Continue the Plan");
    first.session_id = Some("session-plan".into());
    first.plan_action = Some(PlanRunAction::Execute {
        source_run_id: "source-plan".into(),
        expected_revision: 1,
        strategy: PlanExecutionStrategy::Direct,
    });
    let mut changed = first.clone();
    changed.plan_action = Some(PlanRunAction::Execute {
        source_run_id: "source-plan".into(),
        expected_revision: 2,
        strategy: PlanExecutionStrategy::Direct,
    });
    assert_create_idempotency_conflict(first, changed);

    let mut first = create_request("branch-key", "Start an Aside");
    first.branch = Some(RunBranch {
        source_run_id: "source-run-a".into(),
        source_message_count: 0,
        context_mode: RunBranchContextMode::SourceRunConversation,
    });
    let mut changed = first.clone();
    changed.branch = Some(RunBranch {
        source_run_id: "source-run-b".into(),
        source_message_count: 0,
        context_mode: RunBranchContextMode::SourceRunConversation,
    });
    assert_create_idempotency_conflict(first, changed);
}

#[test]
fn create_request_rejects_more_than_the_bounded_number_of_input_parts() {
    let mut request = create_request("many-input-parts", "x");
    request.input = (0..129)
        .map(|_| ContentPart::Text { text: "x".into() })
        .collect();

    let error = request
        .validate()
        .expect_err("an oversized input-part vector must fail before iteration");
    assert_eq!(error.code, ApiErrorCode::InvalidArgument);
    assert_eq!(error.reason, ApiErrorReason::InvalidArgument);
    assert_eq!(error.violations[0].field, "input");
}

#[test]
fn research_requests_require_explicit_unique_evidence_lanes() {
    let mut request = create_request("research", "What changed?");
    request.mode = RunMode::Research;

    let error = request
        .validate()
        .expect_err("research depth and evidence lanes are required");
    assert_eq!(error.violations[0].field, "research_depth");

    request.research_depth = Some(ResearchDepth::Standard);
    let error = request
        .validate()
        .expect_err("at least one evidence lane is required");
    assert_eq!(error.violations[0].field, "research_sources");

    request.research_sources = vec![ResearchSourceKind::Repo, ResearchSourceKind::Repo];
    let error = request
        .validate()
        .expect_err("duplicate evidence lanes are ambiguous");
    assert_eq!(error.violations[0].field, "research_sources");

    request.research_sources = vec![ResearchSourceKind::Repo, ResearchSourceKind::Web];
    request.validate().expect("bounded research request");
}

#[test]
fn conversational_runs_reject_research_only_options() {
    let mut request = create_request("execute-with-research", "Implement this");
    request.research_depth = Some(ResearchDepth::Quick);
    request.research_sources = vec![ResearchSourceKind::Repo];

    let error = request
        .validate()
        .expect_err("execute mode must not silently accept research options");
    assert_eq!(error.violations[0].field, "research_depth");
}

#[test]
fn create_request_validates_end_user_id_and_binds_it_to_idempotency() {
    let legacy = serde_json::to_value(create_request("legacy-end-user", "hello"))
        .expect("serialize request without end-user correlation");
    assert!(legacy.get("end_user_id").is_none());
    serde_json::from_value::<CreateRunRequest>(legacy)
        .expect("requests persisted before end_user_id remain readable");

    let mut invalid = create_request("end-user-invalid", "hello");
    invalid.end_user_id = Some("contains spaces".into());
    let error = invalid
        .validate()
        .expect_err("end-user correlation must use the bounded token grammar");
    assert_eq!(error.violations[0].field, "end_user_id");

    let (_, repository, caller) = fixture();
    let mut first = create_request("end-user-key", "hello");
    first.end_user_id = Some("tenant:user-a".into());
    create_run(&repository, &caller, &first, "run-user-a", "session-user-a");
    let mut changed = create_request("end-user-key", "hello");
    changed.end_user_id = Some("tenant:user-b".into());
    let new_run = NewRun::from_request("run-user-b", "session-user-b", "assistant", &changed)
        .expect("new run");
    let error = repository
        .create_run(&caller, &changed, &new_run)
        .expect_err("end-user changes must not replay another identity's request");
    assert_eq!(error.reason, ApiErrorReason::IdempotencyKeyReused);
}

#[test]
fn create_request_accepts_opaque_artifact_input_and_rejects_path_like_ids() {
    let mut request = create_request("artifact-input", "Review the attachment");
    request.input.push(ContentPart::Artifact {
        artifact_id: format!("artifact-{}", "a".repeat(64)),
    });
    request.validate().expect("opaque artifact input");

    request.input[1] = ContentPart::Artifact {
        artifact_id: "../private/report.md".into(),
    };
    let error = request
        .validate()
        .expect_err("artifact identifiers must never accept paths");
    assert_eq!(error.reason, ApiErrorReason::InvalidArgument);
    assert_eq!(error.violations[0].field, "input.artifact_id");
}

#[test]
fn create_request_accepts_configured_default_and_bounded_turn_overrides() {
    let mut request = create_request("turn-budget", "Keep working");
    for turns in [0, 1, 100, 101, 500] {
        request.max_turns = turns;
        request.validate().expect("valid run budget");
    }
    for turns in [501, u32::MAX] {
        request.max_turns = turns;
        let error = request.validate().expect_err("over the run limit");
        assert_eq!(error.violations[0].field, "max_turns");
    }
}

#[test]
fn create_request_accepts_only_distinct_qualified_plugin_skill_selections() {
    let mut request = create_request("plugin-selection", "Use the selected instructions");
    request.skill_ids = vec!["colossus/coding".into(), "colossus/plugin-authoring".into()];
    request
        .validate()
        .expect("qualified plugin skill selections");
    for invalid in [
        vec!["private-skill".into()],
        vec!["colossus/coding".into(); 2],
    ] {
        request.skill_ids = invalid;
        let error = request
            .validate()
            .expect_err("invalid or duplicate selection");
        assert_eq!(error.reason, ApiErrorReason::InvalidArgument);
        assert_eq!(error.violations[0].field, "plugin_skill_ids");
    }
}

#[test]
fn plan_continuation_requires_exact_session_mode_revision_and_goal_budget() {
    let mut revise = create_request("revise-plan", "Change step two");
    revise.session_id = Some("session-1".into());
    revise.mode = RunMode::Plan;
    revise.plan_action = Some(PlanRunAction::Revise {
        source_run_id: "run-plan-source".into(),
        expected_revision: 3,
    });
    revise.validate().expect("exact Plan revision");

    revise.mode = RunMode::Execute;
    let error = revise
        .validate()
        .expect_err("revision cannot widen into Execute Mode");
    assert_eq!(error.violations[0].field, "mode");

    let mut execute = create_request("execute-plan", "Run the approved Plan");
    execute.session_id = Some("session-1".into());
    execute.plan_action = Some(PlanRunAction::Execute {
        source_run_id: "run-plan-source".into(),
        expected_revision: 3,
        strategy: PlanExecutionStrategy::Goal { max_iterations: 51 },
    });
    let error = execute
        .validate()
        .expect_err("Goal budget must remain bounded");
    assert_eq!(
        error.violations[0].field,
        "plan_action.strategy.max_iterations"
    );
}

#[test]
fn branch_creation_accepts_only_a_bounded_separate_canonical_prefix() {
    let mut request = create_request("aside-branch", "Explain this separately");
    request.branch = Some(RunBranch {
        source_run_id: "run-parent".into(),
        source_message_count: 12,
        context_mode: RunBranchContextMode::Exact,
    });
    request.validate().expect("bounded branch");

    request.branch = Some(RunBranch {
        source_run_id: "run-parent".into(),
        source_message_count: 0,
        context_mode: RunBranchContextMode::SourceRunConversation,
    });
    request
        .validate()
        .expect("canonical source-run boundary requires no renderer count");
    request
        .branch
        .as_mut()
        .expect("source-run branch")
        .source_message_count = 1;
    let error = request
        .validate()
        .expect_err("a caller cannot guess a source-run boundary");
    assert_eq!(error.violations[0].field, "branch.source_message_count");

    request.branch = Some(RunBranch {
        source_run_id: "run-parent".into(),
        source_message_count: 12,
        context_mode: RunBranchContextMode::Exact,
    });
    request.session_id = Some("session-parent".into());
    let error = request
        .validate()
        .expect_err("a branch must create its own session");
    assert_eq!(error.violations[0].field, "branch");

    request.session_id = None;
    request
        .branch
        .as_mut()
        .expect("branch")
        .source_message_count = 513;
    let error = request
        .validate()
        .expect_err("branch history must remain bounded");
    assert_eq!(error.violations[0].field, "branch.source_message_count");
}

#[test]
fn create_replay_can_be_resolved_without_claiming_another_run() {
    let (journal, repository, caller) = fixture();
    let request = create_request("resolve-create", "Run once");
    let created = create_run(&repository, &caller, &request, "run-1", "session-1");

    let replay = repository
        .resolve_create_run(&caller, &request)
        .expect("resolve replay")
        .expect("existing replay");
    assert_eq!(replay.id, created.id);
    assert_eq!(
        journal
            .read_global(1, 100)
            .expect("events")
            .iter()
            .filter(|event| event.event_type == "api.run.created.v1")
            .count(),
        1
    );
}

#[test]
fn released_updates_replay_in_sequence_and_reconstruct_after_restart() {
    let (journal, repository, caller) = fixture();
    let request = create_request("create-key", "Run");
    create_run(&repository, &caller, &request, "run-1", "session-1");
    let running = repository
        .append_update(
            &caller,
            "run-1",
            1,
            RunUpdateKind::State {
                status: RunStatus::Running,
            },
        )
        .expect("running");
    assert_eq!(running.sequence, 2);
    repository
        .append_update(
            &caller,
            "run-1",
            2,
            RunUpdateKind::Notice {
                notice: RunNotice {
                    reason: "run.phase.responding".into(),
                    message: "run phase changed to responding at turn 1".into(),
                },
            },
        )
        .expect("event");
    repository
        .append_update(
            &caller,
            "run-1",
            3,
            RunUpdateKind::Result {
                result: RunResult {
                    output: "Done".into(),
                    plan_id: None,
                    plan_revision: None,
                    plan_status: None,
                    goal_id: None,
                    profile: "default".into(),
                    model_profile: "default".into(),
                    provider_profile: "default-provider".into(),
                    model: "model".into(),
                    elapsed_seconds: 1.0,
                },
            },
        )
        .expect("result");

    let replay = repository
        .updates_after(&caller, "run-1", 1, 32)
        .expect("replay");
    assert_eq!(
        replay
            .iter()
            .map(|update| update.sequence)
            .collect::<Vec<_>>(),
        [2, 3, 4]
    );

    let durable: Arc<dyn EventJournal> = journal;
    let reopened = EventSourcedRunRepository::new(durable);
    let execution = reopened
        .execution_request(&caller, "run-1")
        .expect("execution request")
        .expect("durable execution request");
    assert_eq!(execution.request, request);
    assert_eq!(execution.application_id, "app:desktop-ui");
    assert!(
        execution
            .scopes
            .iter()
            .any(|scope| scope.as_str() == scopes::RUNS_EXECUTE)
    );
    assert_eq!(execution.allowed_roles, ["assistant"]);
    assert!(execution.allowed_tools.is_empty());
    let run = reopened
        .get_run(&caller, "run-1")
        .expect("get")
        .expect("run");
    assert_eq!(run.status, RunStatus::Completed);
    assert_eq!(
        run.result.as_ref().map(|result| result.output.as_str()),
        Some("Done")
    );
    assert!(run.started_at.is_some());
    assert!(run.finished_at.is_some());
    assert_eq!(run.last_sequence, 4);
    assert_eq!(run.etag.len(), 64);

    let error = reopened
        .append_update(
            &caller,
            "run-1",
            4,
            RunUpdateKind::Notice {
                notice: RunNotice {
                    reason: "run.phase.completed".into(),
                    message: "run phase changed to completed at turn 1".into(),
                },
            },
        )
        .expect_err("terminal update");
    assert_eq!(error.reason, ApiErrorReason::InvalidRunTransition);
}

#[test]
fn provider_http_500_progress_is_admitted_and_replayed_for_both_retry_limits() {
    let (journal, repository, caller) = fixture();
    let request = create_request("provider-recovery", "Run");
    create_run(&repository, &caller, &request, "run-1", "session-1");
    repository
        .append_update(
            &caller,
            "run-1",
            1,
            RunUpdateKind::State {
                status: RunStatus::Running,
            },
        )
        .expect("running");
    let retry = ProviderRetry {
        attempt: 1,
        max_retries: 5,
        http_status: 500,
        state: ProviderRetryState::Backoff,
        retry_at: Some("2026-11-20T00:00:01Z".into()),
    };
    let error = repository
        .append_update(
            &caller,
            "run-1",
            2,
            RunUpdateKind::ProviderRetry {
                retry: ProviderRetry {
                    http_status: 501,
                    ..retry.clone()
                },
            },
        )
        .expect_err("HTTP 501 remains outside bounded recovery");
    assert_eq!(error.violations[0].field, "update.provider_retry");
    let legacy_update = repository
        .append_update(
            &caller,
            "run-1",
            2,
            RunUpdateKind::ProviderRetry {
                retry: retry.clone(),
            },
        )
        .expect("five-retry progress");
    let current_update = repository
        .append_update(
            &caller,
            "run-1",
            3,
            RunUpdateKind::ProviderRetry {
                retry: ProviderRetry {
                    attempt: 10,
                    max_retries: 10,
                    ..retry
                },
            },
        )
        .expect("ten-retry progress");
    let reopened = EventSourcedRunRepository::new(journal);
    assert_eq!(
        reopened
            .updates_after(&caller, "run-1", 2, 32)
            .expect("replay"),
        [legacy_update, current_update]
    );
}

#[test]
fn update_catch_up_uses_only_bounded_ranged_stream_reads() {
    let journal = Arc::new(ReadCountingJournal::default());
    let durable: Arc<dyn EventJournal> = journal.clone();
    let repository = EventSourcedRunRepository::new(durable);
    let caller = caller_context(
        "app:desktop-ui",
        "request-ranged-catch-up",
        &[scopes::RUNS_EXECUTE, scopes::RUNS_READ],
    );
    let request = create_request("ranged-catch-up", "Run");
    create_run(
        &repository,
        &caller,
        &request,
        "run-ranged",
        "session-ranged",
    );
    for expected_sequence in 1_u64..=256 {
        repository
            .append_update(
                &caller,
                "run-ranged",
                expected_sequence,
                RunUpdateKind::OutputDelta {
                    text: format!("delta-{expected_sequence}"),
                },
            )
            .expect("append long run stream");
    }
    journal.reset_read_counts();

    let updates = repository
        .updates_after(&caller, "run-ranged", 250, 5)
        .expect("bounded catch-up");

    assert_eq!(
        updates
            .iter()
            .map(|update| update.sequence)
            .collect::<Vec<_>>(),
        [251, 252, 253, 254, 255]
    );
    assert_eq!(journal.full_stream_reads.load(Ordering::Acquire), 0);
    assert_eq!(journal.ranged_stream_reads.load(Ordering::Acquire), 2);
    assert_eq!(journal.ranged_events_returned.load(Ordering::Acquire), 6);
    assert_eq!(journal.largest_ranged_limit.load(Ordering::Acquire), 5);
}

#[test]
fn append_update_reads_only_the_authenticated_creation_and_tail() {
    let journal = Arc::new(ReadCountingJournal::default());
    let durable: Arc<dyn EventJournal> = journal.clone();
    let repository = EventSourcedRunRepository::new(durable);
    let caller = caller_context(
        "app:desktop-ui",
        "request-single-pass-append",
        &[scopes::RUNS_EXECUTE, scopes::RUNS_READ],
    );
    let request = create_request("single-pass-append", "Run");
    create_run(
        &repository,
        &caller,
        &request,
        "run-single-pass",
        "session-single-pass",
    );
    repository
        .append_update(
            &caller,
            "run-single-pass",
            1,
            RunUpdateKind::State {
                status: RunStatus::Running,
            },
        )
        .expect("running");
    repository
        .append_update(
            &caller,
            "run-single-pass",
            2,
            RunUpdateKind::Notice {
                notice: RunNotice {
                    reason: "run.phase.responding".into(),
                    message: "responding".into(),
                },
            },
        )
        .expect("notice");
    journal.reset_read_counts();

    repository
        .append_update(
            &caller,
            "run-single-pass",
            3,
            RunUpdateKind::OutputDelta {
                text: "visible".into(),
            },
        )
        .expect("single-pass append");

    assert_eq!(journal.full_stream_reads.load(Ordering::Acquire), 0);
    assert_eq!(journal.ranged_stream_reads.load(Ordering::Acquire), 1);
    assert_eq!(journal.ranged_events_returned.load(Ordering::Acquire), 1);
    assert_eq!(journal.backwards_stream_reads.load(Ordering::Acquire), 1);
    assert_eq!(journal.backwards_events_returned.load(Ordering::Acquire), 2);
    assert_eq!(journal.decrypted_payloads.load(Ordering::Acquire), 3);
}

#[test]
fn append_update_rejects_a_tail_projection_unlinked_from_its_predecessor() {
    let (journal, repository, caller) = fixture();
    let request = create_request("forged-tail-create", "Run");
    create_run(
        &repository,
        &caller,
        &request,
        "run-forged-tail",
        "session-forged-tail",
    );
    let running = RunUpdateKind::State {
        status: RunStatus::Running,
    };
    repository
        .append_update(&caller, "run-forged-tail", 1, running.clone())
        .expect("running");
    let prior = repository
        .get_run(&caller, "run-forged-tail")
        .expect("read prior run")
        .expect("prior run");
    let forged_kind = RunUpdateKind::OutputDelta {
        text: "forged".into(),
    };
    let mut forged =
        crate::repository::stored_update_payload_for_test(&caller, &prior, &[running], forged_kind)
            .expect("encoded forged update");
    forged["released_bytes_before"] = serde_json::json!(0);
    journal
        .append(NewEvent {
            event_version: 1,
            stream_id: "api-run:run-forged-tail".into(),
            expected_stream_version: 2,
            classification: EventClassification::Domain,
            event_type: "api.run.update.v1".into(),
            actor: caller.actor(),
            context: ExecutionContext {
                correlation_id: "request-forged-tail".into(),
                session_id: Some("session-forged-tail".into()),
                run_id: Some("run-forged-tail".into()),
                ..ExecutionContext::default()
            },
            payload: forged,
        })
        .expect("append forged tail");

    let error = repository
        .append_update(
            &caller,
            "run-forged-tail",
            3,
            RunUpdateKind::OutputDelta {
                text: "must not append".into(),
            },
        )
        .expect_err("unlinked tail projection must fail closed");

    assert_eq!(error.code, ApiErrorCode::Internal);
    assert_eq!(error.reason, ApiErrorReason::InternalInvariant);
    assert_eq!(
        journal
            .read_stream("api-run:run-forged-tail")
            .expect("run events")
            .len(),
        3
    );
}

#[test]
fn preview_run_journal_golden_updates_remain_replayable() {
    let (_journal, repository, caller) = fixture();
    let request = create_request("preview-golden-create", "Replay preview journal");
    let initial = create_run(
        &repository,
        &caller,
        &request,
        "run-preview-golden",
        "session-preview-golden",
    );
    let replay = |contents: &str| {
        crate::repository::replay_preview_stored_update_for_test(
            &initial,
            2,
            "2026-01-01T00:00:03Z",
            serde_json::from_str(contents).expect("golden JSON"),
        )
        .expect("preview update replay")
    };

    let completed = replay(include_str!(
        "../tests/fixtures/run-journal-preview-completed.json"
    ));
    assert_eq!(completed.status, RunStatus::Completed);
    let result = completed.result.expect("completed result");
    assert_eq!(result.profile, "preview-default");
    assert_eq!(result.model_profile, "preview-default");
    assert_eq!(result.provider_profile, "preview-default");

    let failed = replay(include_str!(
        "../tests/fixtures/run-journal-preview-failed.json"
    ));
    assert_eq!(failed.status, RunStatus::Failed);
    let failure = failed.failure.expect("failure");
    assert!(!failure.recoverable);
    assert_eq!(failure.http_status, None);
    assert_eq!(failure.retry_after_ms, None);

    let waiting = replay(include_str!(
        "../tests/fixtures/run-journal-preview-approval-pending.json"
    ));
    assert_eq!(waiting.status, RunStatus::Waiting);
    assert_eq!(
        waiting.pending_interaction.expect("pending approval").id,
        "approval-preview"
    );

    let resumed = replay(include_str!(
        "../tests/fixtures/run-journal-preview-resumed.json"
    ));
    assert_eq!(resumed.status, RunStatus::Running);
    assert!(resumed.pending_interaction.is_none());
}

#[test]
fn cancellation_claim_and_state_transition_are_atomic_and_replayable() {
    let (journal, repository, caller) = fixture();
    let request = create_request("create-key", "Run");
    create_run(&repository, &caller, &request, "run-1", "session-1");
    let cancel_key = IdempotencyKey::new("cancel-key").expect("cancel key");
    let first = repository
        .request_cancellation(&caller, "run-1", &cancel_key)
        .expect("cancel");
    assert!(!first.replayed);
    assert_eq!(first.value.status, RunStatus::Cancelling);
    assert_eq!(first.value.last_sequence, 2);

    let replay = repository
        .request_cancellation(&caller, "run-1", &cancel_key)
        .expect("cancel replay");
    assert!(replay.replayed);
    assert_eq!(replay.value.status, RunStatus::Cancelling);

    let no_op_key = IdempotencyKey::new("cancel-no-op-key").expect("cancel no-op key");
    let no_op = repository
        .request_cancellation(&caller, "run-1", &no_op_key)
        .expect("claim cancelling no-op");
    assert!(!no_op.replayed);
    assert_eq!(no_op.value.status, RunStatus::Cancelling);
    let no_op_replay = repository
        .request_cancellation(&caller, "run-1", &no_op_key)
        .expect("replay cancelling no-op");
    assert!(no_op_replay.replayed);
    assert_eq!(no_op_replay.value.status, RunStatus::Cancelling);

    let events = journal.read_stream("api-run:run-1").expect("run events");
    assert_eq!(events.len(), 2);
}

#[test]
fn terminal_cancellation_no_op_claims_its_idempotency_key() {
    let (_, repository, caller) = fixture();
    let request = create_request("terminal-cancel-create", "Run");
    create_run(
        &repository,
        &caller,
        &request,
        "run-terminal",
        "session-terminal",
    );
    repository
        .append_update(
            &caller,
            "run-terminal",
            1,
            RunUpdateKind::State {
                status: RunStatus::Running,
            },
        )
        .expect("running");
    repository
        .append_update(
            &caller,
            "run-terminal",
            2,
            RunUpdateKind::Result {
                result: RunResult {
                    output: "done".into(),
                    plan_id: None,
                    plan_revision: None,
                    plan_status: None,
                    goal_id: None,
                    profile: "default".into(),
                    model_profile: "default".into(),
                    provider_profile: "default-provider".into(),
                    model: "model".into(),
                    elapsed_seconds: 1.0,
                },
            },
        )
        .expect("terminal");

    let key = IdempotencyKey::new("terminal-cancel-key").expect("cancel key");
    let first = repository
        .request_cancellation(&caller, "run-terminal", &key)
        .expect("claim terminal no-op");
    assert!(!first.replayed);
    assert_eq!(first.value.status, RunStatus::Completed);
    let replay = repository
        .request_cancellation(&caller, "run-terminal", &key)
        .expect("replay terminal no-op");
    assert!(replay.replayed);
    assert_eq!(replay.value.status, RunStatus::Completed);

    let other_request = create_request("other-terminal-cancel-create", "Other run");
    create_run(
        &repository,
        &caller,
        &other_request,
        "run-other",
        "session-other",
    );
    let error = repository
        .request_cancellation(&caller, "run-other", &key)
        .expect_err("claimed key cannot cancel another run");
    assert_eq!(error.reason, ApiErrorReason::IdempotencyKeyReused);
}

#[test]
fn cancellation_atomically_closes_a_pending_interaction() {
    let (journal, repository, caller) = fixture();
    let request = create_request("create-key", "Ask then stop");
    create_run(&repository, &caller, &request, "run-1", "session-1");
    repository
        .append_update(
            &caller,
            "run-1",
            1,
            RunUpdateKind::State {
                status: RunStatus::Running,
            },
        )
        .expect("running");
    repository
        .append_update(
            &caller,
            "run-1",
            2,
            RunUpdateKind::Interaction {
                interaction: Interaction {
                    id: "interaction-1".into(),
                    kind: InteractionKind::Prompt,
                    status: InteractionStatus::Pending,
                    application_id: "app:desktop-ui".into(),
                    created_at: "2026-01-01T00:00:00Z".into(),
                    prompt: "Continue?".into(),
                    choices: Vec::new(),
                    allow_free_form: true,
                    request_hash: None,
                    action: None,
                    resource: None,
                    risk: None,
                    command_context: None,
                    expires_at: "2999-01-01T00:00:00Z".into(),
                    response: None,
                    responded_at: None,
                },
            },
        )
        .expect("pending interaction");
    let blocked = repository
        .append_update(
            &caller,
            "run-1",
            3,
            RunUpdateKind::Notice {
                notice: RunNotice {
                    reason: "run.waiting".into(),
                    message: "must not duplicate the pending projection".into(),
                },
            },
        )
        .expect_err("pending interactions must block unrelated updates");
    assert_eq!(blocked.reason, ApiErrorReason::InvalidRunTransition);

    let cancelled = repository
        .request_cancellation(
            &caller,
            "run-1",
            &IdempotencyKey::new("cancel-key").expect("cancel key"),
        )
        .expect("cancel");
    assert_eq!(cancelled.value.status, RunStatus::Cancelling);
    assert!(cancelled.value.pending_interaction.is_none());
    assert_eq!(cancelled.value.last_sequence, 5);

    let updates = repository
        .updates_after(&caller, "run-1", 3, 10)
        .expect("cancellation updates");
    assert!(matches!(
        &updates[0].kind,
        RunUpdateKind::Interaction { interaction }
            if interaction.status == InteractionStatus::Cancelled
    ));
    assert!(matches!(
        &updates[1].kind,
        RunUpdateKind::State {
            status: RunStatus::Cancelling
        }
    ));
    assert_eq!(
        journal
            .read_stream("api-run:run-1")
            .expect("run events")
            .len(),
        5
    );
}

#[test]
fn maximum_valid_cancellation_lifecycle_remains_listable() {
    let (_journal, repository, caller) = fixture();
    let request = create_request("max-lifecycle-create", "Exercise lifecycle headroom");
    create_run(
        &repository,
        &caller,
        &request,
        "run-max-lifecycle",
        "session-max-lifecycle",
    );
    repository
        .append_update(
            &caller,
            "run-max-lifecycle",
            1,
            RunUpdateKind::State {
                status: RunStatus::Running,
            },
        )
        .expect("running");
    for expected_sequence in 2_u64..=4_094 {
        repository
            .append_update(
                &caller,
                "run-max-lifecycle",
                expected_sequence,
                RunUpdateKind::OutputDelta {
                    text: String::new(),
                },
            )
            .expect("fill nonterminal sequence budget");
    }
    repository
        .append_update(
            &caller,
            "run-max-lifecycle",
            4_095,
            RunUpdateKind::Interaction {
                interaction: Interaction {
                    id: "interaction-max-lifecycle".into(),
                    kind: InteractionKind::Prompt,
                    status: InteractionStatus::Pending,
                    application_id: "app:desktop-ui".into(),
                    created_at: "2026-01-01T00:00:00Z".into(),
                    prompt: "Stop?".into(),
                    choices: Vec::new(),
                    allow_free_form: true,
                    request_hash: None,
                    action: None,
                    resource: None,
                    risk: None,
                    command_context: None,
                    expires_at: "2999-01-01T00:00:00Z".into(),
                    response: None,
                    responded_at: None,
                },
            },
        )
        .expect("last ordinary nonterminal update");
    let cancelling = repository
        .request_cancellation(
            &caller,
            "run-max-lifecycle",
            &IdempotencyKey::new("max-lifecycle-cancel").expect("cancel key"),
        )
        .expect("cancelling");
    assert_eq!(cancelling.value.last_sequence, 4_098);
    assert_eq!(cancelling.value.status, RunStatus::Cancelling);
    repository
        .append_update(
            &caller,
            "run-max-lifecycle",
            4_098,
            RunUpdateKind::Cancellation {
                cancellation: RunCancellation {
                    turn: 0,
                    message: "cancelled".into(),
                    plan_id: None,
                    plan_revision: None,
                    plan_status: None,
                    goal_id: None,
                },
            },
        )
        .expect("terminal cancellation");

    let listed = repository
        .list_runs(
            &caller,
            &ListRunsRequest {
                session_id: None,
                statuses: Vec::new(),
                page_size: 1,
                page_token: None,
                include_archived: false,
            },
        )
        .expect("maximum valid stream remains listable");
    assert_eq!(listed.runs.len(), 1);
    assert_eq!(listed.runs[0].id, "run-max-lifecycle");
    assert_eq!(listed.runs[0].status, RunStatus::Cancelled);
    assert_eq!(listed.runs[0].last_sequence, 4_099);
}

#[test]
fn prompt_response_is_principal_bound_one_use_and_idempotent() {
    let (_, repository, caller) = fixture();
    let request = create_request("create-key", "Ask");
    create_run(&repository, &caller, &request, "run-1", "session-1");
    repository
        .append_update(
            &caller,
            "run-1",
            1,
            RunUpdateKind::State {
                status: RunStatus::Running,
            },
        )
        .expect("running");
    let interaction = Interaction {
        id: "interaction-1".into(),
        kind: InteractionKind::Prompt,
        status: InteractionStatus::Pending,
        application_id: "app:desktop-ui".into(),
        created_at: "2026-01-01T00:00:00Z".into(),
        prompt: "Continue?".into(),
        choices: vec!["Yes".into(), "No".into()],
        allow_free_form: false,
        request_hash: None,
        action: None,
        resource: None,
        risk: None,
        command_context: None,
        expires_at: "2999-01-01T00:00:00Z".into(),
        response: None,
        responded_at: None,
    };
    let mut misbound = interaction.clone();
    misbound.application_id = "app:other-ui".into();
    let binding_error = repository
        .append_update(
            &caller,
            "run-1",
            2,
            RunUpdateKind::Interaction {
                interaction: misbound,
            },
        )
        .expect_err("misbound interaction");
    assert_eq!(binding_error.reason, ApiErrorReason::InternalInvariant);
    repository
        .append_update(
            &caller,
            "run-1",
            2,
            RunUpdateKind::Interaction {
                interaction: interaction.clone(),
            },
        )
        .expect("interaction");
    let waiting = repository
        .get_run(&caller, "run-1")
        .expect("get")
        .expect("run");
    assert_eq!(waiting.status, RunStatus::Waiting);
    let response = InteractionResponse::Prompt {
        answer: "Yes".into(),
        selected_index: Some(0),
    };
    let key = IdempotencyKey::new("respond-key").expect("key");
    let first = repository
        .respond_interaction(
            &caller,
            "run-1",
            "interaction-1",
            &waiting.etag,
            &key,
            response.clone(),
        )
        .expect("respond");
    assert!(!first.replayed);
    assert_eq!(first.value.status, InteractionStatus::Responded);

    let replay = repository
        .respond_interaction(
            &caller,
            "run-1",
            "interaction-1",
            &waiting.etag,
            &key,
            response.clone(),
        )
        .expect("response replay");
    assert!(replay.replayed);
    assert_eq!(replay.value.status, InteractionStatus::Responded);

    let rotated_without_prompt_scope =
        caller_context("app:desktop-ui", "request-rotated", &[scopes::RUNS_READ]);
    let scope_error = repository
        .respond_interaction(
            &rotated_without_prompt_scope,
            "run-1",
            "interaction-1",
            &waiting.etag,
            &key,
            response,
        )
        .expect_err("idempotent replay must enforce the current response scope");
    assert_eq!(scope_error.code, ApiErrorCode::PermissionDenied);
    assert_eq!(scope_error.reason, ApiErrorReason::ScopeDenied);

    let other = caller_context(
        "app:other-ui",
        "request-other",
        &[scopes::PROMPTS_RESPOND, scopes::RUNS_READ],
    );
    let error = repository
        .respond_interaction(
            &other,
            "run-1",
            "interaction-1",
            &waiting.etag,
            &IdempotencyKey::new("other-key").expect("key"),
            InteractionResponse::Prompt {
                answer: "Yes".into(),
                selected_index: Some(0),
            },
        )
        .expect_err("wrong principal");
    assert_eq!(error.reason, ApiErrorReason::RunNotFound);
}

#[test]
fn persisted_private_approval_display_fails_closed_on_reconstruction_and_feed_replay() {
    assert_malformed_approval_replay_rejected(None);
}

#[test]
fn unsafe_command_context_fails_closed_on_reconstruction_and_feed_replay() {
    assert_malformed_approval_replay_rejected(Some(colossus_contracts::CommandApprovalContext {
        justification: "Check the build.".into(),
        executable: "/bin/sh".into(),
        arguments: vec!["\u{202e}customer-secret".into()],
        working_directory: "/work".into(),
        redacted: false,
    }));
}

fn assert_malformed_approval_replay_rejected(
    command_context: Option<colossus_contracts::CommandApprovalContext>,
) {
    let (journal, repository, caller) = fixture();
    let request = create_request("private-approval-create", "Request approval");
    create_run(
        &repository,
        &caller,
        &request,
        "run-private-approval",
        "session-private-approval",
    );
    repository
        .append_update(
            &caller,
            "run-private-approval",
            1,
            RunUpdateKind::State {
                status: RunStatus::Running,
            },
        )
        .expect("running");
    let prior = repository
        .get_run(&caller, "run-private-approval")
        .expect("read prior run")
        .expect("prior run");
    let private_action = "filesystem.write.customer-secret";
    let private_resource = "/Users/alex/private/customer-secret.txt";
    let malicious = RunUpdateKind::Interaction {
        interaction: Interaction {
            id: "interaction-private-approval".into(),
            kind: InteractionKind::Approval,
            status: InteractionStatus::Pending,
            application_id: "app:desktop-ui".into(),
            created_at: "2026-01-01T00:00:00Z".into(),
            prompt: "An effect requires explicit approval".into(),
            choices: Vec::new(),
            allow_free_form: false,
            request_hash: Some("ab".repeat(32)),
            action: Some(
                if command_context.is_some() {
                    "process.execute"
                } else {
                    private_action
                }
                .into(),
            ),
            resource: Some(
                if command_context.is_some() {
                    "configured executable"
                } else {
                    private_resource
                }
                .into(),
            ),
            risk: Some(ApprovalRisk::High),
            command_context,
            expires_at: "2999-01-01T00:00:00Z".into(),
            response: None,
            responded_at: None,
        },
    };
    journal
        .append(NewEvent {
            event_version: 1,
            stream_id: "api-run:run-private-approval".into(),
            expected_stream_version: 2,
            classification: EventClassification::Domain,
            event_type: "api.run.update.v1".into(),
            actor: caller.actor(),
            context: ExecutionContext {
                correlation_id: "persisted-private-approval".into(),
                session_id: Some("session-private-approval".into()),
                run_id: Some("run-private-approval".into()),
                ..ExecutionContext::default()
            },
            payload: crate::repository::stored_update_payload_for_test(
                &caller,
                &prior,
                &[RunUpdateKind::State {
                    status: RunStatus::Running,
                }],
                malicious,
            )
            .expect("malicious persisted update"),
        })
        .expect("simulate a pre-fix persisted approval");

    for error in [
        repository
            .get_run(&caller, "run-private-approval")
            .expect_err("reconstruction must reject private approval display"),
        repository
            .updates_after(&caller, "run-private-approval", 2, 1)
            .expect_err("feed replay must reject private approval display"),
    ] {
        assert_eq!(error.code, ApiErrorCode::Internal);
        assert_eq!(error.reason, ApiErrorReason::InternalInvariant);
        let display = error.to_string();
        assert!(!display.contains(private_action));
        assert!(!display.contains(private_resource));
        assert!(!display.contains("customer-secret"));
    }
}

#[test]
fn run_ownership_isolated_by_application_but_survives_credential_rotation() {
    let (_, repository, owner) = fixture();
    let request = create_request("create-key", "Private run");
    create_run(
        &repository,
        &owner,
        &request,
        "run-private",
        "session-private",
    );

    let foreign = caller_context(
        "app:other-ui",
        "foreign-request",
        &[
            scopes::RUNS_READ,
            scopes::RUNS_EXECUTE,
            scopes::RUNS_CONTROL,
        ],
    );
    assert!(
        repository
            .get_run(&foreign, "run-private")
            .expect("foreign get")
            .is_none()
    );
    assert!(
        repository
            .execution_request(&foreign, "run-private")
            .expect("foreign execution request")
            .is_none()
    );
    assert!(
        repository
            .list_runs(
                &foreign,
                &ListRunsRequest {
                    session_id: None,
                    statuses: Vec::new(),
                    page_size: 10,
                    page_token: None,
                    include_archived: false,
                },
            )
            .expect("foreign list")
            .runs
            .is_empty()
    );
    let watch_error = repository
        .updates_after(&foreign, "run-private", 0, 10)
        .expect_err("foreign watch");
    assert_eq!(watch_error.reason, ApiErrorReason::RunNotFound);
    let update_error = repository
        .append_update(
            &foreign,
            "run-private",
            1,
            RunUpdateKind::State {
                status: RunStatus::Running,
            },
        )
        .expect_err("foreign update");
    assert_eq!(update_error.reason, ApiErrorReason::RunNotFound);
    let cancel_error = repository
        .request_cancellation(
            &foreign,
            "run-private",
            &IdempotencyKey::new("foreign-cancel").expect("key"),
        )
        .expect_err("foreign cancel");
    assert_eq!(cancel_error.reason, ApiErrorReason::RunNotFound);

    let rotated_principal = ApplicationPrincipal::authenticated(
        "app:desktop-ui",
        "credential-rotated",
        ApplicationKind::Enrolled,
        [
            scope(scopes::RUNS_READ),
            scope(scopes::RUNS_EXECUTE),
            scope(scopes::RUNS_CONTROL),
        ],
        ["assistant".to_owned()],
        std::iter::empty(),
    )
    .expect("rotated principal");
    let rotated = CallerContext::authenticated(
        rotated_principal,
        RequestId::new("rotated-request").expect("request"),
    );
    let visible = repository
        .get_run(&rotated, "run-private")
        .expect("rotated get")
        .expect("owned run");
    assert_eq!(visible.id, "run-private");
    assert!(
        repository
            .execution_request(&rotated, "run-private")
            .expect("rotated execution request")
            .is_some()
    );
    repository
        .append_update(
            &rotated,
            "run-private",
            1,
            RunUpdateKind::State {
                status: RunStatus::Running,
            },
        )
        .expect("rotated update");
}

#[test]
fn orphan_recovery_uses_the_accepted_grant_without_borrowing_trigger_authority() {
    let (_, repository, owner) = fixture();
    let mut request = create_request("recovery-create", "Recover this run");
    request.skill_ids = vec!["colossus/coding".into()];
    create_run(
        &repository,
        &owner,
        &request,
        "run-recovery",
        "session-recovery",
    );

    let prompt_only_trigger = caller_context(
        "app:desktop-ui",
        "recovery-trigger",
        &[scopes::PROMPTS_RESPOND],
    );
    let (run, accepted) = repository
        .recoverable_run(&prompt_only_trigger, "run-recovery")
        .expect("same-application recovery lookup")
        .expect("recoverable run");
    assert_eq!(run.id, "run-recovery");
    assert_eq!(accepted.request, request);
    assert_eq!(accepted.application_id, "app:desktop-ui");
    assert_eq!(accepted.application_kind, ApplicationKind::Enrolled);
    assert!(
        accepted
            .scopes
            .iter()
            .any(|scope| scope.as_str() == scopes::RUNS_EXECUTE)
    );
    assert!(
        !prompt_only_trigger
            .principal()
            .has_scope(scopes::RUNS_EXECUTE)
    );

    let foreign_trigger = caller_context(
        "app:other-ui",
        "foreign-recovery-trigger",
        &[scopes::RUNS_CONTROL],
    );
    assert!(
        repository
            .recoverable_run(&foreign_trigger, "run-recovery")
            .expect("foreign lookup remains indistinguishable from absence")
            .is_none()
    );

    let unrelated_scope = caller_context(
        "app:desktop-ui",
        "invalid-recovery-trigger",
        &["system:read"],
    );
    let denial = repository
        .recoverable_run(&unrelated_scope, "run-recovery")
        .expect_err("a non-management scope cannot trigger recovery");
    assert_eq!(denial.code, ApiErrorCode::PermissionDenied);
    assert_eq!(denial.reason, ApiErrorReason::ScopeDenied);
}

#[test]
fn repeated_status_filter_and_opaque_pagination_are_stable() {
    let (_, repository, caller) = fixture();
    let first_request = create_request("create-1", "First");
    create_run(&repository, &caller, &first_request, "run-1", "session-1");
    let second_request = create_request("create-2", "Second");
    create_run(&repository, &caller, &second_request, "run-2", "session-2");
    repository
        .append_update(
            &caller,
            "run-2",
            1,
            RunUpdateKind::State {
                status: RunStatus::Running,
            },
        )
        .expect("running");

    let queued = repository
        .list_runs(
            &caller,
            &ListRunsRequest {
                session_id: None,
                statuses: vec![RunStatus::Queued],
                page_size: 10,
                page_token: None,
                include_archived: false,
            },
        )
        .expect("list");
    assert_eq!(queued.runs.len(), 1);
    assert_eq!(queued.runs[0].id, "run-1");

    let first_page = repository
        .list_runs(
            &caller,
            &ListRunsRequest {
                session_id: None,
                statuses: Vec::new(),
                page_size: 1,
                page_token: None,
                include_archived: false,
            },
        )
        .expect("first page");
    assert_eq!(first_page.runs.len(), 1);
    let second_page = repository
        .list_runs(
            &caller,
            &ListRunsRequest {
                session_id: None,
                statuses: Vec::new(),
                page_size: 1,
                page_token: first_page.next_page_token,
                include_archived: false,
            },
        )
        .expect("second page");
    assert_eq!(second_page.runs.len(), 1);
    assert_ne!(first_page.runs[0].id, second_page.runs[0].id);
}

#[test]
fn terminal_threads_archive_restore_and_reject_new_work_while_hidden() {
    let (_, repository, caller) = fixture();
    let request = create_request("archive-create", "Archive this thread");
    create_run(
        &repository,
        &caller,
        &request,
        "run-archive",
        "session-archive",
    );

    let foreign = caller_context(
        "app:other-ui",
        "foreign-archive",
        &[scopes::RUNS_READ, scopes::RUNS_CONTROL],
    );
    let foreign_error = repository
        .archive_thread(
            &foreign,
            "run-archive",
            &IdempotencyKey::new("foreign-archive").expect("idempotency key"),
        )
        .expect_err("another application cannot archive this thread");
    assert_eq!(foreign_error.code, ApiErrorCode::NotFound);

    let reader = caller_context("app:desktop-ui", "reader-archive", &[scopes::RUNS_READ]);
    let scope_error = repository
        .archive_thread(
            &reader,
            "run-archive",
            &IdempotencyKey::new("reader-archive").expect("idempotency key"),
        )
        .expect_err("run read scope cannot archive");
    assert_eq!(scope_error.code, ApiErrorCode::PermissionDenied);
    assert_eq!(scope_error.reason, ApiErrorReason::ScopeDenied);

    let active_error = repository
        .archive_thread(
            &caller,
            "run-archive",
            &IdempotencyKey::new("archive-active").expect("idempotency key"),
        )
        .expect_err("active thread must remain visible");
    assert_eq!(active_error.code, ApiErrorCode::FailedPrecondition);
    assert_eq!(active_error.reason, ApiErrorReason::InvalidRunTransition);

    repository
        .append_update(
            &caller,
            "run-archive",
            1,
            RunUpdateKind::State {
                status: RunStatus::Running,
            },
        )
        .expect("running");
    repository
        .append_update(
            &caller,
            "run-archive",
            2,
            RunUpdateKind::Result {
                result: RunResult {
                    output: "Done".into(),
                    plan_id: None,
                    plan_revision: None,
                    plan_status: None,
                    goal_id: None,
                    profile: "default".into(),
                    model_profile: "default".into(),
                    provider_profile: "default-provider".into(),
                    model: "model".into(),
                    elapsed_seconds: 1.0,
                },
            },
        )
        .expect("complete");

    let archive_key = IdempotencyKey::new("archive-terminal").expect("idempotency key");
    let archived = repository
        .archive_thread(&caller, "run-archive", &archive_key)
        .expect("archive terminal thread");
    assert_eq!(archived.session_id, "session-archive");
    assert!(archived.archived);
    assert_eq!(
        repository
            .archive_thread(&caller, "run-archive", &archive_key)
            .expect("archive replay"),
        archived
    );
    assert!(
        repository
            .list_runs(
                &caller,
                &ListRunsRequest {
                    session_id: None,
                    statuses: Vec::new(),
                    page_size: 10,
                    page_token: None,
                    include_archived: false,
                },
            )
            .expect("normal list")
            .runs
            .is_empty()
    );
    let archived_runs = repository
        .list_runs(
            &caller,
            &ListRunsRequest {
                session_id: None,
                statuses: Vec::new(),
                page_size: 10,
                page_token: None,
                include_archived: true,
            },
        )
        .expect("archived list");
    assert_eq!(archived_runs.runs.len(), 1);
    assert!(archived_runs.runs[0].archived);

    let continued = create_request("archive-continued", "Continue hidden thread");
    let new_run = NewRun::from_request(
        "run-archive-continued",
        "session-archive",
        "assistant",
        &continued,
    )
    .expect("new run");
    let create_error = repository
        .create_run(&caller, &continued, &new_run)
        .expect_err("archived thread must reject new work");
    assert_eq!(create_error.code, ApiErrorCode::FailedPrecondition);

    let restored = repository
        .restore_thread(
            &caller,
            "run-archive",
            &IdempotencyKey::new("restore-terminal").expect("idempotency key"),
        )
        .expect("restore thread");
    assert!(!restored.archived);
    assert!(
        !repository
            .get_run(&caller, "run-archive")
            .expect("get restored")
            .expect("run")
            .archived
    );
    repository
        .create_run(&caller, &continued, &new_run)
        .expect("restored thread accepts new work");
}

#[test]
fn archiving_a_small_thread_is_independent_of_unrelated_owner_index_growth() {
    let (journal, repository, caller) = fixture();
    let request = create_request("archive-small-create", "Archive this small thread");
    create_run(
        &repository,
        &caller,
        &request,
        "run-archive-small",
        "session-archive-small",
    );
    repository
        .append_update(
            &caller,
            "run-archive-small",
            1,
            RunUpdateKind::State {
                status: RunStatus::Running,
            },
        )
        .expect("start small thread");
    repository
        .append_update(
            &caller,
            "run-archive-small",
            2,
            RunUpdateKind::Result {
                result: RunResult {
                    output: "Done".into(),
                    plan_id: None,
                    plan_revision: None,
                    plan_status: None,
                    goal_id: None,
                    profile: "default".into(),
                    model_profile: "default".into(),
                    provider_profile: "default-provider".into(),
                    model: "model".into(),
                    elapsed_seconds: 1.0,
                },
            },
        )
        .expect("complete small thread");

    let index_stream = EventSourcedRunRepository::run_index_stream(&caller);
    let actor = caller.actor();
    let unrelated = (0_u64..4_097)
        .map(|offset| {
            let run_id = format!("unrelated-run-{offset}");
            NewEvent {
                event_version: 1,
                stream_id: index_stream.clone(),
                expected_stream_version: offset.saturating_add(1),
                classification: EventClassification::System,
                event_type: RUN_INDEXED_EVENT.into(),
                actor: actor.clone(),
                context: ExecutionContext {
                    correlation_id: "unrelated-owner-growth".into(),
                    session_id: Some(format!("unrelated-session-{offset}")),
                    run_id: Some(run_id.clone()),
                    ..ExecutionContext::default()
                },
                payload: serde_json::json!({"run_id": run_id}),
            }
        })
        .collect();
    journal
        .append_batch(unrelated)
        .expect("unrelated owner index growth");

    let archived = repository
        .archive_thread(
            &caller,
            "run-archive-small",
            &IdempotencyKey::new("archive-small-terminal").expect("idempotency key"),
        )
        .expect("unrelated runs must not exhaust the selected thread scan");
    assert!(archived.archived);
}

#[test]
fn owner_index_listing_is_bounded_stable_and_independent_of_global_growth() {
    let journal = Arc::new(ReadCountingJournal::default());
    journal
        .append_batch(
            (0_u64..1_025)
                .map(|version| NewEvent {
                    event_version: 1,
                    stream_id: "unrelated-global-growth".into(),
                    expected_stream_version: version,
                    classification: EventClassification::System,
                    event_type: "test.unrelated.v1".into(),
                    actor: Actor {
                        actor_type: ActorType::System,
                        id: "test".into(),
                    },
                    context: ExecutionContext {
                        correlation_id: "unrelated-global-growth".into(),
                        ..ExecutionContext::default()
                    },
                    payload: serde_json::json!({"version": version}),
                })
                .collect(),
        )
        .expect("unrelated global growth");
    let durable: Arc<dyn EventJournal> = journal.clone();
    let repository = EventSourcedRunRepository::new(durable);
    let caller = caller_context(
        "app:indexed-ui",
        "request-indexed-list",
        &[scopes::RUNS_EXECUTE, scopes::RUNS_READ],
    );
    for index in 0..4 {
        let request = create_request(&format!("indexed-create-{index}"), "Indexed run");
        create_run(
            &repository,
            &caller,
            &request,
            &format!("run-indexed-{index}"),
            &format!("session-indexed-{index}"),
        );
    }

    journal.reset_read_counts();
    let request = ListRunsRequest {
        session_id: None,
        statuses: Vec::new(),
        page_size: 2,
        page_token: None,
        include_archived: false,
    };
    let first = repository
        .list_runs(&caller, &request)
        .expect("first owner-index page");
    assert_eq!(
        first
            .runs
            .iter()
            .map(|run| run.id.as_str())
            .collect::<Vec<_>>(),
        vec!["run-indexed-3", "run-indexed-2"]
    );
    let token = first.next_page_token.expect("continuation");
    assert_eq!(journal.global_reads.load(Ordering::Acquire), 0);
    assert_eq!(journal.full_stream_reads.load(Ordering::Acquire), 0);
    assert_eq!(journal.backwards_stream_reads.load(Ordering::Acquire), 7);
    assert_eq!(journal.backwards_events_returned.load(Ordering::Acquire), 7);

    let changed_filter = repository
        .list_runs(
            &caller,
            &ListRunsRequest {
                session_id: None,
                statuses: vec![RunStatus::Queued],
                page_size: 2,
                page_token: Some(token.clone()),
                include_archived: false,
            },
        )
        .expect_err("cursor must remain bound to its original filters");
    assert_eq!(changed_filter.code, ApiErrorCode::InvalidArgument);
    assert_eq!(changed_filter.reason, ApiErrorReason::InvalidArgument);

    let changed_archive_scope = repository
        .list_runs(
            &caller,
            &ListRunsRequest {
                session_id: None,
                statuses: Vec::new(),
                page_size: 2,
                page_token: Some(token.clone()),
                include_archived: true,
            },
        )
        .expect_err("cursor must bind the archived-thread filter");
    assert_eq!(changed_archive_scope.code, ApiErrorCode::InvalidArgument);

    let newest_request = create_request("indexed-create-new", "New snapshot run");
    create_run(
        &repository,
        &caller,
        &newest_request,
        "run-indexed-new",
        "session-indexed-new",
    );
    journal.reset_read_counts();
    let second = repository
        .list_runs(
            &caller,
            &ListRunsRequest {
                page_token: Some(token),
                ..request
            },
        )
        .expect("second owner-index page");
    assert_eq!(
        second
            .runs
            .iter()
            .map(|run| run.id.as_str())
            .collect::<Vec<_>>(),
        vec!["run-indexed-1", "run-indexed-0"]
    );
    assert!(second.next_page_token.is_none());
    assert_eq!(journal.global_reads.load(Ordering::Acquire), 0);
    assert_eq!(journal.full_stream_reads.load(Ordering::Acquire), 0);
}

#[test]
fn storage_mapping_never_exposes_adapter_or_uncertain_detail() {
    let request_id = RequestId::new("request-errors").expect("request");
    let error = ApiError::from_store(
        &StoreError::Adapter("password=do-not-leak /private/path".into()),
        &request_id,
    );
    let encoded = serde_json::to_string(&error).expect("encode");
    assert!(!encoded.contains("do-not-leak"));
    assert!(!encoded.contains("/private/path"));
    assert_eq!(error.reason, ApiErrorReason::StorageFailure);

    let uncertain = ApiError::from_store(
        &StoreError::OutcomeUnknown("private provider response".into()),
        &request_id,
    );
    assert_eq!(uncertain.outcome, OutcomeCertainty::Unknown);
    assert!(!uncertain.retryable);
    assert!(!uncertain.message.contains("private provider response"));
}

#[test]
fn standalone_goal_requests_are_explicit_and_bounded() {
    let mut request = create_request("goal", "Objective without a plan");
    request.mode = RunMode::Goal;
    for budget in [0, 51, u32::MAX] {
        request.goal_max_iterations = budget;
        assert!(request.validate().is_err());
    }
    request.goal_max_iterations = 5;
    assert!(request.validate().is_ok());
    let mut changed_budget = request.clone();
    changed_budget.goal_max_iterations = 7;
    assert_create_idempotency_conflict(request.clone(), changed_budget);
    let legacy = create_request("legacy-goal-field", "An ordinary request");
    let serialized = serde_json::to_value(&legacy).unwrap();
    assert!(serialized.get("goal_max_iterations").is_none());
    assert_eq!(
        serde_json::from_value::<CreateRunRequest>(serialized)
            .unwrap()
            .goal_max_iterations,
        0
    );
    let mut continued = request.clone();
    continued.plan_action = Some(PlanRunAction::Revise {
        source_run_id: "run:source".into(),
        expected_revision: 1,
    });
    assert!(continued.validate().is_err());
    let mut branch = request.clone();
    branch.branch = Some(RunBranch {
        source_run_id: "run:source".into(),
        source_message_count: 0,
        context_mode: RunBranchContextMode::SourceRunConversation,
    });
    assert!(branch.validate().is_err());
    request.mode = RunMode::Execute;
    assert!(request.validate().is_err());
    request.mode = RunMode::Goal;
    request.research_depth = Some(ResearchDepth::Quick);
    assert!(request.validate().is_err());
}
