//! Closed, bounded management operations over the existing authenticated connector.
//! These are online requests, never queued tasks or generic SDK/RPC forwarding.
use colossus_sdk::{
    ApiError, CreateWorkflowScheduleRequest, DeleteWorkflowScheduleRequest,
    SetWorkflowScheduleEnabledRequest, StartWorkflowRunRequest,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Capability gates the additive envelopes; old peers cannot silently ignore mutations.
pub const RESOURCE_CAPABILITY: &str = "runtime.resources.v1";
/// Additive configured-model read; clients discover this before sending the new operation.
pub const MODEL_CATALOG_CAPABILITY: &str = "runtime.model_catalog.v1";
/// The authenticated worker supports explicit run tool interfaces.
pub const CODE_MODE_CAPABILITY: &str = "tools.code_mode.v1";
/// The authenticated connection can honor an explicitly selected Direct interface.
pub const DIRECT_INTERFACE_CAPABILITY: &str = "tools.direct_interface.v1";

/// Bind a Direct override to a released role profile, independently of evaluator readiness.
pub fn advertises_direct(profiles: &[colossus_sdk::ToolInterfaceProfile]) -> bool {
    profiles.iter().any(|profile| {
        profile
            .allowed_interfaces
            .contains(&colossus_sdk::ToolInterface::Direct)
    })
}

/// Require connection support for a strict override before inspecting the role-specific proof.
pub fn advertises_interface(
    capabilities: &[String],
    interface: colossus_sdk::ToolInterface,
) -> bool {
    capabilities.iter().any(|cap| {
        cap == CODE_MODE_CAPABILITY
            || (interface == colossus_sdk::ToolInterface::Direct
                && cap == DIRECT_INTERFACE_CAPABILITY)
    })
}

/// Supplemental proof for model overrides on this connection. Legacy readers see
/// only the ordinary role interfaces in the original strict JSON envelope.
#[derive(Default, Serialize, Deserialize)]
pub struct ModelInterfaceSupport {
    /// Workspace information from this connection's authenticated execution client.
    /// Earlier connectors cannot distinguish it from stale enrollment metadata.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workspace_capabilities: Vec<String>,
    /// Tool capability of each explicitly selected configured model.
    pub model_tool_calls: BTreeMap<String, bool>,
    /// Additional role choices requiring a confirmed tool-capable override.
    pub role_interfaces: BTreeMap<String, Vec<colossus_sdk::ToolInterface>>,
}

/// Allow only a single known target and bounded flags for the active connection.
/// These describe available tools and never grant authority to a queued task.
pub fn workspace_hints(capabilities: &[String]) -> Vec<String> {
    let has = |name: &str| capabilities.iter().any(|cap| cap == name);
    let mut hints: Vec<_> = [
        "tools.workspace.compute.v1",
        "tools.workspace.isolated.v1",
        "tools.workspace.host.v1",
    ]
    .into_iter()
    .filter(|target| has(target))
    .map(str::to_owned)
    .collect();
    if hints.len() != 1 {
        return Vec::new();
    }
    if !has("tools.workspace.compute.v1") {
        for name in [
            "tools.workspace.read.v1",
            "tools.workspace.write.v1",
            "tools.workspace.node.v1",
            "tools.workspace.python.v1",
        ] {
            if has(name) {
                hints.push(name.into());
            }
        }
    }
    hints
}

/// Replace any enrollment hints with the SDK evidence attached to this Hello.
pub fn bind_workspace_hints(capabilities: &mut Vec<String>, support: &ModelInterfaceSupport) {
    capabilities.retain(|cap| !cap.starts_with("tools.workspace."));
    if capabilities.iter().any(|cap| cap == CODE_MODE_CAPABILITY) {
        capabilities.extend(workspace_hints(&support.workspace_capabilities));
    }
}

/// Decode the strict legacy model records and any supplemental capability proof.
pub fn configured_models(
    value: serde_json::Value,
) -> Result<Vec<colossus_sdk::ConfiguredModelProfile>, serde_json::Error> {
    #[derive(Deserialize)]
    struct Catalog {
        model_profiles: Vec<colossus_sdk::ConfiguredModelProfile>,
        #[serde(default)]
        model_tool_calls: BTreeMap<String, Option<bool>>,
    }
    let mut catalog: Catalog = serde_json::from_value(value)?;
    for model in &mut catalog.model_profiles {
        if let Some(Some(reported)) = catalog.model_tool_calls.get(&model.profile) {
            model.tool_calls = Some(*reported && model.tool_calls != Some(false));
        }
    }
    Ok(catalog.model_profiles)
}

/// Produce role records readable by connectors that strictly decode the original profile.
pub fn legacy_role_interfaces(
    profiles: &[colossus_sdk::ToolInterfaceProfile],
) -> Vec<colossus_sdk::ToolInterfaceProfile> {
    profiles
        .iter()
        .cloned()
        .map(|mut profile| {
            profile.model_override_interfaces.clear();
            profile
        })
        .collect()
}

/// Join a separate model-override proof to its original role record.
pub fn bind_role_overrides(
    profiles: &mut [colossus_sdk::ToolInterfaceProfile],
    overrides: &BTreeMap<String, Vec<colossus_sdk::ToolInterface>>,
) {
    for profile in profiles {
        if let Some(interfaces) = overrides.get(&profile.role) {
            profile.model_override_interfaces.clone_from(interfaces);
        }
    }
}

/// Verify the execution role's released interface on this exact Fleet connection.
pub fn permits_tool_interface(
    capabilities: &[String],
    profiles: &[colossus_sdk::ToolInterfaceProfile],
    request: &colossus_sdk::CreateRunRequest,
    selected_model_tools: Option<bool>,
) -> bool {
    let Some(interface) = request.tool_interface else {
        return true;
    };
    let role = tool_interface_role(request);
    advertises_interface(capabilities, interface)
        && profiles.len() <= 64
        && profiles
            .iter()
            .filter(|profile| profile.role == role)
            .count()
            == 1
        && profiles.iter().any(|profile| {
            let choices = if selected_model_tools == Some(true)
                && request.model_profile.is_some()
                && !profile.model_override_interfaces.is_empty()
            {
                &profile.model_override_interfaces
            } else {
                &profile.allowed_interfaces
            };
            profile.role == role
                && choices.contains(&interface)
                && (interface == colossus_sdk::ToolInterface::Direct
                    || request.model_profile.is_none()
                    || selected_model_tools == Some(true))
        })
}

/// Logical role that executes tool calls for the supplied run mode.
pub fn tool_interface_role(request: &colossus_sdk::CreateRunRequest) -> &str {
    if request.mode == colossus_sdk::RunMode::Research {
        "research_worker"
    } else {
        &request.role
    }
}
/// Settle an incompatible Fleet request with certainty only when no previous
/// handoff could have reached a runtime.
pub fn unsupported_tool_interface(previous_dispatch: bool) -> crate::CloudReply {
    use colossus_sdk::{ApiError, ApiErrorCode, ApiErrorReason, ApiOutcomeCertainty};
    let (code, reason, outcome, message) = if previous_dispatch {
        (
            ApiErrorCode::OutcomeUnknown,
            ApiErrorReason::OutcomeUnknown,
            ApiOutcomeCertainty::Unknown,
            "A previous connector may have accepted this run; the current connector cannot reconcile its tool interface.",
        )
    } else {
        (
            ApiErrorCode::FailedPrecondition,
            ApiErrorReason::InvalidArgument,
            ApiOutcomeCertainty::Known,
            "This Fleet connection does not support the requested tool interface.",
        )
    };
    crate::CloudReply::Failed {
        error: ApiError {
            code,
            reason,
            outcome,
            message: message.into(),
            correlation_id: None,
            retryable: false,
            violations: Vec::new(),
        },
    }
}

/// Additive canonical transcript reads; older connectors must reject before dispatch.
pub const TRANSCRIPT_CAPABILITY: &str = "conversations.transcript.v1";
/// Independent unary management admission, leaving run watches unaffected.
pub const MAX_RESOURCE_REQUESTS: usize = 4;
/// Definition and immutable-input request budget, including the JSON envelope.
pub const MAX_RESOURCE_REQUEST_BYTES: usize = 256 * 1024;

/// Caller-bound public resources. Runtime selection and owner identity are not arguments.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
#[allow(missing_docs)]
pub enum ResourceOperation {
    Context,
    /// Credential-free configured choices from this application's authenticated SDK.
    ModelCatalog {},
    /// Original released human conversation, resolved through one visible source run.
    ReadSessionTranscript {
        source_run_id: String,
        page_token: Option<String>,
        page_size: u32,
    },
    ListWorkflows {
        after: Option<String>,
    },
    GetWorkflow {
        id: String,
    },
    ValidateWorkflow {
        yaml: String,
    },
    RegisterWorkflow {
        yaml: String,
        expected_hash: String,
        idempotency_key: String,
    },
    ListSchedules {
        after: Option<String>,
    },
    GetSchedule {
        id: String,
    },
    CreateSchedule {
        request: Box<CreateWorkflowScheduleRequest>,
    },
    SetScheduleEnabled {
        request: SetWorkflowScheduleEnabledRequest,
    },
    DeleteSchedule {
        request: DeleteWorkflowScheduleRequest,
    },
    ListWorkflowRuns {
        workflow_id: String,
        after: Option<String>,
    },
    GetWorkflowRun {
        id: String,
    },
    StartWorkflowRun {
        request: StartWorkflowRunRequest,
    },
    ListPlugins,
}
impl ResourceOperation {
    /// True only for public mutations; no automatically retried management writes.
    pub fn is_mutation(&self) -> bool {
        matches!(
            self,
            Self::RegisterWorkflow { .. }
                | Self::CreateSchedule { .. }
                | Self::SetScheduleEnabled { .. }
                | Self::DeleteSchedule { .. }
                | Self::StartWorkflowRun { .. }
        )
    }
    /// Additional cloud authority required beyond project read permission.
    pub fn permission(&self) -> ResourcePermission {
        match self {
            Self::ModelCatalog {} | Self::CreateSchedule { .. } | Self::StartWorkflowRun { .. } => {
                ResourcePermission::Execute
            }
            Self::RegisterWorkflow { .. }
            | Self::SetScheduleEnabled { .. }
            | Self::DeleteSchedule { .. } => ResourcePermission::Control,
            _ => ResourcePermission::Read,
        }
    }
    /// Reject malformed/oversized strings before admission or forwarding.
    pub fn validate(&self) -> bool {
        let id = |s: &str| !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control);
        let cursor = |s: &Option<String>| {
            s.as_ref().is_none_or(|v| {
                !v.is_empty() && v.len() <= 4096 && !v.chars().any(char::is_control)
            })
        };
        let yaml = |s: &str| !s.trim().is_empty() && s.len() <= 192 * 1024;
        match self {
            Self::Context | Self::ModelCatalog {} | Self::ListPlugins => true,
            Self::ReadSessionTranscript {
                source_run_id,
                page_token,
                page_size,
            } => id(source_run_id) && cursor(page_token) && *page_size <= 32,
            Self::ListWorkflows { after } | Self::ListSchedules { after } => cursor(after),
            Self::GetWorkflow { id: value }
            | Self::GetSchedule { id: value }
            | Self::GetWorkflowRun { id: value } => id(value),
            Self::ValidateWorkflow { yaml: value } => yaml(value),
            Self::RegisterWorkflow {
                yaml: value,
                expected_hash,
                idempotency_key,
            } => yaml(value) && id(expected_hash) && id(idempotency_key),
            Self::CreateSchedule { request } => {
                id(&request.schedule_id) && id(&request.idempotency_key)
            }
            Self::SetScheduleEnabled { request } => id(&request.schedule_id) && id(&request.etag),
            Self::DeleteSchedule { request } => id(&request.schedule_id) && id(&request.etag),
            Self::ListWorkflowRuns { workflow_id, after } => id(workflow_id) && cursor(after),
            Self::StartWorkflowRun { request } => {
                id(&request.workflow_id)
                    && id(&request.expected_hash)
                    && id(&request.idempotency_key)
            }
        }
    }
}
/// Project-level gate; the local SDK enforces its separate scopes and ownership again.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(missing_docs)]
pub enum ResourcePermission {
    Read,
    Execute,
    Control,
}
/// Released resource response, or a safe public API error with outcome certainty.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
#[allow(missing_docs)]
pub enum ResourceReply {
    Result { value: serde_json::Value },
    Failed { error: ApiError },
}
