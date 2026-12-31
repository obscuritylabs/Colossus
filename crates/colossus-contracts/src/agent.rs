use super::*;

/// Maximum model rounds in one run, including continuations after tool calls.
pub const MAX_MODEL_TURNS_PER_RUN: u16 = 500;
/// Turn budget when the operator has not configured a smaller default.
pub const DEFAULT_MODEL_TURNS_PER_RUN: u16 = MAX_MODEL_TURNS_PER_RUN;

/// Provider-neutral assistant tool call preserved between turns.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelToolCall {
    /// Provider call identifier.
    pub call_id: String,
    /// Registered tool name.
    pub name: String,
    /// Validated object arguments.
    pub arguments: Value,
}

/// One provider-neutral function tool definition.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelToolDefinition {
    /// Stable tool name.
    pub name: String,
    /// Bounded human-readable description.
    pub description: String,
    /// Canonical JSON Schema for object arguments; adapters may clone and project it on the wire.
    pub input_schema: Value,
}

/// Application tool specification and effect identity.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolSpec {
    /// Stable model-visible name.
    pub name: String,
    /// Bounded model-visible description.
    pub description: String,
    /// Strict JSON Schema for object arguments.
    pub input_schema: Value,
    /// Effect action when the tool is effectful; absent for pure computation.
    pub effect_action: Option<String>,
    /// Requested capability identity when effectful.
    pub capability: Option<String>,
    /// Tool-specific normalized output ceiling.
    pub max_output_bytes: u64,
}

/// One validated model-requested tool call.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolCall {
    /// Provider call identifier.
    pub call_id: String,
    /// Registered tool name.
    pub name: String,
    /// Strict object arguments.
    pub arguments: Value,
}

/// One complete policy-released tool execution result.
///
/// Model-facing continuation state may store a separate lossy observation of this result.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolResult {
    /// Provider call identifier.
    pub call_id: String,
    /// Registered tool name.
    pub name: String,
    /// Complete released UTF-8 or JSON output within the tool's execution bound.
    pub output: String,
    /// Conventional zero-success exit code.
    pub exit_code: i32,
    /// Verified, policy-released image artifacts created by the trusted tool executor.
    /// These references never come from tool output text or model arguments.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<ModelImageReference>,
}

/// Stable phase of one application-level agent run.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunPhase {
    /// Preparing durable context and the next model request.
    Preparing,
    /// Waiting for a policy-authorized provider turn.
    WaitingForModel,
    /// Releasing visible assistant output.
    Responding,
    /// The operator requested a cooperative stop and the current effect is settling.
    Cancelling,
    /// The run reached a durable operator-cancelled terminal state.
    Cancelled,
    /// The run reached a durable successful terminal state.
    Completed,
}

/// Safe ordered event released by the application-level agent runtime.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum RunEvent {
    /// One normalized provider event released through post-effect policy.
    Provider {
        /// Safe provider event; never a raw provider frame.
        event: ProviderEvent,
    },
    /// Durable run phase orientation.
    Phase {
        /// Current run phase.
        phase: RunPhase,
        /// One-based model turn when applicable.
        turn: Option<u16>,
        /// Optional safe current action.
        action: Option<String>,
        /// Wall time since the run began.
        elapsed_seconds: f64,
    },
    /// Validated tool call immediately before execution.
    ToolStarted {
        /// One-based model turn.
        turn: u16,
        /// Strict released tool call.
        call: ToolCall,
        /// Wall time since the run began.
        elapsed_seconds: f64,
    },
    /// Policy-released tool result after durable completion recording.
    ToolCompleted {
        /// One-based model turn.
        turn: u16,
        /// Complete released result; provider continuation may use a bounded observation.
        result: ToolResult,
        /// Wall time spent executing this tool call.
        duration_seconds: f64,
        /// Wall time since the run began.
        elapsed_seconds: f64,
    },
    /// Durable delegated child-agent lifecycle update released to the parent interface.
    SubagentUpdated {
        /// Canonical bounded child job after its durable state transition.
        job: Box<SubagentJob>,
    },
    /// One canonical draft plan was created or updated during Plan Mode.
    PlanWritten {
        /// Canonical plan after the durable write.
        plan: PlanRecord,
    },
    /// A validated model-requested tool was not executed because cancellation won first.
    ToolCancelled {
        /// One-based model turn.
        turn: u16,
        /// Strict released tool call that was skipped.
        call: ToolCall,
        /// Wall time since the run began.
        elapsed_seconds: f64,
    },
    /// Durable recoverable or terminal run error.
    Error {
        /// Stable error category.
        code: String,
        /// Bounded user-safe message.
        message: String,
        /// Whether the failure is safe for bounded recovery or an explicit caller retry.
        recoverable: bool,
        /// HTTP response status when the failure came from an upstream response.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        http_status: Option<u16>,
        /// Bounded provider retry lower bound when supplied.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        retry_after_ms: Option<u64>,
        /// One-based model turn when applicable.
        turn: Option<u16>,
        /// Wall time since the run began.
        elapsed_seconds: f64,
    },
}

/// Correlated application-level run event delivered to embedded and worker clients.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunEventEnvelope {
    /// Host-issued lineage of a nested tool activity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_cell: Option<crate::CodeCellLineage>,
    /// Envelope schema version.
    pub schema_version: u16,
    /// Stable UUIDv7 run identifier.
    pub run_id: String,
    /// Durable session containing the run.
    pub session_id: String,
    /// Ordered safe event.
    pub event: RunEvent,
}

/// Bounded model-authored question presented only by an interactive interface.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UserPromptRequest {
    /// User-visible question.
    pub question: String,
    /// Optional bounded suggested answers.
    pub choices: Vec<String>,
    /// Whether an answer outside the choices is accepted.
    pub allow_free_form: bool,
}

/// User answer returned to the model as an ordinary bounded tool result.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UserPromptResponse {
    /// Exact bounded answer supplied by the user.
    pub answer: String,
    /// Selected zero-based choice index, when a suggestion was selected.
    pub selected_index: Option<usize>,
}

/// Provider-neutral request for one model turn.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelRequest {
    /// Trusted instructions supplied separately from conversation messages.
    pub instructions: String,
    /// Ordered conversation messages.
    pub messages: Vec<ModelMessage>,
    /// Strict tools available for this turn.
    pub tools: Vec<ModelToolDefinition>,
    /// Optional caller ceiling which may only narrow the configured model maximum.
    pub max_output_tokens: Option<u64>,
}

/// Explicit model capabilities used to shape a request before provider execution.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelCapabilities {
    /// Whether this model may receive tools and continue structured tool history.
    pub tool_calls: bool,
    /// Whether this model should use the provider's streaming transport.
    pub streaming: bool,
    /// Whether this model may receive verified run-input image artifacts.
    #[serde(default)]
    pub image_inputs: bool,
}

/// Provider-neutral reasoning effort requested for one model profile.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningEffort {
    /// Disable reasoning when the selected model supports it.
    None,
    /// Use the smallest nonzero reasoning budget.
    Minimal,
    /// Prefer lower latency and a lighter reasoning budget.
    Low,
    /// Balance latency and reasoning depth.
    Medium,
    /// Allocate more reasoning for complex work.
    High,
    /// Allocate extra-high reasoning for difficult work.
    #[serde(rename = "xhigh")]
    XHigh,
    /// Allocate the model's maximum ordinary reasoning budget.
    Max,
    /// Use the Codex model's provider-defined ultra reasoning mode.
    Ultra,
}

impl ReasoningEffort {
    /// Stable provider-neutral spelling used by configuration and public transports.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::XHigh => "xhigh",
            Self::Max => "max",
            Self::Ultra => "ultra",
        }
    }
}

/// Declared and effective token limits for one configured model profile.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModelLimits {
    /// Total provider context window.
    pub context_window_tokens: u64,
    /// Maximum configured output allocation.
    pub max_output_tokens: u64,
    /// Conservative reserve held outside both input and output allocations.
    pub safety_margin_tokens: u64,
    /// Effective provider-visible input budget after output and safety reservations.
    pub input_budget_tokens: u64,
}

/// Provider-neutral token accounting for one model turn.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderUsage {
    /// Tokens supplied to the model, including cached tokens when reported.
    pub input_tokens: u64,
    /// Tokens generated by the model, including reasoning tokens when reported.
    pub output_tokens: u64,
    /// Provider-reported total tokens.
    pub total_tokens: u64,
    /// Input tokens served from a provider cache when available.
    pub cached_input_tokens: Option<u64>,
    /// Hidden reasoning tokens billed inside output tokens when available.
    pub reasoning_tokens: Option<u64>,
}

/// Provider-neutral safe event produced by one model turn.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProviderEvent {
    /// Safe transport progress, separate from model text and token accounting.
    Retry {
        /// Bounded automatic recovery state.
        retry: crate::ProviderRetry,
    },
    /// Visible text delta. Non-streaming providers emit one complete delta.
    ModelDelta {
        /// Visible text.
        text: String,
    },
    /// Provider-declared safe reasoning summary, never hidden reasoning.
    ReasoningSummary {
        /// Bounded safe summary.
        summary: String,
    },
    /// Strict validated tool call request.
    ToolCallRequested {
        /// Provider call identifier.
        call_id: String,
        /// Registered tool name.
        name: String,
        /// Parsed JSON object arguments.
        arguments: Value,
    },
    /// Final visible assistant text.
    FinalOutput {
        /// Complete visible output.
        text: String,
    },
    /// Final bounded token accounting for the turn.
    Usage {
        /// Normalized provider accounting.
        usage: ProviderUsage,
    },
}

/// Ordered item released from a streaming provider effect.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProviderStreamItem {
    /// Safe transport progress released before response content.
    Retry {
        /// Bounded recovery state.
        retry: crate::ProviderRetry,
    },
    /// One safe normalized provider event.
    Event {
        /// Event released through per-chunk post-effect policy.
        event: ProviderEvent,
    },
    /// Explicit terminal evidence for one non-success provider response.
    Diagnostic {
        /// Post-policy, bounded provider request and response evidence.
        diagnostic: ProviderResponseDiagnostic,
    },
    /// Terminal metadata proving the provider stream completed normally.
    Completed {
        /// Deprecated compatibility alias populated with the model profile.
        profile: String,
        /// Configured model profile.
        model_profile: String,
        /// Configured provider connection profile.
        provider_profile: String,
        /// Provider adapter kind.
        provider: String,
        /// Model identifier used by the request.
        model: String,
        /// Provider response identifier when supplied.
        response_id: Option<String>,
    },
}

/// Normalized result of one provider turn.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderTurn {
    /// Deprecated compatibility alias populated with the model profile.
    pub profile: String,
    /// Configured model profile.
    pub model_profile: String,
    /// Configured provider connection profile.
    pub provider_profile: String,
    /// Provider adapter kind.
    pub provider: String,
    /// Model identifier used by the request.
    pub model: String,
    /// Provider response identifier when supplied.
    pub response_id: Option<String>,
    /// Ordered safe normalized events.
    pub events: Vec<ProviderEvent>,
}

/// Resolved model route metadata without credentials.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelRoute {
    /// Requested logical role.
    pub role: String,
    /// Deprecated compatibility alias populated with the model profile.
    pub profile: String,
    /// Resolved model profile.
    pub model_profile: String,
    /// Resolved provider connection profile.
    pub provider_profile: String,
    /// Provider adapter kind.
    pub provider: String,
    /// Configured model identifier.
    pub model: String,
    /// Declared and effective token limits.
    pub limits: ModelLimits,
    /// Explicit request-shaping capabilities.
    pub capabilities: ModelCapabilities,
    /// Optional configured reasoning effort sent on every turn for this route.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<ReasoningEffort>,
}

/// Compatibility name retained for callers compiled against the provider-centric route API.
pub type ProviderRoute = ModelRoute;

/// Provider-neutral bounded web-search request.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchRequest {
    /// Search query supplied to the configured provider.
    pub query: String,
    /// Maximum normalized results, constrained to 1 through 20.
    pub limit: usize,
}

/// One normalized ranked web-search result.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchResult {
    /// One-based provider result rank after normalization.
    pub rank: usize,
    /// Bounded human-readable result title.
    pub title: String,
    /// Credential-free HTTP(S) result URL.
    pub url: String,
    /// Bounded untrusted provider snippet.
    pub snippet: String,
    /// Optional provider-reported source or engine label.
    pub source: Option<String>,
}

/// Provider-neutral normalized response released after policy.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchResponse {
    /// Original validated query.
    pub query: String,
    /// Number of normalized results.
    pub count: usize,
    /// Ranked bounded results.
    pub results: Vec<SearchResult>,
}

/// Resolved search role metadata without credentials.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchRoute {
    /// Requested logical role such as `agent` or `research`.
    pub role: String,
    /// Resolved profile name.
    pub profile: String,
    /// Search adapter kind.
    pub provider: String,
}

/// Safe configured search-profile summary for operator diagnostics.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchProfileSummary {
    /// Stable profile name.
    pub profile: String,
    /// Search adapter kind.
    pub provider: String,
    /// Credential-free configured endpoint.
    pub endpoint: String,
    /// Credential reference without its value.
    pub credential_reference: Option<String>,
    /// Per-request transport timeout.
    pub timeout_ms: u64,
}

/// One model visible through a provider catalog endpoint.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderModelInfo {
    /// Provider model identifier.
    pub id: String,
    /// Provider object/type label when supplied.
    pub object: Option<String>,
    /// Owning organization when supplied.
    pub owned_by: Option<String>,
    /// Bounded provider-supplied display name, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    /// Bounded provider-supplied plain-text description, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Advertised context window; absence means the catalog did not declare it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window_tokens: Option<u64>,
    /// Advertised output ceiling, independent of the user's configured allocation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
    /// Advertised tool-call support; absence is unknown rather than unsupported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<bool>,
    /// Advertised image-input support; absence is unknown rather than unsupported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_inputs: Option<bool>,
    /// Advertised streaming support; absence is unknown rather than unsupported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub streaming: Option<bool>,
    /// Advertised server-side Responses compaction support; absence is unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_compaction: Option<bool>,
    /// Explicit advertised reasoning efforts understood by this version of Colossus.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supported_reasoning_efforts: Vec<ReasoningEffort>,
}

/// A discovered model selected for a local terminal conversation.
#[derive(Clone, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalModelProfile {
    /// Exact existing provider connection profile.
    pub provider_profile: String,
    /// Exact identifier released by that provider's catalog.
    pub model: String,
    /// User-selected total context window.
    pub context_window_tokens: u64,
    /// User-selected generation limit reserved from the context window.
    pub max_output_tokens: u64,
    /// Runtime-confirmed profile for this exact model, limits, and capabilities.
    /// An omitted value preserves the earlier session's first issued profile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_profile: Option<Box<str>>,
}

impl TerminalModelProfile {
    /// Prefix identifying a route that supports distinct issued capability profiles.
    pub const CONFIRMED_PROFILE_PREFIX: &str = "terminal-v2-";

    /// Remember the confirmation from a successful route reply. Earlier workers
    /// use a different profile prefix and continue receiving the prior wire shape.
    pub fn record_confirmation(&mut self, model_profile: &str) {
        self.confirmed_profile = model_profile
            .strip_prefix(Self::CONFIRMED_PROFILE_PREFIX)
            .filter(|id| id.len() == 64 && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .map(|_| Box::from(model_profile));
    }
}

/// Stable terminal-owned choice of a configured profile or exact discovered model.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum TerminalModelTarget {
    /// One explicitly configured model profile.
    Configured {
        /// Configured model profile name.
        profile: String,
    },
    /// One exact model offered by an existing provider connection.
    Discovered {
        /// Configured provider connection profile.
        provider_profile: String,
        /// Exact provider model identifier.
        model: String,
    },
}

/// Operator edits to a terminal model card. Absent fields inherit the defaults.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TerminalModelOverrides {
    /// Total context window before the output and safety reservations.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_window_tokens: Option<u64>,
    /// Optional tighter input cap after output and safety reservations.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_budget_tokens: Option<u64>,
    /// Output token reservation for one provider turn.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_output_tokens: Option<u64>,
    /// Structured tool requests.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<crate::ModelFeatureMode>,
    /// Streaming provider responses.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub streaming: Option<crate::ModelFeatureMode>,
    /// Image input eligibility.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub image_inputs: Option<crate::ModelFeatureMode>,
    /// Responses server compaction preference.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_compaction: Option<crate::ModelFeatureMode>,
    /// Default route reasoning effort for this card.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<ReasoningEffort>,
}

/// A runtime-validated editable terminal model card and its effective route.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalModelCard {
    /// Exact card identifier used for reads, updates, and terminal selection.
    pub target: TerminalModelTarget,
    /// Opaque identity of the model and its configured provider connection.
    pub binding: String,
    /// Effective route for an explicit terminal selection.
    pub route: ModelRoute,
    /// Baseline limits before operator edits.
    pub default_limits: ModelLimits,
    /// Baseline request preferences and provider declarations.
    pub default_features: crate::ModelFeatureSettings,
    /// Baseline reasoning preference before operator edits.
    pub default_reasoning_effort: Option<ReasoningEffort>,
    /// Most recently released model metadata available for this card.
    pub advertised: Option<ProviderModelInfo>,
    /// Saved operator intent.
    pub overrides: TerminalModelOverrides,
    /// Optimistic durable revision, or zero before the first save.
    pub revision: u64,
}

/// One selected saved terminal model, bound to its observed provider connection.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SavedTerminalModelRef {
    /// Exact configured or discovered target selected by the operator.
    pub target: TerminalModelTarget,
    /// Opaque binding returned by the runtime for that target.
    pub binding: String,
}

impl TerminalModelCard {
    /// Capture the selected model's identity while allowing edits to its settings.
    pub fn saved_ref(&self) -> SavedTerminalModelRef {
        SavedTerminalModelRef {
            target: self.target.clone(),
            binding: self.binding.clone(),
        }
    }
}

/// Replace one terminal model card's operator edits at its observed revision.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalModelCardUpdate {
    /// Exact edited card.
    pub target: TerminalModelTarget,
    /// Model and provider connection identity shown when the editor opened.
    pub expected_binding: String,
    /// Revision shown when the editor opened.
    pub expected_revision: u64,
    /// Complete replacement, with omitted fields restored to their defaults.
    pub overrides: TerminalModelOverrides,
}

/// Explicitly requested, bounded diagnostics for one non-success provider response.
///
/// This contract is released only by explicitly requested local diagnostics after post-effect
/// policy. Ordinary model runs, durable events, and default TUI output never contain it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderResponseDiagnostic {
    /// HTTP method used by the probe.
    pub request_method: String,
    /// Exact configured provider endpoint without credentials, query, or fragment.
    pub request_url: String,
    /// Provider-facing JSON request body when the probe used one.
    pub request_body: Option<Value>,
    /// Actual HTTP transport status; a successful status does not imply stream completion.
    pub status: u16,
    /// Bounded response content type when supplied.
    pub content_type: Option<String>,
    /// Bounded response body after exact configured-credential redaction.
    pub body: String,
    /// `utf8` when the captured bytes were valid UTF-8, otherwise `utf8_lossy`.
    pub body_encoding: String,
    /// Whether response content was omitted or exceeded the diagnostic capture ceiling.
    pub body_truncated: bool,
}

/// One bounded provider readiness check.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderReadinessCheck {
    /// Stable check name.
    pub name: String,
    /// `pass`, `fail`, `not_checked`, or `not_applicable`.
    pub status: String,
    /// Bounded detail without credentials or response bodies.
    pub detail: String,
    /// Opt-in bounded provider response diagnostics, omitted by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_response: Option<ProviderResponseDiagnostic>,
}

/// Provider profile readiness and capability report.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderReadiness {
    /// Profile name.
    pub profile: String,
    /// Adapter kind.
    pub provider: String,
    /// Whether every required check passed.
    pub ready: bool,
    /// Whether the provider supports strict tool calls.
    pub tool_calls: bool,
    /// Whether the provider supports transport streaming.
    pub streaming: bool,
    /// Ordered bounded checks.
    pub checks: Vec<ProviderReadinessCheck>,
}

/// Result of one application-level model run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentRunResult {
    /// Stable UUIDv7 run identifier.
    pub run_id: String,
    /// Durable session containing this run's conversation messages.
    pub session_id: Option<String>,
    /// Selected model role.
    pub role: String,
    /// Deprecated compatibility alias populated with the model profile.
    pub profile: String,
    /// Resolved model profile.
    pub model_profile: String,
    /// Resolved provider connection profile.
    pub provider_profile: String,
    /// Model used for the turn.
    pub model: String,
    /// Canonical plan created or updated by a completed Plan Mode run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<PlanRecord>,
    /// Complete visible assistant output.
    pub output: String,
    /// Number of events durably recorded on the run stream, including preparation.
    pub event_count: u64,
    /// Elapsed wall time in fractional seconds.
    pub elapsed_seconds: f64,
}

/// Durable result of a cooperatively cancelled application run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentRunCancellation {
    /// Stable UUIDv7 run identifier.
    pub run_id: String,
    /// Durable session containing any completed work before cancellation.
    pub session_id: String,
    /// One-based turn at which cancellation became terminal.
    pub turn: u16,
    /// Canonical plan persisted before cancellation, when one write completed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<PlanRecord>,
    /// Number of events durably recorded on the run stream.
    pub event_count: u64,
    /// Elapsed wall time in fractional seconds.
    pub elapsed_seconds: f64,
}

/// Terminal outcome of a run that supports cooperative cancellation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum AgentRunOutcome {
    /// The run produced a normal released assistant result.
    Completed {
        /// Existing stable run result contract.
        result: AgentRunResult,
    },
    /// The operator cancelled before another external effect began.
    Cancelled {
        /// Durable cancellation evidence.
        result: AgentRunCancellation,
    },
}

/// Complete, versioned request sent to a policy decision point.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EffectRequest {
    /// Contract schema version.
    pub schema_version: u16,
    /// Stable request identifier.
    pub request_id: String,
    /// Actor and provenance.
    pub actor: Actor,
    /// Canonical action name.
    pub action: String,
    /// Canonical resource name.
    pub resource: String,
    /// Requested capability identities.
    pub capabilities: Vec<String>,
    /// Non-authoritative declared risk.
    pub risk: RiskInput,
    /// Complete proposed logical request or quarantined result content.
    pub content: Value,
    /// Optional task intent; absent on historical and non-command effects.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_intent: Option<crate::CommandIntent>,
    /// Credential references with values removed.
    pub credential_references: Vec<CredentialReference>,
    /// Correlation and workflow context.
    pub context: ExecutionContext,
    /// Optional idempotency key.
    pub idempotency_id: Option<String>,
    /// Pre-execution or post-result phase.
    pub phase: EffectPhase,
    /// Approval proof supplied only during policy re-evaluation.
    pub approval: Option<ApprovalProof>,
}

/// Evidence that a specific actor approved a specific request hash.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalProof {
    /// Approval identifier.
    pub approval_id: String,
    /// Request hash the user saw.
    pub request_hash: String,
    /// Approving actor identifier.
    pub approved_by: String,
    /// UTC RFC3339 approval time.
    pub approved_at: String,
}

/// Non-overridable and policy-provided execution obligations.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyObligations {
    /// Required sandbox backend.
    pub sandbox_backend: String,
    /// Required sandbox profile.
    pub sandbox_profile: String,
    /// Whether resources require declared grants or use acknowledged ambient authority.
    #[serde(default)]
    pub resource_authority: ResourceAuthority,
    /// Canonical filesystem roots and access modes.
    pub filesystem: Vec<FilesystemGrant>,
    /// Canonical paths that writable process sandboxes must keep inaccessible.
    #[serde(default)]
    pub protected_filesystem: Vec<String>,
    /// Allowed network destination patterns.
    pub network_destinations: Vec<String>,
    /// Exact environment variable names visible to a sandboxed process.
    pub allowed_environment: Vec<String>,
    /// Whether an unavailable isolation backend may downgrade to the broker.
    pub allow_sandbox_downgrade: bool,
    /// Maximum wall-clock time in milliseconds.
    pub timeout_ms: u64,
    /// Maximum released output bytes.
    pub max_output_bytes: u64,
    /// Maximum child process count.
    pub max_processes: u32,
    /// Maximum memory bytes.
    pub max_memory_bytes: u64,
    /// Maximum effect concurrency for the actor/run.
    pub max_concurrency: u32,
    /// Fields or patterns that must be redacted.
    pub required_redactions: Vec<String>,
    /// Whether output must pass a post-effect decision.
    pub require_post_effect: bool,
    /// Labels written to audit events.
    pub audit_labels: BTreeMap<String, String>,
    /// Required retention category.
    pub retention: String,
}

/// A canonical filesystem grant.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilesystemGrant {
    /// Canonical absolute root.
    pub root: String,
    /// `read`, `write`, `metadata`, or `execute`.
    pub mode: String,
}

/// Decision and obligations enforced by the effect gateway.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyDecision {
    /// Stable decision identifier.
    pub decision_id: String,
    /// Policy or bundle revision.
    pub policy_revision: String,
    /// Strict decision outcome.
    pub outcome: DecisionOutcome,
    /// Human-readable bounded reason.
    pub reason: String,
    /// Complete recognized obligations.
    pub obligations: PolicyObligations,
}

/// Bounded adapter output held until optional post-effect authorization.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuarantinedEffectResult {
    /// Media type of the captured bytes.
    pub media_type: String,
    /// Captured bytes, not yet released to the requester.
    pub bytes: Vec<u8>,
    /// Whether the adapter believes the external effect succeeded.
    pub effect_succeeded: bool,
}
