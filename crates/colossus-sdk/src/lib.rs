//! Stable Rust client surface and secure process lifecycle abstractions for Colossus.
//!
//! Applications use the same typed run API with a shared daemon, an isolated sidecar,
//! or an embedded runtime. Lifecycle adapters remain responsible for platform-specific
//! transport, process, credential-store, and writer-lease mechanics.

#![allow(clippy::missing_errors_doc)]

mod backend;
mod client;
mod communication;
mod config;
#[cfg(feature = "daemon")]
mod daemon;
#[cfg(all(feature = "sidecar", any(unix, windows)))]
mod development_selector;
#[cfg(feature = "embedded")]
mod embedded;
#[cfg(feature = "embedded")]
mod embedded_projection;
mod error;
mod model_catalog;
pub use model_catalog::ConfiguredModelProfile;
#[cfg(feature = "daemon")]
mod grpc;
#[cfg(feature = "keyring")]
mod keyring_provider;
#[cfg(all(feature = "sidecar", target_os = "linux"))]
mod linux_credential_session;
#[cfg(all(feature = "sidecar", any(unix, windows)))]
mod logging_options;
#[cfg(all(
    feature = "sidecar",
    any(
        target_os = "macos",
        all(test, any(target_arch = "x86_64", target_arch = "aarch64"))
    )
))]
mod macos_code_identity;
#[cfg(all(feature = "sidecar", target_os = "macos"))]
mod macos_verified_process;
#[cfg(feature = "sidecar")]
mod native_browser;
#[cfg(feature = "daemon")]
mod native_daemon;
#[cfg(all(feature = "sidecar", unix))]
mod native_sidecar;
#[cfg(all(feature = "sidecar", windows))]
#[path = "native_sidecar_windows.rs"]
mod native_sidecar;
#[cfg(all(feature = "sidecar", not(any(unix, windows))))]
#[path = "native_sidecar_unsupported.rs"]
mod native_sidecar;
mod plugins;
mod secret;
mod sharing;
#[cfg(feature = "sidecar")]
mod sidecar;
#[cfg(all(feature = "sidecar", any(unix, windows)))]
mod sidecar_agent_runs;
mod stream;
mod threads;
#[cfg(any(feature = "daemon", feature = "embedded"))]
mod timestamp;
pub use colossus_api::{
    MAX_MODEL_TURNS_PER_RUN, THREAD_SUMMARIES_CAPABILITY, thread_summaries_unavailable,
};
pub use threads::{ListThreadsRequest, ListThreadsResponse, ThreadSummary};
mod types;
pub use sharing::{ListVisibleRunsResponse, VisibleRun};
mod workflows;
pub use colossus_api::{
    HUMAN_TERMINAL_CAPABILITY, HUMAN_TERMINAL_SCOPE, HumanTerminalFrame, HumanTerminalFrameKind,
    HumanTerminalOperation, HumanTerminalReply, HumanTerminalRequest, HumanTerminalSession,
    HumanTerminalSignal, HumanTerminalStatus,
};
pub use colossus_api::{NEXT_PROMPT_CAPABILITY, NextPromptPrediction, PredictNextPromptRequest};
pub use colossus_api::{
    ReadSessionTranscriptRequest, SESSION_TRANSCRIPT_CAPABILITY, TranscriptActivity,
    TranscriptMessage, TranscriptPage, TranscriptPart, TranscriptRole, TranscriptSnapshot,
};
pub use plugins::*;
pub use workflows::*;

#[cfg(feature = "embedded")]
pub use backend::ContextBoundAgentRunClient;
pub use backend::{AgentRunClient, ArtifactClient, Backend, BackendKind};
pub use client::Colossus;
pub use colossus_api::{
    AGENT_COMMUNICATION_READ_CAPABILITY, AGENT_COMMUNICATION_SEND_CAPABILITY,
    AgentCommunicationStream, AgentCommunicationUpdate, AgentMessage, AgentMessageFailure,
    AgentMessagePage, AgentMessageReceipt, AgentMessageSender, AgentParticipant, AgentTaskFailure,
    AgentTaskInput, AgentTaskSnapshot, GetAgentMessageRequest, GetAgentTaskRequest,
    ListAgentMessagesRequest, ListAgentParticipantsRequest, ListAgentTasksRequest,
    ListAgentTasksResponse, RunStatus as AgentTaskStatus, SendAgentMessage,
    SubmitAgentTaskMessageRequest, WatchAgentMessagesRequest,
};
pub use colossus_api::{
    ActivityStatistics, ActivityStatisticsRequest, ApiError, ApiErrorCode, ApiErrorReason,
    ApiResult, ApiScope, FieldViolation, IdempotencyKey, OutcomeCertainty as ApiOutcomeCertainty,
    PLAN_CONTINUATION_CAPABILITY, PolicyApprovalMode, PolicyFinding, PolicyFindingSeverity,
    PolicyModelLabel, PolicyProvenance, PolicySandboxBackend, PolicyTelemetry,
    PolicyTelemetryProvenance, RuntimePolicyPosture, SESSION_ACTIVITY_CAPABILITY,
    SESSION_ACTIVITY_STATISTICS_CAPABILITY, SetWorkspaceSharingRequest,
    WORKSPACE_ACTIVITY_STATISTICS_CAPABILITY, WorkspaceSharingState, scopes,
};
#[cfg(all(feature = "sidecar", target_os = "macos"))]
pub use colossus_darwin_process::{
    DarwinChild as MacosSuspendedChild, SpawnedTty as MacosSuspendedTty,
};
pub use colossus_sidecar_protocol::ManagedExecutionBoundary;
pub use config::{
    ApiMajor, AppPrivateInstanceDir, InstanceId, MacosCodeSigningRequirement, Sha256Digest,
    TlsFingerprint, VerifiedExecutable,
};
#[cfg(feature = "daemon")]
pub use daemon::{
    DaemonConnectOptions, DaemonDescriptor, DaemonDiscovery, DaemonLaunchGuard,
    DaemonLaunchOptions, DaemonLifecycle,
};
#[cfg(feature = "embedded")]
pub use embedded::{EmbeddedLifecycle, EmbeddedOptions};
pub use error::{SdkError, SdkResult};
#[cfg(feature = "daemon")]
pub use grpc::{GrpcBackend, GrpcConnectOptions};
#[cfg(feature = "keyring")]
pub use keyring_provider::KeyringCredentialProvider;
#[cfg(all(feature = "sidecar", target_os = "macos"))]
pub use macos_code_identity::MacosCodeIdentity;
#[cfg(all(feature = "sidecar", target_os = "macos"))]
pub use macos_verified_process::{
    spawn_suspended_tty as spawn_suspended_macos_tty,
    validate_suspended_process as validate_suspended_macos_process,
};
#[cfg(feature = "sidecar")]
pub use native_browser::{
    ClientIdentityChallenge, ClientIdentityPolicy, NativeBrowserAttachment, NativeBrowserClient,
    NativeBrowserHandoff, NativeBrowserIncarnation, NativeBrowserOpenRequest,
    NativeBrowserSessionOwner, NativeClientIdentityReview,
};
#[cfg(feature = "daemon")]
pub use native_daemon::NativeDaemonLifecycle;
#[cfg(feature = "sidecar")]
pub use native_sidecar::NativeSidecarLifecycle;
#[cfg(feature = "sidecar")]
pub use native_sidecar::inspect_sidecar_configuration;
#[cfg(all(feature = "sidecar", target_os = "macos"))]
pub use native_sidecar::verify_macos_executable_identity;
pub use secret::{CredentialProvider, Secret};
#[cfg(feature = "sidecar")]
pub use sidecar::{
    HostSecret, MANAGED_CONFIG_FILENAME, ManagedAccessProfile,
    ManagedChatCompletionsOutputTokenParameter, ManagedFieldOverride, ManagedJournalPayloadMode,
    ManagedMcpCredentialHeader, ManagedMcpOAuthConfig, ManagedMcpResearchTool,
    ManagedMcpServerConfig, ManagedMcpTransport, ManagedModelCapabilities, ManagedModelConfig,
    ManagedOtlpProtocol, ManagedProviderConfig, ManagedProviderKind, ManagedReasoningEffort,
    ManagedRuntimeConfig, ManagedSearchConfig, ManagedSearchKind, ManagedTelemetryConfig,
    NativeSidecarFailure, NativeSidecarStatus, REMOTE_PROVIDER_TIMEOUT_MS, SidecarApplicationGrant,
    SidecarApprovalBrokerGrant, SidecarBootstrapConfig, SidecarConnectionObserver,
    SidecarHostCredential, SidecarLifecycle, SidecarOptions, WorkspaceIdentity,
    default_managed_provider_timeout_ms, validate_managed_model_identifier,
    validate_managed_provider_base_url,
};
pub use stream::RunUpdates;
pub use types::{
    ApprovalInteraction, ApprovalRisk, ArchiveThreadRequest, ArtifactPurpose, ArtifactReference,
    ArtifactState, CancelRunRequest, CancelRunResponse, CommandApprovalContext, CreateRunRequest,
    CreateRunResponse, DownloadedArtifact, GetRunRequest, GetRunResponse, InputContentPart,
    Interaction, InteractionAnswer, InteractionContent, InteractionKind, InteractionStatus,
    ListRunsRequest, ListRunsResponse, ListSessionActivityRequest, ListSessionActivityResponse,
    MessageContentPart, MessageRole, OutcomeCertainty, PageRequest, PageResponse,
    PlanExecutionStrategy, PlanRunAction, PlanStatus, PromptAnswer, PromptChoice, ProviderRetry,
    ProviderRetryState, ResearchDepth, ResearchSourceKind, RespondInteractionRequest,
    RespondInteractionResponse, RestoreThreadRequest, Run, RunBranch, RunBranchContextMode,
    RunCancellation, RunFailure, RunMode, RunResult, RunStatus, RunTerminal, RunUpdate,
    RunUpdateKind, RunUpdateStream, ServerCapabilities, SessionActivity, SessionActivityContent,
    SessionActivityKind, SessionActivityLane, SessionActivityStatus, SessionMessage,
    ThreadLifecycle, TokenUsage, ToolActivity, ToolActivityImage, ToolActivityState,
    UploadArtifactRequest, UserPromptInteraction, WatchRunRequest,
};

#[cfg(test)]
mod tests;

pub use colossus_api::{
    ListProcessSessionsRequest, ProcessLifetime, ProcessOutputChunk, ProcessSessionPage,
    ProcessSessionSnapshot, ProcessSessionStatus, ProcessSessionSummary, ReadProcessSessionRequest,
    ReasoningEffort, StopProcessSessionRequest, ToolInterface, ToolInterfaceProfile,
};
