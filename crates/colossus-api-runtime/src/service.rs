#[cfg(test)]
use crate::run_failures::released_runtime_failure;
use crate::run_failures::runtime_failure;
use crate::{
    admission::{
        AdmissionLimitReached, ListAdmission, ReserveRun, RunAdmissionConfig, RunAdmissionState,
        TranscriptAdmission, WatchAdmission,
    },
    feed::RunFeeds,
    interactions::PublicInteractionRouter,
    writer::RunWriter,
};
use async_trait::async_trait;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use colossus_api::{
    AgentRunApi, ApiError, ApiErrorReason, ApiResult, ApplicationPrincipal, ArchiveThreadRequest,
    ArtifactApi, ArtifactPurpose, ArtifactState, CallerContext, CancelRunRequest, ContentPart,
    CreateRunRequest, CreateRunResponse, EventSourcedArtifactApi, EventSourcedRunRepository,
    GetRunRequest, Interaction, InteractionStatus, ListRunsRequest, ListRunsResponse,
    ListSessionActivityRequest, ListSessionActivityResponse, NewRun, OutcomeCertainty,
    PlanExecutionStrategy as PublicPlanExecutionStrategy, PlanRunAction,
    PlanStatus as PublicPlanStatus, RequestId, ResearchDepth as PublicResearchDepth,
    ResearchSourceKind as PublicResearchSourceKind, RespondInteractionRequest,
    RestoreThreadRequest, Run, RunBranchContextMode, RunCancellation, RunExecutionRequest,
    RunFailure, RunMode, RunRepository, RunResult, RunStatus, RunUpdateKind, RunUpdateStream,
    SessionActivity, SessionActivityContent, SessionActivityKind, SessionActivityLane,
    SessionActivityStatus, ThreadLifecycle, TokenUsage, ToolActivity, ToolActivityState,
    WatchRunRequest, scopes,
};
use colossus_contracts::{
    ActorType, AgentRunCancellation, AgentRunMode, AgentRunOutcome, AgentRunResult,
    ControlledAgentTerminal, GoalRunOutcome, GoalRunResult, ModelContent, ModelContentPart,
    PlanDraftTarget, PlanExecutionOutcome, PlanExecutionStrategy, PlanRecord, PlanStatus,
    ProviderEvent, ResearchDepth, ResearchSourceKind, RunEvent, RunEventEnvelope, RunPhase,
    SubagentJob, SubagentStatus, ToolCall, ToolResult,
};
use colossus_ports::{ModelProviderError, RunControl, RunEventObserver, StoreError};
use colossus_projection::ProjectedSessionActivity;
use colossus_runtime::{ResearchRunContext, Runtime, RuntimeError};
use futures::FutureExt as _;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, btree_map::Entry},
    panic::AssertUnwindSafe,
    sync::{Arc, Mutex, MutexGuard},
    time::Instant,
};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use tracing::Instrument as _;
use uuid::Uuid;
mod activity_statistics;
mod posture;
mod prompt_predictions;
mod sharing;
mod telemetry;
mod tool_activity;
mod transcript;
use tool_activity::ToolActivityContexts;
mod watch;
use telemetry::{ExecutionSource, RunTelemetry};

const WATCH_CHANNEL_SIZE: usize = 8;
const MAX_PENDING_RECOVERIES: usize = 256;
const MAX_RENDERED_INPUT_BYTES: usize = 1_048_576;
const MAX_TOOL_ACTIVITY_PREVIEW_BYTES: usize = 65_536;
const MAX_SESSION_ACTIVITY_SCAN: usize = 1_024;
const SESSION_ACTIVITY_READ_PAGE_SIZE: usize = 128;
const MAX_SESSION_ACTIVITY_RESPONSE_BYTES: usize = 2 * 1_024 * 1_024;
const TOOL_ACTIVITY_PREVIEW_TRUNCATION: &str = "\n… preview truncated";
const SUBAGENT_ACTIVITY_TOOL: &str = "agent.subagent_update";
const MAX_SUBAGENT_ACTIVITY_TASK_BYTES: usize = 4 * 1024;

#[derive(Clone)]
struct ActiveRun {
    control: RunControl,
    writer: Arc<RunWriter>,
    generation: u64,
}

struct ExecutionRegistry {
    active: BTreeMap<String, ActiveRun>,
    admission: RunAdmissionState,
}

#[cfg(test)]
#[derive(Clone, Copy)]
pub(crate) enum ExecutionTestFault {
    Panic,
    FailTerminalAppend,
}

struct PendingExecution {
    caller: CallerContext,
    run: Run,
    request: CreateRunRequest,
    create_session: bool,
    control: RunControl,
    writer: Arc<RunWriter>,
    generation: u64,
}

struct ExecutionStart {
    caller: CallerContext,
    run: Run,
    request: CreateRunRequest,
    create_session: bool,
}

enum CreateDecision {
    Fresh {
        run: Run,
        pending: Box<PendingExecution>,
    },
    Replay(Run),
}

enum StartDecision {
    Started(Box<PendingExecution>),
    AlreadyStarted,
    Limited,
}

#[derive(Clone, Copy)]
enum ExecutionAdmission {
    Fresh,
    Existing,
}

#[derive(Clone)]
struct PlanSelection {
    plan: PlanRecord,
}

struct BranchSource {
    session_id: String,
    source_message_count: u64,
    context_mode: RunBranchContextMode,
}

/// Durable public agent-run facade backed by the real Colossus runtime.
#[derive(Clone)]
pub struct RuntimeAgentRunApi {
    human_terminals: Option<colossus_terminal::HumanTerminalService>,
    runtime: Arc<Runtime>,
    repository: Arc<dyn RunRepository>,
    artifacts: Arc<dyn ArtifactApi>,
    interactions: Arc<PublicInteractionRouter>,
    feeds: Arc<RunFeeds>,
    execution: Arc<Mutex<ExecutionRegistry>>,
    watches: Arc<WatchAdmission>,
    lists: Arc<ListAdmission>,
    thread_lists: Arc<ListAdmission>,
    transcript_pages: Arc<TranscriptAdmission>,
    shell_queries: Arc<ListAdmission>,
    shell_reads: Arc<ListAdmission>,
    shell_controls: Arc<ListAdmission>,
    active_changed: Arc<tokio::sync::Notify>,
    recovery: Arc<Mutex<()>>,
    pending_recoveries: Arc<Mutex<BTreeMap<String, CallerContext>>>,
    default_role: String,
    instructions: String,
    telemetry: RunTelemetry,
    transcript_key: Arc<Mutex<Option<[u8; 32]>>>,
    #[cfg(test)]
    next_execution_fault: Arc<Mutex<Option<ExecutionTestFault>>>,
}

impl RuntimeAgentRunApi {
    /// Bind an already composed runtime and its public interaction router.
    pub fn new(
        runtime: Arc<Runtime>,
        interactions: Arc<PublicInteractionRouter>,
        default_role: impl Into<String>,
        instructions: impl Into<String>,
    ) -> Self {
        let repository: Arc<dyn RunRepository> = Arc::new(
            EventSourcedRunRepository::new(runtime.journal()).with_thread_catalog(runtime.clone()),
        );
        Self::with_repository_and_admission(
            runtime,
            repository,
            interactions,
            default_role,
            instructions,
            RunAdmissionConfig::default(),
        )
    }

    /// Bind a runtime with explicit validated public admission controls.
    pub fn with_admission(
        runtime: Arc<Runtime>,
        interactions: Arc<PublicInteractionRouter>,
        default_role: impl Into<String>,
        instructions: impl Into<String>,
        admission: RunAdmissionConfig,
    ) -> Self {
        let repository: Arc<dyn RunRepository> = Arc::new(
            EventSourcedRunRepository::new(runtime.journal()).with_thread_catalog(runtime.clone()),
        );
        Self::with_repository_and_admission(
            runtime,
            repository,
            interactions,
            default_role,
            instructions,
            admission,
        )
    }

    /// Construct with an explicit repository, primarily for conformance adapters.
    pub fn with_repository(
        runtime: Arc<Runtime>,
        repository: Arc<dyn RunRepository>,
        interactions: Arc<PublicInteractionRouter>,
        default_role: impl Into<String>,
        instructions: impl Into<String>,
    ) -> Self {
        Self::with_repository_and_admission(
            runtime,
            repository,
            interactions,
            default_role,
            instructions,
            RunAdmissionConfig::default(),
        )
    }

    /// Construct with an explicit repository and admission configuration.
    pub fn with_repository_and_admission(
        runtime: Arc<Runtime>,
        repository: Arc<dyn RunRepository>,
        interactions: Arc<PublicInteractionRouter>,
        default_role: impl Into<String>,
        instructions: impl Into<String>,
        admission: RunAdmissionConfig,
    ) -> Self {
        runtime.install_browser_artifact_publisher(Arc::new(
            colossus_api::ReleasedBrowserArtifactPublisher,
        ));
        runtime.install_computer_artifact_publisher(Arc::new(
            colossus_api::ReleasedComputerArtifactPublisher,
        ));
        let watches = WatchAdmission::new(&admission);
        let lists = ListAdmission::new(&admission);
        let thread_lists = ListAdmission::new(&admission);
        let shell_queries = ListAdmission::new(&admission);
        let shell_reads = ListAdmission::new(&admission);
        let shell_controls = ListAdmission::new(&admission);
        Self {
            human_terminals: None,
            artifacts: Arc::new(EventSourcedArtifactApi::new(runtime.journal())),
            runtime,
            repository,
            interactions,
            feeds: Arc::new(RunFeeds::default()),
            execution: Arc::new(Mutex::new(ExecutionRegistry {
                active: BTreeMap::new(),
                admission: RunAdmissionState::new(admission, Instant::now()),
            })),
            watches,
            lists,
            thread_lists,
            transcript_pages: TranscriptAdmission::new(),
            shell_queries,
            shell_reads,
            shell_controls,
            active_changed: Arc::new(tokio::sync::Notify::new()),
            recovery: Arc::new(Mutex::new(())),
            pending_recoveries: Arc::new(Mutex::new(BTreeMap::new())),
            default_role: default_role.into(),
            instructions: instructions.into(),
            telemetry: RunTelemetry::default(),
            transcript_key: Arc::new(Mutex::new(None)),
            #[cfg(test)]
            next_execution_fault: Arc::new(Mutex::new(None)),
        }
    }

    /// Explicitly enable human PTYs in the already bound native workspace.
    /// This does not grant terminal scopes to any application or expose an agent tool.
    pub fn with_human_terminals(mut self) -> ApiResult<Self> {
        self.human_terminals = Some(colossus_terminal::HumanTerminalService::new(
            self.runtime.workspace(),
        )?);
        Ok(self)
    }

    /// Attach an opaque project correlation label supplied by trusted host composition.
    ///
    /// This label never grants access or changes durable run requests. Do not derive it
    /// from a public run payload, caller-asserted end-user ID, or generated content.
    /// Native and unlabelled embedded hosts retain their existing telemetry behavior.
    pub fn with_telemetry_project_id(mut self, project_id: impl Into<String>) -> ApiResult<Self> {
        self.telemetry = RunTelemetry::for_project(project_id.into())?;
        Ok(self)
    }

    #[cfg(test)]
    pub(crate) fn inject_next_execution_fault(&self, fault: ExecutionTestFault) {
        *lock(&self.next_execution_fault) = Some(fault);
    }

    #[cfg(test)]
    pub(crate) fn active_execution_count(&self) -> usize {
        lock(&self.execution).active.len()
    }

    #[cfg(test)]
    pub(crate) fn pending_recovery_count(&self) -> usize {
        lock(&self.pending_recoveries).len()
    }

    #[cfg(test)]
    pub(crate) fn attach_active_writer_for_test(
        &self,
        run_id: impl Into<String>,
        writer: Arc<RunWriter>,
    ) {
        lock(&self.execution).active.insert(
            run_id.into(),
            ActiveRun {
                control: RunControl::default(),
                writer,
                generation: u64::MAX,
            },
        );
    }

    fn session_id(
        &self,
        caller: &CallerContext,
        requested: Option<&str>,
    ) -> ApiResult<(String, bool)> {
        let Some(session_id) = requested else {
            return Ok((Uuid::now_v7().to_string(), true));
        };
        let events = self
            .runtime
            .journal()
            .read_stream_from(&format!("session:{session_id}"), 0, 1)
            .map_err(|error| ApiError::from_store(&error, caller.request_id()))?;
        let owned = events.first().is_some_and(|event| {
            event.event_type == "session.created.v1"
                && event.actor.actor_type == ActorType::Application
                && event.actor.id == caller.principal().application_id()
        });
        if !owned && !self.shared_session_continuable(caller, session_id)? {
            return Err(ApiError::not_found(
                ApiErrorReason::RunNotFound,
                "the requested session was not found",
            )
            .with_correlation_id(caller.request_id().clone()));
        }
        Ok((session_id.into(), false))
    }

    fn branch_source_session(
        &self,
        caller: &CallerContext,
        request: &CreateRunRequest,
    ) -> ApiResult<Option<BranchSource>> {
        let Some(branch) = request.branch.as_ref() else {
            return Ok(None);
        };
        let source = self
            .repository
            .get_run(caller, &branch.source_run_id)?
            .ok_or_else(|| {
                ApiError::not_found(
                    ApiErrorReason::RunNotFound,
                    "the requested branch source was not found",
                )
                .with_correlation_id(caller.request_id().clone())
            })?;
        let session = self
            .runtime
            .get_session(&source.session_id)
            .map_err(|error| match error {
                RuntimeError::Store(store) => ApiError::from_store(&store, caller.request_id()),
                _ => ApiError::failed_precondition(
                    ApiErrorReason::InvalidRunTransition,
                    "the branch source context is unavailable",
                )
                .with_correlation_id(caller.request_id().clone()),
            })?
            .ok_or_else(|| {
                ApiError::not_found(
                    ApiErrorReason::RunNotFound,
                    "the requested branch source was not found",
                )
                .with_correlation_id(caller.request_id().clone())
            })?;
        let (source_message_count, context_mode) = match branch.context_mode {
            RunBranchContextMode::SourceRunConversation => {
                let source_messages = self.runtime.session_messages(&source.session_id).map_err(
                    |error| match error {
                        RuntimeError::Store(store) => {
                            ApiError::from_store(&store, caller.request_id())
                        }
                        _ => ApiError::failed_precondition(
                            ApiErrorReason::InvalidRunTransition,
                            "the branch source context is unavailable",
                        )
                        .with_correlation_id(caller.request_id().clone()),
                    },
                )?;
                let boundary = source_messages
                    .iter()
                    .filter(|message| message.run_id == source.id)
                    .map(|message| message.sequence)
                    .max()
                    .ok_or_else(|| {
                        ApiError::failed_precondition(
                            ApiErrorReason::InvalidRunTransition,
                            "the branch source run has no canonical conversation boundary",
                        )
                        .with_correlation_id(caller.request_id().clone())
                    })?;
                (boundary, RunBranchContextMode::Conversation)
            }
            mode => (branch.source_message_count, mode),
        };
        if source_message_count > session.message_count || source_message_count > 512 {
            return Err(ApiError::invalid(
                ApiErrorReason::InvalidArgument,
                "branch.source_message_count",
                "branch boundary exceeds canonical source history",
            )
            .with_correlation_id(caller.request_id().clone()));
        }
        Ok(Some(BranchSource {
            session_id: source.session_id,
            source_message_count,
            context_mode,
        }))
    }

    fn require_research_tools(caller: &CallerContext, request: &CreateRunRequest) -> ApiResult<()> {
        if request.mode != RunMode::Research {
            return Ok(());
        }
        for source in &request.research_sources {
            caller.require_tool(match source {
                PublicResearchSourceKind::Repo => "filesystem.search",
                PublicResearchSourceKind::Web => "web.search",
                PublicResearchSourceKind::Mcp => "mcp.call",
            })?;
        }
        Ok(())
    }

    async fn rendered_input(
        &self,
        caller: &CallerContext,
        request: &CreateRunRequest,
    ) -> ApiResult<ModelContent> {
        let mut parts = Vec::<ModelContentPart>::new();
        let mut text_bytes = 0_usize;
        let mut image_count = 0_usize;
        let mut image_bytes = 0_u64;
        for part in &request.input {
            let part = match part {
                ContentPart::Text { text } => ModelContentPart::Text { text: text.clone() },
                ContentPart::Artifact { artifact_id } => {
                    let artifact = self.artifacts.get(caller, artifact_id).await?;
                    if artifact.state != ArtifactState::Available
                        || artifact.purpose != ArtifactPurpose::RunInput
                    {
                        return Err(ApiError::failed_precondition(
                            ApiErrorReason::ArtifactUnavailable,
                            "the artifact is not an available run input",
                        )
                        .with_correlation_id(caller.request_id().clone()));
                    }
                    if supported_text_attachment(&artifact.media_type) {
                        let download = self.artifacts.download(caller, artifact_id, 0).await?;
                        let text = String::from_utf8(download.bytes).map_err(|_| {
                            ApiError::invalid(
                                ApiErrorReason::InvalidArgument,
                                "input.artifact",
                                "text run-input artifacts must contain UTF-8",
                            )
                            .with_correlation_id(caller.request_id().clone())
                        })?;
                        ModelContentPart::Text {
                            text: format!(
                                "Attached file {} ({}) [RunInput artifact: {}]:\n{}",
                                download.artifact.file_name,
                                download.artifact.media_type,
                                artifact_id,
                                text
                            ),
                        }
                    } else if artifact.media_type.starts_with("image/") {
                        if request.mode == RunMode::Research {
                            return Err(ApiError::failed_precondition(
                                ApiErrorReason::InvalidRunTransition,
                                "Research mode does not accept image inputs",
                            )
                            .with_correlation_id(caller.request_id().clone()));
                        }
                        let image = self
                            .runtime
                            .run_input_image_reference(
                                caller.principal().application_id(),
                                artifact_id,
                            )
                            .map_err(|_| {
                                ApiError::invalid(
                                    ApiErrorReason::InvalidArgument,
                                    "input.artifact",
                                    "image run-input artifact failed bounded validation",
                                )
                                .with_correlation_id(caller.request_id().clone())
                            })?;
                        image_count = image_count.saturating_add(1);
                        image_bytes =
                            image_bytes.checked_add(image.size_bytes).ok_or_else(|| {
                                ApiError::bounded_resource_exhausted(
                                    ApiErrorReason::CapacityExceeded,
                                    "combined image input size overflowed",
                                )
                            })?;
                        ModelContentPart::Image { image }
                    } else {
                        return Err(ApiError::failed_precondition(
                            ApiErrorReason::ArtifactUnavailable,
                            "the artifact is not a supported text or image run input",
                        )
                        .with_correlation_id(caller.request_id().clone()));
                    }
                }
            };
            if let ModelContentPart::Text { text } = part {
                let separator =
                    usize::from(matches!(parts.last(), Some(ModelContentPart::Text { .. }))) * 2;
                text_bytes = text_bytes
                    .saturating_add(separator)
                    .saturating_add(text.len());
                if text_bytes > MAX_RENDERED_INPUT_BYTES {
                    return Err(ApiError::bounded_resource_exhausted(
                        ApiErrorReason::CapacityExceeded,
                        "combined text and attachment input exceeds the run-input bound",
                    )
                    .with_correlation_id(caller.request_id().clone()));
                }
                if let Some(ModelContentPart::Text { text: previous }) = parts.last_mut() {
                    previous.push_str("\n\n");
                    previous.push_str(&text);
                } else {
                    parts.push(ModelContentPart::Text { text });
                }
            } else {
                parts.push(part);
            }
        }
        if image_count > 16 || image_bytes > 32 * 1_048_576 {
            return Err(ApiError::bounded_resource_exhausted(
                ApiErrorReason::CapacityExceeded,
                "image inputs exceed the 16-image or 32 MiB bound",
            )
            .with_correlation_id(caller.request_id().clone()));
        }
        if image_count == 0 {
            let text = parts
                .into_iter()
                .find_map(|part| match part {
                    ModelContentPart::Text { text } => Some(text),
                    ModelContentPart::Image { .. } => None,
                })
                .unwrap_or_default();
            Ok(ModelContent::Text(text))
        } else {
            Ok(ModelContent::Parts(parts))
        }
    }

    #[cfg(test)]
    pub(crate) async fn rendered_input_for_test(
        &self,
        caller: &CallerContext,
        request: &CreateRunRequest,
    ) -> ApiResult<ModelContent> {
        self.rendered_input(caller, request).await
    }

    fn reserve_execution_locked(
        &self,
        registry: &mut ExecutionRegistry,
        start: ExecutionStart,
        now: Instant,
        admission: ExecutionAdmission,
    ) -> Result<StartDecision, AdmissionLimitReached> {
        let ExecutionStart {
            caller,
            run,
            mut request,
            create_session,
        } = start;
        request.tool_interface = Some(run.tool_interface);
        if registry.active.contains_key(&run.id) {
            return Ok(StartDecision::AlreadyStarted);
        }
        let application_id = caller.principal().application_id().to_owned();
        let reserved = match admission {
            ExecutionAdmission::Fresh => {
                registry
                    .admission
                    .reserve_checked(&application_id, &run.id, now)
            }
            ExecutionAdmission::Existing => {
                registry
                    .admission
                    .reserve_existing(&application_id, &run.id, now)
            }
        }?;
        let reservation = match reserved {
            ReserveRun::Reserved(reservation) => reservation,
            ReserveRun::AlreadyReserved => return Ok(StartDecision::AlreadyStarted),
        };
        let writer = Arc::new(RunWriter::new(
            Arc::clone(&self.repository),
            Arc::clone(&self.feeds),
            caller.clone(),
            &run,
        ));
        let control = RunControl::default();
        match registry.active.entry(run.id.clone()) {
            Entry::Vacant(entry) => {
                entry.insert(ActiveRun {
                    control: control.clone(),
                    writer: Arc::clone(&writer),
                    generation: reservation.generation(),
                });
            }
            Entry::Occupied(_) => {
                let _ =
                    registry
                        .admission
                        .release(&run.id, reservation.generation(), Instant::now());
                return Ok(StartDecision::AlreadyStarted);
            }
        }
        Ok(StartDecision::Started(Box::new(PendingExecution {
            caller,
            run,
            request,
            create_session,
            control,
            writer,
            generation: reservation.generation(),
        })))
    }

    fn ensure_execution_started(
        &self,
        caller: CallerContext,
        run: Run,
        request: CreateRunRequest,
        create_session: bool,
    ) -> StartDecision {
        let mut registry = lock(&self.execution);
        match self.reserve_execution_locked(
            &mut registry,
            ExecutionStart {
                caller,
                run,
                request,
                create_session,
            },
            Instant::now(),
            ExecutionAdmission::Existing,
        ) {
            Ok(decision) => decision,
            Err(AdmissionLimitReached) => StartDecision::Limited,
        }
    }

    fn create_admitted(
        &self,
        caller: &CallerContext,
        request: &CreateRunRequest,
        new_run: &NewRun,
        create_session: bool,
    ) -> ApiResult<CreateDecision> {
        if let Some(replay) = self.repository.resolve_create_run(caller, request)? {
            return Ok(CreateDecision::Replay(replay));
        }

        let now = Instant::now();
        let application_id = caller.principal().application_id();
        let mut registry = lock(&self.execution);
        if let Some(replay) = self.repository.resolve_create_run(caller, request)? {
            return Ok(CreateDecision::Replay(replay));
        }
        registry
            .admission
            .check_new(application_id, now)
            .map_err(|AdmissionLimitReached| capacity_error(caller))?;

        let context = colossus_contracts::ExecutionContext {
            correlation_id: caller.request_id().as_str().into(),
            run_id: Some(new_run.id().into()),
            session_id: Some(new_run.session_id().into()),
            ..Default::default()
        };
        let mut staged_run = new_run.clone();
        if request.mode == RunMode::Execute {
            staged_run = staged_run.with_transaction_events(
                self.runtime
                    .communication()
                    .stage_root_with_peer_input(
                        &context,
                        &caller.actor(),
                        new_run.peer_message_id(),
                    )
                    .map_err(|error| ApiError::from_store(&error, caller.request_id()))?,
            );
        }
        let created = self.repository.create_run(caller, request, &staged_run)?;
        if created.replayed {
            return Ok(CreateDecision::Replay(created.value));
        }
        let run = created.value;
        let pending = match self
            .reserve_execution_locked(
                &mut registry,
                ExecutionStart {
                    caller: caller.clone(),
                    run: run.clone(),
                    request: request.clone(),
                    create_session,
                },
                now,
                ExecutionAdmission::Fresh,
            )
            .map_err(|AdmissionLimitReached| capacity_error(caller))?
        {
            StartDecision::Started(pending) => pending,
            StartDecision::AlreadyStarted | StartDecision::Limited => {
                return Err(recovery_invariant(caller));
            }
        };
        Ok(CreateDecision::Fresh { run, pending })
    }

    fn plan_selection(
        &self,
        caller: &CallerContext,
        request: &CreateRunRequest,
    ) -> ApiResult<Option<PlanSelection>> {
        let Some(action) = request.plan_action.as_ref() else {
            return Ok(None);
        };
        caller.require_scope(scopes::RUNS_READ)?;
        let source = self
            .repository
            .get_run(caller, action.source_run_id())?
            .ok_or_else(|| {
                ApiError::not_found(
                    ApiErrorReason::RunNotFound,
                    "the Plan source run was not found",
                )
                .with_correlation_id(caller.request_id().clone())
            })?;
        let (plan_id, released_revision, released_status) =
            match (source.result.as_ref(), source.cancellation.as_ref()) {
                (Some(result), _) => (
                    result.plan_id.as_deref(),
                    result.plan_revision,
                    result.plan_status,
                ),
                (_, Some(cancellation)) => (
                    cancellation.plan_id.as_deref(),
                    cancellation.plan_revision,
                    cancellation.plan_status,
                ),
                _ => (None, None, None),
            };
        let (Some(plan_id), Some(released_revision), Some(released_status)) =
            (plan_id, released_revision, released_status)
        else {
            return Err(ApiError::failed_precondition(
                ApiErrorReason::InvalidRunTransition,
                "the source run does not expose an actionable Plan revision",
            )
            .with_correlation_id(caller.request_id().clone()));
        };
        if request.session_id.as_deref() != Some(source.session_id.as_str()) {
            return Err(ApiError::invalid(
                ApiErrorReason::InvalidArgument,
                "session_id",
                "Plan continuation must remain in the source run session",
            )
            .with_correlation_id(caller.request_id().clone()));
        }
        if action.expected_revision() != released_revision {
            return Err(ApiError::invalid(
                ApiErrorReason::InvalidArgument,
                "plan_action.expected_revision",
                "the requested revision does not match the source run",
            )
            .with_correlation_id(caller.request_id().clone()));
        }
        if released_status != PublicPlanStatus::Draft {
            return Err(ApiError::failed_precondition(
                ApiErrorReason::InvalidRunTransition,
                "only a released draft Plan can be revised or executed",
            )
            .with_correlation_id(caller.request_id().clone()));
        }
        let plan = self
            .runtime
            .get_plan(plan_id)
            .map_err(|_| {
                ApiError::failed_precondition(
                    ApiErrorReason::InvalidRunTransition,
                    "the selected Plan is unavailable",
                )
                .with_correlation_id(caller.request_id().clone())
            })?
            .ok_or_else(|| {
                ApiError::failed_precondition(
                    ApiErrorReason::InvalidRunTransition,
                    "the selected Plan is unavailable",
                )
                .with_correlation_id(caller.request_id().clone())
            })?;
        if plan.session_id != source.session_id || plan.id != plan_id {
            return Err(recovery_invariant(caller));
        }
        if plan.revision != released_revision {
            return Err(ApiError::conflict(
                ApiErrorReason::ConcurrentModification,
                "the Plan changed; review its latest revision before continuing",
            )
            .with_correlation_id(caller.request_id().clone()));
        }
        if plan.status != PlanStatus::Draft {
            return Err(ApiError::failed_precondition(
                ApiErrorReason::InvalidRunTransition,
                "the Plan is no longer a draft",
            )
            .with_correlation_id(caller.request_id().clone()));
        }
        Ok(Some(PlanSelection { plan }))
    }

    fn spawn_execution(&self, pending: PendingExecution, source: ExecutionSource) {
        self.active_changed.notify_waiters();
        let PendingExecution {
            caller,
            run,
            request,
            create_session,
            control,
            writer,
            generation,
        } = pending;
        let service = self.clone();
        #[cfg(test)]
        let execution_fault = lock(&service.next_execution_fault).take();
        #[cfg(not(test))]
        let panic_after_start = false;
        #[cfg(test)]
        let panic_after_start = matches!(execution_fault, Some(ExecutionTestFault::Panic));
        #[cfg(not(test))]
        let fail_terminal_append = false;
        #[cfg(test)]
        let fail_terminal_append = matches!(
            execution_fault,
            Some(ExecutionTestFault::FailTerminalAppend)
        );
        let execution_span = service.telemetry.execution_span(&run.id, source);
        tokio::spawn(
            async move {
                let run_id = run.id.clone();
                let started = Instant::now();
                service.telemetry.execution_started(&run_id, source);
                let task = Box::pin(service.execute(
                    caller,
                    run,
                    request,
                    create_session,
                    control,
                    Arc::clone(&writer),
                    panic_after_start,
                    fail_terminal_append,
                ));
                let mut terminal_persisted = match AssertUnwindSafe(task).catch_unwind().await {
                    Ok(persisted) => persisted,
                    Err(_) => writer.append(unknown_outcome_failure()).is_ok(),
                };
                if !terminal_persisted {
                    terminal_persisted = match writer.synchronize_durable_state() {
                        Ok(current) if current.status.is_terminal() => true,
                        Ok(_) => writer.append(unknown_outcome_failure()).is_ok(),
                        Err(_) => false,
                    };
                }
                let current = writer.current_execution_run().ok().flatten();
                if let Some(current) = current.as_ref()
                    && service.settle_communication(current).is_err()
                {
                    service.feeds.close(&run_id);
                }
                service.interactions.cancel_run(&run_id);
                let mut registry = lock(&service.execution);
                let matching = registry
                    .active
                    .get(&run_id)
                    .is_some_and(|active| active.generation == generation);
                if matching {
                    registry.active.remove(&run_id);
                    let _ = registry
                        .admission
                        .release(&run_id, generation, Instant::now());
                }
                drop(registry);
                if matching {
                    service.active_changed.notify_waiters();
                }
                if !terminal_persisted {
                    // Wake existing watchers so transport clients reconcile or reconnect instead
                    // of waiting forever on a non-terminal cursor after storage failed.
                    service.feeds.close(&run_id);
                }
                service.telemetry.execution_finished(
                    &run_id,
                    current.as_ref().map(|run| run.status),
                    terminal_persisted,
                    started.elapsed(),
                );
                service.drain_pending_recoveries();
            }
            .instrument(execution_span),
        );
    }

    fn enqueue_pending_recovery(
        &self,
        caller: CallerContext,
        run_id: &str,
    ) -> Result<(), AdmissionLimitReached> {
        let mut pending = lock(&self.pending_recoveries);
        if pending.contains_key(run_id) {
            return Ok(());
        }
        if pending.len() >= MAX_PENDING_RECOVERIES {
            return Err(AdmissionLimitReached);
        }
        pending.insert(run_id.into(), caller);
        Ok(())
    }

    fn remove_pending_recovery(&self, run_id: &str) {
        lock(&self.pending_recoveries).remove(run_id);
    }

    fn drain_pending_recoveries(&self) {
        let _recovery = lock(&self.recovery);
        let pending = lock(&self.pending_recoveries)
            .iter()
            .map(|(run_id, caller)| (run_id.clone(), caller.clone()))
            .collect::<Vec<_>>();
        for (run_id, caller) in pending {
            let current = match self.repository.recoverable_run(&caller, &run_id) {
                Ok(Some(current)) => current,
                Ok(None) => {
                    self.remove_pending_recovery(&run_id);
                    continue;
                }
                Err(_) => continue,
            };
            let (run, execution) = current;
            if run.status.is_terminal() {
                let _ = self.settle_communication(&run);
                self.remove_pending_recovery(&run_id);
                continue;
            }
            let recovery_span = self.telemetry.recovery_span(&run_id);
            let _recovery_span = recovery_span.enter();
            self.telemetry.recovery_started(&run_id, run.status);
            if run.status == RunStatus::Cancelling && run.started_at.is_none() {
                let writer = RunWriter::new(
                    Arc::clone(&self.repository),
                    Arc::clone(&self.feeds),
                    caller.clone(),
                    &run,
                );
                if writer.append(cancelled_before_start()).is_ok() {
                    let _ = self.current_recovered(&caller, &run_id, &caller);
                    self.remove_pending_recovery(&run_id);
                }
                continue;
            }
            if run.status != RunStatus::Queued {
                self.remove_pending_recovery(&run_id);
                continue;
            }
            let create_session = execution.request.session_id.is_none();
            match self.ensure_execution_started(caller, run, execution.request, create_session) {
                StartDecision::Started(pending) => {
                    self.remove_pending_recovery(&run_id);
                    self.spawn_execution(*pending, ExecutionSource::Recovered);
                }
                StartDecision::AlreadyStarted => {
                    self.remove_pending_recovery(&run_id);
                }
                StartDecision::Limited => {}
            }
        }
    }

    fn recover_orphan(&self, caller: &CallerContext, run: Run) -> ApiResult<Run> {
        self.recover_owned_orphan(caller, run, true)
    }

    fn recover_owned_orphan(
        &self,
        caller: &CallerContext,
        run: Run,
        resume_queued: bool,
    ) -> ApiResult<Run> {
        if run.status.is_terminal() {
            self.settle_communication(&run)?;
            return Ok(run);
        }
        if lock(&self.execution).active.contains_key(&run.id) {
            return Ok(run);
        }
        let _recovery = lock(&self.recovery);
        if lock(&self.execution).active.contains_key(&run.id) {
            return self
                .repository
                .recoverable_run(caller, &run.id)?
                .map(|(current, _)| current)
                .ok_or_else(|| missing_run(caller));
        }
        let Some((current, execution)) = self.repository.recoverable_run(caller, &run.id)? else {
            return Err(missing_run(caller));
        };
        if current.status.is_terminal() {
            self.settle_communication(&current)?;
            return Ok(current);
        }
        let recovered = recovered_caller(&execution, &current.id, caller)?;
        let recovery_span = self.telemetry.recovery_span(&current.id);
        let _recovery_span = recovery_span.enter();
        self.telemetry.recovery_started(&current.id, current.status);
        match current.status {
            RunStatus::Queued
                if !resume_queued || self.is_pending_host_wake(caller, &execution.request)? =>
            {
                let writer = RunWriter::new(
                    Arc::clone(&self.repository),
                    Arc::clone(&self.feeds),
                    recovered.clone(),
                    &current,
                );
                writer.append(RunUpdateKind::Failure {
                    status: RunStatus::Interrupted,
                    failure: crate::run_failures::generic_failure(
                        "runtime.interrupted",
                        "the local worker stopped before the Always On wake began",
                        OutcomeCertainty::Known,
                    ),
                })?;
                self.current_recovered(&recovered, &current.id, caller)
            }
            RunStatus::Queued => {
                let create_session = execution.request.session_id.is_none();
                let pending_caller = recovered.clone();
                match self.ensure_execution_started(
                    recovered,
                    current.clone(),
                    execution.request,
                    create_session,
                ) {
                    StartDecision::Started(pending) => {
                        self.spawn_execution(*pending, ExecutionSource::Recovered)
                    }
                    StartDecision::AlreadyStarted => {}
                    StartDecision::Limited => {
                        self.enqueue_pending_recovery(pending_caller, &current.id)
                            .map_err(|AdmissionLimitReached| capacity_error(caller))?;
                    }
                }
                Ok(current)
            }
            RunStatus::Waiting => {
                let writer = RunWriter::new(
                    Arc::clone(&self.repository),
                    Arc::clone(&self.feeds),
                    recovered.clone(),
                    &current,
                );
                if let Some(mut interaction) = current.pending_interaction.clone() {
                    interaction.status = InteractionStatus::Cancelled;
                    writer.append(RunUpdateKind::Interaction { interaction })?;
                }
                writer.append(interrupted_failure())?;
                self.current_recovered(&recovered, &current.id, caller)
            }
            RunStatus::Cancelling if current.started_at.is_none() => {
                let writer = RunWriter::new(
                    Arc::clone(&self.repository),
                    Arc::clone(&self.feeds),
                    recovered.clone(),
                    &current,
                );
                writer.append(cancelled_before_start())?;
                self.current_recovered(&recovered, &current.id, caller)
            }
            RunStatus::Running | RunStatus::Cancelling => {
                let writer = RunWriter::new(
                    Arc::clone(&self.repository),
                    Arc::clone(&self.feeds),
                    recovered.clone(),
                    &current,
                );
                writer.append(unknown_outcome_failure())?;
                self.current_recovered(&recovered, &current.id, caller)
            }
            RunStatus::Completed
            | RunStatus::Failed
            | RunStatus::Cancelled
            | RunStatus::Interrupted
            | RunStatus::OutcomeUnknown => Ok(current),
        }
    }

    fn is_pending_host_wake(
        &self,
        caller: &CallerContext,
        request: &CreateRunRequest,
    ) -> ApiResult<bool> {
        let key = request.idempotency_key.as_str();
        if caller.principal().kind() != colossus_api::ApplicationKind::Sidecar
            || !key.starts_with("always-on-")
        {
            return Ok(false);
        }
        self.runtime
            .matches_pending_always_on_wake(&caller.actor(), request.session_id.as_deref(), key)
            .map_err(|_| recovery_invariant(caller))
    }

    fn current_recovered(
        &self,
        recovered: &CallerContext,
        run_id: &str,
        external: &CallerContext,
    ) -> ApiResult<Run> {
        let current = self
            .repository
            .recoverable_run(recovered, run_id)?
            .map(|(run, _)| run)
            .ok_or_else(|| missing_run(external))?;
        self.settle_communication(&current)?;
        Ok(current)
    }

    fn settle_communication(&self, run: &Run) -> ApiResult<()> {
        use colossus_contracts::AgentMessageFailure as Reason;
        let reason = match run.status {
            RunStatus::Completed => Reason::Completed,
            RunStatus::Cancelled => Reason::Cancelled,
            RunStatus::Interrupted | RunStatus::OutcomeUnknown => Reason::Interrupted,
            RunStatus::Failed => Reason::Failed,
            _ => return Ok(()),
        };
        colossus_ports::AgentInbox::close_run(
            self.runtime.communication().as_ref(),
            &run.id,
            reason,
        )
        .map_err(|error| {
            ApiError::from_store(
                &error,
                &RequestId::new(run.id.clone()).expect("validated run identifier"),
            )
        })
    }

    fn cancel_orphan(&self, caller: &CallerContext, request: &CancelRunRequest) -> ApiResult<Run> {
        let _recovery = lock(&self.recovery);
        let active_run = lock(&self.execution).active.get(&request.run_id).cloned();
        if let Some(active_run) = active_run {
            let run = active_run
                .writer
                .request_cancellation(caller, &request.idempotency_key)?;
            active_run.control.cancel();
            self.interactions.cancel_run(&request.run_id);
            return Ok(run);
        }
        let Some((before, execution)) = self.repository.recoverable_run(caller, &request.run_id)?
        else {
            return Err(missing_run(caller));
        };
        let result = self.repository.request_cancellation(
            caller,
            &request.run_id,
            &request.idempotency_key,
        )?;
        self.feeds.publish(
            &request.run_id,
            result.value.last_sequence,
            result.value.status.is_terminal(),
        );
        if result.value.status.is_terminal() {
            self.settle_communication(&result.value)?;
            return Ok(result.value);
        }
        let recovered = recovered_caller(&execution, &request.run_id, caller)?;
        let writer = RunWriter::new(
            Arc::clone(&self.repository),
            Arc::clone(&self.feeds),
            recovered.clone(),
            &result.value,
        );
        match before.status {
            RunStatus::Queued => {
                writer.append(cancelled_before_start())?;
            }
            RunStatus::Waiting => {
                writer.append(interrupted_failure())?;
            }
            RunStatus::Running | RunStatus::Cancelling => {
                writer.append(unknown_outcome_failure())?;
            }
            RunStatus::Completed
            | RunStatus::Failed
            | RunStatus::Cancelled
            | RunStatus::Interrupted
            | RunStatus::OutcomeUnknown => {}
        }
        self.current_recovered(&recovered, &request.run_id, caller)
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute(
        &self,
        caller: CallerContext,
        run: Run,
        request: CreateRunRequest,
        create_session: bool,
        control: RunControl,
        writer: Arc<RunWriter>,
        panic_after_start: bool,
        fail_terminal_append: bool,
    ) -> bool {
        let was_cancelled_before_start = control.is_cancelled()
            || match writer.current_execution_run() {
                Ok(Some(current)) => {
                    current.status == RunStatus::Cancelling && current.started_at.is_none()
                }
                Ok(None) | Err(_) => return false,
            };
        if was_cancelled_before_start {
            return writer.append(cancelled_before_start()).is_ok();
        }
        let create_session = if request.branch.is_some() {
            let source = match self.branch_source_session(&caller, &request) {
                Ok(Some(value)) => value,
                Ok(None) => return false,
                Err(error) => {
                    let _ = writer.append(RunUpdateKind::Failure {
                        status: RunStatus::Failed,
                        failure: RunFailure {
                            code: "branch.context_unavailable".into(),
                            message: error.message,
                            outcome: OutcomeCertainty::Known,
                            recoverable: false,
                            http_status: None,
                            retry_after_ms: None,
                        },
                    });
                    return true;
                }
            };
            if self
                .runtime
                .ensure_session_branch(
                    &source.session_id,
                    source.source_message_count,
                    source.context_mode,
                    &run.session_id,
                    &run.id,
                    caller.actor(),
                )
                .is_err()
            {
                let _ = writer.append(RunUpdateKind::Failure {
                    status: RunStatus::Failed,
                    failure: RunFailure {
                        code: "branch.context_unavailable".into(),
                        message: "the Aside context could not be prepared".into(),
                        outcome: OutcomeCertainty::Known,
                        recoverable: false,
                        http_status: None,
                        retry_after_ms: None,
                    },
                });
                return true;
            }
            false
        } else {
            create_session
        };
        if writer
            .append(RunUpdateKind::State {
                status: RunStatus::Running,
            })
            .is_err()
        {
            return match writer.current_execution_run() {
                Ok(Some(current))
                    if current.status == RunStatus::Cancelling && current.started_at.is_none() =>
                {
                    writer.append(cancelled_before_start()).is_ok()
                }
                _ => false,
            };
        }
        if panic_after_start {
            panic!("injected public execution panic after durable start");
        }
        let prompt = match self.rendered_input(&caller, &request).await {
            Ok(prompt) => prompt,
            Err(error) => {
                let _ = writer.append(RunUpdateKind::Failure {
                    status: RunStatus::Failed,
                    failure: RunFailure {
                        code: "artifact.input_unavailable".into(),
                        message: error.message,
                        outcome: OutcomeCertainty::Known,
                        recoverable: false,
                        http_status: None,
                        retry_after_ms: None,
                    },
                });
                return true;
            }
        };
        let max_turns = if request.max_turns == 0 {
            None
        } else {
            u16::try_from(request.max_turns).ok()
        };
        let allowed_tools = caller
            .principal()
            .allowed_tools()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        if request.mode == RunMode::Research {
            if create_session
                && self
                    .runtime
                    .create_application_session(&run.session_id, Some(&run.title), caller.actor())
                    .is_err()
            {
                let _ = writer.append(invariant_failure());
                return true;
            }
            if self
                .runtime
                .append_application_message(
                    &run.session_id,
                    &run.id,
                    colossus_contracts::ModelMessage {
                        agent_message_origin: None,
                        role: colossus_contracts::ModelMessageRole::User,
                        content: prompt.clone(),
                        tool_call_id: None,
                        tool_calls: Vec::new(),
                    },
                    caller.actor(),
                )
                .is_err()
            {
                let _ = writer.append(invariant_failure());
                return true;
            }
            let depth = match request
                .research_depth
                .unwrap_or(PublicResearchDepth::Standard)
            {
                PublicResearchDepth::Quick => ResearchDepth::Quick,
                PublicResearchDepth::Standard => ResearchDepth::Standard,
                PublicResearchDepth::Deep => ResearchDepth::Deep,
            };
            let source_kinds = request
                .research_sources
                .iter()
                .map(|kind| match kind {
                    PublicResearchSourceKind::Repo => ResearchSourceKind::Repo,
                    PublicResearchSourceKind::Web => ResearchSourceKind::Web,
                    PublicResearchSourceKind::Mcp => ResearchSourceKind::Mcp,
                })
                .collect();
            let execution = Box::pin(self.runtime.run_research_as(
                &run.session_id,
                prompt.as_text().unwrap_or_default(),
                depth,
                source_kinds,
                ResearchRunContext {
                    tool_interface: request.tool_interface,
                    actor: caller.actor(),
                    allowed_tools,
                    message_run_id: Some(run.id.clone()),
                },
            ));
            let kind = match self
                .interactions
                .scope(
                    Arc::clone(&writer),
                    self.runtime.with_plugin_skills(
                        &request.skill_ids,
                        self.runtime.with_model_selection(
                            colossus_contracts::WorkflowAgentOptions {
                                model_profile: request.model_profile.clone(),
                                tool_interface: request.tool_interface,
                                reasoning_effort: request.reasoning_effort,
                            },
                            execution,
                        ),
                    ),
                )
                .await
            {
                Ok(_research) if control.is_cancelled() => RunUpdateKind::Cancellation {
                    cancellation: RunCancellation {
                        turn: 0,
                        message:
                            "Research was cancelled after the active evidence operation completed."
                                .into(),
                        plan_id: None,
                        plan_revision: None,
                        plan_status: None,
                        goal_id: None,
                    },
                },
                Ok(research) => {
                    for progress in &research.progress {
                        let phase = format!("{:?}", progress.phase).to_ascii_lowercase();
                        let status = format!("{:?}", progress.status).to_ascii_lowercase();
                        let _ = writer.append(RunUpdateKind::Notice {
                            notice: colossus_api::RunNotice {
                                reason: format!("research.{phase}.{status}"),
                                message: progress.message.clone(),
                            },
                        });
                    }
                    research_result(research)
                }
                Err(error) => runtime_failure(&error),
            };
            return writer.append(kind).is_ok();
        }
        if request.mode == RunMode::Goal {
            if create_session
                && self
                    .runtime
                    .create_application_session(&run.session_id, Some(&run.title), caller.actor())
                    .is_err()
            {
                let _ = writer.append(invariant_failure());
                return true;
            }
            let mut observer = PublicRunObserver {
                writer: Arc::clone(&writer),
                accepts_related_run_events: true,
                output: Default::default(),
                tool_contexts: Default::default(),
            };
            let objective = request
                .input
                .iter()
                .filter_map(|part| {
                    if let ContentPart::Text { text } = part {
                        Some(text.as_str())
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            let execution = self.runtime.run_public_goal_stream_controlled(
                &run.role,
                &self.instructions,
                &objective,
                &run.session_id,
                request.goal_max_iterations as u16,
                max_turns,
                &request.skill_ids,
                &allowed_tools,
                caller.actor(),
                request.end_user_id.as_deref(),
                caller.remote_trace_context(),
                &mut observer,
                &control,
            );
            let kind = match self
                .interactions
                .scope(
                    Arc::clone(&writer),
                    self.runtime.with_plugin_skills(
                        &request.skill_ids,
                        self.runtime.with_model_selection(
                            colossus_contracts::WorkflowAgentOptions {
                                model_profile: request.model_profile.clone(),
                                tool_interface: request.tool_interface,
                                reasoning_effort: request.reasoning_effort,
                            },
                            execution,
                        ),
                    ),
                )
                .await
            {
                Ok(outcome) => public_standalone_goal(outcome),
                Err(error) => runtime_failure(&error),
            };
            return !fail_terminal_append && writer.append(kind).is_ok();
        }
        let selection = match self.plan_selection(&caller, &request) {
            Ok(selection) => selection,
            Err(error) => {
                let _ = writer.append(plan_selection_failure(error));
                return true;
            }
        };
        let accepts_related_run_events = matches!(
            request.plan_action.as_ref(),
            Some(PlanRunAction::Execute {
                strategy: PublicPlanExecutionStrategy::Goal { .. },
                ..
            })
        );
        let mut observer = PublicRunObserver {
            writer: Arc::clone(&writer),
            accepts_related_run_events,
            output: Default::default(),
            tool_contexts: Default::default(),
        };
        let kind = match request.plan_action.as_ref() {
            Some(PlanRunAction::Execute { strategy, .. }) => {
                let Some(selection) = selection else {
                    let _ = writer.append(invariant_failure());
                    return true;
                };
                let strategy = match strategy {
                    PublicPlanExecutionStrategy::Direct => PlanExecutionStrategy::Direct,
                    PublicPlanExecutionStrategy::Goal { max_iterations } => {
                        PlanExecutionStrategy::Goal {
                            max_iterations: *max_iterations,
                        }
                    }
                };
                let execution = Box::pin(
                    self.runtime
                        .approve_and_execute_public_plan_stream_controlled(
                            &run.role,
                            &run.session_id,
                            &selection.plan.id,
                            selection.plan.revision,
                            strategy,
                            max_turns,
                            &run.id,
                            request.end_user_id.as_deref(),
                            caller.remote_trace_context(),
                            &mut observer,
                            &control,
                        ),
                );
                match self
                    .interactions
                    .scope(
                        Arc::clone(&writer),
                        self.runtime.with_plugin_skills(
                            &request.skill_ids,
                            self.runtime.with_model_selection(
                                colossus_contracts::WorkflowAgentOptions {
                                    model_profile: request.model_profile.clone(),
                                    tool_interface: request.tool_interface,
                                    reasoning_effort: request.reasoning_effort,
                                },
                                execution,
                            ),
                        ),
                    )
                    .await
                {
                    Ok(outcome) => public_plan_execution(outcome),
                    Err(error) => runtime_failure(&error),
                }
            }
            action => {
                let mode = match (action, selection) {
                    (Some(PlanRunAction::Revise { .. }), Some(PlanSelection { plan })) => {
                        AgentRunMode::Plan(PlanDraftTarget::Update {
                            plan_id: plan.id,
                            revision: plan.revision,
                        })
                    }
                    (None, None) if request.mode == RunMode::Plan => {
                        AgentRunMode::Plan(PlanDraftTarget::Create)
                    }
                    (None, None) => AgentRunMode::Execute,
                    _ => {
                        let _ = writer.append(invariant_failure());
                        return true;
                    }
                };
                let execution = Box::pin(
                    self.runtime
                        .run_public_model_with_mode_and_skills_stream_controlled_content(
                            &run.role,
                            &self.instructions,
                            &prompt,
                            max_turns,
                            &run.id,
                            &run.session_id,
                            create_session,
                            &request.skill_ids,
                            &allowed_tools,
                            mode,
                            request.end_user_id.as_deref(),
                            caller.remote_trace_context(),
                            caller.actor(),
                            &mut observer,
                            &control,
                        ),
                );
                match self
                    .interactions
                    .scope(
                        Arc::clone(&writer),
                        self.runtime.with_plugin_skills(
                            &request.skill_ids,
                            self.runtime.with_model_selection(
                                colossus_contracts::WorkflowAgentOptions {
                                    model_profile: request.model_profile.clone(),
                                    tool_interface: request.tool_interface,
                                    reasoning_effort: request.reasoning_effort,
                                },
                                execution,
                            ),
                        ),
                    )
                    .await
                {
                    Ok(AgentRunOutcome::Completed { result }) => public_result(result),
                    Ok(AgentRunOutcome::Cancelled { result }) => public_cancellation(result),
                    Err(error) => runtime_failure(&error),
                }
            }
        };
        if fail_terminal_append {
            return false;
        }
        writer.append(kind).is_ok()
    }

    /// Cooperatively stop active public runs and unblock their interactions.
    pub fn request_shutdown(&self) {
        self.runtime.stop_process_sessions();
        let active = lock(&self.execution)
            .active
            .iter()
            .map(|(run_id, run)| (run_id.clone(), run.clone()))
            .collect::<Vec<_>>();
        for (run_id, run) in active {
            run.control.cancel();
            self.interactions.cancel_run(&run_id);
        }
    }

    /// Trusted host lifecycle fact, independent of public listing quotas.
    ///
    /// This covers process-owned executions and queued recoveries. Hosts must also
    /// fence their durable external command queues and unresolved outcomes before
    /// replacing a runtime or its configuration. It grants no run access or control.
    pub fn has_pending_executions(&self) -> bool {
        !lock(&self.execution).active.is_empty() || !lock(&self.pending_recoveries).is_empty()
    }

    /// Cancel active runs and wait boundedly for their terminal durable updates.
    pub async fn shutdown_and_wait(&self, timeout: std::time::Duration) -> bool {
        self.request_shutdown();
        tokio::time::timeout(timeout, async {
            self.runtime.drain_process_sessions().await;
            loop {
                let notified = self.active_changed.notified();
                if lock(&self.execution).active.is_empty() {
                    return;
                }
                notified.await;
            }
        })
        .await
        .is_ok()
    }
}

#[async_trait]
impl AgentRunApi for RuntimeAgentRunApi {
    fn supports_thread_summaries(&self) -> bool {
        self.repository.supports_thread_summaries()
    }

    async fn list_threads(
        &self,
        caller: &CallerContext,
        request: colossus_api::ListThreadsRequest,
    ) -> ApiResult<colossus_api::ListThreadsResponse> {
        caller.require_scope(scopes::RUNS_READ)?;
        request
            .validate()
            .map_err(|error| error.with_correlation_id(caller.request_id().clone()))?;
        let permit = self
            .thread_lists
            .acquire(caller.principal().application_id())
            .map_err(|AdmissionLimitReached| capacity_error(caller))?;
        let repository = Arc::clone(&self.repository);
        let runtime = Arc::clone(&self.runtime);
        let owner = caller.clone();
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let result = repository.list_threads(&owner, &request);
            if result
                .as_ref()
                .is_err_and(|error| error.reason == ApiErrorReason::ThreadIndexRebuilding)
            {
                runtime.schedule_thread_catalog_catch_up();
            }
            result
        })
        .await
        .map_err(|_| {
            ApiError::from_store(
                &StoreError::Adapter("thread listing task was interrupted".into()),
                caller.request_id(),
            )
        })?
    }

    fn supports_session_transcript(&self) -> bool {
        true
    }

    async fn read_session_transcript(
        &self,
        caller: &CallerContext,
        request: colossus_api::ReadSessionTranscriptRequest,
    ) -> ApiResult<colossus_api::TranscriptPage> {
        self.transcript_page(caller, request).await
    }

    fn supports_code_mode(&self) -> bool {
        self.runtime.code_mode_available()
            && self
                .runtime
                .allowed_tool_interfaces()
                .iter()
                .any(|value| *value != colossus_contracts::ToolInterface::Direct)
    }

    fn workspace_capabilities(&self, caller: &CallerContext) -> Vec<&'static str> {
        let principal = caller.principal();
        if !principal.has_scope(colossus_api::scopes::RUNS_EXECUTE)
            || principal.allowed_roles().next().is_none()
        {
            return Vec::new();
        }
        self.runtime
            .workspace_capabilities(|name| principal.allows_tool(name))
    }

    fn tool_interface_profiles(
        &self,
        caller: &CallerContext,
    ) -> Vec<colossus_api::ToolInterfaceProfile> {
        if !caller
            .principal()
            .has_scope(colossus_api::scopes::RUNS_EXECUTE)
        {
            return Vec::new();
        }
        let principal = caller.principal();
        let mut roles: Vec<_> = principal.allowed_roles().take(64).collect();
        // Research executes under an internal role even when the caller can
        // submit runs only as primary. Report its profile to eligible callers.
        if !roles.is_empty()
            && !roles.contains(&"research_worker")
            && ["filesystem.search", "web.search", "mcp.call"]
                .iter()
                .any(|tool| principal.allows_tool(tool))
        {
            roles.truncate(63);
            roles.push("research_worker");
        }
        roles
            .into_iter()
            .map(|role| {
                self.runtime
                    .tool_interface_profile(role, principal.allows_tool("code.exec"))
            })
            .collect()
    }

    fn supports_next_prompt_prediction(&self) -> bool {
        true
    }
    async fn predict_next_prompt(
        &self,
        caller: &CallerContext,
        request: colossus_api::PredictNextPromptRequest,
    ) -> ApiResult<colossus_api::NextPromptPrediction> {
        self.next_prompt_prediction(caller, request).await
    }
    fn communication(&self) -> Option<Arc<dyn colossus_api::AgentCommunicationApi>> {
        Some(Arc::new(
            crate::communication::RuntimeCommunicationApi::new(
                self.runtime.clone(),
                self.repository.clone(),
                self.lists.clone(),
                self.watches.clone(),
                self.clone(),
            ),
        ))
    }
    fn supports_runtime_policy_posture(&self) -> bool {
        true
    }
    async fn get_runtime_policy_posture(
        &self,
        caller: &CallerContext,
    ) -> ApiResult<colossus_api::RuntimePolicyPosture> {
        caller.require_scope(scopes::RUNS_READ)?;
        let _permit = self
            .lists
            .acquire(caller.principal().application_id())
            .map_err(|AdmissionLimitReached| capacity_error(caller))?;
        self.released_policy_posture(caller)
    }
    async fn set_workspace_sharing(
        &self,
        caller: &CallerContext,
        request: colossus_api::SetWorkspaceSharingRequest,
    ) -> ApiResult<colossus_api::WorkspaceSharingState> {
        self.persist_workspace_sharing(caller, request)
    }

    async fn list_visible_runs(
        &self,
        caller: &CallerContext,
        request: ListRunsRequest,
    ) -> ApiResult<colossus_api::ListVisibleRunsResponse> {
        let _permit = self
            .lists
            .acquire(caller.principal().application_id())
            .map_err(|AdmissionLimitReached| capacity_error(caller))?;
        self.discover_visible_runs(caller, request)
    }
    async fn human_terminal(
        &self,
        caller: &CallerContext,
        request: colossus_api::HumanTerminalRequest,
    ) -> ApiResult<colossus_api::HumanTerminalReply> {
        caller.require_scope(colossus_api::HUMAN_TERMINAL_SCOPE)?;
        if !request.validate() {
            return Err(ApiError::invalid(
                ApiErrorReason::InvalidArgument,
                "terminal",
                "invalid human terminal request",
            ));
        }
        match &self.human_terminals {
            Some(service) => {
                service
                    .execute(caller.principal().application_id(), request)
                    .await
            }
            None => Ok(colossus_api::HumanTerminalReply::default()),
        }
    }

    async fn list_process_sessions(
        &self,
        caller: &CallerContext,
        request: colossus_api::ListProcessSessionsRequest,
    ) -> ApiResult<colossus_api::ProcessSessionPage> {
        caller.require_scope(scopes::RUNS_READ)?;
        if request
            .after
            .as_ref()
            .is_some_and(|id| Uuid::parse_str(id).is_err())
        {
            return Err(ApiError::invalid(
                ApiErrorReason::InvalidArgument,
                "request",
                "Use a valid session UUID, wait_ms from 0 through 30000, and max_output_bytes from 16384 through 65536.",
            ));
        }
        let _permit = self
            .shell_queries
            .acquire(caller.principal().application_id())
            .map_err(|AdmissionLimitReached| capacity_error(caller))?;
        self.runtime
            .list_process_sessions(caller.actor(), request.after)
            .await
            .map_err(|_| process_session_error())
    }
    async fn read_process_session(
        &self,
        caller: &CallerContext,
        request: colossus_api::ReadProcessSessionRequest,
    ) -> ApiResult<colossus_api::ProcessSessionSnapshot> {
        caller.require_scope(scopes::RUNS_READ)?;
        if Uuid::parse_str(&request.session_id).is_err()
            || request.wait_ms > 30000
            || !(16384..=65536).contains(&request.max_output_bytes)
        {
            return Err(ApiError::invalid(
                ApiErrorReason::InvalidArgument,
                "request",
                "Use a valid session UUID, wait_ms from 0 through 30000, and max_output_bytes from 16384 through 65536.",
            ));
        }
        let _permit = self
            .shell_reads
            .acquire(caller.principal().application_id())
            .map_err(|AdmissionLimitReached| capacity_error(caller))?;
        self.runtime
            .read_process_session(
                caller.actor(),
                request.session_id,
                request.after_sequence,
                request.wait_ms,
                request.max_output_bytes as usize,
            )
            .await
            .map_err(|_| process_session_error())
    }
    async fn stop_process_session(
        &self,
        caller: &CallerContext,
        request: colossus_api::StopProcessSessionRequest,
    ) -> ApiResult<colossus_api::ProcessSessionSnapshot> {
        caller.require_scope(scopes::RUNS_CONTROL)?;
        // Stop returns a snapshot containing retained released logs.
        caller.require_scope(scopes::RUNS_READ)?;
        if Uuid::parse_str(&request.session_id).is_err() {
            return Err(ApiError::invalid(
                ApiErrorReason::InvalidArgument,
                "request",
                "Use a valid session UUID, wait_ms from 0 through 30000, and max_output_bytes from 16384 through 65536.",
            ));
        }
        let _permit = self
            .shell_controls
            .acquire(caller.principal().application_id())
            .map_err(|AdmissionLimitReached| capacity_error(caller))?;
        self.runtime
            .stop_process_session(caller.actor(), request.session_id)
            .await
            .map_err(|_| process_session_error())
    }

    async fn create_run(
        &self,
        caller: &CallerContext,
        request: CreateRunRequest,
    ) -> ApiResult<CreateRunResponse> {
        self.allocate_run(caller, request, None).await
    }

    async fn get_run(&self, caller: &CallerContext, request: GetRunRequest) -> ApiResult<Run> {
        let source = self.visible_run_caller(caller, &request.run_id)?;
        let run = self
            .repository
            .get_run(&source, &request.run_id)?
            .ok_or_else(|| {
                ApiError::not_found(
                    ApiErrorReason::RunNotFound,
                    "the requested run was not found",
                )
                .with_correlation_id(caller.request_id().clone())
            })?;
        if source.principal().application_id() == caller.principal().application_id() {
            self.recover_orphan(caller, run)
        } else {
            Ok(run)
        }
    }

    async fn list_runs(
        &self,
        caller: &CallerContext,
        request: ListRunsRequest,
    ) -> ApiResult<ListRunsResponse> {
        let _permit = self
            .lists
            .acquire(caller.principal().application_id())
            .map_err(|AdmissionLimitReached| capacity_error(caller))?;
        self.repository.list_runs(caller, &request)
    }

    async fn get_activity_statistics(
        &self,
        caller: &CallerContext,
        request: colossus_api::ActivityStatisticsRequest,
    ) -> ApiResult<colossus_api::ActivityStatistics> {
        self.activity_statistics(caller, request)
    }

    async fn list_session_activity(
        &self,
        caller: &CallerContext,
        request: ListSessionActivityRequest,
    ) -> ApiResult<ListSessionActivityResponse> {
        caller.require_scope(scopes::RUNS_READ)?;
        request
            .validate()
            .map_err(|error| error.with_correlation_id(caller.request_id().clone()))?;
        let source_caller = self.visible_run_caller(caller, &request.source_run_id)?;
        let source = self
            .repository
            .get_run(&source_caller, &request.source_run_id)?
            .ok_or_else(|| missing_run(caller))?;
        if !self.session_history_visible(caller, &source.session_id)? {
            return Err(missing_run(caller));
        }
        self.runtime
            .drain_session_activity_projection()
            .map_err(|error| activity_runtime_error(caller, error))?;
        let (head_sequence, _) = self
            .runtime
            .journal()
            .head()
            .map_err(|error| ApiError::from_store(&error, caller.request_id()))?;
        let digest = activity_query_digest(caller, &source.session_id, &request)?;
        let mut cursor = request
            .page_token
            .as_deref()
            .map(|token| decode_activity_cursor(caller, token, &digest))
            .transpose()?;
        let page_size = request.bounded_page_size();
        let mut activities = Vec::with_capacity(page_size);
        let mut scanned = 0_usize;
        let mut has_more = false;
        let mut projected_through_sequence = 0_u64;
        let mut next_cursor = cursor.clone();
        let mut response_bytes = 0_usize;
        'pages: while scanned < MAX_SESSION_ACTIVITY_SCAN && activities.len() < page_size {
            let page = self
                .runtime
                .session_activity_page(
                    &source.session_id,
                    cursor.as_deref(),
                    SESSION_ACTIVITY_READ_PAGE_SIZE,
                )
                .map_err(|error| activity_runtime_error(caller, error))?;
            projected_through_sequence = page.projected_through_sequence;
            if page.records.is_empty() {
                has_more = false;
                break;
            }
            has_more = page.has_more;
            for (index, (key, projected)) in page.records.iter().enumerate() {
                scanned = scanned.saturating_add(1);
                let activity = public_activity(projected)
                    .map_err(|error| ApiError::from_store(&error, caller.request_id()))?;
                if activity_matches(&activity, &request) {
                    let activity_bytes = session_activity_response_size(&activity);
                    if !activities.is_empty()
                        && response_bytes.saturating_add(activity_bytes)
                            > MAX_SESSION_ACTIVITY_RESPONSE_BYTES
                    {
                        has_more = true;
                        break 'pages;
                    }
                    response_bytes = response_bytes.saturating_add(activity_bytes);
                    activities.push(activity);
                    if activities.len() == page_size {
                        next_cursor = Some(key.clone());
                        has_more = index + 1 < page.records.len() || page.has_more;
                        break 'pages;
                    }
                }
                next_cursor = Some(key.clone());
                if scanned == MAX_SESSION_ACTIVITY_SCAN {
                    has_more = index + 1 < page.records.len() || page.has_more;
                    break 'pages;
                }
            }
            if !page.has_more {
                has_more = false;
                break;
            }
            cursor = page.next_key;
        }
        let next_page_token = if has_more {
            next_cursor.map(|key| encode_activity_cursor(&digest, &key))
        } else {
            None
        };
        Ok(ListSessionActivityResponse {
            activities,
            next_page_token,
            head_sequence,
            projected_through_sequence,
            caught_up: projected_through_sequence >= head_sequence,
        })
    }

    async fn watch_run(
        &self,
        caller: &CallerContext,
        request: WatchRunRequest,
    ) -> ApiResult<RunUpdateStream> {
        let source = self.visible_run_caller(caller, &request.run_id)?;
        let run = self
            .repository
            .get_run(&source, &request.run_id)?
            .ok_or_else(|| {
                ApiError::not_found(
                    ApiErrorReason::RunNotFound,
                    "the requested run was not found",
                )
                .with_correlation_id(caller.request_id().clone())
            })?;
        let shared = source.principal().application_id() != caller.principal().application_id();
        let run = if shared {
            run
        } else {
            self.recover_orphan(caller, run)?
        };
        let watch_permit = self
            .watches
            .acquire(caller.principal().application_id())
            .map_err(|AdmissionLimitReached| capacity_error(caller))?;
        let watch = watch::RunWatch {
            notifications: self.feeds.subscribe(&run.id, run.last_sequence),
            repository: Arc::clone(&self.repository),
            feeds: Arc::clone(&self.feeds),
            caller: source,
            run_id: run.id,
            cursor: request.after_sequence,
        };
        let recipient = caller.clone();
        let source_application_id = watch.caller.principal().application_id().to_owned();
        let api = self.clone();
        let (sender, receiver) = mpsc::channel(WATCH_CHANNEL_SIZE);
        tokio::spawn(async move {
            let _watch_permit = watch_permit;
            watch
                .run(sender, shared, || {
                    if shared
                        && !api
                            .workspace_share_allowed(&recipient, &source_application_id, false)
                            .unwrap_or(false)
                    {
                        Err(missing_run(&recipient))
                    } else {
                        Ok(())
                    }
                })
                .await;
        });
        Ok(Box::pin(ReceiverStream::new(receiver)))
    }

    async fn cancel_run(
        &self,
        caller: &CallerContext,
        request: CancelRunRequest,
    ) -> ApiResult<Run> {
        let active_run = lock(&self.execution).active.get(&request.run_id).cloned();
        if let Some(active_run) = active_run {
            let run = active_run
                .writer
                .request_cancellation(caller, &request.idempotency_key)?;
            active_run.control.cancel();
            self.interactions.cancel_run(&request.run_id);
            return Ok(run);
        }
        self.cancel_orphan(caller, &request)
    }

    async fn archive_thread(
        &self,
        caller: &CallerContext,
        request: ArchiveThreadRequest,
    ) -> ApiResult<ThreadLifecycle> {
        self.repository
            .archive_thread(caller, &request.run_id, &request.idempotency_key)
    }

    async fn restore_thread(
        &self,
        caller: &CallerContext,
        request: RestoreThreadRequest,
    ) -> ApiResult<ThreadLifecycle> {
        self.repository
            .restore_thread(caller, &request.run_id, &request.idempotency_key)
    }

    async fn respond_interaction(
        &self,
        caller: &CallerContext,
        request: RespondInteractionRequest,
    ) -> ApiResult<Interaction> {
        if let Some(replay) = self.repository.resolve_interaction_response(
            caller,
            &request.run_id,
            &request.interaction_id,
            &request.etag,
            &request.idempotency_key,
            &request.response,
        )? {
            let active_run = lock(&self.execution).active.get(&request.run_id).cloned();
            if let Some(active_run) = active_run {
                active_run.writer.synchronize_durable_state()?;
            }
            self.interactions.deliver(&request.run_id, &replay);
            return Ok(replay);
        }
        if !lock(&self.execution).active.contains_key(&request.run_id)
            && let Some((run, _)) = self.repository.recoverable_run(caller, &request.run_id)?
        {
            let _ = self.recover_orphan(caller, run)?;
        }
        let active_run = lock(&self.execution)
            .active
            .get(&request.run_id)
            .cloned()
            .ok_or_else(|| {
                ApiError::failed_precondition(
                    ApiErrorReason::InteractionUnavailable,
                    "the interaction is not available",
                )
                .with_correlation_id(caller.request_id().clone())
            })?;
        let interaction = active_run.writer.respond_interaction(
            caller,
            &request.interaction_id,
            &request.etag,
            &request.idempotency_key,
            request.response,
        )?;
        // The response operation succeeds once the response is durably consumed.
        // A closed runtime waiter cannot retroactively make that known write fail.
        self.interactions.deliver(&request.run_id, &interaction);
        Ok(interaction)
    }
}

struct PublicRunObserver {
    writer: Arc<RunWriter>,
    accepts_related_run_events: bool,
    output: crate::output_projection::OutputProjection,
    tool_contexts: ToolActivityContexts,
}

#[async_trait]
impl RunEventObserver for PublicRunObserver {
    async fn observe(&mut self, mut envelope: RunEventEnvelope) -> Result<(), ModelProviderError> {
        if !self.accepts_related_run_events && envelope.run_id != self.writer.run_id() {
            return Err(ModelProviderError::Failed(
                "public run event identity did not match".into(),
            ));
        }
        self.output.apply(&mut envelope.event);
        let context = ToolActivityContexts::prepare(&envelope);
        let mut update = public_child_event(envelope.event, envelope.code_cell);
        self.tool_contexts.apply(context, &mut update);
        self.writer
            .append(update)
            .map(|_| ())
            .map_err(|_| ModelProviderError::Failed("public run feed is unavailable".into()))
    }
}

fn public_child_event(
    event: RunEvent,
    lineage: Option<colossus_contracts::CodeCellLineage>,
) -> RunUpdateKind {
    let unknown = matches!(&event, RunEvent::ToolCompleted { result, .. }
        if result.exit_code != 0 && result.output == "tool.outcome_unknown");
    let mut update = public_event(event);
    if let (Some(child), RunUpdateKind::ToolActivity { activity }) = (lineage, &mut update) {
        if unknown {
            activity.state = ToolActivityState::OutcomeUnknown;
        }
        activity.parent_call_id = Some(child.outer_call_id);
        activity.child_ordinal = Some(child.ordinal);
        activity.released_images.clear();
    }
    update
}

fn public_event(event: RunEvent) -> RunUpdateKind {
    let duration = if let RunEvent::ToolCompleted {
        duration_seconds, ..
    } = &event
    {
        Some(*duration_seconds)
    } else {
        None
    };
    let mut update = match event {
        RunEvent::Provider { event } => match event {
            ProviderEvent::Retry { retry } => RunUpdateKind::ProviderRetry { retry },
            ProviderEvent::ModelDelta { text } => RunUpdateKind::OutputDelta { text },
            ProviderEvent::ReasoningSummary { summary } => {
                RunUpdateKind::ReasoningSummary { summary }
            }
            ProviderEvent::ToolCallRequested { call_id, name, .. } => RunUpdateKind::ToolActivity {
                activity: ToolActivity {
                    parent_call_id: None,
                    child_ordinal: None,
                    call_id,
                    tool_name: name,
                    state: ToolActivityState::Requested,
                    summary: "validated tool call requested".into(),
                    input: None,
                    preview: None,
                    released_images: Vec::new(),
                },
            },
            ProviderEvent::FinalOutput { .. } => RunUpdateKind::Notice {
                notice: colossus_api::RunNotice {
                    reason: "model.final_output".into(),
                    message: "the final visible output is available in the run result".into(),
                },
            },
            ProviderEvent::Usage { usage } => RunUpdateKind::Usage {
                usage: TokenUsage {
                    input_tokens: usage.input_tokens,
                    output_tokens: usage.output_tokens,
                    total_tokens: usage.total_tokens,
                    cached_input_tokens: usage.cached_input_tokens,
                    reasoning_tokens: usage.reasoning_tokens,
                },
            },
        },
        RunEvent::Phase {
            phase,
            turn,
            action,
            ..
        } => {
            let phase = match phase {
                RunPhase::Preparing => "preparing",
                RunPhase::WaitingForModel => "waiting_for_model",
                RunPhase::Responding => "responding",
                RunPhase::Cancelling => "cancelling",
                RunPhase::Cancelled => "cancelled",
                RunPhase::Completed => "completed",
            };
            let mut message = format!("run phase changed to {phase}");
            if let Some(turn) = turn {
                message.push_str(&format!(" at turn {turn}"));
            }
            if let Some(action) = action {
                message.push_str(": ");
                message.push_str(&action);
            }
            RunUpdateKind::Notice {
                notice: colossus_api::RunNotice {
                    reason: format!("run.phase.{phase}"),
                    message,
                },
            }
        }
        RunEvent::ToolStarted { turn, call, .. } => {
            let input = released_tool_input(&call);
            RunUpdateKind::ToolActivity {
                activity: ToolActivity {
                    parent_call_id: None,
                    child_ordinal: None,
                    call_id: call.call_id,
                    tool_name: call.name,
                    state: ToolActivityState::Started,
                    summary: format!("tool execution started at turn {turn}"),
                    input,
                    preview: None,
                    released_images: Vec::new(),
                },
            }
        }
        RunEvent::ToolCompleted { turn, result, .. } => {
            let preview = released_tool_preview(&result);
            let mut released_images = Vec::new();
            if result.name == "code.exec"
                && result.exit_code == 0
                && colossus_contracts::ImageViewOutput::valid_image_references(&result.images)
            {
                released_images = result.images;
            }
            RunUpdateKind::ToolActivity {
                activity: ToolActivity {
                    parent_call_id: None,
                    child_ordinal: None,
                    call_id: result.call_id,
                    tool_name: result.name,
                    state: if result.exit_code == 0 {
                        ToolActivityState::Completed
                    } else {
                        ToolActivityState::Failed
                    },
                    summary: if result.exit_code == 0 {
                        format!("tool execution completed at turn {turn}")
                    } else {
                        format!("tool execution failed at turn {turn}")
                    },
                    input: None,
                    preview,
                    released_images,
                },
            }
        }
        RunEvent::ToolCancelled { turn, call, .. } => RunUpdateKind::ToolActivity {
            activity: ToolActivity {
                parent_call_id: None,
                child_ordinal: None,
                call_id: call.call_id,
                tool_name: call.name,
                state: ToolActivityState::Cancelled,
                summary: format!("tool execution was cancelled before start at turn {turn}"),
                input: None,
                preview: None,
                released_images: Vec::new(),
            },
        },
        RunEvent::SubagentUpdated { job } => {
            let state = match job.status {
                SubagentStatus::Queued | SubagentStatus::Running => ToolActivityState::Started,
                SubagentStatus::Completed => ToolActivityState::Completed,
                SubagentStatus::Cancelled => ToolActivityState::Cancelled,
                SubagentStatus::Failed | SubagentStatus::Interrupted => ToolActivityState::Failed,
            };
            let preview = released_subagent_activity_preview(&job);
            RunUpdateKind::ToolActivity {
                activity: ToolActivity {
                    parent_call_id: None,
                    child_ordinal: None,
                    call_id: job.parent_call_id,
                    // Lifecycle updates are runtime-authored metadata, not another completion of
                    // the model-requested delegation tool. Keeping a distinct identity prevents
                    // child-controlled output from being parsed as participant metadata.
                    tool_name: SUBAGENT_ACTIVITY_TOOL.into(),
                    state,
                    summary: format!(
                        "child agent {} is {}",
                        job.id,
                        format!("{:?}", job.status).to_ascii_lowercase()
                    ),
                    input: None,
                    preview,
                    released_images: Vec::new(),
                },
            }
        }
        RunEvent::PlanWritten { plan } => RunUpdateKind::Notice {
            notice: colossus_api::RunNotice {
                reason: "plan.written".into(),
                message: format!(
                    "plan {} was persisted at revision {}",
                    plan.id, plan.revision
                ),
            },
        },
        RunEvent::Error {
            code, recoverable, ..
        } => {
            let message = released_run_error_notice(&code, recoverable).into();
            RunUpdateKind::Notice {
                notice: colossus_api::RunNotice {
                    reason: code,
                    message,
                },
            }
        }
    };
    if let RunUpdateKind::ToolActivity { activity } = &mut update
        && activity.tool_name != SUBAGENT_ACTIVITY_TOOL
    {
        let mut display = tool_activity::presentation(activity);
        if let Some(duration) = duration {
            display.add_fact("Duration", format!("{duration:.2}s"));
        }
        activity.summary = display.summary();
    }
    update
}

fn bounded_tool_activity_text(value: &str) -> Option<String> {
    if value.trim().is_empty() {
        return None;
    }
    if value.len() <= MAX_TOOL_ACTIVITY_PREVIEW_BYTES {
        return Some(value.to_owned());
    }
    let mut end = MAX_TOOL_ACTIVITY_PREVIEW_BYTES - TOOL_ACTIVITY_PREVIEW_TRUNCATION.len();
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    let mut preview = String::with_capacity(MAX_TOOL_ACTIVITY_PREVIEW_BYTES);
    preview.push_str(&value[..end]);
    preview.push_str(TOOL_ACTIVITY_PREVIEW_TRUNCATION);
    Some(preview)
}

fn released_tool_input(call: &ToolCall) -> Option<String> {
    // A tool-start event precedes command preparation and approval. Its raw shell
    // arguments (including env/stdin and model intent) are not a display contract.
    // Release prepared command details only through sanitized command_context.
    if matches!(call.name.as_str(), "shell.run" | "code.exec") {
        return None;
    }
    bounded_tool_activity_text(&colossus_presentation::tool_activity_json_preview(
        &call.arguments,
    ))
}

fn released_tool_preview(result: &ToolResult) -> Option<String> {
    if result.name == "shell.run" {
        return released_command_output(&result.output);
    }
    if result.exit_code != 0 && result.name.starts_with("computer.") {
        return released_computer_error(&result.output);
    }
    (result.exit_code == 0)
        .then(|| bounded_tool_activity_text(&result.output))
        .flatten()
}

fn released_computer_error(output: &str) -> Option<String> {
    let parsed: serde_json::Value = serde_json::from_str(output).ok()?;
    let error = parsed.get("error")?.as_object()?;
    let category = error.get("type")?.as_str()?;
    let message = match category {
        "execution_error" => {
            "Computer control could not complete this request. Check computer.status before choosing another action."
        }
        "invalid_arguments" | "validation_error" => {
            "The computer request failed validation. Check the tool's required arguments."
        }
        "unknown_tool" => {
            "This computer tool is unavailable. Check whether computer control is enabled."
        }
        "denied" => "The computer request was denied. Check its control state and permissions.",
        "outcome_unknown" => {
            "The computer action's outcome is unknown. Verify the target before retrying; do not retry automatically."
        }
        _ => return None,
    };
    let recoverable =
        error.get("recoverable")?.as_bool()? && !matches!(category, "denied" | "outcome_unknown");
    let mut display = serde_json::json!({
        "type": category,
        "message": message,
        "recoverable": recoverable,
    });
    if let Some(certainty @ ("known" | "not_executed" | "unknown")) = error
        .get("outcome_certainty")
        .and_then(serde_json::Value::as_str)
    {
        display["outcome_certainty"] = certainty.into();
    }
    if category == "execution_error" {
        // These complete messages are generated by the typed native error and
        // gateway formatters. Never classify substrings or copy driver text.
        use colossus_ports::ComputerDriverError;
        for (native, reason, guidance) in [
            (
                ComputerDriverError::Unavailable,
                "unavailable",
                "Computer control is unavailable. Check that an interactive desktop is connected and unlocked.",
            ),
            (
                ComputerDriverError::Busy,
                "busy",
                "Another computer session holds control. Check computer.status before continuing.",
            ),
            (
                ComputerDriverError::Denied,
                "native_denied",
                "Native computer control denied the request. Check computer.status and the selected target's restrictions.",
            ),
            (
                ComputerDriverError::Paused,
                "control_paused",
                "Computer control is paused. Check computer.status and wait for the user to choose Resume on the native control card.",
            ),
            (
                ComputerDriverError::TargetRestricted,
                "target_restricted",
                "The selected app is restricted. Choose an accessible ordinary-user app; elevated apps, Colossus, and its protected processes cannot be controlled.",
            ),
            (
                ComputerDriverError::FocusDenied,
                "foreground_activation_denied",
                "Windows refused to activate the selected app. Ask the user to bring it forward, then take a fresh snapshot before input.",
            ),
            (
                ComputerDriverError::ProtectedInput,
                "protected_input",
                "The selected input is protected. The user must enter this value.",
            ),
            (
                ComputerDriverError::InputHeld,
                "physical_input_held",
                "A mouse button or modifier key is held by the user. Release it, then take a fresh snapshot before input.",
            ),
            (
                ComputerDriverError::Stale,
                "target_or_observation_changed",
                "The computer target or observation changed. Check computer.status and take a fresh snapshot. If the selected window is in the background, use computer.focus with its observed window_id, then take a new snapshot before input.",
            ),
            (
                ComputerDriverError::InvalidInput,
                "invalid_input",
                "Native computer control rejected the input. Check the tool's arguments and take a fresh snapshot.",
            ),
            (
                ComputerDriverError::Failed,
                "host_failed",
                "The native computer host failed. Check computer.status before continuing.",
            ),
            (
                ComputerDriverError::UserStopped,
                "user_stopped",
                "Computer control was stopped by the user. Wait for the user to start a new run.",
            ),
        ] {
            let native_message =
                colossus_policy::GatewayError::Execution(native.to_string()).to_string();
            let released_message = error.get("message").and_then(serde_json::Value::as_str);
            if released_message == Some(native_message.as_str())
                // Existing history retains this exact pre-guidance native message.
                || (native == ComputerDriverError::Stale
                    && released_message == Some("effect failed: computer target or observation is stale"))
                || (error.get("reason").and_then(serde_json::Value::as_str) == Some(reason)
                    && released_message == Some(guidance))
            {
                display["reason"] = reason.into();
                display["message"] = guidance.into();
                if native == ComputerDriverError::UserStopped {
                    display["recoverable"] = false.into();
                }
                break;
            }
        }
    }
    Some(serde_json::json!({"error": display}).to_string())
}

fn released_command_output(output: &str) -> Option<String> {
    let parsed = serde_json::from_str(output).ok()?;
    let display = colossus_contracts::command_output_display(&parsed)?;
    let complete = display.to_string();
    if complete.len() <= MAX_TOOL_ACTIVITY_PREVIEW_BYTES {
        return Some(complete);
    }
    // Bound individual output fields before serialization: truncating the JSON
    // envelope would make a safe preview unreadable on reconnect/history replay.
    let render = |limit| {
        let mut bounded = display.clone();
        for pointer in ["/stdout", "/stderr", "/error/code", "/error/message"] {
            if let Some(value) = bounded.pointer_mut(pointer)
                && let Some(text) = value.as_str()
            {
                *value = bounded_preview_field(text, limit).into();
            }
        }
        bounded.to_string()
    };
    let mut low = 0;
    let mut high = MAX_TOOL_ACTIVITY_PREVIEW_BYTES;
    let mut best = render(0);
    while low <= high {
        let middle = low + (high - low) / 2;
        let candidate = render(middle);
        if candidate.len() <= MAX_TOOL_ACTIVITY_PREVIEW_BYTES {
            best = candidate;
            low = middle + 1;
        } else if middle == 0 {
            break;
        } else {
            high = middle - 1;
        }
    }
    Some(best)
}

fn released_subagent_activity_preview(job: &SubagentJob) -> Option<String> {
    let task = bounded_preview_field(&job.task, MAX_SUBAGENT_ACTIVITY_TASK_BYTES);
    let result = match job.status {
        SubagentStatus::Completed => job.final_output.as_str(),
        SubagentStatus::Failed | SubagentStatus::Cancelled | SubagentStatus::Interrupted => {
            job.error.as_str()
        }
        SubagentStatus::Queued | SubagentStatus::Running => "",
    };
    let render = |result_limit| {
        let result = bounded_preview_field(result, result_limit);
        let (final_output, error) = if job.status == SubagentStatus::Completed {
            (result.as_str(), "")
        } else {
            ("", result.as_str())
        };
        serde_json::to_string(&serde_json::json!({
            "kind": "subagent.lifecycle.v1",
            "job": {
                "id": job.id,
                "parent_run_id": job.parent_run_id,
                "child_session_id": job.child_session_id,
                "child_run_id": job.child_run_id,
                "role": job.role,
                "task": task,
                "status": job.status,
                "final_output": final_output,
                "error": error,
                "created_at": job.created_at,
                "updated_at": job.updated_at,
                "started_at": job.started_at,
                "completed_at": job.completed_at,
            },
        }))
        .ok()
    };

    let complete = render(result.len())?;
    if complete.len() <= MAX_TOOL_ACTIVITY_PREVIEW_BYTES {
        return Some(complete);
    }

    let mut low = 0;
    let mut high = result.len();
    let mut best = render(0).filter(|preview| preview.len() <= MAX_TOOL_ACTIVITY_PREVIEW_BYTES)?;
    while low <= high {
        let middle = low + (high - low) / 2;
        let candidate = render(middle)?;
        if candidate.len() <= MAX_TOOL_ACTIVITY_PREVIEW_BYTES {
            best = candidate;
            low = middle.saturating_add(1);
        } else if middle == 0 {
            break;
        } else {
            high = middle - 1;
        }
    }
    Some(best)
}

fn bounded_preview_field(value: &str, maximum_bytes: usize) -> String {
    if value.len() <= maximum_bytes {
        return value.to_owned();
    }
    if maximum_bytes <= TOOL_ACTIVITY_PREVIEW_TRUNCATION.len() {
        return String::new();
    }
    let mut end = maximum_bytes - TOOL_ACTIVITY_PREVIEW_TRUNCATION.len();
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{}", &value[..end], TOOL_ACTIVITY_PREVIEW_TRUNCATION)
}

fn released_run_error_notice(code: &str, recoverable: bool) -> &'static str {
    if recoverable {
        "the run encountered a recoverable error and will continue"
    } else if let Some(reason) = [
        colossus_contracts::ProviderFailureReason::ContextLimitExceeded,
        colossus_contracts::ProviderFailureReason::RequestTooLarge,
        colossus_contracts::ProviderFailureReason::OutputLimitExceeded,
        colossus_contracts::ProviderFailureReason::RateLimited,
        colossus_contracts::ProviderFailureReason::QuotaExceeded,
        colossus_contracts::ProviderFailureReason::ContentFiltered,
        colossus_contracts::ProviderFailureReason::Unavailable,
        colossus_contracts::ProviderFailureReason::Other,
    ]
    .into_iter()
    .find(|reason| reason.code() == code)
    {
        reason.message()
    } else if code == "context.token_limit_exceeded" {
        "the model request exceeds its token budget; shorten the message or reduce attachments and continue in this session"
    } else if code == "context.request_too_large" {
        "the model request exceeds its byte budget; shorten the message or reduce attachments and continue in this session"
    } else if code == "tool.denied" {
        "the requested tool was denied before execution; review policy, tool access, and approval settings"
    } else {
        "the run encountered an error and could not continue"
    }
}

fn recovered_caller(
    execution: &RunExecutionRequest,
    run_id: &str,
    external: &CallerContext,
) -> ApiResult<CallerContext> {
    let credential_id = format!("recovery-{run_id}");
    let principal = ApplicationPrincipal::authenticated(
        execution.application_id.clone(),
        credential_id,
        execution.application_kind,
        execution.scopes.clone(),
        execution.allowed_roles.clone(),
        execution.allowed_tools.clone(),
    )
    .map_err(|_| recovery_invariant(external))?;
    let request_id =
        RequestId::new(format!("recovery-{run_id}")).map_err(|_| recovery_invariant(external))?;
    Ok(CallerContext::authenticated(principal, request_id)
        .with_remote_trace_context(execution.trace_context.clone()))
}

fn supported_text_attachment(media_type: &str) -> bool {
    media_type.starts_with("text/")
        || matches!(
            media_type,
            "application/json"
                | "application/yaml"
                | "application/x-yaml"
                | "application/toml"
                | "application/xml"
        )
}

fn interrupted_failure() -> RunUpdateKind {
    RunUpdateKind::Failure {
        status: RunStatus::Interrupted,
        failure: RunFailure {
            code: "runtime.interrupted".into(),
            message: "the runtime stopped while the run was waiting for input".into(),
            outcome: OutcomeCertainty::Known,
            recoverable: true,
            http_status: None,
            retry_after_ms: None,
        },
    }
}

fn cancelled_before_start() -> RunUpdateKind {
    RunUpdateKind::Cancellation {
        cancellation: RunCancellation {
            turn: 0,
            message: "the run was cancelled before execution began".into(),
            plan_id: None,
            plan_revision: None,
            plan_status: None,
            goal_id: None,
        },
    }
}

fn public_result(result: AgentRunResult) -> RunUpdateKind {
    let (plan_id, plan_revision, plan_status) =
        result.plan.as_ref().map_or((None, None, None), |plan| {
            (
                Some(plan.id.clone()),
                Some(plan.revision),
                Some(public_plan_status(plan.status)),
            )
        });
    RunUpdateKind::Result {
        result: RunResult {
            output: result.output,
            plan_id,
            plan_revision,
            plan_status,
            goal_id: None,
            profile: result.profile,
            model_profile: result.model_profile,
            provider_profile: result.provider_profile,
            model: result.model,
            elapsed_seconds: result.elapsed_seconds,
        },
    }
}

fn research_result(result: colossus_contracts::ResearchRun) -> RunUpdateKind {
    let elapsed_seconds = result
        .completed_at
        .as_deref()
        .and_then(|completed_at| {
            let started = OffsetDateTime::parse(&result.created_at, &Rfc3339).ok()?;
            let completed = OffsetDateTime::parse(completed_at, &Rfc3339).ok()?;
            Some((completed - started).as_seconds_f64().max(0.0))
        })
        .unwrap_or(0.0);
    RunUpdateKind::Result {
        result: RunResult {
            output: result.report,
            plan_id: None,
            plan_revision: None,
            plan_status: None,
            goal_id: None,
            profile: "research".into(),
            model_profile: "research".into(),
            provider_profile: "research".into(),
            model: "research".into(),
            elapsed_seconds,
        },
    }
}

fn public_cancellation(result: AgentRunCancellation) -> RunUpdateKind {
    let (plan_id, plan_revision, plan_status) =
        result.plan.as_ref().map_or((None, None, None), |plan| {
            (
                Some(plan.id.clone()),
                Some(plan.revision),
                Some(public_plan_status(plan.status)),
            )
        });
    RunUpdateKind::Cancellation {
        cancellation: RunCancellation {
            turn: result.turn.into(),
            message: "the run was cancelled at a safe boundary".into(),
            plan_id,
            plan_revision,
            plan_status,
            goal_id: None,
        },
    }
}

fn public_plan_execution(outcome: PlanExecutionOutcome) -> RunUpdateKind {
    match outcome {
        PlanExecutionOutcome::CancelledBeforeStart { plan } => RunUpdateKind::Cancellation {
            cancellation: RunCancellation {
                turn: 0,
                message: "Plan execution was cancelled before the Plan was consumed".into(),
                plan_id: Some(plan.id),
                plan_revision: Some(plan.revision),
                plan_status: Some(public_plan_status(plan.status)),
                goal_id: None,
            },
        },
        PlanExecutionOutcome::Direct { plan, terminal } => match terminal {
            ControlledAgentTerminal::Completed { mut result } => {
                result.plan = Some(plan);
                public_result(result)
            }
            ControlledAgentTerminal::Cancelled { mut result } => {
                result.plan = Some(plan);
                public_cancellation(result)
            }
            ControlledAgentTerminal::Failed {
                message,
                outcome_unknown,
                ..
            } => plan_execution_failure(message, false, outcome_unknown),
        },
        PlanExecutionOutcome::Goal { plan, terminal } => match terminal {
            GoalRunOutcome::Completed { result } => public_goal_result(plan, result),
            GoalRunOutcome::Cancelled {
                result,
                cancellation,
            } => RunUpdateKind::Cancellation {
                cancellation: RunCancellation {
                    turn: cancellation
                        .as_ref()
                        .map_or(0, |value| u32::from(value.turn)),
                    message: "Goal execution was cancelled at a safe boundary".into(),
                    plan_id: Some(plan.id),
                    plan_revision: Some(plan.revision),
                    plan_status: Some(public_plan_status(plan.status)),
                    goal_id: Some(result.goal.id),
                },
            },
            GoalRunOutcome::Failed {
                message,
                outcome_unknown,
                result: _,
                run_id: _,
            } => plan_execution_failure(message, true, outcome_unknown),
        },
    }
}

fn public_standalone_goal(outcome: GoalRunOutcome) -> RunUpdateKind {
    match outcome {
        GoalRunOutcome::Completed { result } => {
            let mut output = result.goal.summary.clone();
            if output.trim().is_empty() {
                output = result
                    .iterations
                    .last()
                    .map_or_else(String::new, |iteration| iteration.output.clone());
            }
            if result.iteration_budget_exhausted {
                output.push_str("\n\nThe Goal iteration limit was reached. The objective remains active; this invocation has stopped.");
            }
            if result.goal.status == colossus_contracts::GoalStatus::Blocked {
                output.push_str(&format!("\n\nGoal blocked: {}", result.goal.blocked_reason));
            }
            RunUpdateKind::Result {
                result: RunResult {
                    output,
                    plan_id: None,
                    plan_revision: None,
                    plan_status: None,
                    goal_id: Some(result.goal.id),
                    profile: "goal".into(),
                    model_profile: "goal".into(),
                    provider_profile: "goal".into(),
                    model: "goal".into(),
                    elapsed_seconds: result.elapsed_seconds,
                },
            }
        }
        GoalRunOutcome::Cancelled {
            result,
            cancellation,
        } => RunUpdateKind::Cancellation {
            cancellation: RunCancellation {
                turn: cancellation
                    .as_ref()
                    .map_or(0, |value| u32::from(value.turn)),
                message: "Goal execution was cancelled at a safe boundary".into(),
                plan_id: None,
                plan_revision: None,
                plan_status: None,
                goal_id: Some(result.goal.id),
            },
        },
        GoalRunOutcome::Failed {
            message,
            outcome_unknown,
            ..
        } => RunUpdateKind::Failure {
            status: if outcome_unknown {
                RunStatus::OutcomeUnknown
            } else {
                RunStatus::Failed
            },
            failure: RunFailure {
                code: if outcome_unknown {
                    "goal.execution_outcome_unknown"
                } else {
                    "goal.execution_failed"
                }
                .into(),
                message,
                outcome: if outcome_unknown {
                    OutcomeCertainty::Unknown
                } else {
                    OutcomeCertainty::Known
                },
                recoverable: false,
                http_status: None,
                retry_after_ms: None,
            },
        },
    }
}

fn public_goal_result(plan: PlanRecord, result: GoalRunResult) -> RunUpdateKind {
    let output = if !result.goal.summary.trim().is_empty() {
        result.goal.summary.clone()
    } else if let Some(iteration) = result.iterations.last() {
        iteration.output.clone()
    } else if result.iteration_budget_exhausted {
        "Goal iteration budget ended before additional output was produced.".into()
    } else {
        "The Goal reached its current terminal state.".into()
    };
    RunUpdateKind::Result {
        result: RunResult {
            output,
            plan_id: Some(plan.id),
            plan_revision: Some(plan.revision),
            plan_status: Some(public_plan_status(plan.status)),
            goal_id: Some(result.goal.id),
            profile: "goal".into(),
            model_profile: "goal".into(),
            provider_profile: "goal".into(),
            model: "goal".into(),
            elapsed_seconds: result.elapsed_seconds,
        },
    }
}

fn public_plan_status(status: PlanStatus) -> PublicPlanStatus {
    match status {
        PlanStatus::Draft => PublicPlanStatus::Draft,
        PlanStatus::Approved => PublicPlanStatus::Approved,
        PlanStatus::Executed => PublicPlanStatus::Executed,
        PlanStatus::Discarded => PublicPlanStatus::Discarded,
    }
}

fn plan_execution_failure(
    message: String,
    recoverable_if_known: bool,
    outcome_unknown: bool,
) -> RunUpdateKind {
    RunUpdateKind::Failure {
        status: if outcome_unknown {
            RunStatus::OutcomeUnknown
        } else {
            RunStatus::Failed
        },
        failure: RunFailure {
            code: if outcome_unknown {
                "plan.execution_outcome_unknown"
            } else {
                "plan.execution_failed"
            }
            .into(),
            message,
            outcome: if outcome_unknown {
                OutcomeCertainty::Unknown
            } else {
                OutcomeCertainty::Known
            },
            recoverable: !outcome_unknown && recoverable_if_known,
            http_status: None,
            retry_after_ms: None,
        },
    }
}

fn plan_selection_failure(error: ApiError) -> RunUpdateKind {
    let code = if error.reason == ApiErrorReason::ConcurrentModification {
        "plan.concurrent_modification"
    } else {
        "plan.selection_unavailable"
    };
    RunUpdateKind::Failure {
        status: RunStatus::Failed,
        failure: RunFailure {
            code: code.into(),
            message: error.message,
            outcome: error.outcome,
            recoverable: false,
            http_status: None,
            retry_after_ms: None,
        },
    }
}

fn invariant_failure() -> RunUpdateKind {
    RunUpdateKind::Failure {
        status: RunStatus::Failed,
        failure: RunFailure {
            code: "runtime.invariant_failed".into(),
            message: "the Plan run could not be started safely".into(),
            outcome: OutcomeCertainty::Known,
            recoverable: false,
            http_status: None,
            retry_after_ms: None,
        },
    }
}

fn unknown_outcome_failure() -> RunUpdateKind {
    RunUpdateKind::Failure {
        status: RunStatus::OutcomeUnknown,
        failure: RunFailure {
            code: "runtime.outcome_unknown".into(),
            message: "the runtime stopped while an external operation may have been active".into(),
            outcome: OutcomeCertainty::Unknown,
            recoverable: false,
            http_status: None,
            retry_after_ms: None,
        },
    }
}

fn public_activity(projected: &ProjectedSessionActivity) -> Result<SessionActivity, StoreError> {
    let lane = match projected.lane.as_str() {
        "agent" => SessionActivityLane::Agent,
        "tools" => SessionActivityLane::Tools,
        "system" => SessionActivityLane::System,
        value => {
            return Err(StoreError::Verification(format!(
                "session activity lane {value} is invalid"
            )));
        }
    };
    let kind = match projected.kind.as_str() {
        "user" => SessionActivityKind::User,
        "assistant" => SessionActivityKind::Assistant,
        "tool" => SessionActivityKind::Tool,
        "system" => SessionActivityKind::System,
        value => {
            return Err(StoreError::Verification(format!(
                "session activity kind {value} is invalid"
            )));
        }
    };
    let status = projected
        .status
        .as_deref()
        .map(|value| match value {
            "requested" | "queued" => Ok(SessionActivityStatus::Requested),
            "started" | "running" => Ok(SessionActivityStatus::Running),
            "waiting" | "pending" => Ok(SessionActivityStatus::Waiting),
            "completed" | "responded" => Ok(SessionActivityStatus::Completed),
            "failed" | "denied" => Ok(SessionActivityStatus::Failed),
            "cancelled" | "expired" | "interrupted" => Ok(SessionActivityStatus::Cancelled),
            "outcome_unknown" => Ok(SessionActivityStatus::OutcomeUnknown),
            value => Err(StoreError::Verification(format!(
                "session activity status {value} is invalid"
            ))),
        })
        .transpose()?;
    let map_content =
        |content: &colossus_projection::ProjectedActivityContent| SessionActivityContent {
            format: content.format.clone(),
            value: content.value.clone(),
        };
    let mut activity = SessionActivity {
        activity_id: projected.activity_id.clone(),
        run_id: projected.run_id.clone(),
        turn: projected.turn,
        lane,
        kind,
        title: projected.title.clone(),
        summary: projected.summary.clone(),
        actor: projected.actor.clone(),
        status,
        started_at: projected.started_at.clone(),
        completed_at: projected.completed_at.clone(),
        duration_ms: projected.duration_ms,
        input: if projected.title == "shell.run" {
            None
        } else {
            projected.input.as_ref().map(map_content)
        },
        result: if projected.title == "shell.run" {
            projected.result.as_ref().and_then(|content| {
                released_command_output(&content.value).map(|value| SessionActivityContent {
                    format: "text".into(),
                    value,
                })
            })
        } else if projected.title.starts_with("computer.")
            && matches!(
                projected.status.as_deref(),
                Some("failed" | "denied" | "outcome_unknown")
            )
        {
            projected.result.as_ref().and_then(|content| {
                released_computer_error(&content.value).map(|value| SessionActivityContent {
                    format: "text".into(),
                    value,
                })
            })
        } else {
            projected.result.as_ref().map(map_content)
        },
        attributes: projected.attributes.clone(),
        source_event_types: projected.source_event_types.clone(),
        first_sequence: projected.first_sequence,
        last_sequence: projected.last_sequence,
    };
    if let Some(summary) = tool_activity::historical_summary(&activity) {
        activity.summary = summary;
    }
    Ok(activity)
}

fn activity_matches(activity: &SessionActivity, request: &ListSessionActivityRequest) -> bool {
    if !request.lanes.is_empty() && !request.lanes.contains(&activity.lane) {
        return false;
    }
    if !request.kinds.is_empty() && !request.kinds.contains(&activity.kind) {
        return false;
    }
    if !request.statuses.is_empty()
        && activity
            .status
            .is_none_or(|status| !request.statuses.contains(&status))
    {
        return false;
    }
    let query = request.query.trim().to_lowercase();
    if query.is_empty() {
        return true;
    }
    activity_search_values(activity).any(|value| value.to_lowercase().contains(&query))
}

fn activity_search_values(activity: &SessionActivity) -> impl Iterator<Item = &str> {
    [
        Some(activity.title.as_str()),
        Some(activity.summary.as_str()),
        Some(activity.actor.as_str()),
        activity
            .input
            .as_ref()
            .map(|content| content.value.as_str()),
        activity
            .result
            .as_ref()
            .map(|content| content.value.as_str()),
    ]
    .into_iter()
    .flatten()
    .chain(activity.attributes.keys().map(String::as_str))
    .chain(activity.attributes.values().map(String::as_str))
    .chain(activity.source_event_types.iter().map(String::as_str))
}

fn session_activity_response_size(activity: &SessionActivity) -> usize {
    const STRUCTURAL_OVERHEAD_BYTES: usize = 256;
    activity_search_values(activity)
        .map(str::len)
        .sum::<usize>()
        .saturating_add(activity.activity_id.len())
        .saturating_add(activity.run_id.as_deref().map_or(0, str::len))
        .saturating_add(activity.started_at.len())
        .saturating_add(activity.completed_at.as_deref().map_or(0, str::len))
        .saturating_add(STRUCTURAL_OVERHEAD_BYTES)
}

fn activity_query_digest(
    caller: &CallerContext,
    session_id: &str,
    request: &ListSessionActivityRequest,
) -> ApiResult<String> {
    let canonical = serde_json::to_vec(&(
        caller.principal().application_id(),
        session_id,
        request.query.trim().to_lowercase(),
        &request.lanes,
        &request.kinds,
        &request.statuses,
    ))
    .map_err(|_| {
        ApiError::from_store(
            &StoreError::Adapter("session activity query encoding failed".into()),
            caller.request_id(),
        )
    })?;
    Ok(hex::encode(Sha256::digest(canonical)))
}

fn encode_activity_cursor(digest: &str, key: &str) -> String {
    format!("{digest}.{}", URL_SAFE_NO_PAD.encode(key.as_bytes()))
}

fn decode_activity_cursor(
    caller: &CallerContext,
    token: &str,
    expected_digest: &str,
) -> ApiResult<String> {
    let Some((digest, encoded_key)) = token.split_once('.') else {
        return Err(invalid_activity_cursor(caller));
    };
    if digest != expected_digest {
        return Err(invalid_activity_cursor(caller));
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(encoded_key)
        .map_err(|_| invalid_activity_cursor(caller))?;
    let key = String::from_utf8(bytes).map_err(|_| invalid_activity_cursor(caller))?;
    if key.is_empty() || key.len() > 2_048 || key.contains('\0') {
        return Err(invalid_activity_cursor(caller));
    }
    Ok(key)
}

fn invalid_activity_cursor(caller: &CallerContext) -> ApiError {
    ApiError::invalid(
        ApiErrorReason::InvalidArgument,
        "page_token",
        "page_token is invalid for this session activity query",
    )
    .with_correlation_id(caller.request_id().clone())
}

fn activity_runtime_error(caller: &CallerContext, error: RuntimeError) -> ApiError {
    match error {
        RuntimeError::Store(store) => ApiError::from_store(&store, caller.request_id()),
        _ => ApiError::from_store(
            &StoreError::Adapter("session activity is temporarily unavailable".into()),
            caller.request_id(),
        ),
    }
}

fn missing_run(caller: &CallerContext) -> ApiError {
    ApiError::not_found(
        ApiErrorReason::RunNotFound,
        "the requested run was not found",
    )
    .with_correlation_id(caller.request_id().clone())
}

fn capacity_error(caller: &CallerContext) -> ApiError {
    ApiError::resource_exhausted(
        ApiErrorReason::CapacityExceeded,
        "public API admission capacity is temporarily exhausted",
    )
    .with_correlation_id(caller.request_id().clone())
}

fn recovery_invariant(caller: &CallerContext) -> ApiError {
    ApiError::from_store(
        &StoreError::Adapter("public run recovery invariant failed".into()),
        caller.request_id(),
    )
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn process_session_error() -> ApiError {
    ApiError::failed_precondition(
        ApiErrorReason::InvalidRunTransition,
        "The shell session request is invalid, unavailable, or not authorized.",
    )
}

impl RuntimeAgentRunApi {
    /// Read a trusted host wake's previously allocated run by exact owned intent.
    ///
    /// Used by the local worker to settle interrupted background dispatch.
    /// An absent allocation never causes a new run through this path.
    pub fn resolve_host_wake(
        &self,
        caller: &CallerContext,
        request: &CreateRunRequest,
    ) -> ApiResult<Option<RunStatus>> {
        caller.require_scope(scopes::RUNS_READ)?;
        let Some(run) = self.repository.resolve_create_run(caller, request)? else {
            return Ok(None);
        };
        if !self.is_pending_host_wake(caller, request)? {
            return Ok(None);
        }
        Ok(Some(self.recover_owned_orphan(caller, run, false)?.status))
    }

    pub(crate) async fn allocate_run(
        &self,
        caller: &CallerContext,
        request: CreateRunRequest,
        task_input: Option<crate::task_inputs::InitialTaskInput>,
    ) -> ApiResult<CreateRunResponse> {
        caller.require_scope(scopes::RUNS_EXECUTE)?;
        request
            .validate()
            .map_err(|error| error.with_correlation_id(caller.request_id().clone()))?;
        if let Some(replay) = self.repository.resolve_create_run(caller, &request)? {
            return Ok(CreateRunResponse {
                run: self.recover_orphan(caller, replay)?,
            });
        }
        Self::require_research_tools(caller, &request)?;
        if request.mode == RunMode::Goal {
            caller.require_tool("goal.show")?;
            caller.require_tool("goal.update")?;
        }
        let role = request
            .role
            .clone()
            .unwrap_or_else(|| self.default_role.clone());
        caller.require_role(&role)?;
        let execution_role = if request.mode == RunMode::Research {
            "research_worker"
        } else {
            &role
        };
        let interface = self
            .runtime
            .resolve_tool_interface(execution_role, request.tool_interface);
        if interface == colossus_contracts::ToolInterface::WorkspaceOnly
            && (request.mode != RunMode::Execute
                || matches!(
                    request.plan_action,
                    Some(PlanRunAction::Execute {
                        strategy: PublicPlanExecutionStrategy::Goal { .. },
                        ..
                    })
                ))
        {
            return Err(ApiError::invalid(
                ApiErrorReason::InvalidArgument,
                "tool_interface",
                "Workspace-only requires Execute mode without a Goal strategy",
            )
            .with_correlation_id(caller.request_id().clone()));
        }
        self.plan_selection(caller, &request)?;
        self.branch_source_session(caller, &request)?;
        self.rendered_input(caller, &request).await?;
        if !self.runtime.allowed_tool_interfaces().contains(&interface) {
            return Err(ApiError::failed_precondition(
                ApiErrorReason::ToolDenied,
                "the operator has disabled this tool interface",
            )
            .with_correlation_id(caller.request_id().clone()));
        }
        let code_mode = interface != colossus_contracts::ToolInterface::Direct;
        if code_mode {
            caller.require_tool("code.exec")?;
            if !self.runtime.code_mode_available() {
                return Err(ApiError::failed_precondition(
                    ApiErrorReason::InvalidRunTransition,
                    "code mode is unavailable on this runtime",
                )
                .with_correlation_id(caller.request_id().clone()));
            }
        }
        if code_mode || request.model_profile.is_some() || request.reasoning_effort.is_some() {
            let model_role = if code_mode { execution_role } else { &role };
            let route = self
                .runtime
                .model_route_with_options(
                    model_role,
                    &colossus_contracts::WorkflowAgentOptions {
                        model_profile: request.model_profile.clone(),
                        tool_interface: request.tool_interface,
                        reasoning_effort: request.reasoning_effort,
                    },
                )
                .map_err(|_| {
                    ApiError::invalid(
                        ApiErrorReason::InvalidArgument,
                        "model_profile",
                        "the requested model preferences are unavailable",
                    )
                })?;
            if code_mode && !route.capabilities.tool_calls {
                return Err(ApiError::failed_precondition(
                    ApiErrorReason::InvalidRunTransition,
                    "the selected model cannot call the code tool",
                )
                .with_correlation_id(caller.request_id().clone()));
            }
        }
        let (session_id, create_session) =
            self.session_id(caller, request.session_id.as_deref())?;
        let new_run = NewRun::from_request(Uuid::now_v7().to_string(), session_id, role, &request)
            .map_err(|error| error.with_correlation_id(caller.request_id().clone()))?
            .with_tool_interface(interface);
        let new_run = if let Some(input) = task_input {
            let message_id = input.request.message_id.clone();
            new_run
                .clone()
                .with_transaction_events(crate::task_inputs::stage_initial(
                    self.runtime.journal().as_ref(),
                    caller,
                    &new_run,
                    input,
                )?)
                .with_peer_message_id(message_id)
        } else {
            new_run
        };
        let run = match self.create_admitted(caller, &request, &new_run, create_session)? {
            CreateDecision::Fresh { run, pending } => {
                self.spawn_execution(*pending, ExecutionSource::Submitted);
                run
            }
            CreateDecision::Replay(run) => self.recover_orphan(caller, run)?,
        };
        Ok(CreateRunResponse { run })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use colossus_contracts::{
        GoalRecord, GoalStatus, PlanRecord, PlanStatus, ResearchRun, ResearchStatus,
    };

    #[test]
    fn research_result_reports_canonical_wall_time() {
        let update = research_result(ResearchRun {
            id: "research-1".into(),
            session_id: "session-1".into(),
            question: "What is Rust ownership?".into(),
            depth: ResearchDepth::Quick,
            source_kinds: vec![ResearchSourceKind::Web],
            status: ResearchStatus::Completed,
            queries: Vec::new(),
            lanes: Vec::new(),
            progress: Vec::new(),
            limitations: Vec::new(),
            report: "Report".into(),
            error: String::new(),
            created_at: "2026-08-15T17:44:00Z".into(),
            updated_at: "2026-08-15T17:44:42.250Z".into(),
            completed_at: Some("2026-08-15T17:44:42.250Z".into()),
        });
        let RunUpdateKind::Result { result } = update else {
            panic!("research must produce a result update");
        };
        assert_eq!(result.elapsed_seconds, 42.25);
    }

    fn draft_plan() -> PlanRecord {
        PlanRecord {
            id: "plan-1".into(),
            session_id: "session-1".into(),
            prompt: "Draft the change".into(),
            status: PlanStatus::Draft,
            revision: 1,
            content: "Plan".into(),
            steps: Vec::new(),
            created_at: "2026-07-29T00:00:00Z".into(),
            updated_at: "2026-07-29T00:00:00Z".into(),
            approved_at: None,
            executed_run_id: None,
        }
    }

    fn executed_plan() -> PlanRecord {
        let mut plan = draft_plan();
        plan.status = PlanStatus::Executed;
        plan.revision = 3;
        plan.approved_at = Some("2026-07-29T00:01:00Z".into());
        plan.executed_run_id = Some("run-1".into());
        plan
    }

    fn active_goal_result() -> GoalRunResult {
        GoalRunResult {
            goal: GoalRecord {
                id: "goal-1".into(),
                session_id: "session-1".into(),
                objective: "Execute the Plan".into(),
                source_plan_id: Some("plan-1".into()),
                status: GoalStatus::Active,
                summary: String::new(),
                blocked_reason: String::new(),
                iteration_budget: 3,
                iterations_completed: 1,
                created_at: "2026-07-29T00:00:00Z".into(),
                updated_at: "2026-07-29T00:01:00Z".into(),
            },
            iterations: Vec::new(),
            iteration_budget_exhausted: false,
            elapsed_seconds: 0.25,
        }
    }

    #[test]
    fn public_error_updates_do_not_release_internal_error_text() {
        let private = "password=must-not-leak /private/provider/socket";
        let update = public_event(RunEvent::Error {
            code: "provider.failed".into(),
            message: private.into(),
            recoverable: false,
            http_status: None,
            retry_after_ms: None,
            turn: Some(1),
            elapsed_seconds: 0.25,
        });
        let RunUpdateKind::Notice { notice } = update else {
            panic!("error must project to a notice");
        };
        assert_eq!(notice.reason, "provider.failed");
        assert!(!notice.message.contains(private));
        assert!(!notice.message.contains("/private/provider/socket"));
    }

    #[test]
    fn denied_public_error_updates_explain_safe_configuration_checks() {
        let update = public_event(RunEvent::Error {
            code: "tool.denied".into(),
            message: "private policy detail".into(),
            recoverable: false,
            http_status: None,
            retry_after_ms: None,
            turn: Some(1),
            elapsed_seconds: 0.25,
        });
        let RunUpdateKind::Notice { notice } = update else {
            panic!("error must project to a notice");
        };
        assert_eq!(notice.reason, "tool.denied");
        assert_eq!(
            notice.message,
            "the requested tool was denied before execution; review policy, tool access, and approval settings"
        );
        assert!(!notice.message.contains("private policy detail"));
    }

    #[test]
    fn unstarted_public_tools_are_cancelled_instead_of_failed() {
        let update = public_event(RunEvent::ToolCancelled {
            turn: 1,
            call: ToolCall {
                call_id: "call-skipped".into(),
                name: "filesystem.list".into(),
                arguments: serde_json::json!({"path": "."}),
            },
            elapsed_seconds: 0.25,
        });
        let RunUpdateKind::ToolActivity { activity } = update else {
            panic!("cancelled tool must project to tool activity");
        };
        assert_eq!(activity.state, ToolActivityState::Cancelled);
        assert_eq!(activity.tool_name, "filesystem.list");
        assert!(activity.summary.contains("List files"));
        assert!(activity.summary.contains("cancelled"));
        assert_eq!(activity.input, None);
        assert_eq!(activity.preview, None);
    }

    #[test]
    fn started_public_tool_releases_the_validated_execution_input() {
        let update = public_event(RunEvent::ToolStarted {
            turn: 1,
            call: ToolCall {
                call_id: "call-list".into(),
                name: "filesystem.list".into(),
                arguments: serde_json::json!({
                    "path": "."
                }),
            },
            elapsed_seconds: 0.25,
        });
        let RunUpdateKind::ToolActivity { activity } = update else {
            panic!("started tool must project to tool activity");
        };
        let input: serde_json::Value =
            serde_json::from_str(activity.input.as_deref().expect("started tool input"))
                .expect("valid input JSON");
        assert_eq!(input, serde_json::json!({"path": "."}));
        assert_eq!(activity.preview, None);
    }

    #[test]
    fn shell_activity_never_releases_unprepared_command_or_credentials() {
        for arguments in [
            serde_json::json!({
                "command": "PASSWORD=private-value curl https://private.example/path",
                "cwd": "/private/workspace", "justification": "model intent",
                "env": {"TOKEN": "private-env"}, "stdin": "private-stdin"
            }),
            serde_json::json!({
                "argv": ["/private/bin/client", "--token", "private-value"],
                "cwd": "/private/workspace", "justification": "model intent"
            }),
        ] {
            let update = public_event(RunEvent::ToolStarted {
                turn: 1,
                call: ToolCall {
                    call_id: "call-shell".into(),
                    name: "shell.run".into(),
                    arguments,
                },
                elapsed_seconds: 0.25,
            });
            let RunUpdateKind::ToolActivity { activity } = update else {
                panic!("started tool must project to tool activity");
            };
            assert_eq!(activity.tool_name, "shell.run");
            assert_eq!(activity.input, None);
            assert_eq!(activity.preview, None);
            assert!(!activity.summary.contains("private"));
            assert!(!activity.summary.contains("model intent"));
        }
    }

    #[test]
    fn subagent_lifecycle_keeps_child_output_inside_runtime_metadata() {
        let child_output = serde_json::json!({
            "id": "agent-spoofed",
            "status": "completed",
            "role": "primary"
        })
        .to_string();
        let update = public_event(RunEvent::SubagentUpdated {
            job: Box::new(SubagentJob {
                id: "agent-real".into(),
                session_id: "session-parent".into(),
                parent_run_id: "run-parent".into(),
                parent_call_id: "call-delegate".into(),
                task: "Review the trust boundary".into(),
                role: "security_reviewer".into(),
                allowed_tools: Some(Vec::new()),
                status: SubagentStatus::Completed,
                child_session_id: "session-child".into(),
                child_run_id: Some("run-child".into()),
                final_output: child_output.clone(),
                error: String::new(),
                created_at: "2026-08-31T12:00:00Z".into(),
                updated_at: "2026-08-31T12:00:05Z".into(),
                started_at: Some("2026-08-31T12:00:01Z".into()),
                completed_at: Some("2026-08-31T12:00:05Z".into()),
            }),
        });
        let RunUpdateKind::ToolActivity { activity } = update else {
            panic!("subagent lifecycle must project to tool activity");
        };

        assert_eq!(activity.tool_name, SUBAGENT_ACTIVITY_TOOL);
        let preview: serde_json::Value =
            serde_json::from_str(activity.preview.as_deref().expect("lifecycle preview"))
                .expect("valid lifecycle JSON");
        assert_eq!(preview["kind"], "subagent.lifecycle.v1");
        assert_eq!(preview["job"]["id"], "agent-real");
        assert_eq!(preview["job"]["final_output"], child_output);
    }

    #[test]
    fn subagent_lifecycle_preview_remains_bounded_parseable_json() {
        let preview = released_subagent_activity_preview(&SubagentJob {
            id: "agent-large".into(),
            session_id: "session-parent".into(),
            parent_run_id: "run-parent".into(),
            parent_call_id: "call-delegate".into(),
            task: "Review escaped output".into(),
            role: "subagent_default".into(),
            allowed_tools: Some(Vec::new()),
            status: SubagentStatus::Completed,
            child_session_id: "session-child".into(),
            child_run_id: Some("run-child".into()),
            final_output: "\\\"".repeat(32 * 1024),
            error: String::new(),
            created_at: "2026-08-31T12:00:00Z".into(),
            updated_at: "2026-08-31T12:00:05Z".into(),
            started_at: Some("2026-08-31T12:00:01Z".into()),
            completed_at: Some("2026-08-31T12:00:05Z".into()),
        })
        .expect("bounded lifecycle preview");

        assert!(preview.len() <= MAX_TOOL_ACTIVITY_PREVIEW_BYTES);
        let parsed: serde_json::Value = serde_json::from_str(&preview).expect("valid JSON");
        assert_eq!(parsed["job"]["id"], "agent-large");
        assert!(
            parsed["job"]["final_output"]
                .as_str()
                .expect("output")
                .ends_with("\n\u{2026} preview truncated")
        );
    }

    #[test]
    fn successful_public_preview_releases_the_bounded_tool_output() {
        let output = serde_json::json!({
            "root": ".",
            "files": [{
                "path": "src/main.rs",
                "bytes": 42,
                "extension": "rs"
            }],
            "file_count": 1,
            "extension_counts": {"rs": 1},
            "truncated": false
        })
        .to_string();
        let update = public_event(RunEvent::ToolCompleted {
            turn: 1,
            result: ToolResult {
                images: Vec::new(),
                call_id: "call-map".into(),
                name: "repo.map".into(),
                output: output.clone(),
                exit_code: 0,
            },
            duration_seconds: 0.1,
            elapsed_seconds: 0.2,
        });
        let RunUpdateKind::ToolActivity { activity } = update else {
            panic!("completed repository map must project to tool activity");
        };
        assert_eq!(activity.preview.as_deref(), Some(output.as_str()));
    }

    #[test]
    fn public_preview_truncation_is_bounded_marked_and_utf8_safe() {
        let output = serde_json::json!({"stdout": "é".repeat(MAX_TOOL_ACTIVITY_PREVIEW_BYTES),
            "resolved_argv": ["PRIVATE"], "invocation": {"command": "PRIVATE"}})
        .to_string();
        let update = public_event(RunEvent::ToolCompleted {
            turn: 1,
            result: ToolResult {
                images: Vec::new(),
                call_id: "call-shell".into(),
                name: "shell.run".into(),
                output,
                exit_code: 0,
            },
            duration_seconds: 0.1,
            elapsed_seconds: 0.2,
        });
        let RunUpdateKind::ToolActivity { activity } = update else {
            panic!("completed tool must project to tool activity");
        };
        let preview = activity.preview.expect("successful tool preview");
        assert!(preview.len() <= MAX_TOOL_ACTIVITY_PREVIEW_BYTES);
        assert!(preview.len() >= MAX_TOOL_ACTIVITY_PREVIEW_BYTES - 4);
        assert!(!preview.contains("PRIVATE"));
        let parsed: serde_json::Value = serde_json::from_str(&preview).unwrap();
        assert!(
            parsed["stdout"]
                .as_str()
                .unwrap()
                .ends_with("\n\u{2026} preview truncated")
        );
        assert_eq!(released_command_output(&preview), Some(preview.clone()));
        assert!(preview.is_char_boundary(preview.len()));
    }

    #[test]
    fn code_cell_activity_previews_only_verified_images_from_the_outer_result() {
        let image = colossus_contracts::ModelImageReference {
            artifact_id: format!("artifact-{}", "a".repeat(64)),
            file_name: "before.png".into(),
            media_type: "image/png".into(),
            size_bytes: 128,
            sha256: "b".repeat(64),
            width_pixels: 32,
            height_pixels: 24,
            detail: Default::default(),
        };
        let completion = |images, exit_code| RunEvent::ToolCompleted {
            turn: 1,
            result: ToolResult {
                call_id: "visual-cell".into(),
                name: "code.exec".into(),
                exit_code,
                output: serde_json::json!({"images":[image]}).to_string(),
                images,
            },
            duration_seconds: 0.0,
            elapsed_seconds: 0.0,
        };
        let RunUpdateKind::ToolActivity { activity } = public_event(completion(Vec::new(), 0))
        else {
            panic!("tool activity");
        };
        assert!(activity.preview.unwrap().contains("before.png"));
        assert!(activity.released_images.is_empty());

        let after = colossus_contracts::ModelImageReference {
            artifact_id: format!("artifact-{}", "c".repeat(64)),
            file_name: "after.png".into(),
            ..image.clone()
        };
        let images = vec![image.clone(), after];
        let RunUpdateKind::ToolActivity { activity } = public_event(completion(images.clone(), 0))
        else {
            panic!("tool activity");
        };
        assert_eq!(activity.released_images, images);

        let child = colossus_contracts::CodeCellLineage {
            cell_id: "cell".into(),
            outer_call_id: "outer".into(),
            ordinal: 1,
            child_tool: "code.exec".into(),
        };
        for update in [
            public_event(completion(images.clone(), 1)),
            public_child_event(completion(images, 0), Some(child)),
        ] {
            let RunUpdateKind::ToolActivity { activity } = update else {
                panic!("tool activity");
            };
            assert!(activity.released_images.is_empty());
        }
    }

    #[test]
    fn completed_and_historical_shell_activity_withhold_invocation_metadata() {
        let output = serde_json::json!({"stdout": "SAFE_OUTPUT", "stderr": "", "exit_code": 0,
            "invocation": {"command": "PRIVATE_COMMAND", "environment": {"TOKEN": "PRIVATE_ENV"}},
            "resolved_argv": ["PRIVATE_ARGV"], "cwd": "PRIVATE_PATH", "observed_origins": ["PRIVATE_URL"]}).to_string();
        let result = ToolResult {
            images: Vec::new(),
            call_id: "call".into(),
            name: "shell.run".into(),
            output: output.clone(),
            exit_code: 0,
        };
        let preview = released_tool_preview(&result).unwrap();
        let failed = ToolResult {
            images: Vec::new(),
            exit_code: 1,
            ..result.clone()
        };
        assert_eq!(released_tool_preview(&failed), Some(preview.clone()));
        assert!(preview.contains("SAFE_OUTPUT"));
        assert!(!preview.contains("PRIVATE"));
        assert_eq!(
            result.output, output,
            "model/evidence output must remain unchanged"
        );
        for historical_output in [output, preview] {
            let projected: ProjectedSessionActivity = serde_json::from_value(serde_json::json!({
                "activity_id": "activity", "session_id": "session", "run_id": "run", "turn": 1,
                "lane": "tools", "kind": "tool", "title": "shell.run", "summary": "Completed shell.run",
                "actor": "tool", "status": "completed", "started_at": "2026-09-09T00:00:00Z",
                "completed_at": null, "duration_ms": null,
                "input": {"format": "json", "value": "PRIVATE_INPUT"},
                "result": {"format": "text", "value": historical_output},
                "attributes": {}, "source_event_types": [], "first_sequence": 1, "last_sequence": 2
            })).unwrap();
            let activity = public_activity(&projected).unwrap();
            assert!(activity.input.is_none());
            let value = activity.result.unwrap().value;
            assert!(value.contains("SAFE_OUTPUT"));
            assert!(!value.contains("PRIVATE"));
        }
        for malformed in [
            "PRIVATE raw observation",
            "{\"stdout\": \"PRIVATE truncated JSON",
            "{\"invocation\":\"PRIVATE\"}",
        ] {
            assert_eq!(released_command_output(malformed), None);
        }
    }

    #[test]
    fn failed_shell_live_and_historical_previews_withhold_private_error_details() {
        for category in [
            "tool.denied",
            "tool.outcome_unknown",
            "invalid_arguments",
            "validation_error",
            "PRIVATE_CODE",
        ] {
            let output = serde_json::json!({"error": {"code": category, "message": "PRIVATE_POLICY_REASON_AND_COMMAND", "recoverable": false}}).to_string();
            let update = public_event(RunEvent::ToolCompleted {
                turn: 1,
                result: ToolResult {
                    images: Vec::new(),
                    call_id: "call".into(),
                    name: "shell.run".into(),
                    output: output.clone(),
                    exit_code: 1,
                },
                duration_seconds: 0.1,
                elapsed_seconds: 0.2,
            });
            let RunUpdateKind::ToolActivity { activity } = update else {
                panic!("tool activity expected")
            };
            let preview = activity.preview.unwrap();
            assert!(!preview.contains("PRIVATE"));
            assert!(preview.contains("message"));
            for historical_output in [output, preview] {
                let projected: ProjectedSessionActivity = serde_json::from_value(serde_json::json!({
                    "activity_id": "activity", "session_id": "session", "run_id": "run", "turn": 1,
                    "lane": "tools", "kind": "tool", "title": "shell.run", "summary": "Failed shell.run",
                    "actor": "tool", "status": "failed", "started_at": "2026-10-01T00:00:00Z",
                    "completed_at": null, "duration_ms": null, "input": null,
                    "result": {"format": "text", "value": historical_output},
                    "attributes": {}, "source_event_types": [], "first_sequence": 1, "last_sequence": 2
                })).unwrap();
                let value = public_activity(&projected).unwrap().result.unwrap().value;
                assert!(!value.contains("PRIVATE"));
            }
        }
    }

    #[test]
    fn failed_computer_activity_releases_only_categorical_live_and_historical_previews() {
        for category in [
            "execution_error",
            "invalid_arguments",
            "validation_error",
            "unknown_tool",
            "denied",
            "outcome_unknown",
        ] {
            let output = serde_json::json!({
                "error": {
                    "type": category,
                    "message": "PRIVATE_DRIVER_OR_PROVIDER_DETAIL".repeat(16_384),
                    "recoverable": true,
                    "outcome_certainty": "PRIVATE_CERTAINTY",
                    "reason": "target_or_observation_changed",
                    "private_extra": "PRIVATE_EXTRA",
                },
                "private_output": "PRIVATE_OUTPUT",
            })
            .to_string();
            let result = ToolResult {
                images: Vec::new(),
                call_id: "computer-failed".into(),
                name: "computer.press".into(),
                output: output.clone(),
                exit_code: 1,
            };
            let update = public_event(RunEvent::ToolCompleted {
                turn: 2,
                result: result.clone(),
                duration_seconds: 0.1,
                elapsed_seconds: 0.2,
            });
            let RunUpdateKind::ToolActivity { activity } = update else {
                panic!("failed computer call must produce tool activity")
            };
            assert_eq!(activity.state, ToolActivityState::Failed);
            let preview = activity.preview.expect("categorical failure preview");
            assert!(preview.len() < 512);
            assert!(!preview.contains("PRIVATE"));
            let parsed: serde_json::Value = serde_json::from_str(&preview).unwrap();
            assert_eq!(parsed["error"]["type"], category);
            assert_eq!(
                parsed["error"]["recoverable"],
                !matches!(category, "denied" | "outcome_unknown")
            );
            assert!(
                parsed["error"].get("reason").is_none(),
                "untrusted reason alone is not a native cause"
            );
            assert!(parsed["error"].get("outcome_certainty").is_none());
            assert_eq!(
                result.output, output,
                "model/evidence output stays unchanged"
            );
            for historical_output in [output, preview.clone()] {
                let projected: ProjectedSessionActivity = serde_json::from_value(serde_json::json!({
                    "activity_id": "activity", "session_id": "session", "run_id": "run", "turn": 2,
                    "lane": "tools", "kind": "tool", "title": "computer.press", "summary": "Failed computer.press",
                    "actor": "tool", "status": "failed", "started_at": "2026-10-19T00:00:00Z",
                    "completed_at": null, "duration_ms": null, "input": null,
                    "result": {"format": "text", "value": historical_output},
                    "attributes": {}, "source_event_types": [], "first_sequence": 1, "last_sequence": 2
                })).unwrap();
                assert_eq!(
                    public_activity(&projected).unwrap().result.unwrap().value,
                    preview
                );
            }
        }
    }

    #[test]
    fn computer_error_previews_classify_only_exact_native_errors() {
        use colossus_ports::ComputerDriverError;
        for (native, reason) in [
            (ComputerDriverError::Unavailable, "unavailable"),
            (ComputerDriverError::Busy, "busy"),
            (ComputerDriverError::Denied, "native_denied"),
            (ComputerDriverError::Paused, "control_paused"),
            (ComputerDriverError::TargetRestricted, "target_restricted"),
            (
                ComputerDriverError::FocusDenied,
                "foreground_activation_denied",
            ),
            (ComputerDriverError::ProtectedInput, "protected_input"),
            (ComputerDriverError::InputHeld, "physical_input_held"),
            (ComputerDriverError::Stale, "target_or_observation_changed"),
            (ComputerDriverError::InvalidInput, "invalid_input"),
            (ComputerDriverError::Failed, "host_failed"),
            (ComputerDriverError::UserStopped, "user_stopped"),
        ] {
            let output = serde_json::json!({"error": {
                "type": "execution_error", "message": format!("effect failed: {native}"),
                "recoverable": true, "private_extra": "PRIVATE_DRIVER_DETAIL",
            }})
            .to_string();
            let preview = released_computer_error(&output).unwrap();
            let parsed: serde_json::Value = serde_json::from_str(&preview).unwrap();
            assert_eq!(parsed["error"]["reason"], reason);
            assert_eq!(
                parsed["error"]["recoverable"],
                native != ComputerDriverError::UserStopped
            );
            assert!(parsed["error"].get("outcome_certainty").is_none());
            assert!(!preview.contains("PRIVATE"));
            assert_eq!(
                preview.contains("paused"),
                native == ComputerDriverError::Paused,
                "only a positive native pause receipt establishes a pause"
            );
            assert_eq!(released_computer_error(&preview), Some(preview));
        }
        let stale = ComputerDriverError::Stale;
        let current_message = format!("effect failed: {stale}");
        let output = |message: &str| {
            serde_json::json!({"error": {
                "type": "execution_error", "message": message, "recoverable": true,
            }})
            .to_string()
        };
        assert_eq!(
            released_computer_error(&output(
                "effect failed: computer target or observation is stale"
            )),
            released_computer_error(&output(&current_message)),
            "exact historical native Stale errors retain the current safe recovery guidance"
        );
        for message in [
            stale.to_string(),
            format!("{current_message} PRIVATE_SUFFIX"),
            format!("PRIVATE_PREFIX {current_message}"),
            "computer target or observation is stale".into(),
            "effect failed: computer target or observation is stale PRIVATE_SUFFIX".into(),
            "PRIVATE_PREFIX effect failed: computer target or observation is stale".into(),
        ] {
            let output = serde_json::json!({"error": {
                "type": "execution_error", "message": message, "recoverable": true,
            }})
            .to_string();
            let preview = released_computer_error(&output).unwrap();
            let parsed: serde_json::Value = serde_json::from_str(&preview).unwrap();
            assert!(parsed["error"].get("reason").is_none());
            assert!(!preview.contains("PRIVATE"));
        }
    }

    #[test]
    fn computer_error_previews_withhold_unknown_or_malformed_error_shapes() {
        for output in [
            "PRIVATE raw driver failure",
            r#"{"error":{"type":"execution_error","message":"PRIVATE"}"#,
            r#"{"error":{"type":"PRIVATE_CATEGORY","message":"PRIVATE","recoverable":true}}"#,
            r#"{"error":{"type":"execution_error","message":"PRIVATE","recoverable":"PRIVATE"}}"#,
            r#"{"error":{"type":"execution_error","message":"PRIVATE"}}"#,
        ] {
            assert_eq!(released_computer_error(output), None);
        }
        let output = serde_json::json!({"error": {
            "type": "outcome_unknown", "recoverable": false,
            "outcome_certainty": "unknown", "message": "PRIVATE_DETAIL",
        }})
        .to_string();
        let parsed: serde_json::Value =
            serde_json::from_str(&released_computer_error(&output).unwrap()).unwrap();
        assert_eq!(parsed["error"]["outcome_certainty"], "unknown");
        assert_eq!(parsed["error"]["recoverable"], false);
    }

    #[test]
    fn unsuccessful_and_empty_outputs_do_not_release_a_public_preview() {
        for result in [
            ToolResult {
                images: Vec::new(),
                call_id: "call-failed".into(),
                name: "repo.map".into(),
                output: "failed tool detail".into(),
                exit_code: 1,
            },
            ToolResult {
                images: Vec::new(),
                call_id: "call-empty".into(),
                name: "shell.run".into(),
                output: " \n ".into(),
                exit_code: 0,
            },
        ] {
            let update = public_event(RunEvent::ToolCompleted {
                turn: 1,
                result,
                duration_seconds: 0.1,
                elapsed_seconds: 0.2,
            });
            let RunUpdateKind::ToolActivity { activity } = update else {
                panic!("completed tool must project to tool activity");
            };
            assert_eq!(activity.preview, None);
        }
    }

    #[test]
    fn public_plan_cancellation_preserves_the_written_plan_identity() {
        let update = public_cancellation(AgentRunCancellation {
            run_id: "run-1".into(),
            session_id: "session-1".into(),
            turn: 2,
            plan: Some(draft_plan()),
            event_count: 7,
            elapsed_seconds: 0.25,
        });

        let RunUpdateKind::Cancellation { cancellation } = update else {
            panic!("cancellation must remain terminal");
        };
        assert_eq!(cancellation.plan_id.as_deref(), Some("plan-1"));
    }

    #[test]
    fn public_plan_result_preserves_the_written_plan_identity() {
        let update = public_result(AgentRunResult {
            run_id: "run-1".into(),
            session_id: Some("session-1".into()),
            role: "primary".into(),
            profile: "default".into(),
            model_profile: "default".into(),
            provider_profile: "provider".into(),
            model: "model".into(),
            plan: Some(draft_plan()),
            output: "Plan saved".into(),
            event_count: 7,
            elapsed_seconds: 0.25,
        });

        let RunUpdateKind::Result { result } = update else {
            panic!("result must remain terminal");
        };
        assert_eq!(result.plan_id.as_deref(), Some("plan-1"));
    }

    #[test]
    fn direct_plan_failure_preserves_unknown_outcome_certainty() {
        let update = public_plan_execution(PlanExecutionOutcome::Direct {
            plan: executed_plan(),
            terminal: ControlledAgentTerminal::Failed {
                run_id: "run-1".into(),
                message: "effect outcome is unknown".into(),
                outcome_unknown: true,
            },
        });

        let RunUpdateKind::Failure { status, failure } = update else {
            panic!("failure must remain terminal");
        };
        assert_eq!(status, RunStatus::OutcomeUnknown);
        assert_eq!(failure.outcome, OutcomeCertainty::Unknown);
        assert!(!failure.recoverable);
    }

    #[test]
    fn goal_plan_failure_preserves_unknown_outcome_certainty() {
        let update = public_plan_execution(PlanExecutionOutcome::Goal {
            plan: executed_plan(),
            terminal: GoalRunOutcome::Failed {
                result: active_goal_result(),
                run_id: Some("run-1".into()),
                message: "effect outcome is unknown".into(),
                outcome_unknown: true,
            },
        });

        let RunUpdateKind::Failure { status, failure } = update else {
            panic!("failure must remain terminal");
        };
        assert_eq!(status, RunStatus::OutcomeUnknown);
        assert_eq!(failure.outcome, OutcomeCertainty::Unknown);
        assert!(
            !failure.recoverable,
            "unknown Goal outcomes cannot be retried"
        );
    }

    #[test]
    fn public_terminal_failure_preserves_safe_provider_response_metadata() {
        for status in [500, 503] {
            let update = released_runtime_failure(&RuntimeError::Agent(
                colossus_agent::AgentError::Provider(ModelProviderError::Recoverable {
                    code: "provider.temporarily_unavailable".into(),
                    message: "private error text".into(),
                    http_status: Some(status),
                    retry_after_ms: Some(7_000),
                }),
            ));
            assert_eq!(update.code, "provider.temporarily_unavailable");
            assert_eq!(
                update.message,
                format!(
                    "provider endpoint returned HTTP {status}; retry after the endpoint reports ready"
                )
            );
            assert_eq!(update.outcome, OutcomeCertainty::Known);
            assert!(update.recoverable);
            assert_eq!(update.http_status, Some(status));
            assert_eq!(update.retry_after_ms, Some(7_000));
        }
    }

    #[test]
    fn recoverable_provider_failures_do_not_release_provider_controlled_text() {
        let private = "call_id=hidden-prompt tool=/private/provider/socket";
        let update = released_runtime_failure(&RuntimeError::Agent(
            colossus_agent::AgentError::Provider(ModelProviderError::Recoverable {
                code: "provider.invalid_tool_arguments".into(),
                message: private.into(),
                http_status: None,
                retry_after_ms: None,
            }),
        ));
        assert_eq!(update.code, "provider.invalid_tool_arguments");
        assert_eq!(
            update.message,
            "the provider returned invalid tool arguments"
        );
        assert!(!update.message.contains(private));
        assert!(!update.message.contains("hidden-prompt"));
        assert!(!update.message.contains("/private/provider/socket"));
    }

    #[test]
    fn denied_tool_failures_are_typed_without_releasing_policy_details() {
        let private = "decision=secret path=/private/workspace args=password";
        let update = released_runtime_failure(&RuntimeError::Agent(
            colossus_agent::AgentError::Tool(colossus_ports::ToolError::Denied(private.into())),
        ));
        assert_eq!(update.code, "tool.denied");
        assert_eq!(
            update.message,
            "the requested tool was denied before execution; review policy, tool access, and approval settings"
        );
        assert_eq!(update.outcome, OutcomeCertainty::Known);
        assert!(!update.recoverable);
        assert!(!update.message.contains(private));
        assert!(!update.message.contains("password"));
        assert!(!update.message.contains("/private/workspace"));
    }

    #[test]
    fn provider_http_failures_release_only_the_numeric_status() {
        let private = "HTTP 418 body=password=must-not-leak";
        let update = released_runtime_failure(&RuntimeError::Agent(
            colossus_agent::AgentError::Provider(ModelProviderError::HttpStatus {
                status: 418,
                message: private.into(),
            }),
        ));
        assert_eq!(update.code, "provider.http_status");
        assert_eq!(update.message, "provider endpoint returned HTTP 418");
        assert_eq!(update.http_status, Some(418));
        assert!(!update.message.contains("password"));
    }

    #[test]
    fn unknown_provider_outcomes_do_not_release_transport_targets() {
        let private = "error sending request for url (http://localhost:8080/chat/completions)";
        let update =
            released_runtime_failure(&RuntimeError::Agent(colossus_agent::AgentError::Provider(
                ModelProviderError::OutcomeUnknown(private.into()),
            )));
        assert_eq!(update.code, "provider.outcome_unknown");
        assert_eq!(update.outcome, OutcomeCertainty::Unknown);
        assert!(!update.recoverable);
        assert!(!update.message.contains("localhost"));
        assert!(!update.message.contains("chat/completions"));
    }

    #[test]
    fn provider_recovery_is_public_progress_without_conversation_output() {
        let retry = colossus_contracts::ProviderRetry {
            attempt: 2,
            max_retries: 5,
            http_status: 500,
            state: colossus_contracts::ProviderRetryState::Backoff,
            retry_at: Some("2026-10-03T00:00:04Z".into()),
        };
        let update = public_event(RunEvent::Provider {
            event: ProviderEvent::Retry {
                retry: retry.clone(),
            },
        });
        assert!(
            matches!(update, RunUpdateKind::ProviderRetry { retry: actual } if actual == retry)
        );
    }
}
