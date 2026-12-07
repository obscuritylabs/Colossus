use super::*;

/// Existing authenticated journal payload algorithm.
pub const ENCRYPTED_PAYLOAD_ALGORITHM: &str = "XChaCha20-Poly1305";
/// Plaintext journal payload descriptor used by unprotected stores.
pub const PLAINTEXT_PAYLOAD_ALGORITHM: &str = "plaintext-json-v1";

/// Serializable actor provenance.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActorType {
    /// A human operator.
    User,
    /// An authenticated external application or SDK client.
    Application,
    /// A model-controlled agent.
    Model,
    /// A durable workflow.
    Workflow,
    /// A delegated child agent.
    Subagent,
    /// A trusted internal service.
    System,
}

/// Serializable journal classification.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventClassification {
    /// A domain lifecycle event.
    Domain,
    /// An effect lifecycle event.
    Effect,
    /// A policy decision event.
    Policy,
    /// An approval event.
    Approval,
    /// A workflow lifecycle event.
    Workflow,
    /// A trusted runtime event.
    System,
}

/// Serializable authorization phase.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectPhase {
    /// Before adapter execution.
    PreEffect,
    /// Before quarantined content release.
    PostEffect,
}

/// Serializable strict policy outcome.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionOutcome {
    /// Allow with obligations.
    Allow,
    /// Deny.
    Deny,
    /// Require proof and re-evaluation.
    RequireApproval,
}

/// Serializable optional risk availability.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskStatus {
    /// Risk input exists.
    Available,
    /// Risk input is unavailable.
    Unavailable,
}

/// Bounded model-assisted risk level. This is advisory input to policy, never authority.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskLevel {
    /// No material hazard was identified in the proposed effect.
    Low,
    /// The effect has meaningful consequences that warrant operator review.
    Medium,
    /// The effect can cause broad, destructive, or difficult-to-reverse consequences.
    High,
}

/// Strict recommendation returned by a model-assisted risk evaluator.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskRecommendation {
    /// The evaluator found no reason to block the effect.
    Allow,
    /// The evaluator recommends that the effect not execute.
    Deny,
    /// The evaluator requires an explicit operator decision.
    RequireApproval,
}

/// Serializable durable workflow status.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowStatus {
    /// Accepted but not started.
    Queued,
    /// Executing.
    Running,
    /// Waiting for input or approval.
    Waiting,
    /// Completed.
    Completed,
    /// Failed.
    Failed,
    /// Cancelled.
    Cancelled,
    /// Interrupted by process loss.
    Interrupted,
}

/// Actor identity and immutable provenance.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Actor {
    /// Provenance category.
    pub actor_type: ActorType,
    /// Stable actor identifier.
    pub id: String,
}

/// Host-issued identity of a nested tool call within a single code evaluation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodeCellLineage {
    /// Opaque, host-issued identity for this evaluator invocation.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub cell_id: String,
    /// Provider call that started the cell.
    pub outer_call_id: String,
    /// One-based host-assigned child ordinal.
    pub ordinal: u32,
    /// Canonical child tool name.
    pub child_tool: String,
}

impl CodeCellLineage {
    /// Include the recorded operating-system target of a host-issued child call.
    pub fn approval_label_for_call(&self, call_id: Option<&str>) -> String {
        let child = self.approval_label();
        let id = call_id.unwrap_or_default();
        if id.starts_with(CodeWorkspaceTarget::Host.child_call_prefix()) {
            format!("Host operating system · {child}")
        } else if id.starts_with(CodeWorkspaceTarget::Isolated.child_call_prefix()) {
            format!("Isolated run workspace · {child}")
        } else {
            child
        }
    }

    /// Bounded plain-text attribution for an approval of the concrete child action.
    pub fn approval_label(&self) -> String {
        fn identifier(value: &str) -> String {
            value
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
                .take(128)
                .collect()
        }
        format!(
            "{} · child {} of code cell {} (parent call {})",
            identifier(&self.child_tool),
            self.ordinal,
            identifier(&self.cell_id),
            identifier(&self.outer_call_id)
        )
    }
}

/// Operating-system target selected for a Code Mode workspace child.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodeWorkspaceTarget {
    /// Run-scoped files and a process with enforced filesystem grants.
    Isolated,
    /// The ordinary host executor under an acknowledged full-access session.
    Host,
}

/// Largest byte-preserving transfer between a Code Mode workspace and its project.
/// Individual filesystem permits and release policies can impose a lower limit.
pub const WORKSPACE_TRANSFER_LIMIT: usize = 4 * 1024 * 1024;

impl CodeWorkspaceTarget {
    /// Prefix on the host-generated child call ID, retained with its existing
    /// causation ID in signed effects, approvals and journals.
    pub const fn child_call_prefix(self) -> &'static str {
        match self {
            Self::Isolated => "workspace-isolated.",
            Self::Host => "workspace-host.",
        }
    }
}

/// Correlation identifiers copied through journal, policy, and workflow events.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecutionContext {
    /// Transient executor hint supplied only by the admitted workspace dispatcher.
    #[serde(skip)]
    pub code_workspace: Option<CodeWorkspaceTarget>,
    /// Bind an isolated command's explicit use of existing egress grants into
    /// the approved request. Only an in-process workspace binding can use it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub code_workspace_network: bool,
    /// Transient proof that the owning runtime is brokering a bounded file transfer.
    #[serde(skip)]
    pub code_workspace_transfer: bool,
    /// Parent evaluator identity when this operation runs inside a code cell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_cell: Option<CodeCellLineage>,
    /// Remaining verified-image capacity for this pending tool turn. This
    /// trusted dispatch hint is recomputed from canonical messages, never journaled.
    #[serde(skip)]
    pub image_input_budget: Option<crate::ImageInputBudget>,
    /// Correlation identifier for the whole operation.
    pub correlation_id: String,
    /// Identifier of the event or request that caused this operation.
    pub causation_id: Option<String>,
    /// Active session identifier.
    pub session_id: Option<String>,
    /// Active run identifier.
    pub run_id: Option<String>,
    /// Active bounded-autonomy goal.
    pub goal_id: Option<String>,
    /// Approved plan lineage for this run.
    pub plan_id: Option<String>,
    /// Active Plan Mode update target.
    ///
    /// This is an in-process dispatch hint and never durable provenance.
    #[serde(skip)]
    pub draft_plan_id: Option<String>,
    /// Expected optimistic revision for the active Plan Mode update target.
    ///
    /// This is an in-process dispatch hint and never durable provenance.
    #[serde(skip)]
    pub draft_plan_revision: Option<u64>,
    /// Durable child-agent job lineage for this run.
    pub subagent_id: Option<String>,
    /// Declarative active skill identities; these do not grant capabilities.
    #[serde(default)]
    pub skill_ids: Vec<String>,
    /// Immutable OCI manifest identities visible to the run; never capability grants.
    #[serde(default)]
    pub plugin_digests: std::collections::BTreeMap<String, String>,
    /// Exact model-visible tool ceiling for the current turn.
    ///
    /// This is an in-process dispatch hint rather than durable provenance. It is skipped
    /// by journal serialization so adding discovery scoping does not change stored event
    /// schemas or make new events unreadable by an older release.
    #[serde(skip)]
    pub offered_tools: Vec<String>,
    /// Pinned workflow identifier.
    pub workflow_id: Option<String>,
    /// Pinned workflow content hash.
    pub workflow_hash: Option<String>,
    /// Active workflow step identifier.
    pub step_id: Option<String>,
    /// One-based workflow attempt number.
    pub attempt: Option<u32>,
}

impl ExecutionContext {
    /// Approval attribution for this concrete child, including its OS target when present.
    /// Historical events and ordinary children retain the original label. A label
    /// is for display only and never confers workspace execution authority.
    pub fn code_child_approval_label(&self) -> Option<String> {
        Some(
            self.code_cell
                .as_ref()?
                .approval_label_for_call(self.causation_id.as_deref()),
        )
    }
}

/// An event before the journal assigns durable envelope fields.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NewEvent {
    /// Event schema version.
    pub event_version: u16,
    /// Aggregate stream identifier.
    pub stream_id: String,
    /// Required optimistic concurrency version.
    pub expected_stream_version: u64,
    /// Security and product classification.
    pub classification: EventClassification,
    /// Versioned event name.
    pub event_type: String,
    /// Actor responsible for the event.
    pub actor: Actor,
    /// Shared execution context.
    pub context: ExecutionContext,
    /// Logical event payload, encoded and protected by the journal adapter.
    pub payload: Value,
}

/// Stable payload descriptor retained for encrypted and plaintext journal formats.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EncryptedPayload {
    /// Key identifier, never key material.
    pub key_id: String,
    /// Authenticated encryption or plaintext encoding algorithm.
    pub algorithm: String,
    /// Hex-encoded nonce, empty for plaintext payloads.
    pub nonce: String,
    /// Hex-encoded ciphertext/tag or canonical plaintext JSON bytes.
    pub ciphertext: String,
    /// Hash of canonical plaintext bytes.
    pub plaintext_hash: String,
}

/// Immutable event journal envelope.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventEnvelope {
    /// Envelope schema version.
    pub schema_version: u16,
    /// Event schema version.
    pub event_version: u16,
    /// `UUIDv7` event identifier.
    pub event_id: String,
    /// Monotonic sequence across all streams.
    pub global_sequence: u64,
    /// Aggregate stream identifier.
    pub stream_id: String,
    /// One-based stream version.
    pub stream_version: u64,
    /// Security and product classification.
    pub classification: EventClassification,
    /// Versioned event name.
    pub event_type: String,
    /// Actor responsible for the event.
    pub actor: Actor,
    /// Shared execution context.
    pub context: ExecutionContext,
    /// UTC RFC3339 timestamp.
    pub occurred_at: String,
    /// Encrypted event payload.
    pub payload: EncryptedPayload,
    /// Hash of the previous record, or all zeroes for genesis.
    pub previous_hash: String,
    /// Hash of the complete chained record.
    pub record_hash: String,
}

/// Redacted immutable journal evidence suitable for external audit sinks.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditEvidence {
    /// Evidence schema version.
    pub schema_version: u16,
    /// Source event schema version.
    pub event_version: u16,
    /// Source event identifier.
    pub event_id: String,
    /// Source global sequence.
    pub global_sequence: u64,
    /// Aggregate stream identifier.
    pub stream_id: String,
    /// Aggregate stream version.
    pub stream_version: u64,
    /// Security and product classification.
    pub classification: EventClassification,
    /// Versioned event name.
    pub event_type: String,
    /// Actor responsible for the source event.
    pub actor: Actor,
    /// Correlation metadata for the source event.
    pub context: ExecutionContext,
    /// Source UTC RFC3339 timestamp.
    pub occurred_at: String,
    /// Encryption key identifier, never key material.
    pub payload_key_id: String,
    /// Authenticated payload encryption algorithm.
    pub payload_algorithm: String,
    /// Hash of canonical plaintext payload bytes.
    pub payload_plaintext_hash: String,
    /// Previous journal record hash.
    pub previous_hash: String,
    /// Source journal record hash.
    pub record_hash: String,
}

/// An append-only signed chain checkpoint.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SignedCheckpoint {
    /// Last covered global sequence.
    pub global_sequence: u64,
    /// Last covered record hash.
    pub record_hash: String,
    /// Signing key identifier.
    pub key_id: String,
    /// Signature algorithm.
    pub algorithm: String,
    /// Hex-encoded signature.
    pub signature: String,
    /// UTC RFC3339 creation time.
    pub created_at: String,
}

/// Journal verification performed before a runtime becomes writable.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartupVerificationMode {
    /// Trust a versioned full-verification attestation and verify only the later tail.
    #[default]
    Incremental,
    /// Verify the complete journal before every writable open.
    Full,
}

/// Trust state attached to a separately protected journal anchor.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecureAnchorStatus {
    /// The anchor may be used for its declared verification profile.
    #[default]
    Verified,
    /// A deterministic integrity failure requires a successful full verification.
    Quarantined,
}

/// Separately protected journal-head attestation.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecureAnchor {
    /// Serialized anchor format. Legacy sequence/hash anchors are read as version one.
    pub format_version: u16,
    /// Highest independently protected global sequence.
    pub sequence: u64,
    /// Record hash at `sequence`.
    pub hash: String,
    /// Verification profile that established this attestation, when known.
    pub verification_profile: Option<String>,
    /// Whether the attestation remains trusted for writable startup.
    pub status: SecureAnchorStatus,
}

/// Work performed by one journal adapter during startup verification.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StartupVerificationReport {
    /// Configured startup verification policy.
    pub configured_mode: StartupVerificationMode,
    /// Actual path: `empty`, `bootstrap_full`, `incremental`, or `full`.
    pub path: String,
    /// First global sequence inspected during startup, if any.
    pub verified_from_sequence: Option<u64>,
    /// Journal head established by startup verification.
    pub verified_through_sequence: u64,
    /// Number of event envelopes cryptographically inspected during startup.
    pub verified_event_count: u64,
    /// Secure-anchor format loaded or written by startup.
    pub anchor_format_version: Option<u16>,
}

/// One journal event queued for deterministic projection replay.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectionWorkItem {
    /// Global journal sequence to apply.
    pub global_sequence: u64,
    /// Event identifier expected at that sequence.
    pub event_id: String,
}

/// Durable retry and readiness state for one external-work consumer.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExternalWorkRetryState {
    /// Stable versioned consumer identity.
    pub consumer: String,
    /// Global sequence whose processing failed.
    pub global_sequence: u64,
    /// Event identifier at that sequence, when it was available.
    pub event_id: Option<String>,
    /// Consecutive failures for this sequence.
    pub attempts: u32,
    /// Whether automatic retry is permitted.
    pub retryable: bool,
    /// UTC RFC3339 timestamp of the first consecutive failure.
    pub first_failed_at: String,
    /// UTC RFC3339 timestamp of the latest failure.
    pub last_failed_at: String,
    /// UTC RFC3339 time before which automatic retry is suppressed.
    pub next_retry_at: Option<String>,
    /// Stable bounded error category with no sensitive values.
    pub error_code: String,
    /// Bounded redacted diagnostic.
    pub error: String,
}

/// One atomic projection record change.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProjectionMutation {
    /// Create or replace a projection value.
    Upsert {
        /// Projection-local record key.
        key: String,
        /// Fully materialized projection value.
        value: Value,
    },
    /// Remove a projection value.
    Delete {
        /// Projection-local record key.
        key: String,
    },
}

/// Atomic projection update and optimistic position advance.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectionBatch {
    /// Stable projection name and schema version.
    pub projection: String,
    /// Position the caller observed before projecting.
    pub expected_position: u64,
    /// Last global sequence represented by this batch.
    pub through_sequence: u64,
    /// Zero or more record changes. Empty batches still advance the position.
    pub mutations: Vec<ProjectionMutation>,
}

/// Bounded projection readiness and lag report.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectionStatus {
    /// Projection name.
    pub projection: String,
    /// Last applied global journal sequence.
    pub position: u64,
    /// Current journal head.
    pub journal_head: u64,
    /// Number of unapplied journal records.
    pub lag: u64,
    /// Whether the projection can serve current reads.
    pub ready: bool,
}

/// Declared risk passed into policy as non-authoritative input.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RiskInput {
    /// Whether an assessment is available.
    pub status: RiskStatus,
    /// Optional bounded risk level.
    pub level: Option<String>,
    /// Optional bounded explanation.
    pub reason: Option<String>,
}

/// Strict model-assisted assessment returned to the effect gateway.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RiskAssessment {
    /// Bounded advisory risk level.
    pub risk_level: RiskLevel,
    /// Advisory recommendation interpreted by the gateway and policy.
    pub recommended_decision: RiskRecommendation,
    /// Short human-readable explanation with no secret material.
    pub reason: String,
}

/// Policy-released notice that a low-risk approval review completed automatically.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutomaticApprovalNotice {
    /// Canonical effect action reviewed by policy.
    pub action: String,
    /// Bounded display resource associated with the effect.
    pub resource: String,
    /// Advisory risk level accepted by the gateway.
    pub risk_level: RiskLevel,
    /// Short policy-released explanation from the risk review.
    pub reason: String,
}

/// Bounded reason an automatic approval review could not produce a decision.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskReviewFailure {
    /// The configured evaluator or its provider could not be reached.
    EvaluatorUnavailable,
    /// The evaluator response failed the strict assessment contract.
    InvalidAssessment,
}

/// Policy-released notice that risk-auto fell back to explicit approval.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RiskReviewFallbackNotice {
    /// Canonical effect action whose review failed.
    pub action: String,
    /// Bounded display resource associated with the effect.
    pub resource: String,
    /// Sanitized failure category suitable for an attached user.
    pub failure: RiskReviewFailure,
    /// Short policy-released explanation without provider diagnostics.
    pub reason: String,
}

/// Non-blocking policy notice transported to an attached interactive client.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ApprovalReviewNotice {
    /// A low-risk review granted the approval obligation automatically.
    AutomaticApproval {
        /// Released automatic approval details.
        notice: AutomaticApprovalNotice,
    },
    /// A failed evaluator review requires explicit operator approval.
    RiskReviewFallback {
        /// Released fallback details.
        notice: RiskReviewFallbackNotice,
    },
}

/// A reference to a credential whose value is deliberately absent.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialReference {
    /// Configuration reference such as `env:OPENAI_API_KEY`.
    pub reference: String,
    /// Hash that can prove which value was used without disclosing it.
    pub value_hash: Option<String>,
}
