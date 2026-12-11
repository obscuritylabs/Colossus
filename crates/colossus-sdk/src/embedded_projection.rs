use crate::{
    ApprovalInteraction, ApprovalRisk, ArtifactPurpose, ArtifactReference, ArtifactState,
    CancelRunResponse, CreateRunRequest, CreateRunResponse, GetRunResponse, InputContentPart,
    Interaction, InteractionAnswer, InteractionContent, InteractionKind, InteractionStatus,
    ListRunsRequest, ListRunsResponse, ListSessionActivityRequest, ListSessionActivityResponse,
    MessageContentPart, MessageRole, OutcomeCertainty, PageResponse, PlanExecutionStrategy,
    PlanRunAction, PlanStatus, PromptAnswer, PromptChoice, ResearchDepth, ResearchSourceKind,
    RespondInteractionRequest, RespondInteractionResponse, Run, RunBranchContextMode,
    RunCancellation, RunFailure, RunMode, RunResult, RunStatus, RunTerminal, RunUpdate,
    RunUpdateKind, SessionActivity, SessionActivityContent, SessionActivityKind,
    SessionActivityLane, SessionActivityStatus, SessionMessage, ThreadLifecycle, TokenUsage,
    ToolActivity, ToolActivityState,
};
use colossus_api::{self as core, ApiError, ApiErrorReason, ApiResult, CallerContext};

pub(super) fn create_request(value: CreateRunRequest) -> core::CreateRunRequest {
    core::CreateRunRequest {
        tool_interface: value.tool_interface,
        model_profile: value.model_profile,
        reasoning_effort: value.reasoning_effort,
        input: value
            .input
            .into_iter()
            .map(|part| match part {
                InputContentPart::Text(text) => core::ContentPart::Text { text },
                InputContentPart::Artifact(artifact_id) => {
                    core::ContentPart::Artifact { artifact_id }
                }
            })
            .collect(),
        session_id: value.session_id,
        end_user_id: value.end_user_id,
        role: (!value.role.is_empty()).then_some(value.role),
        mode: match value.mode {
            RunMode::Execute => core::RunMode::Execute,
            RunMode::Plan => core::RunMode::Plan,
            RunMode::Research => core::RunMode::Research,
            RunMode::Goal => core::RunMode::Goal,
        },
        goal_max_iterations: value.goal_max_iterations,
        research_depth: value.research_depth.map(|depth| match depth {
            ResearchDepth::Quick => core::ResearchDepth::Quick,
            ResearchDepth::Standard => core::ResearchDepth::Standard,
            ResearchDepth::Deep => core::ResearchDepth::Deep,
        }),
        research_sources: value
            .research_sources
            .into_iter()
            .map(|kind| match kind {
                ResearchSourceKind::Repo => core::ResearchSourceKind::Repo,
                ResearchSourceKind::Web => core::ResearchSourceKind::Web,
                ResearchSourceKind::Mcp => core::ResearchSourceKind::Mcp,
            })
            .collect(),
        skill_ids: value.plugin_skill_ids,
        plan_action: value.plan_action.map(|action| match action {
            PlanRunAction::Revise {
                source_run_id,
                expected_revision,
            } => core::PlanRunAction::Revise {
                source_run_id,
                expected_revision,
            },
            PlanRunAction::Execute {
                source_run_id,
                expected_revision,
                strategy,
            } => core::PlanRunAction::Execute {
                source_run_id,
                expected_revision,
                strategy: match strategy {
                    PlanExecutionStrategy::Direct => core::PlanExecutionStrategy::Direct,
                    PlanExecutionStrategy::Goal { max_iterations } => {
                        core::PlanExecutionStrategy::Goal { max_iterations }
                    }
                },
            },
        }),
        branch: value.branch.map(|branch| core::RunBranch {
            source_run_id: branch.source_run_id,
            source_message_count: branch.source_message_count,
            context_mode: match branch.context_mode {
                RunBranchContextMode::Exact => core::RunBranchContextMode::Exact,
                RunBranchContextMode::Conversation => core::RunBranchContextMode::Conversation,
                RunBranchContextMode::SourceRunConversation => {
                    core::RunBranchContextMode::SourceRunConversation
                }
            },
        }),
        max_turns: value.max_turns,
        idempotency_key: value.idempotency_key,
    }
}

pub(super) fn create_response(value: core::CreateRunResponse) -> ApiResult<CreateRunResponse> {
    Ok(CreateRunResponse {
        run: run(value.run)?,
    })
}

pub(super) fn get_response(value: core::Run, caller: &CallerContext) -> ApiResult<GetRunResponse> {
    let pending_interactions = value
        .pending_interaction
        .as_ref()
        .map(|interaction| {
            public_interaction(interaction, &value.id, Some(&value.etag), caller)
                .map(|value| vec![value])
        })
        .transpose()?
        .unwrap_or_default();
    Ok(GetRunResponse {
        run: run(value)?,
        pending_interactions,
    })
}

pub(super) fn list_request(value: ListRunsRequest) -> core::ListRunsRequest {
    let (page_size, page_token) = value.page.map_or((0, None), |page| {
        (
            page.page_size,
            (!page.page_token.is_empty()).then_some(page.page_token),
        )
    });
    core::ListRunsRequest {
        session_id: value.session_id,
        statuses: value.statuses.into_iter().map(core_run_status).collect(),
        page_size,
        page_token,
        include_archived: value.include_archived,
    }
}

pub(super) fn list_response(value: core::ListRunsResponse) -> ApiResult<ListRunsResponse> {
    Ok(ListRunsResponse {
        runs: value
            .runs
            .into_iter()
            .map(run)
            .collect::<ApiResult<Vec<_>>>()?,
        page: Some(PageResponse {
            next_page_token: value.next_page_token.unwrap_or_default(),
        }),
    })
}

pub(super) fn activity_request(
    value: ListSessionActivityRequest,
) -> core::ListSessionActivityRequest {
    let (page_size, page_token) = value.page.map_or((0, None), |page| {
        (
            page.page_size,
            (!page.page_token.is_empty()).then_some(page.page_token),
        )
    });
    core::ListSessionActivityRequest {
        source_run_id: value.source_run_id,
        query: value.query,
        lanes: value.lanes.into_iter().map(core_activity_lane).collect(),
        kinds: value.kinds.into_iter().map(core_activity_kind).collect(),
        statuses: value
            .statuses
            .into_iter()
            .map(core_activity_status)
            .collect(),
        page_size,
        page_token,
    }
}

pub(super) fn activity_response(
    value: core::ListSessionActivityResponse,
) -> ListSessionActivityResponse {
    ListSessionActivityResponse {
        activities: value.activities.into_iter().map(activity).collect(),
        page: Some(PageResponse {
            next_page_token: value.next_page_token.unwrap_or_default(),
        }),
        head_sequence: value.head_sequence,
        projected_through_sequence: value.projected_through_sequence,
        caught_up: value.caught_up,
    }
}

fn activity(value: core::SessionActivity) -> SessionActivity {
    SessionActivity {
        activity_id: value.activity_id,
        run_id: value.run_id,
        turn: value.turn,
        lane: match value.lane {
            core::SessionActivityLane::Agent => SessionActivityLane::Agent,
            core::SessionActivityLane::Tools => SessionActivityLane::Tools,
            core::SessionActivityLane::System => SessionActivityLane::System,
        },
        kind: match value.kind {
            core::SessionActivityKind::User => SessionActivityKind::User,
            core::SessionActivityKind::Assistant => SessionActivityKind::Assistant,
            core::SessionActivityKind::Tool => SessionActivityKind::Tool,
            core::SessionActivityKind::System => SessionActivityKind::System,
        },
        title: value.title,
        summary: value.summary,
        actor: value.actor,
        status: value.status.map(|status| match status {
            core::SessionActivityStatus::Requested => SessionActivityStatus::Requested,
            core::SessionActivityStatus::Running => SessionActivityStatus::Running,
            core::SessionActivityStatus::Waiting => SessionActivityStatus::Waiting,
            core::SessionActivityStatus::Completed => SessionActivityStatus::Completed,
            core::SessionActivityStatus::Failed => SessionActivityStatus::Failed,
            core::SessionActivityStatus::Cancelled => SessionActivityStatus::Cancelled,
            core::SessionActivityStatus::OutcomeUnknown => SessionActivityStatus::OutcomeUnknown,
        }),
        started_at: value.started_at,
        completed_at: value.completed_at,
        duration_ms: value.duration_ms,
        input: value.input.map(|content| SessionActivityContent {
            format: content.format,
            value: content.value,
        }),
        result: value.result.map(|content| SessionActivityContent {
            format: content.format,
            value: content.value,
        }),
        attributes: value.attributes,
        source_event_types: value.source_event_types,
        first_sequence: value.first_sequence,
        last_sequence: value.last_sequence,
    }
}

fn core_activity_lane(value: SessionActivityLane) -> core::SessionActivityLane {
    match value {
        SessionActivityLane::Agent => core::SessionActivityLane::Agent,
        SessionActivityLane::Tools => core::SessionActivityLane::Tools,
        SessionActivityLane::System => core::SessionActivityLane::System,
    }
}

fn core_activity_kind(value: SessionActivityKind) -> core::SessionActivityKind {
    match value {
        SessionActivityKind::User => core::SessionActivityKind::User,
        SessionActivityKind::Assistant => core::SessionActivityKind::Assistant,
        SessionActivityKind::Tool => core::SessionActivityKind::Tool,
        SessionActivityKind::System => core::SessionActivityKind::System,
    }
}

fn core_activity_status(value: SessionActivityStatus) -> core::SessionActivityStatus {
    match value {
        SessionActivityStatus::Requested => core::SessionActivityStatus::Requested,
        SessionActivityStatus::Running => core::SessionActivityStatus::Running,
        SessionActivityStatus::Waiting => core::SessionActivityStatus::Waiting,
        SessionActivityStatus::Completed => core::SessionActivityStatus::Completed,
        SessionActivityStatus::Failed => core::SessionActivityStatus::Failed,
        SessionActivityStatus::Cancelled => core::SessionActivityStatus::Cancelled,
        SessionActivityStatus::OutcomeUnknown => core::SessionActivityStatus::OutcomeUnknown,
    }
}

pub(super) fn cancel_response(value: core::Run) -> ApiResult<CancelRunResponse> {
    Ok(CancelRunResponse { run: run(value)? })
}

pub(super) fn thread_lifecycle(value: core::ThreadLifecycle) -> ThreadLifecycle {
    ThreadLifecycle {
        session_id: value.session_id,
        archived: value.archived,
    }
}

pub(super) fn interaction_request(
    value: RespondInteractionRequest,
) -> ApiResult<core::RespondInteractionRequest> {
    let response = match value.response {
        InteractionAnswer::Prompt(answer) => match answer {
            PromptAnswer::Choice(choice) => {
                let selected_index = parse_choice_id(&choice.choice_id)?;
                core::InteractionResponse::Prompt {
                    answer: choice.label,
                    selected_index: Some(selected_index),
                }
            }
            PromptAnswer::FreeForm(answer) => core::InteractionResponse::Prompt {
                answer,
                selected_index: None,
            },
        },
        InteractionAnswer::Approval {
            approved,
            request_hash,
        } => core::InteractionResponse::Approval {
            approved,
            request_hash,
        },
    };
    Ok(core::RespondInteractionRequest {
        run_id: value.run_id,
        interaction_id: value.interaction_id,
        etag: value.etag,
        idempotency_key: value.idempotency_key,
        response,
    })
}

pub(super) fn interaction_response(
    value: core::Interaction,
    run_id: &str,
    caller: &CallerContext,
) -> ApiResult<RespondInteractionResponse> {
    Ok(RespondInteractionResponse {
        interaction: public_interaction(&value, run_id, None, caller)?,
    })
}

pub(super) fn run_update(
    value: core::RunUpdate,
    interaction_etag: Option<&str>,
    caller: &CallerContext,
) -> ApiResult<RunUpdate> {
    let update = match value.kind {
        core::RunUpdateKind::State { status } => RunUpdateKind::State(run_status(status)),
        core::RunUpdateKind::OutputDelta { text } => RunUpdateKind::OutputDelta(text),
        core::RunUpdateKind::ReasoningSummary { summary } => {
            RunUpdateKind::ReasoningSummary(summary)
        }
        core::RunUpdateKind::ToolActivity { activity } => {
            RunUpdateKind::ToolActivity(ToolActivity {
                parent_call_id: activity.parent_call_id,
                child_ordinal: activity.child_ordinal,
                call_id: activity.call_id,
                tool_name: activity.tool_name,
                state: match activity.state {
                    core::ToolActivityState::Requested => ToolActivityState::Requested,
                    core::ToolActivityState::WaitingApproval => ToolActivityState::WaitingApproval,
                    core::ToolActivityState::Started => ToolActivityState::Started,
                    core::ToolActivityState::Completed => ToolActivityState::Completed,
                    core::ToolActivityState::Cancelled => ToolActivityState::Cancelled,
                    core::ToolActivityState::Failed => ToolActivityState::Failed,
                    core::ToolActivityState::OutcomeUnknown => ToolActivityState::OutcomeUnknown,
                },
                summary: activity.summary,
                input: activity.input,
                preview: activity.preview,
                released_images: activity
                    .released_images
                    .into_iter()
                    .map(|image| crate::ToolActivityImage {
                        artifact_id: image.artifact_id,
                        file_name: image.file_name,
                        media_type: image.media_type,
                        size_bytes: image.size_bytes,
                        sha256: image.sha256,
                        width_pixels: image.width_pixels,
                        height_pixels: image.height_pixels,
                    })
                    .collect(),
            })
        }
        core::RunUpdateKind::Usage { usage } => RunUpdateKind::Usage(TokenUsage {
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            total_tokens: usage.total_tokens,
            cached_input_tokens: usage.cached_input_tokens,
            reasoning_tokens: usage.reasoning_tokens,
        }),
        core::RunUpdateKind::Interaction { interaction } => RunUpdateKind::Interaction(
            public_interaction(&interaction, &value.run_id, interaction_etag, caller)?,
        ),
        core::RunUpdateKind::Message { message } => {
            RunUpdateKind::Message(released_message(message))
        }
        core::RunUpdateKind::ProviderRetry { retry } => RunUpdateKind::ProviderRetry(retry),
        core::RunUpdateKind::Notice { notice } => RunUpdateKind::Notice {
            reason: notice.reason,
            message: notice.message,
        },
        core::RunUpdateKind::Result { result } => RunUpdateKind::Result(run_result(result)),
        core::RunUpdateKind::Failure { status, failure } => RunUpdateKind::Failure {
            status: run_status(status),
            failure: run_failure(failure),
        },
        core::RunUpdateKind::Cancellation { cancellation } => {
            RunUpdateKind::Cancellation(RunCancellation {
                turn: cancellation.turn,
                message: cancellation.message,
                plan_id: cancellation.plan_id,
                plan_revision: cancellation.plan_revision,
                plan_status: cancellation.plan_status.map(plan_status),
                goal_id: cancellation.goal_id,
            })
        }
    };
    Ok(RunUpdate {
        run_id: value.run_id,
        sequence: value.sequence,
        created_at: value.occurred_at,
        update,
    })
}

pub(super) fn thread_summary(value: core::ThreadSummary) -> ApiResult<crate::ThreadSummary> {
    Ok(crate::ThreadSummary {
        session_id: value.session_id,
        latest_run_id: value.latest_run_id,
        title: value.title,
        title_revision: value.title_revision,
        role: value.role,
        mode: run_mode(value.mode),
        status: run_status(value.status),
        created_at: thread_timestamp(&value.created_at)?,
        updated_at: thread_timestamp(&value.updated_at)?,
        last_sequence: value.last_sequence,
        pending_interaction_count: value.pending_interaction_count,
        etag: value.etag,
        archived: value.archived,
    })
}

fn thread_timestamp(value: &str) -> ApiResult<String> {
    value
        .parse()
        .ok()
        .and_then(crate::timestamp::format)
        .ok_or_else(projection_error)
}

fn run_mode(mode: core::RunMode) -> RunMode {
    match mode {
        core::RunMode::Execute => RunMode::Execute,
        core::RunMode::Plan => RunMode::Plan,
        core::RunMode::Research => RunMode::Research,
        core::RunMode::Goal => RunMode::Goal,
    }
}

fn run(value: core::Run) -> ApiResult<Run> {
    let terminal = match value.status {
        core::RunStatus::Completed => Some(RunTerminal::Result(run_result(
            value.result.ok_or_else(projection_error)?,
        ))),
        core::RunStatus::Failed
        | core::RunStatus::Interrupted
        | core::RunStatus::OutcomeUnknown => Some(RunTerminal::Failure(run_failure(
            value.failure.ok_or_else(projection_error)?,
        ))),
        core::RunStatus::Cancelled => {
            let cancellation = value.cancellation.ok_or_else(projection_error)?;
            Some(RunTerminal::Cancellation(RunCancellation {
                turn: cancellation.turn,
                message: cancellation.message,
                plan_id: cancellation.plan_id,
                plan_revision: cancellation.plan_revision,
                plan_status: cancellation.plan_status.map(plan_status),
                goal_id: cancellation.goal_id,
            }))
        }
        _ if value.result.is_none() && value.failure.is_none() && value.cancellation.is_none() => {
            None
        }
        _ => return Err(projection_error()),
    };
    Ok(Run {
        tool_interface: value.tool_interface,
        plugin_skill_ids: value.skill_ids,
        run_id: value.id,
        session_id: value.session_id,
        title: value.title,
        title_revision: value.title_revision,
        role: value.role,
        mode: run_mode(value.mode),
        status: run_status(value.status),
        created_at: value.created_at,
        updated_at: value.updated_at,
        started_at: value.started_at,
        finished_at: value.finished_at,
        last_sequence: value.last_sequence,
        pending_interaction_count: u32::from(value.pending_interaction.is_some()),
        terminal,
        etag: value.etag,
        archived: value.archived,
    })
}

fn run_result(value: core::RunResult) -> RunResult {
    RunResult {
        output: value.output,
        plan_id: value.plan_id,
        plan_revision: value.plan_revision,
        plan_status: value.plan_status.map(plan_status),
        goal_id: value.goal_id,
        profile: value.profile,
        model_profile: value.model_profile,
        provider_profile: value.provider_profile,
        model: value.model,
        elapsed_seconds: value.elapsed_seconds,
    }
}

fn plan_status(value: core::PlanStatus) -> PlanStatus {
    match value {
        core::PlanStatus::Draft => PlanStatus::Draft,
        core::PlanStatus::Approved => PlanStatus::Approved,
        core::PlanStatus::Executed => PlanStatus::Executed,
        core::PlanStatus::Discarded => PlanStatus::Discarded,
    }
}

fn run_failure(value: core::RunFailure) -> RunFailure {
    RunFailure {
        reason: value.code,
        message: value.message,
        outcome_certainty: match value.outcome {
            core::OutcomeCertainty::Known => OutcomeCertainty::Known,
            core::OutcomeCertainty::Unknown => OutcomeCertainty::Unknown,
        },
        recoverable: value.recoverable,
        http_status: value.http_status,
        retry_after_ms: value.retry_after_ms,
    }
}

fn run_status(value: core::RunStatus) -> RunStatus {
    match value {
        core::RunStatus::Queued => RunStatus::Queued,
        core::RunStatus::Running => RunStatus::Running,
        core::RunStatus::Waiting => RunStatus::Waiting,
        core::RunStatus::Cancelling => RunStatus::Cancelling,
        core::RunStatus::Completed => RunStatus::Completed,
        core::RunStatus::Failed => RunStatus::Failed,
        core::RunStatus::Cancelled => RunStatus::Cancelled,
        core::RunStatus::Interrupted => RunStatus::Interrupted,
        core::RunStatus::OutcomeUnknown => RunStatus::OutcomeUnknown,
    }
}

fn core_run_status(value: RunStatus) -> core::RunStatus {
    match value {
        RunStatus::Queued => core::RunStatus::Queued,
        RunStatus::Running => core::RunStatus::Running,
        RunStatus::Waiting => core::RunStatus::Waiting,
        RunStatus::Cancelling => core::RunStatus::Cancelling,
        RunStatus::Completed => core::RunStatus::Completed,
        RunStatus::Failed => core::RunStatus::Failed,
        RunStatus::Cancelled => core::RunStatus::Cancelled,
        RunStatus::Interrupted => core::RunStatus::Interrupted,
        RunStatus::OutcomeUnknown => core::RunStatus::OutcomeUnknown,
    }
}

fn public_interaction(
    value: &core::Interaction,
    run_id: &str,
    etag: Option<&str>,
    caller: &CallerContext,
) -> ApiResult<Interaction> {
    let (kind, content, response_scope) = match value.kind {
        core::InteractionKind::Prompt => (
            InteractionKind::UserPrompt,
            InteractionContent::UserPrompt(crate::UserPromptInteraction {
                question: value.prompt.clone(),
                choices: value
                    .choices
                    .iter()
                    .enumerate()
                    .map(|(index, label)| PromptChoice {
                        choice_id: format!("choice:{index}"),
                        label: label.clone(),
                    })
                    .collect(),
                allow_free_form: value.allow_free_form,
            }),
            core::scopes::PROMPTS_RESPOND,
        ),
        core::InteractionKind::Approval => {
            core::validate_public_command_context(
                value.action.as_deref(),
                value.command_context.as_ref(),
            )
            .map_err(|_| projection_error())?;
            let action = value.action.clone().ok_or_else(projection_error)?;
            let resource = value.resource.clone().ok_or_else(projection_error)?;
            core::validate_public_approval_display(&action, &resource)
                .map_err(|_| projection_error())?;
            (
                InteractionKind::Approval,
                InteractionContent::Approval(ApprovalInteraction {
                    command_context: value.command_context.clone(),
                    reason: value.prompt.clone(),
                    action,
                    resource,
                    risk: value.risk.map(|risk| match risk {
                        core::ApprovalRisk::Low => ApprovalRisk::Low,
                        core::ApprovalRisk::Medium => ApprovalRisk::Medium,
                        core::ApprovalRisk::High => ApprovalRisk::High,
                    }),
                    request_hash: value.request_hash.clone().ok_or_else(projection_error)?,
                }),
                core::scopes::APPROVALS_RESPOND,
            )
        }
    };
    let status = match value.status {
        core::InteractionStatus::Pending => InteractionStatus::Pending,
        core::InteractionStatus::Responded => InteractionStatus::Answered,
        core::InteractionStatus::Expired => InteractionStatus::Expired,
        core::InteractionStatus::Cancelled => InteractionStatus::Cancelled,
    };
    let respondable_by_caller = value.status == core::InteractionStatus::Pending
        && value.application_id == caller.principal().application_id()
        && caller.principal().has_scope(response_scope)
        && etag.is_some();
    Ok(Interaction {
        interaction_id: value.id.clone(),
        run_id: run_id.into(),
        kind,
        status,
        created_at: value.created_at.clone(),
        expires_at: value.expires_at.clone(),
        respondable_by_caller,
        etag: etag.unwrap_or_default().into(),
        content,
    })
}

fn released_message(value: core::ReleasedSessionMessage) -> SessionMessage {
    SessionMessage {
        session_id: value.session_id,
        run_id: value.run_id,
        sequence: value.sequence,
        role: match value.role {
            core::ReleasedMessageRole::User => MessageRole::User,
            core::ReleasedMessageRole::Assistant => MessageRole::Assistant,
            core::ReleasedMessageRole::Tool => MessageRole::Tool,
            core::ReleasedMessageRole::System => MessageRole::System,
        },
        content: value
            .content
            .into_iter()
            .map(|part| match part {
                core::ReleasedContentPart::Text { text } => MessageContentPart::Text(text),
                core::ReleasedContentPart::Artifact { artifact } => {
                    MessageContentPart::Artifact(ArtifactReference {
                        artifact_id: artifact.artifact_id,
                        file_name: artifact.file_name,
                        media_type: artifact.media_type,
                        size_bytes: artifact.size_bytes,
                        sha256: artifact.sha256,
                        purpose: match artifact.purpose {
                            core::ReleasedArtifactPurpose::RunInput => ArtifactPurpose::RunInput,
                            core::ReleasedArtifactPurpose::RunOutput => ArtifactPurpose::RunOutput,
                            core::ReleasedArtifactPurpose::Workflow => ArtifactPurpose::Workflow,
                            core::ReleasedArtifactPurpose::Extension => ArtifactPurpose::Extension,
                            core::ReleasedArtifactPurpose::Archive => ArtifactPurpose::Archive,
                        },
                        state: match artifact.state {
                            core::ReleasedArtifactState::Uploading => ArtifactState::Uploading,
                            core::ReleasedArtifactState::Quarantined => ArtifactState::Quarantined,
                            core::ReleasedArtifactState::Available => ArtifactState::Available,
                            core::ReleasedArtifactState::Rejected => ArtifactState::Rejected,
                            core::ReleasedArtifactState::Expired => ArtifactState::Expired,
                        },
                        created_at: artifact.created_at,
                    })
                }
            })
            .collect(),
        created_at: value.created_at,
    }
}

fn parse_choice_id(value: &str) -> ApiResult<u32> {
    let digits = value.strip_prefix("choice:").ok_or_else(|| {
        ApiError::invalid(
            ApiErrorReason::InvalidArgument,
            "response.prompt.choice_id",
            "choice identifier is malformed",
        )
    })?;
    if digits.is_empty()
        || (digits.len() > 1 && digits.starts_with('0'))
        || !digits.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err(ApiError::invalid(
            ApiErrorReason::InvalidArgument,
            "response.prompt.choice_id",
            "choice identifier is malformed",
        ));
    }
    digits.parse().map_err(|_| {
        ApiError::invalid(
            ApiErrorReason::InvalidArgument,
            "response.prompt.choice_id",
            "choice identifier is outside the supported range",
        )
    })
}

fn projection_error() -> ApiError {
    ApiError {
        code: core::ApiErrorCode::Internal,
        reason: ApiErrorReason::InternalInvariant,
        message: "the embedded public projection is invalid".into(),
        correlation_id: None,
        retryable: false,
        outcome: core::OutcomeCertainty::Known,
        violations: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use colossus_api::{ApiErrorCode, ApiScope, ApplicationKind, ApplicationPrincipal, RequestId};

    fn caller() -> CallerContext {
        CallerContext::authenticated(
            ApplicationPrincipal::authenticated(
                "app:test",
                "credential:test",
                ApplicationKind::Embedded,
                [ApiScope::new(core::scopes::APPROVALS_RESPOND).expect("approval scope")],
                Vec::<String>::new(),
                Vec::<String>::new(),
            )
            .expect("principal"),
            RequestId::new("request:test").expect("request id"),
        )
    }

    #[test]
    fn embedded_projection_rejects_private_approval_display_without_echoing_it() {
        let private_action = "filesystem.write.customer-secret";
        let private_resource = "/Users/alex/private/customer-secret.txt";
        let value = core::Interaction {
            id: "interaction-private-approval".into(),
            kind: core::InteractionKind::Approval,
            status: core::InteractionStatus::Pending,
            application_id: "app:test".into(),
            created_at: "2026-07-19T12:00:00Z".into(),
            prompt: "An effect requires explicit approval".into(),
            choices: Vec::new(),
            allow_free_form: false,
            request_hash: Some("ab".repeat(32)),
            command_context: None,
            action: Some(private_action.into()),
            resource: Some(private_resource.into()),
            risk: Some(core::ApprovalRisk::High),
            expires_at: "2026-07-19T12:05:00Z".into(),
            response: None,
            responded_at: None,
        };

        let error = public_interaction(&value, "run-1", Some("etag-1"), &caller())
            .expect_err("private approval display must not cross the embedded boundary");
        assert_eq!(error.code, ApiErrorCode::Internal);
        assert_eq!(error.reason, ApiErrorReason::InternalInvariant);
        assert_eq!(error.message, "the embedded public projection is invalid");
        assert!(!error.to_string().contains(private_action));
        assert!(!error.to_string().contains(private_resource));
    }
}
