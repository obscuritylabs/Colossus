//! Portable calendar and task intent; timezone calculations belong to the workflow service.
use super::*;

/// Daily or selected-weekday recurrence in a named IANA timezone.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowCalendar {
    /// Named timezone, such as `America/New_York`.
    pub timezone: String,
    /// Local wall-clock time in strict `HH:mm` form.
    pub time: String,
    /// ISO weekdays (Monday=1); empty means every day.
    pub weekdays: Vec<u8>,
}

/// Select the model-facing tool surface without granting additional capabilities.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolInterface {
    /// Advertise the existing direct tool catalog.
    #[default]
    Direct,
    /// Offer the evaluator alongside the direct catalog.
    Hybrid,
    /// Offer only the evaluator while retaining the inner tool ceiling.
    CodeOnly,
    /// Offer only the evaluator and its authorized workspace operations.
    WorkspaceOnly,
}

impl ToolInterface {
    /// Default deployment choices, compatible with clients predating Workspace-only.
    pub const DEFAULT_ALLOWED: [Self; 3] = [Self::Direct, Self::Hybrid, Self::CodeOnly];

    /// Supported interfaces in stable user-facing order.
    pub const ALL: [Self; 4] = [
        Self::Direct,
        Self::Hybrid,
        Self::CodeOnly,
        Self::WorkspaceOnly,
    ];

    /// Stable wire spelling shared by configuration and SDKs.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::Hybrid => "hybrid",
            Self::CodeOnly => "code_only",
            Self::WorkspaceOnly => "workspace_only",
        }
    }
}

impl std::str::FromStr for ToolInterface {
    type Err = &'static str;
    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "direct" => Ok(Self::Direct),
            "hybrid" => Ok(Self::Hybrid),
            "code_only" => Ok(Self::CodeOnly),
            "workspace_only" => Ok(Self::WorkspaceOnly),
            _ => Err("unknown tool interface"),
        }
    }
}

/// Display-safe differences that prevent exact replay of a released Messages exchange.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplaySetupChange {
    /// Tool interface inferred from the saved provider request, when available.
    pub saved_interface: Option<ToolInterface>,
    /// Interface selected for the new turn, when known by the caller.
    pub requested_interface: Option<ToolInterface>,
    /// The saved provider route or reasoning effort could not be verified.
    pub route_changed: bool,
    /// The saved tool declarations do not match the currently authorized projection.
    pub tools_changed: bool,
    /// The saved interface is disabled or unavailable on the current placement.
    pub saved_interface_unavailable: bool,
}

/// Caller-visible tool interfaces allowed on one placement for a logical role.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolInterfaceProfile {
    /// Logical role using this default.
    pub role: String,
    /// Operator-configured role default, even when the placement cannot honor it.
    pub default_interface: ToolInterface,
    /// Interfaces supported on this placement and within the caller ceiling.
    pub allowed_interfaces: Vec<ToolInterface>,
    /// Choices for a tool-capable model override when the default route cannot use tools.
    /// An empty list inherits the ordinary role choices.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub model_override_interfaces: Vec<ToolInterface>,
    /// Bounded user-facing explanation for unavailable choices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
}

/// Configured model selection for an agent step, never a provider endpoint or credential.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowAgentOptions {
    /// Optional host-validated tool surface for this agent step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_interface: Option<ToolInterface>,
    /// Existing configured model profile; absent uses the primary role.
    pub model_profile: Option<String>,
    /// Per-step reasoning effort; absent uses the profile's configured setting.
    pub reasoning_effort: Option<ReasoningEffort>,
}

/// Reviewed simple task backed by an immutable one-step workflow.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowTask {
    /// Human-readable task name.
    pub name: String,
    /// Plain-language instructions passed as data to the agent.
    pub instructions: String,
    /// Explicit registered tools the model may request through normal policy.
    #[serde(default)]
    pub tools: Vec<String>,
    /// Configured execution preferences.
    #[serde(default)]
    pub options: WorkflowAgentOptions,
}
