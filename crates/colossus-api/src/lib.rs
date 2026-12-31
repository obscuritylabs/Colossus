//! Transport-neutral public application API for Colossus.
//!
//! This crate owns public resource shapes and application-facing ports. Transports
//! authenticate callers and construct [`CallerContext`] values; callers never submit
//! their own actor identity.

#![allow(clippy::missing_errors_doc)]

mod activity_statistics;
pub use activity_statistics::*;
mod agent_tasks;
mod artifacts;
mod browser_artifacts;
pub use browser_artifacts::ReleasedBrowserArtifactPublisher;
mod computer_artifacts;
pub use computer_artifacts::ReleasedComputerArtifactPublisher;
mod communication;
pub use agent_tasks::*;
pub use communication::*;
mod error;
mod human_terminal;
mod identity;
pub use human_terminal::*;
mod plugins;
mod posture;
mod prompt_predictions;
pub use prompt_predictions::*;
mod process_sessions;
mod repository;
mod runs;
mod sharing;
mod threads;
pub use threads::*;
mod transcript;
pub use colossus_contracts::{
    TranscriptActivity, TranscriptMessage, TranscriptPage, TranscriptPart, TranscriptRole,
    TranscriptSnapshot,
};
pub use posture::*;
pub use sharing::{
    ListVisibleRunsResponse, SetWorkspaceSharingRequest, VisibleRun, WorkspaceSharingState,
};
pub use transcript::*;
mod validation;
mod workflows;
pub use workflows::*;

pub use artifacts::{
    ARTIFACT_CHUNK_BYTES, ArtifactApi, ArtifactChunk, ArtifactDownload, ArtifactPurpose,
    ArtifactReference, ArtifactState, ArtifactUploadReservation, CreateArtifactUploadRequest,
    EventSourcedArtifactApi, MAX_ARTIFACT_BYTES,
};
pub use colossus_contracts::{
    CommandApprovalContext, ReasoningEffort, ToolInterface, ToolInterfaceProfile,
};
pub use error::{
    ApiError, ApiErrorCode, ApiErrorReason, ApiResult, FieldViolation, OutcomeCertainty,
};
pub use identity::{
    ApiScope, ApplicationKind, ApplicationPrincipal, CallerContext, IdempotencyKey, RequestId,
    scopes,
};
pub use plugins::*;
pub use process_sessions::*;
pub use repository::{
    EventSourcedRunRepository, RunRepository, THREAD_CATALOG_PROJECTION, ThreadCatalog,
    ThreadCatalogReader,
};
pub use runs::{
    AgentRunApi, ApprovalRisk, ArchiveThreadRequest, CancelRunRequest, ContentPart,
    CreateRunRequest, CreateRunResponse, GetRunRequest, Idempotent, Interaction, InteractionKind,
    InteractionResponse, InteractionStatus, ListRunsRequest, ListRunsResponse,
    ListSessionActivityRequest, ListSessionActivityResponse, NewRun, PLAN_CONTINUATION_CAPABILITY,
    PUBLIC_APPROVAL_PROMPT, PlanExecutionStrategy, PlanRunAction, PlanStatus,
    ReleasedArtifactPurpose, ReleasedArtifactReference, ReleasedArtifactState, ReleasedContentPart,
    ReleasedMessageRole, ReleasedSessionMessage, ResearchDepth, ResearchSourceKind,
    RespondInteractionRequest, RestoreThreadRequest, Run, RunBranch, RunBranchContextMode,
    RunCancellation, RunExecutionRequest, RunExecutor, RunFailure, RunMode, RunNotice, RunResult,
    RunStatus, RunUpdate, RunUpdateKind, RunUpdateStream, SESSION_ACTIVITY_CAPABILITY,
    SessionActivity, SessionActivityContent, SessionActivityKind, SessionActivityLane,
    SessionActivityStatus, ThreadLifecycle, TokenUsage, ToolActivity, ToolActivityState,
    WatchRunRequest, validate_public_approval_display, validate_public_command_context,
};

/// Model turn ceiling and automatic provider recovery progress.
pub use colossus_contracts::{MAX_MODEL_TURNS_PER_RUN, ProviderRetry, ProviderRetryState};

#[cfg(test)]
mod tests;
