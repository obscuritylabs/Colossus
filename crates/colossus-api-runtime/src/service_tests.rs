use crate::{
    PublicApprovalMode, PublicApprovalModeProvider, PublicInteractionRouter, RunAdmissionConfig,
    RuntimeAgentRunApi, interactions::PublicInteractionRouter as InteractionRouter,
    service::ExecutionTestFault, writer::RunWriter,
};
use colossus_api::{
    AgentRunApi, ApiScope, ApplicationKind, ApplicationPrincipal, CallerContext, CancelRunRequest,
    ContentPart, CreateArtifactUploadRequest, CreateRunRequest, EventSourcedArtifactApi,
    EventSourcedRunRepository, GetRunRequest, IdempotencyKey, InteractionKind, InteractionResponse,
    ListSessionActivityRequest, NewRun, OutcomeCertainty, PlanRunAction,
    PlanStatus as PublicPlanStatus, RequestId, ResearchDepth, ResearchSourceKind,
    RespondInteractionRequest, Run, RunBranch, RunBranchContextMode, RunMode, RunRepository,
    RunResult, RunStatus, RunUpdateKind, WatchRunRequest, scopes,
};
use colossus_contracts::{
    DecisionOutcome, EventEnvelope, ModelContent, ModelContentPart, ModelMessageRole, NewEvent,
    PlanStep, PolicyDecision, PolicyObligations, ProjectionWorkItem, SignedCheckpoint,
    UserPromptRequest,
};
use colossus_policy::{DenyApproval, effect_request};
use colossus_ports::{
    ApprovalProvider, EventJournal, StoreError, UserPromptProvider, VerificationReport,
};
use colossus_runtime::{KeyConfig, Runtime, RuntimeConfig, RuntimeOpenOptions};
use colossus_testkit::InMemoryEventJournal;
use futures::StreamExt as _;
use image::{DynamicImage, ImageFormat};
use sha2::{Digest as _, Sha256};
#[cfg(windows)]
use std::path::{Path, PathBuf};
use std::{
    env, fs,
    io::Cursor,
    process::Command,
    sync::{
        Arc, Barrier,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    time::Duration,
};
use tempfile::TempDir;
use uuid::Uuid;

mod activity_statistics;
mod always_on;
mod communication;
mod context_failures;
mod image_views;
mod plan_interaction;
mod process_sessions;
mod project_telemetry;
mod prompt_predictions;
mod schedule_approval;
mod sharing;
mod standalone_goal;
mod thread_catalog;
mod transcript;

struct RuntimeFixture {
    runtime: Arc<Runtime>,
    _directory: TempDir,
}

pub(super) fn runtime_tempdir() -> TempDir {
    #[cfg(windows)]
    {
        let directory = tempfile::Builder::new()
            .prefix("colossus-api-runtime-")
            .tempdir_in(current_user_profile())
            .expect("runtime directory");
        make_windows_private_directory(directory.path());
        directory
    }

    #[cfg(not(windows))]
    {
        tempfile::tempdir().expect("runtime directory")
    }
}

#[cfg(windows)]
fn current_user_profile() -> PathBuf {
    if let Some(parent) = std::env::var_os("COLOSSUS_NATIVE_TEST_ROOT") {
        let parent = std::path::PathBuf::from(parent);
        assert!(parent.is_absolute(), "native test root must be absolute");
        assert!(parent.is_dir(), "native test root must already exist");
        return parent;
    }
    let (account, _) = current_windows_user();
    let user_name = account
        .rsplit('\\')
        .next()
        .filter(|value| !value.is_empty())
        .expect("current Windows account name");
    let system_drive = env::var("SystemDrive").unwrap_or_else(|_| "C:".to_owned());
    let users_root = PathBuf::from(format!("{system_drive}\\Users"));
    for entry in fs::read_dir(&users_root).expect("Windows users directory") {
        let entry = entry.expect("Windows user profile entry");
        if entry
            .file_name()
            .to_string_lossy()
            .eq_ignore_ascii_case(user_name)
        {
            return entry.path();
        }
    }
    panic!("Windows user profile not found for {account}");
}

#[cfg(windows)]
fn make_windows_private_directory(path: &Path) {
    let (_, current_user_sid) = current_windows_user();
    let path = path.to_string_lossy();
    let grant_current_user = format!("*{current_user_sid}:(OI)(CI)F");
    let output = Command::new("icacls.exe")
        .arg(path.as_ref())
        .arg("/inheritance:r")
        .arg("/grant:r")
        .arg(grant_current_user)
        .arg("*S-1-5-18:(OI)(CI)F")
        .arg("*S-1-5-32-544:(OI)(CI)F")
        .output()
        .expect("make isolated Windows runtime directory private");
    assert!(
        output.status.success(),
        "failed to make isolated Windows runtime directory private\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(windows)]
fn current_windows_user() -> (String, String) {
    let output = Command::new("whoami.exe")
        .args(["/user", "/fo", "csv", "/nh"])
        .output()
        .expect("query current Windows user SID");
    assert!(
        output.status.success(),
        "failed to query current Windows user SID\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("Windows user SID output is UTF-8");
    let mut columns = stdout.split(',');
    let account = columns
        .next()
        .map(|value| value.trim().trim_matches('"').to_owned())
        .filter(|value| !value.is_empty())
        .expect("Windows account in whoami output");
    let sid_tail = columns
        .next()
        .and_then(|value| value.trim().trim_matches('"').strip_prefix("S-"))
        .expect("Windows user SID in whoami output");
    assert!(
        sid_tail
            .chars()
            .all(|character| character.is_ascii_digit() || character == '-'),
        "unexpected Windows user SID: S-{sid_tail}"
    );
    (account, format!("S-{sid_tail}"))
}

struct TestPublicApprovalMode {
    mode: AtomicU8,
}

impl TestPublicApprovalMode {
    fn new(mode: PublicApprovalMode) -> Self {
        Self {
            mode: AtomicU8::new(Self::encode(mode)),
        }
    }

    fn set(&self, mode: PublicApprovalMode) {
        self.mode.store(Self::encode(mode), Ordering::Release);
    }

    const fn encode(mode: PublicApprovalMode) -> u8 {
        match mode {
            PublicApprovalMode::Deny => 0,
            PublicApprovalMode::Ask => 1,
            PublicApprovalMode::RiskAuto => 2,
            PublicApprovalMode::FullAccess => 3,
        }
    }
}

impl PublicApprovalModeProvider for TestPublicApprovalMode {
    fn public_approval_mode(&self) -> PublicApprovalMode {
        match self.mode.load(Ordering::Acquire) {
            0 => PublicApprovalMode::Deny,
            2 => PublicApprovalMode::RiskAuto,
            3 => PublicApprovalMode::FullAccess,
            _ => PublicApprovalMode::Ask,
        }
    }
}

#[derive(Default)]
struct PostCommitReconciliationGapJournal {
    inner: InMemoryEventJournal,
    fail_next_batch_after_commit: AtomicBool,
    fail_next_stream_read: AtomicBool,
}

impl PostCommitReconciliationGapJournal {
    fn fail_next_batch_after_commit(&self) {
        self.fail_next_batch_after_commit
            .store(true, Ordering::Release);
    }
}

impl EventJournal for PostCommitReconciliationGapJournal {
    fn append(&self, event: NewEvent) -> Result<EventEnvelope, StoreError> {
        self.inner.append(event)
    }

    fn append_batch(&self, events: Vec<NewEvent>) -> Result<Vec<EventEnvelope>, StoreError> {
        let persisted = self.inner.append_batch(events)?;
        if self
            .fail_next_batch_after_commit
            .swap(false, Ordering::AcqRel)
        {
            self.fail_next_stream_read.store(true, Ordering::Release);
            Err(StoreError::OutcomeUnknown(
                "the test batch committed before acknowledgement".into(),
            ))
        } else {
            Ok(persisted)
        }
    }

    fn read_stream(&self, stream_id: &str) -> Result<Vec<EventEnvelope>, StoreError> {
        if self.fail_next_stream_read.swap(false, Ordering::AcqRel) {
            return Err(StoreError::Adapter(
                "the test reconciliation read is unavailable".into(),
            ));
        }
        self.inner.read_stream(stream_id)
    }

    fn read_stream_from(
        &self,
        stream_id: &str,
        after_version: u64,
        limit: usize,
    ) -> Result<Vec<EventEnvelope>, StoreError> {
        self.inner.read_stream_from(stream_id, after_version, limit)
    }

    fn read_stream_backwards(
        &self,
        stream_id: &str,
        before_version: Option<u64>,
        limit: usize,
    ) -> Result<Vec<EventEnvelope>, StoreError> {
        self.inner
            .read_stream_backwards(stream_id, before_version, limit)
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

fn runtime_fixture() -> RuntimeFixture {
    let directory = runtime_tempdir();
    // Keep every absolute fixture root in the same canonical namespace as
    // RuntimeOpenOptions. On macOS, tempfile may expose `/var/...` while the native
    // workspace picker/runtime identity resolves the same object as `/private/var/...`;
    // production skill roots intentionally reject symlinked absolute components.
    let root = fs::canonicalize(directory.path()).expect("canonical runtime directory");
    let state_path = root.join("state.redb");
    let anchor_path = root.join("anchor.json");
    let suffix = Uuid::now_v7().simple().to_string();
    let journal_variable = "COLOSSUS_API_RUNTIME_TEST_JOURNAL";
    let signing_variable = "COLOSSUS_API_RUNTIME_TEST_SIGNING";

    let mut config = RuntimeConfig::offline_template(&state_path);
    config.storage.keys = KeyConfig::Environment {
        journal_variable: journal_variable.into(),
        journal_key_id: format!("journal-{suffix}"),
        signing_variable: signing_variable.into(),
        anchor_path,
    };
    config.workflows.repository = root.join("workflows-bundled");
    config.workflows.user = root.join("workflows-user");
    for path in [&config.workflows.repository, &config.workflows.user] {
        fs::create_dir_all(path).expect("fixture directory");
    }

    RuntimeFixture {
        runtime: Arc::new(
            Runtime::open_with_options(
                &config,
                Arc::new(DenyApproval),
                None,
                RuntimeOpenOptions::for_workspace(&root).expect("workspace options"),
            )
            .expect("runtime"),
        ),
        _directory: directory,
    }
}

fn caller(application_id: &str, request_id: &str) -> CallerContext {
    caller_with_additional_scopes(application_id, request_id, &[])
}

fn caller_with_additional_scopes(
    application_id: &str,
    request_id: &str,
    additional_scopes: &[&str],
) -> CallerContext {
    caller_with_scopes_and_tools(application_id, request_id, additional_scopes, &[])
}

fn caller_with_scopes_and_tools(
    application_id: &str,
    request_id: &str,
    additional_scopes: &[&str],
    allowed_tools: &[&str],
) -> CallerContext {
    let scopes = [
        scopes::RUNS_EXECUTE,
        scopes::RUNS_READ,
        scopes::RUNS_CONTROL,
        scopes::PROMPTS_RESPOND,
        scopes::APPROVALS_RESPOND,
    ]
    .into_iter()
    .chain(additional_scopes.iter().copied())
    .map(|scope| ApiScope::new(scope).expect("scope"));
    CallerContext::authenticated(
        ApplicationPrincipal::authenticated(
            application_id,
            format!("credential-{request_id}"),
            ApplicationKind::Enrolled,
            scopes,
            ["primary".to_owned()],
            allowed_tools.iter().map(|tool| (*tool).to_owned()),
        )
        .expect("principal"),
        RequestId::new(request_id).expect("request id"),
    )
}

fn caller_with_exact_scopes(
    application_id: &str,
    request_id: &str,
    exact_scopes: &[&str],
) -> CallerContext {
    CallerContext::authenticated(
        ApplicationPrincipal::authenticated(
            application_id,
            format!("credential-{request_id}"),
            ApplicationKind::Enrolled,
            exact_scopes
                .iter()
                .map(|scope| ApiScope::new(*scope).expect("scope")),
            ["primary".to_owned()],
            std::iter::empty(),
        )
        .expect("principal"),
        RequestId::new(request_id).expect("request id"),
    )
}

async fn research_preserves_tool_ceiling_and_public_conversation_boundary(runtime: Arc<Runtime>) {
    let service = service(Arc::clone(&runtime), RunAdmissionConfig::default());
    let application_id = format!("app:research-owner-{}", Uuid::now_v7().simple());
    let mut research = request("research-tool-denied", "What is in this workspace?");
    research.mode = RunMode::Research;
    research.research_depth = Some(ResearchDepth::Quick);
    research.research_sources = vec![ResearchSourceKind::Repo];

    let denied = service
        .create_run(
            &caller(&application_id, "research-denied"),
            research.clone(),
        )
        .await
        .expect_err("Research cannot exceed the application tool ceiling");
    assert_eq!(denied.reason, colossus_api::ApiErrorReason::ToolDenied);

    research.idempotency_key = IdempotencyKey::new("research-tool-allowed").expect("allowed key");
    let owner = caller_with_scopes_and_tools(
        &application_id,
        "research-allowed",
        &[],
        &["filesystem.search"],
    );
    for (model_profile, reasoning_effort) in [
        (Some("offline".to_owned()), None),
        (None, Some(colossus_contracts::ReasoningEffort::High)),
    ] {
        let mut unsupported = research.clone();
        unsupported.model_profile = model_profile;
        unsupported.reasoning_effort = reasoning_effort;
        let error = service
            .create_run(&owner, unsupported)
            .await
            .expect_err("Research phases own their configured model and reasoning options");
        assert_eq!(error.reason, colossus_api::ApiErrorReason::InvalidArgument);
    }
    let listed = service
        .list_runs(
            &owner,
            colossus_api::ListRunsRequest {
                session_id: None,
                statuses: Vec::new(),
                page_size: 1,
                page_token: None,
                include_archived: true,
            },
        )
        .await
        .expect("list caller's runs");
    assert!(
        listed.runs.is_empty(),
        "rejected Research preferences allocated a run"
    );
    runtime
        .create_application_session(
            "runtime-ceiling-session",
            Some("Runtime ceiling"),
            owner.actor(),
        )
        .expect("runtime ceiling session");
    let runtime_denied = runtime
        .run_research_as(
            "runtime-ceiling-session",
            "What is in this workspace?",
            colossus_contracts::ResearchDepth::Quick,
            vec![colossus_contracts::ResearchSourceKind::Repo],
            colossus_runtime::ResearchRunContext {
                tool_interface: None,
                actor: owner.actor(),
                allowed_tools: Vec::new(),
                message_run_id: Some("runtime-ceiling-run".into()),
            },
        )
        .await
        .expect_err("the runtime must enforce the captured tool ceiling independently");
    assert!(runtime_denied.to_string().contains("tool ceiling"));
    let source = service
        .create_run(&owner, research)
        .await
        .expect("tool-authorized Research run")
        .run;
    let source = wait_terminal(&service, &owner, &source.id).await;
    assert_eq!(source.status, RunStatus::Completed);

    let source_messages = runtime
        .session_messages(&source.session_id)
        .expect("Research messages");
    let owned_messages = source_messages
        .iter()
        .filter(|message| message.run_id == source.id)
        .collect::<Vec<_>>();
    assert_eq!(owned_messages.len(), 2);
    assert_eq!(owned_messages[0].message.role, ModelMessageRole::User);
    assert_eq!(owned_messages[1].message.role, ModelMessageRole::Assistant);

    let mut branch_request = request("research-aside", "Summarize that Research report.");
    branch_request.branch = Some(RunBranch {
        source_run_id: source.id,
        source_message_count: 0,
        context_mode: RunBranchContextMode::SourceRunConversation,
    });
    let branch = service
        .create_run(&owner, branch_request)
        .await
        .expect("Aside from Research conversation")
        .run;
    let branch = wait_terminal(&service, &owner, &branch.id).await;
    let branch_messages = runtime
        .session_messages(&branch.session_id)
        .expect("Aside messages");
    assert_eq!(branch_messages[0].message, owned_messages[0].message);
    assert_eq!(branch_messages[1].message, owned_messages[1].message);
    wait_inactive(&service).await;
}

async fn caller_owned_text_artifacts_are_rendered_as_bounded_run_input(runtime: Arc<Runtime>) {
    use colossus_api::{ArtifactApi as _, ArtifactChunk, ArtifactPurpose};

    let service = service(Arc::clone(&runtime), RunAdmissionConfig::default());
    let application_id = format!("app:attachment-{}", Uuid::now_v7().simple());
    let owner = caller_with_additional_scopes(
        &application_id,
        "attachment-create",
        &[scopes::ARTIFACTS_READ, scopes::ARTIFACTS_WRITE],
    );
    let artifacts = EventSourcedArtifactApi::new(runtime.journal());
    let bytes = b"# Review\nrelease boundary".to_vec();
    let reservation = artifacts
        .create_upload(
            &owner,
            CreateArtifactUploadRequest {
                file_name: "review.md".into(),
                media_type: "text/markdown".into(),
                size_bytes: u64::try_from(bytes.len()).expect("artifact length"),
                sha256: format!("{:x}", Sha256::digest(&bytes)),
                purpose: ArtifactPurpose::RunInput,
                idempotency_key: IdempotencyKey::new("attachment-upload").expect("upload key"),
            },
        )
        .await
        .expect("reserve artifact");
    let artifact = artifacts
        .upload(
            &owner,
            &reservation.upload_id,
            vec![ArtifactChunk {
                offset: 0,
                data: bytes,
            }],
        )
        .await
        .expect("upload artifact");
    let request = CreateRunRequest {
        tool_interface: None,
        model_profile: None,
        reasoning_effort: None,
        input: vec![
            ContentPart::Text {
                text: "Inspect the attachment".into(),
            },
            ContentPart::Artifact {
                artifact_id: artifact.artifact_id.clone(),
            },
        ],
        session_id: None,
        end_user_id: None,
        role: Some("primary".into()),
        mode: RunMode::Execute,
        goal_max_iterations: 0,
        research_depth: None,
        research_sources: Vec::new(),
        skill_ids: Vec::new(),
        plan_action: None,
        branch: None,
        max_turns: 1,
        idempotency_key: IdempotencyKey::new("attachment-run").expect("run key"),
    };
    let rendered = service
        .rendered_input_for_test(&owner, &request)
        .await
        .expect("rendered attachment");
    let ModelContent::Text(text) = rendered else {
        panic!("text attachment should remain text input");
    };
    assert!(text.contains(&format!("[RunInput artifact: {}]", artifact.artifact_id)));
    assert!(text.contains("# Review\nrelease boundary"));
    let created = service
        .create_run(&owner, request)
        .await
        .expect("create attached run")
        .run;
    let terminal = wait_terminal(&service, &owner, &created.id).await;
    assert_eq!(terminal.status, RunStatus::Completed);
    wait_inactive(&service).await;
}

async fn caller_owned_images_preserve_public_part_order_and_owner_boundaries(
    runtime: Arc<Runtime>,
) {
    use colossus_api::{ArtifactApi as _, ArtifactChunk, ArtifactPurpose};

    let service = service(Arc::clone(&runtime), RunAdmissionConfig::default());
    let application_id = format!("app:image-attachment-{}", Uuid::now_v7().simple());
    let owner = caller_with_additional_scopes(
        &application_id,
        "image-attachment-create",
        &[scopes::ARTIFACTS_READ, scopes::ARTIFACTS_WRITE],
    );
    let other = caller_with_additional_scopes(
        &format!("app:other-{}", Uuid::now_v7().simple()),
        "image-attachment-other",
        &[scopes::ARTIFACTS_READ, scopes::ARTIFACTS_WRITE],
    );
    let artifacts = EventSourcedArtifactApi::new(runtime.journal());
    let mut encoded = Cursor::new(Vec::new());
    DynamicImage::new_rgba8(3, 2)
        .write_to(&mut encoded, ImageFormat::Png)
        .expect("PNG fixture");
    let bytes = encoded.into_inner();
    let reservation = artifacts
        .create_upload(
            &owner,
            CreateArtifactUploadRequest {
                file_name: "ordered.png".into(),
                media_type: "image/png".into(),
                size_bytes: u64::try_from(bytes.len()).expect("artifact length"),
                sha256: format!("{:x}", Sha256::digest(&bytes)),
                purpose: ArtifactPurpose::RunInput,
                idempotency_key: IdempotencyKey::new("image-attachment-upload")
                    .expect("upload key"),
            },
        )
        .await
        .expect("reserve image artifact");
    let artifact = artifacts
        .upload(
            &owner,
            &reservation.upload_id,
            vec![ArtifactChunk {
                offset: 0,
                data: bytes,
            }],
        )
        .await
        .expect("upload image artifact");
    let request = CreateRunRequest {
        tool_interface: None,
        model_profile: None,
        reasoning_effort: None,
        input: vec![
            ContentPart::Text {
                text: "before".into(),
            },
            ContentPart::Artifact {
                artifact_id: artifact.artifact_id.clone(),
            },
            ContentPart::Text {
                text: "after".into(),
            },
        ],
        session_id: None,
        end_user_id: None,
        role: Some("primary".into()),
        mode: RunMode::Execute,
        goal_max_iterations: 0,
        research_depth: None,
        research_sources: Vec::new(),
        skill_ids: Vec::new(),
        plan_action: None,
        branch: None,
        max_turns: 1,
        idempotency_key: IdempotencyKey::new("image-attachment-run").expect("run key"),
    };

    let content = service
        .rendered_input_for_test(&owner, &request)
        .await
        .expect("ordered multipart input");
    let ModelContent::Parts(parts) = content else {
        panic!("image input must be multipart");
    };
    assert!(matches!(&parts[0], ModelContentPart::Text { text } if text == "before"));
    assert!(matches!(
        &parts[1],
        ModelContentPart::Image { image }
            if image.artifact_id == artifact.artifact_id
                && image.file_name == "ordered.png"
                && image.width_pixels == 3
                && image.height_pixels == 2
    ));
    assert!(matches!(&parts[2], ModelContentPart::Text { text } if text == "after"));

    let error = service
        .rendered_input_for_test(&other, &request)
        .await
        .expect_err("cross-application image reference");
    assert_eq!(error.reason, colossus_api::ApiErrorReason::ArtifactNotFound);

    let mut research = request;
    research.mode = RunMode::Research;
    let error = service
        .rendered_input_for_test(&owner, &research)
        .await
        .expect_err("Research image input");
    assert!(error.message.contains("Research mode"));
}

fn request(idempotency_key: &str, prompt: &str) -> CreateRunRequest {
    CreateRunRequest {
        tool_interface: None,
        model_profile: None,
        reasoning_effort: None,
        input: vec![ContentPart::Text {
            text: prompt.into(),
        }],
        session_id: None,
        end_user_id: None,
        role: Some("primary".into()),
        mode: RunMode::Execute,
        goal_max_iterations: 0,
        research_depth: None,
        research_sources: Vec::new(),
        skill_ids: Vec::new(),
        plan_action: None,
        branch: None,
        max_turns: 1,
        idempotency_key: IdempotencyKey::new(idempotency_key).expect("idempotency key"),
    }
}

fn service(runtime: Arc<Runtime>, admission: RunAdmissionConfig) -> Arc<RuntimeAgentRunApi> {
    let interactions = Arc::new(PublicInteractionRouter::new(Arc::new(DenyApproval), None));
    Arc::new(RuntimeAgentRunApi::with_admission(
        runtime,
        interactions,
        "primary",
        "You are a deterministic conformance test.",
        admission,
    ))
}

async fn policy_metadata_is_scoped_path_free_and_updates_with_native_mode(runtime: Arc<Runtime>) {
    let mode = Arc::new(TestPublicApprovalMode::new(PublicApprovalMode::Ask));
    let router = Arc::new(
        PublicInteractionRouter::new(Arc::new(DenyApproval), None)
            .with_public_approval_mode(mode.clone()),
    );
    let api = RuntimeAgentRunApi::new(Arc::clone(&runtime), router, "primary", "Metadata fixture");
    let reader = caller_with_exact_scopes("app:policy-reader", "policy-read", &[scopes::RUNS_READ]);
    assert!(api.tool_interface_profiles(&reader).is_empty());
    let researcher =
        caller_with_scopes_and_tools("app:research", "research-metadata", &[], &["web.search"]);
    let profiles = api.tool_interface_profiles(&researcher);
    assert!(
        profiles
            .iter()
            .any(|profile| profile.role == "research_worker")
    );
    assert!(profiles.iter().all(|profile| {
        profile.model_override_interfaces.is_empty()
            && profile
                .allowed_interfaces
                .iter()
                .all(|value| *value == colossus_api::ToolInterface::Direct)
    }));
    let first = api
        .get_runtime_policy_posture(&reader)
        .await
        .expect("released metadata");
    assert!(first.validate());
    assert!(
        first.allowed_tools.is_empty(),
        "read permission cannot borrow wider tool authority"
    );
    assert_eq!(first.approval_mode, colossus_api::PolicyApprovalMode::Ask);
    assert!(
        first.telemetry.denied_requests.is_none(),
        "unavailable counts are unknown"
    );
    let json = serde_json::to_string(&first).expect("metadata");
    assert!(!json.contains(runtime.workspace().to_string_lossy().as_ref()));
    for private_field in [
        "canonical_workspace",
        "protected_paths",
        "network_destinations",
        "resolved_shell",
        "credentialReference",
    ] {
        assert!(!json.contains(private_field));
    }
    let denied = caller_with_exact_scopes("app:policy-denied", "policy-denied", &[]);
    assert_eq!(
        api.get_runtime_policy_posture(&denied)
            .await
            .unwrap_err()
            .code,
        colossus_api::ApiErrorCode::PermissionDenied
    );
    mode.set(PublicApprovalMode::RiskAuto);
    let changed = api
        .get_runtime_policy_posture(&reader)
        .await
        .expect("current native mode");
    assert_eq!(
        changed.approval_mode,
        colossus_api::PolicyApprovalMode::RiskAuto
    );
    assert_ne!(first.fingerprint, changed.fingerprint);
}

async fn wait_inactive(service: &RuntimeAgentRunApi) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if service.active_execution_count() == 0 {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("public execution became inactive");
}

async fn wait_terminal(service: &RuntimeAgentRunApi, caller: &CallerContext, run_id: &str) -> Run {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let run = service
                .get_run(
                    caller,
                    GetRunRequest {
                        run_id: run_id.into(),
                    },
                )
                .await
                .expect("get run");
            if run.status.is_terminal() {
                return run;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("run became terminal")
}

async fn session_activity_is_owner_scoped_authorized_and_query_bound(runtime: Arc<Runtime>) {
    let service = service(runtime, RunAdmissionConfig::default());
    let application_id = format!("app:activity-owner-{}", Uuid::now_v7().simple());
    let owner = caller(&application_id, "activity-owner");
    let created = service
        .create_run(
            &owner,
            request(
                &format!("activity-{}", Uuid::now_v7().simple()),
                "Inspect the canonical activity projection",
            ),
        )
        .await
        .expect("create activity source")
        .run;
    let source = wait_terminal(&service, &owner, &created.id).await;

    let first = service
        .list_session_activity(
            &owner,
            ListSessionActivityRequest {
                source_run_id: source.id.clone(),
                query: String::new(),
                lanes: Vec::new(),
                kinds: Vec::new(),
                statuses: Vec::new(),
                page_size: 1,
                page_token: None,
            },
        )
        .await
        .expect("list first activity page");
    assert_eq!(first.activities.len(), 1);
    assert!(first.projected_through_sequence <= first.head_sequence);
    let page_token = first
        .next_page_token
        .clone()
        .expect("a completed run has more than one logical activity");

    let second = service
        .list_session_activity(
            &owner,
            ListSessionActivityRequest {
                source_run_id: source.id.clone(),
                query: String::new(),
                lanes: Vec::new(),
                kinds: Vec::new(),
                statuses: Vec::new(),
                page_size: 1,
                page_token: Some(page_token.clone()),
            },
        )
        .await
        .expect("list second activity page");
    assert_eq!(second.activities.len(), 1);
    assert_ne!(
        first.activities[0].activity_id,
        second.activities[0].activity_id
    );

    let altered_query = service
        .list_session_activity(
            &owner,
            ListSessionActivityRequest {
                source_run_id: source.id.clone(),
                query: "different query".into(),
                lanes: Vec::new(),
                kinds: Vec::new(),
                statuses: Vec::new(),
                page_size: 1,
                page_token: Some(page_token),
            },
        )
        .await
        .expect_err("activity cursor is bound to the exact query");
    assert_eq!(
        altered_query.reason,
        colossus_api::ApiErrorReason::InvalidArgument
    );

    let foreign = caller(
        &format!("app:activity-foreign-{}", Uuid::now_v7().simple()),
        "activity-foreign",
    );
    let hidden = service
        .list_session_activity(
            &foreign,
            ListSessionActivityRequest {
                source_run_id: source.id.clone(),
                query: String::new(),
                lanes: Vec::new(),
                kinds: Vec::new(),
                statuses: Vec::new(),
                page_size: 10,
                page_token: None,
            },
        )
        .await
        .expect_err("foreign caller cannot resolve the source run");
    assert_eq!(hidden.reason, colossus_api::ApiErrorReason::RunNotFound);

    let execute_only = caller_with_exact_scopes(
        &application_id,
        "activity-execute-only",
        &[scopes::RUNS_EXECUTE],
    );
    let denied = service
        .list_session_activity(
            &execute_only,
            ListSessionActivityRequest {
                source_run_id: source.id,
                query: String::new(),
                lanes: Vec::new(),
                kinds: Vec::new(),
                statuses: Vec::new(),
                page_size: 10,
                page_token: None,
            },
        )
        .await
        .expect_err("runs:read is required");
    assert_eq!(denied.reason, colossus_api::ApiErrorReason::ScopeDenied);
    wait_inactive(&service).await;
}

async fn plan_continuation_is_bound_to_owner_source_session_and_exact_revision(
    runtime: Arc<Runtime>,
) {
    let repository: Arc<dyn RunRepository> =
        Arc::new(EventSourcedRunRepository::new(runtime.journal()));
    let interactions = Arc::new(PublicInteractionRouter::new(Arc::new(DenyApproval), None));
    let service = Arc::new(RuntimeAgentRunApi::with_repository(
        Arc::clone(&runtime),
        Arc::clone(&repository),
        interactions,
        "primary",
        "Plan safely.",
    ));
    let owner = caller(
        &format!("app:plan-owner-{}", Uuid::now_v7().simple()),
        "plan-owner",
    );
    let bootstrap = service
        .create_run(
            &owner,
            request("plan-session-bootstrap", "Open the Plan session"),
        )
        .await
        .expect("create caller-owned session");
    let session = wait_terminal(&service, &owner, &bootstrap.run.id).await;
    let plan = runtime
        .create_plan(
            &session.session_id,
            "Plan the release",
            "A bounded release plan.",
            vec![PlanStep {
                index: 1,
                title: "Verify".into(),
                detail: "Run focused checks.".into(),
                requires_mutation: false,
            }],
        )
        .await
        .expect("draft Plan");
    let mut source_request = request("plan-source", "Create the Plan");
    source_request.session_id = Some(session.session_id.clone());
    source_request.mode = RunMode::Plan;
    let new_run = NewRun::from_request(
        "run-plan-source",
        &session.session_id,
        "primary",
        &source_request,
    )
    .expect("source run");
    let source = repository
        .create_run(&owner, &source_request, &new_run)
        .expect("create source")
        .value;
    let writer = RunWriter::new(
        Arc::clone(&repository),
        Arc::new(crate::feed::RunFeeds::default()),
        owner.clone(),
        &source,
    );
    writer
        .append(RunUpdateKind::State {
            status: RunStatus::Running,
        })
        .expect("start source");
    writer
        .append(RunUpdateKind::Result {
            result: RunResult {
                output: "Plan saved".into(),
                plan_id: Some(plan.id.clone()),
                plan_revision: Some(plan.revision),
                plan_status: Some(PublicPlanStatus::Draft),
                goal_id: None,
                profile: "offline".into(),
                model_profile: "offline".into(),
                provider_profile: "offline".into(),
                model: "offline".into(),
                elapsed_seconds: 0.1,
            },
        })
        .expect("complete source");

    let mut stale = request("stale-plan-revision", "Revise the Plan");
    stale.session_id = Some(session.session_id.clone());
    stale.mode = RunMode::Plan;
    stale.plan_action = Some(PlanRunAction::Revise {
        source_run_id: source.id.clone(),
        expected_revision: plan.revision + 1,
    });
    let error = service
        .create_run(&owner, stale)
        .await
        .expect_err("stale visible revision");
    assert_eq!(error.code, colossus_api::ApiErrorCode::InvalidArgument);

    let other = caller(
        &format!("app:other-plan-owner-{}", Uuid::now_v7().simple()),
        "other-plan-owner",
    );
    let mut foreign = request("foreign-plan-source", "Revise the Plan");
    foreign.session_id = Some(session.session_id.clone());
    foreign.mode = RunMode::Plan;
    foreign.plan_action = Some(PlanRunAction::Revise {
        source_run_id: source.id.clone(),
        expected_revision: plan.revision,
    });
    let error = service
        .create_run(&other, foreign)
        .await
        .expect_err("another application cannot resolve the source");
    assert_eq!(error.code, colossus_api::ApiErrorCode::NotFound);

    let mut revise = request("valid-plan-revision", "Clarify the verification step");
    revise.session_id = Some(session.session_id.clone());
    revise.mode = RunMode::Plan;
    revise.plan_action = Some(PlanRunAction::Revise {
        source_run_id: source.id,
        expected_revision: plan.revision,
    });
    let accepted = service
        .create_run(&owner, revise)
        .await
        .expect("owner-bound Plan continuation");
    assert_eq!(accepted.run.session_id, session.session_id);
    assert_eq!(accepted.run.mode, RunMode::Plan);
    service.request_shutdown();
}

async fn source_run_conversation_branch_includes_the_visible_final_response(runtime: Arc<Runtime>) {
    let service = service(Arc::clone(&runtime), RunAdmissionConfig::default());
    let owner = caller(
        &format!("app:aside-owner-{}", Uuid::now_v7().simple()),
        "aside-owner",
    );
    let source = service
        .create_run(
            &owner,
            request("aside-source", "Describe the visible workspace context."),
        )
        .await
        .expect("create source run")
        .run;
    let source = wait_terminal(&service, &owner, &source.id).await;
    let source_messages = runtime
        .session_messages(&source.session_id)
        .expect("source messages");
    let expected_context = source_messages
        .iter()
        .filter(|message| {
            matches!(
                message.message.role,
                ModelMessageRole::User | ModelMessageRole::Assistant
            ) && !message.message.content.trim().is_empty()
        })
        .map(|message| (message.message.role, message.message.content.clone()))
        .collect::<Vec<_>>();
    assert!(
        expected_context
            .iter()
            .any(|(role, _)| *role == ModelMessageRole::Assistant),
        "the source run must have a visible final assistant response"
    );

    let mut branch_request = request("aside-branch", "What happened immediately before this?");
    branch_request.branch = Some(RunBranch {
        source_run_id: source.id,
        source_message_count: 0,
        context_mode: RunBranchContextMode::SourceRunConversation,
    });
    let branch = service
        .create_run(&owner, branch_request)
        .await
        .expect("create Aside from canonical source-run boundary")
        .run;
    let branch = wait_terminal(&service, &owner, &branch.id).await;
    let branch_messages = runtime
        .session_messages(&branch.session_id)
        .expect("Aside messages");
    let actual_prefix = branch_messages
        .iter()
        .take(expected_context.len())
        .map(|message| (message.message.role, message.message.content.clone()))
        .collect::<Vec<_>>();
    assert_eq!(actual_prefix, expected_context);
    wait_inactive(&service).await;
}

async fn concurrent_exact_create_key_executes_the_provider_once(runtime: Arc<Runtime>) {
    let service = service(Arc::clone(&runtime), RunAdmissionConfig::default());
    let application_id = format!("app:create-{}", Uuid::now_v7().simple());
    let first_caller = caller(&application_id, "concurrent-create-one");
    let second_caller = caller(&application_id, "concurrent-create-two");
    let request = request(
        &format!("create-{}", Uuid::now_v7().simple()),
        "exactly once",
    );
    let barrier = Arc::new(Barrier::new(2));
    let handle = tokio::runtime::Handle::current();

    let first = {
        let service = Arc::clone(&service);
        let barrier = Arc::clone(&barrier);
        let handle = handle.clone();
        let request = request.clone();
        tokio::task::spawn_blocking(move || {
            barrier.wait();
            handle.block_on(service.create_run(&first_caller, request))
        })
    };
    let second = {
        let service = Arc::clone(&service);
        let barrier = Arc::clone(&barrier);
        tokio::task::spawn_blocking(move || {
            barrier.wait();
            handle.block_on(service.create_run(&second_caller, request))
        })
    };

    let first = first.await.expect("first task").expect("first create").run;
    let second = second
        .await
        .expect("second task")
        .expect("second create")
        .run;
    assert_eq!(first.id, second.id);

    let reader = caller(&application_id, "concurrent-create-reader");
    let terminal = wait_terminal(&service, &reader, &first.id).await;
    assert_eq!(terminal.status, RunStatus::Completed);
    wait_inactive(&service).await;
    let executions = runtime
        .journal()
        .read_stream(&format!("run:{}", first.id))
        .expect("canonical run stream")
        .into_iter()
        .filter(|event| event.event_type == "run.started.v1")
        .count();
    assert_eq!(executions, 1);
}

async fn cancellation_before_the_spawned_task_runs_is_terminal_at_turn_zero(runtime: Arc<Runtime>) {
    let service = service(runtime, RunAdmissionConfig::default());
    let application_id = format!("app:cancel-{}", Uuid::now_v7().simple());
    let creator = caller(&application_id, "cancel-create");
    let created = service
        .create_run(
            &creator,
            request(
                &format!("cancel-create-{}", Uuid::now_v7().simple()),
                "cancel before execution",
            ),
        )
        .await
        .expect("create")
        .run;

    let controller = caller(&application_id, "cancel-control");
    service
        .cancel_run(
            &controller,
            CancelRunRequest {
                run_id: created.id.clone(),
                idempotency_key: IdempotencyKey::new(format!("cancel-{}", Uuid::now_v7().simple()))
                    .expect("cancel key"),
            },
        )
        .await
        .expect("cancel");

    let terminal = wait_terminal(&service, &controller, &created.id).await;
    assert_eq!(terminal.status, RunStatus::Cancelled);
    assert_eq!(
        terminal.cancellation.expect("cancellation evidence").turn,
        0
    );
    wait_inactive(&service).await;
}

async fn execution_panic_is_durable_outcome_unknown_and_releases_admission(runtime: Arc<Runtime>) {
    let service = service(Arc::clone(&runtime), RunAdmissionConfig::default());
    service.inject_next_execution_fault(ExecutionTestFault::Panic);
    let application_id = format!("app:panic-{}", Uuid::now_v7().simple());
    let creator = caller(&application_id, "panic-create");
    let created = service
        .create_run(
            &creator,
            request(
                &format!("panic-{}", Uuid::now_v7().simple()),
                "panic after durable start",
            ),
        )
        .await
        .expect("create")
        .run;

    wait_inactive(&service).await;
    let repository = EventSourcedRunRepository::new(runtime.journal());
    let terminal = repository
        .get_run(&creator, &created.id)
        .expect("read panic outcome")
        .expect("run");
    assert_eq!(terminal.status, RunStatus::OutcomeUnknown);
    assert_eq!(
        terminal.failure.expect("failure").outcome,
        OutcomeCertainty::Unknown
    );
    assert_eq!(service.active_execution_count(), 0);
}

async fn failed_terminal_append_recovers_conservatively_and_wakes_watchers(runtime: Arc<Runtime>) {
    let service = service(Arc::clone(&runtime), RunAdmissionConfig::default());
    service.inject_next_execution_fault(ExecutionTestFault::FailTerminalAppend);
    let application_id = format!("app:terminal-{}", Uuid::now_v7().simple());
    let creator = caller(&application_id, "terminal-create");
    let created = service
        .create_run(
            &creator,
            request(
                &format!("terminal-{}", Uuid::now_v7().simple()),
                "drop final public append",
            ),
        )
        .await
        .expect("create")
        .run;

    let mut watch = service
        .watch_run(
            &creator,
            WatchRunRequest {
                run_id: created.id.clone(),
                after_sequence: 0,
            },
        )
        .await
        .expect("watch");
    let terminal_update = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let update = watch
                .next()
                .await
                .expect("watch remains open")
                .expect("watch update");
            if matches!(
                &update.kind,
                RunUpdateKind::Failure {
                    status: RunStatus::OutcomeUnknown,
                    ..
                }
            ) {
                return update;
            }
        }
    })
    .await
    .expect("watch received conservative terminal state");
    assert!(matches!(
        terminal_update.kind,
        RunUpdateKind::Failure {
            status: RunStatus::OutcomeUnknown,
            ..
        }
    ));
    assert!(watch.next().await.is_none());

    wait_inactive(&service).await;
    assert_eq!(service.active_execution_count(), 0);
    let repository = EventSourcedRunRepository::new(runtime.journal());
    let recovered = repository
        .get_run(&creator, &created.id)
        .expect("read recovered run")
        .expect("run");
    assert_eq!(recovered.status, RunStatus::OutcomeUnknown);
    assert_eq!(
        recovered.failure.expect("failure").outcome,
        OutcomeCertainty::Unknown
    );
}

async fn dropping_a_watch_releases_its_per_application_permit(runtime: Arc<Runtime>) {
    let admission = RunAdmissionConfig::default()
        .with_watch_limits(1, 1)
        .expect("watch limits");
    let service = service(runtime, admission);
    let application_id = format!("app:watch-{}", Uuid::now_v7().simple());
    let creator = caller(&application_id, "watch-create");
    let created = service
        .create_run(
            &creator,
            request(
                &format!("watch-{}", Uuid::now_v7().simple()),
                "complete for watch",
            ),
        )
        .await
        .expect("create")
        .run;
    let terminal = wait_terminal(&service, &creator, &created.id).await;

    let first = service
        .watch_run(
            &creator,
            WatchRunRequest {
                run_id: terminal.id.clone(),
                after_sequence: 0,
            },
        )
        .await
        .expect("first watch");
    drop(first);

    let mut second = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match service
                .watch_run(
                    &creator,
                    WatchRunRequest {
                        run_id: terminal.id.clone(),
                        after_sequence: terminal.last_sequence,
                    },
                )
                .await
            {
                Ok(stream) => return stream,
                Err(_) => tokio::task::yield_now().await,
            }
        }
    })
    .await
    .expect("watch permit released");
    assert!(second.next().await.is_none());
}

async fn orphan_recovery_above_the_application_cap_drains_in_order(runtime: Arc<Runtime>) {
    let repository: Arc<dyn RunRepository> =
        Arc::new(EventSourcedRunRepository::new(runtime.journal()));
    let admission = RunAdmissionConfig::new(1, 1, 100, 100, 100, 100).expect("admission");
    let interactions = Arc::new(PublicInteractionRouter::new(Arc::new(DenyApproval), None));
    let service = RuntimeAgentRunApi::with_repository_and_admission(
        Arc::clone(&runtime),
        Arc::clone(&repository),
        interactions,
        "primary",
        "You are a deterministic recovery test.",
        admission,
    );
    let application_id = format!("app:recovery-{}", Uuid::now_v7().simple());
    let owner = caller(&application_id, "recovery-owner");

    let first_request = request(
        &format!("orphan-one-{}", Uuid::now_v7().simple()),
        "first orphan",
    );
    let second_request = request(
        &format!("orphan-two-{}", Uuid::now_v7().simple()),
        "second orphan",
    );
    let first_new = NewRun::from_request(
        Uuid::now_v7().to_string(),
        Uuid::now_v7().to_string(),
        "primary",
        &first_request,
    )
    .expect("first run");
    let second_new = NewRun::from_request(
        Uuid::now_v7().to_string(),
        Uuid::now_v7().to_string(),
        "primary",
        &second_request,
    )
    .expect("second run");
    let first = repository
        .create_run(&owner, &first_request, &first_new)
        .expect("first orphan")
        .value;
    let second = repository
        .create_run(&owner, &second_request, &second_new)
        .expect("second orphan")
        .value;

    service
        .get_run(
            &owner,
            GetRunRequest {
                run_id: first.id.clone(),
            },
        )
        .await
        .expect("recover first");
    service
        .get_run(
            &owner,
            GetRunRequest {
                run_id: second.id.clone(),
            },
        )
        .await
        .expect("queue second recovery");
    assert_eq!(service.active_execution_count(), 1);
    assert_eq!(service.pending_recovery_count(), 1);
    assert!(service.has_pending_executions());

    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if service.active_execution_count() == 0 && service.pending_recovery_count() == 0 {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("queued recoveries drained");
    assert!(!service.has_pending_executions());

    for run_id in [first.id, second.id] {
        let run = repository
            .get_run(&owner, &run_id)
            .expect("read recovered run")
            .expect("run");
        assert_eq!(run.status, RunStatus::Completed);
        let starts = runtime
            .journal()
            .read_stream(&format!("run:{run_id}"))
            .expect("canonical run")
            .into_iter()
            .filter(|event| event.event_type == "run.started.v1")
            .count();
        assert_eq!(starts, 1);
    }
}

async fn committed_interaction_retry_resynchronizes_and_delivers(runtime: Arc<Runtime>) {
    let journal = Arc::new(PostCommitReconciliationGapJournal::default());
    let durable: Arc<dyn EventJournal> = journal.clone();
    let repository: Arc<dyn RunRepository> = Arc::new(EventSourcedRunRepository::new(durable));
    let owner = caller(
        &format!("app:replay-{}", Uuid::now_v7().simple()),
        "replay-owner",
    );
    let create = request(
        &format!("replay-{}", Uuid::now_v7().simple()),
        "interaction replay fixture",
    );
    let new_run =
        NewRun::from_request("replay-run", "replay-session", "primary", &create).expect("new run");
    let run = repository
        .create_run(&owner, &create, &new_run)
        .expect("create")
        .value;
    let writer = Arc::new(RunWriter::new(
        Arc::clone(&repository),
        Arc::new(crate::feed::RunFeeds::default()),
        owner.clone(),
        &run,
    ));
    writer
        .append(RunUpdateKind::State {
            status: RunStatus::Running,
        })
        .expect("start");
    let interactions = Arc::new(
        InteractionRouter::new(Arc::new(DenyApproval), None).with_timeout(Duration::from_secs(2)),
    );
    let service = RuntimeAgentRunApi::with_repository(
        runtime,
        Arc::clone(&repository),
        Arc::clone(&interactions),
        "primary",
        "interaction replay test",
    );
    service.attach_active_writer_for_test(run.id.clone(), Arc::clone(&writer));

    let waiter = {
        let interactions = Arc::clone(&interactions);
        let writer = Arc::clone(&writer);
        tokio::spawn(async move {
            interactions
                .scope(Arc::clone(&writer), async {
                    interactions
                        .prompt(UserPromptRequest {
                            question: "Continue?".into(),
                            choices: vec!["yes".into()],
                            allow_free_form: false,
                        })
                        .await
                })
                .await
        })
    };
    let pending = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let run = repository
                .get_run(&owner, "replay-run")
                .expect("read interaction")
                .expect("run");
            if let Some(interaction) = run.pending_interaction {
                return (run.etag, interaction);
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("pending interaction");
    let response = RespondInteractionRequest {
        run_id: "replay-run".into(),
        interaction_id: pending.1.id,
        etag: pending.0,
        idempotency_key: IdempotencyKey::new("replay-response-key").expect("response key"),
        response: InteractionResponse::Prompt {
            answer: "yes".into(),
            selected_index: Some(0),
        },
    };

    journal.fail_next_batch_after_commit();
    let first = service
        .respond_interaction(&owner, response.clone())
        .await
        .expect_err("first acknowledgement is outcome unknown");
    assert_eq!(first.reason, colossus_api::ApiErrorReason::OutcomeUnknown);

    let replay = service
        .respond_interaction(&owner, response)
        .await
        .expect("retry resolves the durable response");
    assert_eq!(replay.status, colossus_api::InteractionStatus::Responded);
    let answer = waiter.await.expect("waiter task").expect("prompt response");
    assert_eq!(answer.answer, "yes");
    assert_eq!(answer.selected_index, Some(0));

    let resumed = repository
        .get_run(&owner, "replay-run")
        .expect("read resumed run")
        .expect("run");
    assert_eq!(resumed.status, RunStatus::Running);
    assert_eq!(resumed.last_sequence, 5);
}

#[test]
fn runtime_service_conformance() {
    const CHILD_MARKER: &str = "COLOSSUS_API_RUNTIME_TEST_CHILD";
    if env::var_os(CHILD_MARKER).is_none() {
        let status = Command::new(env::current_exe().expect("current test executable"))
            .args([
                "--exact",
                "service_tests::runtime_service_conformance",
                "--nocapture",
            ])
            .env(CHILD_MARKER, "1")
            .env("COLOSSUS_API_RUNTIME_TEST_JOURNAL", "11".repeat(32))
            .env("COLOSSUS_API_RUNTIME_TEST_SIGNING", "22".repeat(32))
            .status()
            .expect("spawn isolated runtime conformance process");
        assert!(status.success(), "runtime conformance child failed");
        return;
    }

    let fixture = runtime_fixture();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("test runtime")
        .block_on(async {
            communication::watch_survives_requeue_after_all_attempts_close(Arc::clone(
                &fixture.runtime,
            ))
            .await;
            communication::owner_scopes_replay_and_frozen_task_queries(Arc::clone(
                &fixture.runtime,
            ))
            .await;
            context_failures::oversized_context_reaches_public_failure(Arc::clone(
                &fixture.runtime,
            ))
            .await;
            policy_metadata_is_scoped_path_free_and_updates_with_native_mode(Arc::clone(
                &fixture.runtime,
            ))
            .await;
            project_telemetry::trusted_project_follows_spawned_and_recovered_work(Arc::clone(
                &fixture.runtime,
            ))
            .await;
            process_sessions::inspection_and_control_require_current_scopes(Arc::clone(
                &fixture.runtime,
            ))
            .await;
            concurrent_exact_create_key_executes_the_provider_once(Arc::clone(&fixture.runtime))
                .await;
            cancellation_before_the_spawned_task_runs_is_terminal_at_turn_zero(Arc::clone(
                &fixture.runtime,
            ))
            .await;
            execution_panic_is_durable_outcome_unknown_and_releases_admission(Arc::clone(
                &fixture.runtime,
            ))
            .await;
            failed_terminal_append_recovers_conservatively_and_wakes_watchers(Arc::clone(
                &fixture.runtime,
            ))
            .await;
            committed_interaction_retry_resynchronizes_and_delivers(Arc::clone(&fixture.runtime))
                .await;
            dropping_a_watch_releases_its_per_application_permit(Arc::clone(&fixture.runtime))
                .await;
            orphan_recovery_above_the_application_cap_drains_in_order(Arc::clone(&fixture.runtime))
                .await;
            always_on::managed_orphan_wakes_settle_without_restarting(Arc::clone(&fixture.runtime))
                .await;
            caller_owned_text_artifacts_are_rendered_as_bounded_run_input(Arc::clone(
                &fixture.runtime,
            ))
            .await;
            caller_owned_images_preserve_public_part_order_and_owner_boundaries(Arc::clone(
                &fixture.runtime,
            ))
            .await;
            plan_continuation_is_bound_to_owner_source_session_and_exact_revision(Arc::clone(
                &fixture.runtime,
            ))
            .await;
            source_run_conversation_branch_includes_the_visible_final_response(Arc::clone(
                &fixture.runtime,
            ))
            .await;
            research_preserves_tool_ceiling_and_public_conversation_boundary(Arc::clone(
                &fixture.runtime,
            ))
            .await;
            session_activity_is_owner_scoped_authorized_and_query_bound(Arc::clone(
                &fixture.runtime,
            ))
            .await;
            activity_statistics::statistics_respect_session_and_workspace_authority().await;
        });
}

#[tokio::test(flavor = "current_thread")]
async fn durable_response_beats_expiry_even_when_delivery_is_delayed() {
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let repository: Arc<dyn RunRepository> =
        Arc::new(EventSourcedRunRepository::new(Arc::clone(&journal)));
    let owner = caller(
        &format!("app:response-{}", Uuid::now_v7().simple()),
        "response-owner",
    );
    let create = request(
        &format!("response-{}", Uuid::now_v7().simple()),
        "interaction fixture",
    );
    let new_run = NewRun::from_request("response-run", "response-session", "primary", &create)
        .expect("new run");
    let run = repository
        .create_run(&owner, &create, &new_run)
        .expect("create")
        .value;
    let writer = Arc::new(RunWriter::new(
        Arc::clone(&repository),
        Arc::new(crate::feed::RunFeeds::default()),
        owner.clone(),
        &run,
    ));
    writer
        .append(RunUpdateKind::State {
            status: RunStatus::Running,
        })
        .expect("start");
    let router = Arc::new(
        InteractionRouter::new(Arc::new(DenyApproval), None)
            .with_timeout(Duration::from_millis(100)),
    );

    let waiter = {
        let router = Arc::clone(&router);
        let writer = Arc::clone(&writer);
        tokio::spawn(async move {
            router
                .scope(Arc::clone(&writer), async {
                    router
                        .prompt(UserPromptRequest {
                            question: "Continue?".into(),
                            choices: vec!["yes".into()],
                            allow_free_form: false,
                        })
                        .await
                })
                .await
        })
    };
    let pending = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let run = repository
                .get_run(&owner, "response-run")
                .expect("read interaction")
                .expect("run");
            if let Some(interaction) = run.pending_interaction {
                return (run.etag, interaction);
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("pending interaction");
    let response = InteractionResponse::Prompt {
        answer: "yes".into(),
        selected_index: Some(0),
    };
    let resolved = writer
        .respond_interaction(
            &owner,
            &pending.1.id,
            &pending.0,
            &IdempotencyKey::new("response-race-key").expect("response key"),
            response,
        )
        .expect("durable response");

    // Delay the in-memory handoff until after the deadline. The expiry append must
    // lose against the response already serialized by RunWriter.
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(router.deliver("response-run", &resolved));
    let answer = waiter.await.expect("waiter task").expect("prompt response");
    assert_eq!(answer.answer, "yes");
    assert_eq!(answer.selected_index, Some(0));

    let updates = repository
        .updates_after(&owner, "response-run", 0, 16)
        .expect("updates");
    assert!(!updates.iter().any(|update| {
        matches!(
            &update.kind,
            RunUpdateKind::Interaction { interaction }
                if interaction.status == colossus_api::InteractionStatus::Expired
        )
    }));
}

#[tokio::test(flavor = "current_thread")]
async fn public_approval_interactions_persist_without_prompt_choices() {
    persisted_approval_context(false).await;
}

#[tokio::test]
async fn public_command_context_survives_reconnect_with_owner_isolation() {
    persisted_approval_context(true).await;
}

async fn persisted_approval_context(command: bool) {
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let repository: Arc<dyn RunRepository> =
        Arc::new(EventSourcedRunRepository::new(Arc::clone(&journal)));
    let owner = caller(
        &format!("app:approval-{}", Uuid::now_v7().simple()),
        "approval-owner",
    );
    let create = request(
        &format!("approval-{}", Uuid::now_v7().simple()),
        "approval fixture",
    );
    let new_run = NewRun::from_request("approval-run", "approval-session", "primary", &create)
        .expect("new run");
    let run = repository
        .create_run(&owner, &create, &new_run)
        .expect("create")
        .value;
    let writer = Arc::new(RunWriter::new(
        Arc::clone(&repository),
        Arc::new(crate::feed::RunFeeds::default()),
        owner.clone(),
        &run,
    ));
    writer
        .append(RunUpdateKind::State {
            status: RunStatus::Running,
        })
        .expect("start");
    let router = Arc::new(
        InteractionRouter::new(Arc::new(DenyApproval), None).with_timeout(Duration::from_secs(2)),
    );
    let mut effect = effect_request(
        owner.actor(),
        "filesystem.write",
        "/private/customer-secret.txt",
        serde_json::json!({"private": true}),
    );
    let context = command.then(|| {
        effect.action = "shell.run".into();
        effect.resource = "/bin/sh".into();
        effect.content =
            serde_json::json!({"args": ["-c", "echo 'two  spaces'"], "cwd": "/work/project"});
        effect.command_intent = Some(colossus_contracts::CommandIntent {
            justification: "Check command output for the requested fix.".into(),
        });
        colossus_policy::command_approval_context(&effect)
            .unwrap()
            .unwrap()
    });
    let expected_context = context.clone();
    let decision = PolicyDecision {
        decision_id: "approval-decision".into(),
        policy_revision: "approval-test-v1".into(),
        outcome: DecisionOutcome::RequireApproval,
        reason: "explicit approval required".into(),
        obligations: PolicyObligations::default(),
    };
    let waiter = {
        let router = Arc::clone(&router);
        let writer = Arc::clone(&writer);
        tokio::spawn(async move {
            router
                .scope(Arc::clone(&writer), async {
                    router
                        .request_approval(
                            &effect,
                            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                            &decision,
                            context.as_ref(),
                        )
                        .await
                })
                .await
        })
    };

    let pending = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let run = repository
                .get_run(&owner, "approval-run")
                .expect("read interaction")
                .expect("run");
            if let Some(interaction) = run.pending_interaction {
                return interaction;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("approval interaction persisted");
    assert_eq!(pending.kind, InteractionKind::Approval);
    assert!(pending.choices.is_empty());
    assert!(!pending.allow_free_form);
    assert_eq!(pending.command_context, expected_context);
    assert_ne!(
        pending.request_hash.as_deref(),
        Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa")
    );
    let replay = EventSourcedRunRepository::new(Arc::clone(&journal));
    assert_eq!(
        replay
            .get_run(&owner, "approval-run")
            .unwrap()
            .unwrap()
            .pending_interaction,
        Some(pending)
    );
    let other = caller("app:another-reader", "another-reader");
    assert!(replay.get_run(&other, "approval-run").unwrap().is_none());

    router.cancel_run("approval-run");
    assert!(
        waiter
            .await
            .expect("approval task")
            .expect_err("cancelled approval")
            .to_string()
            .contains("public approval")
    );
}

#[tokio::test(flavor = "current_thread")]
async fn native_public_approval_mode_changes_apply_without_persisting_false_prompts() {
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let repository: Arc<dyn RunRepository> =
        Arc::new(EventSourcedRunRepository::new(Arc::clone(&journal)));
    let owner = caller(
        &format!("app:native-mode-{}", Uuid::now_v7().simple()),
        "native-mode-owner",
    );
    let create = request(
        &format!("native-mode-{}", Uuid::now_v7().simple()),
        "native approval mode fixture",
    );
    let new_run =
        NewRun::from_request("native-mode-run", "native-mode-session", "primary", &create)
            .expect("new run");
    let run = repository
        .create_run(&owner, &create, &new_run)
        .expect("create")
        .value;
    let writer = Arc::new(RunWriter::new(
        Arc::clone(&repository),
        Arc::new(crate::feed::RunFeeds::default()),
        owner.clone(),
        &run,
    ));
    writer
        .append(RunUpdateKind::State {
            status: RunStatus::Running,
        })
        .expect("start");
    let mode = Arc::new(TestPublicApprovalMode::new(PublicApprovalMode::Deny));
    let router = Arc::new(
        InteractionRouter::new(Arc::new(DenyApproval), None)
            .with_public_approval_mode(mode.clone()),
    );
    let effect = effect_request(
        owner.actor(),
        "filesystem.write",
        "/private/customer-secret.txt",
        serde_json::json!({"private": true}),
    );
    let decision = PolicyDecision {
        decision_id: "native-mode-decision".into(),
        policy_revision: "native-mode-test-v1".into(),
        outcome: DecisionOutcome::RequireApproval,
        reason: "explicit approval required".into(),
        obligations: PolicyObligations::default(),
    };

    let denied = router
        .scope(Arc::clone(&writer), async {
            assert!(!router.risk_auto_enabled());
            router
                .request_approval(
                    &effect,
                    "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
                    &decision,
                    None,
                )
                .await
        })
        .await
        .expect("deny mode");
    assert!(denied.is_none());

    mode.set(PublicApprovalMode::FullAccess);
    let approved = router
        .scope(Arc::clone(&writer), async {
            router
                .request_approval(
                    &effect,
                    "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
                    &decision,
                    None,
                )
                .await
        })
        .await
        .expect("full access mode")
        .expect("approval proof");
    assert_eq!(approved.request_hash, "b".repeat(64));

    mode.set(PublicApprovalMode::RiskAuto);
    router
        .scope(Arc::clone(&writer), async {
            assert!(router.risk_auto_enabled());
        })
        .await;
    mode.set(PublicApprovalMode::Ask);
    router
        .scope(writer, async {
            assert!(!router.risk_auto_enabled());
        })
        .await;

    assert!(
        repository
            .get_run(&owner, "native-mode-run")
            .expect("read run")
            .expect("run")
            .pending_interaction
            .is_none(),
        "deny and full access must not create a misleading approval prompt"
    );
}
