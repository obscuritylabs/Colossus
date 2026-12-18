use std::collections::{BTreeMap, BTreeSet};

use colossus_sdk::{validate_managed_model_identifier, validate_managed_provider_base_url};
use serde::{Deserialize, Serialize};

use crate::{
    desktop_settings::{
        AccessProfileSetting, DesktopSettings, ExecutionBoundarySetting, MAX_MANAGED_MODELS,
        MAX_MANAGED_PROVIDERS, ModelCapabilitiesSetting, ModelSetting, ProviderKindSetting,
        ProviderSetting, ReasoningEffortSetting, WorkspaceProfile, WorkspaceSetting,
        provider_base_url,
    },
    dto::{CommandErrorDto, ConnectionStatusDto},
};

const MODEL_ID_GUIDANCE: &str = "Model ID must use only letters, numbers, hyphens, underscores, periods, colons, or slashes (up to 256 ASCII characters).";
const MAX_PROFILE_BYTES: usize = 64;
pub(crate) const MANAGED_MODEL_ROLES: [&str; 7] = [
    "primary",
    "risk_evaluator",
    "context_summarizer",
    "subagent_default",
    "research_planner",
    "research_worker",
    "research_synthesizer",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DesktopReleaseChannelDto {
    Development,
    Stable,
    DeveloperPreview,
    ValidationOnly,
}

impl DesktopReleaseChannelDto {
    pub(crate) fn current() -> Self {
        match env!("COLOSSUS_DESKTOP_RELEASE_CHANNEL") {
            "development" => Self::Development,
            "stable" => Self::Stable,
            "developer_preview" => Self::DeveloperPreview,
            "validation_only" => Self::ValidationOnly,
            _ => unreachable!("the desktop build script validates the release channel"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RuntimeTargetKindDto {
    ManagedLocal,
    ExternalDaemon,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ManagedRuntimeStateDto {
    NeedsWorkspace,
    NeedsProvider,
    Starting,
    Ready,
    Restarting,
    Stopping,
    Failed,
}

/// Renderer-safe approval behavior for the app-owned Managed Local worker.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[repr(u8)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DesktopApprovalModeDto {
    Deny = 0,
    #[default]
    Ask = 1,
    RiskAuto = 2,
    FullAccess = 3,
}

impl DesktopApprovalModeDto {
    pub(crate) const fn worker_mode(self) -> colossus_worker_protocol::WorkerApprovalMode {
        match self {
            Self::Deny => colossus_worker_protocol::WorkerApprovalMode::Deny,
            Self::Ask => colossus_worker_protocol::WorkerApprovalMode::Ask,
            Self::RiskAuto => colossus_worker_protocol::WorkerApprovalMode::RiskAuto,
            Self::FullAccess => colossus_worker_protocol::WorkerApprovalMode::FullAccess,
        }
    }

    pub(crate) const fn from_worker_mode(
        mode: colossus_worker_protocol::WorkerApprovalMode,
    ) -> Self {
        match mode {
            colossus_worker_protocol::WorkerApprovalMode::Deny => Self::Deny,
            colossus_worker_protocol::WorkerApprovalMode::Ask => Self::Ask,
            colossus_worker_protocol::WorkerApprovalMode::RiskAuto => Self::RiskAuto,
            colossus_worker_protocol::WorkerApprovalMode::FullAccess => Self::FullAccess,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum RuntimeFailureCodeDto {
    Integrity,
    Permission,
    WorkspaceBusy,
    Configuration,
    Authentication,
    Provider,
    CrashLoop,
    Transport,
    Internal,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WorkspaceSummaryDto {
    pub(crate) workspace_id: String,
    pub(crate) display_name: String,
    pub(crate) display_path: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SpaceSummaryDto {
    pub(crate) space_id: String,
    pub(crate) target_id: String,
    pub(crate) display_name: String,
    pub(crate) display_path: String,
    pub(crate) archived: bool,
    pub(crate) last_opened_at_ms: u64,
    pub(crate) last_activity_at: Option<String>,
    pub(crate) state: String,
    pub(crate) message: String,
    pub(crate) selected: bool,
    pub(crate) attention_count: u32,
    pub(crate) provider_configured: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SpaceAttentionDto {
    pub(crate) space_id: String,
    pub(crate) target_id: String,
    pub(crate) attention_count: u32,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SpaceStatusEventDto {
    pub(crate) space_id: String,
    pub(crate) target_id: String,
    pub(crate) display_name: String,
    pub(crate) archived: bool,
    pub(crate) state: String,
    pub(crate) selected: bool,
    pub(crate) attention_count: u32,
    pub(crate) last_activity_at: Option<String>,
}

impl SpaceSummaryDto {
    pub(crate) fn sleeping(profile: &WorkspaceProfile, selected: bool) -> Self {
        let provider_configured = profile
            .model_roles
            .get("primary")
            .and_then(|model_profile| {
                profile
                    .models
                    .iter()
                    .find(|model| &model.profile == model_profile)
            })
            .is_some_and(|model| {
                profile
                    .providers
                    .iter()
                    .any(|provider| provider.profile == model.provider_profile)
            });
        Self {
            space_id: profile.id.clone(),
            target_id: profile.id.clone(),
            display_name: profile.display_name.clone(),
            display_path: profile.workspace.display_path.clone(),
            archived: profile.archived,
            last_opened_at_ms: profile.last_opened_at_ms,
            last_activity_at: None,
            state: if profile.archived {
                "archived"
            } else {
                "sleeping"
            }
            .into(),
            message: if profile.archived {
                "Archived Workspace".into()
            } else if provider_configured {
                "Starts when selected".into()
            } else {
                "Configure a provider to start this Workspace".into()
            },
            selected,
            attention_count: 0,
            provider_configured,
        }
    }
}

impl From<&WorkspaceSetting> for WorkspaceSummaryDto {
    fn from(value: &WorkspaceSetting) -> Self {
        Self {
            workspace_id: value.id.clone(),
            display_name: value.display_name.clone(),
            display_path: value.display_path.clone(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RuntimeTargetDto {
    pub(crate) target_id: String,
    pub(crate) kind: RuntimeTargetKindDto,
    pub(crate) label: String,
    pub(crate) state: String,
    pub(crate) message: String,
    pub(crate) selected: bool,
    pub(crate) terminal_available: bool,
    pub(crate) workspace: Option<WorkspaceSummaryDto>,
    pub(crate) failure_code: Option<RuntimeFailureCodeDto>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ProviderSummaryDto {
    pub(crate) configured: bool,
    pub(crate) kind: Option<ProviderKindSetting>,
    pub(crate) model: String,
}

impl ProviderSummaryDto {
    pub(crate) fn from_settings(settings: &DesktopSettings) -> Self {
        settings
            .primary_model()
            .zip(settings.primary_provider())
            .map_or_else(
                || Self {
                    configured: false,
                    kind: None,
                    model: String::new(),
                },
                |(model, provider)| Self {
                    configured: true,
                    kind: Some(provider.kind),
                    model: model.model.clone(),
                },
            )
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DesktopStatusDto {
    pub(crate) release_channel: DesktopReleaseChannelDto,
    pub(crate) connection: ConnectionStatusDto,
    pub(crate) targets: Vec<RuntimeTargetDto>,
    pub(crate) selected_target_id: Option<String>,
    pub(crate) spaces: Vec<SpaceSummaryDto>,
    pub(crate) selected_space_id: Option<String>,
    pub(crate) managed_state: ManagedRuntimeStateDto,
    pub(crate) workspace: Option<WorkspaceSummaryDto>,
    pub(crate) provider: ProviderSummaryDto,
    pub(crate) codex_auth: crate::codex_auth::CodexAuthStatusDto,
    pub(crate) managed_model_configuration: ManagedModelConfigurationDto,
    pub(crate) access_profile: AccessProfileSetting,
    pub(crate) execution_boundary: ExecutionBoundarySetting,
    pub(crate) approval_mode: DesktopApprovalModeDto,
    pub(crate) terminal_enabled: bool,
    pub(crate) terminal_consent_pending: bool,
    pub(crate) additional_ca_bundle: CaBundleStatusDto,
    pub(crate) client_identity: ClientIdentityStatusDto,
    pub(crate) capabilities: DesktopCapabilitiesDto,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) tool_interface_profiles: Vec<ToolInterfaceProfileDto>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) model_tool_calls: BTreeMap<String, bool>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ToolInterfaceProfileDto {
    role: String,
    default_interface: colossus_sdk::ToolInterface,
    allowed_interfaces: Vec<colossus_sdk::ToolInterface>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    model_override_interfaces: Vec<colossus_sdk::ToolInterface>,
    #[serde(skip_serializing_if = "Option::is_none")]
    unavailable_reason: Option<String>,
}

impl From<colossus_sdk::ToolInterfaceProfile> for ToolInterfaceProfileDto {
    fn from(profile: colossus_sdk::ToolInterfaceProfile) -> Self {
        Self {
            role: profile.role,
            default_interface: profile.default_interface,
            allowed_interfaces: profile.allowed_interfaces,
            model_override_interfaces: profile.model_override_interfaces,
            unavailable_reason: profile.unavailable_reason,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SpaceSearchResultDto {
    pub(crate) space_id: String,
    pub(crate) space_name: String,
    pub(crate) target_id: String,
    pub(crate) run_id: String,
    pub(crate) session_id: String,
    pub(crate) title: String,
    pub(crate) mode: String,
    pub(crate) status: String,
    pub(crate) updated_at: String,
    pub(crate) archived: bool,
    pub(crate) thread_archived: bool,
    pub(crate) attention: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SpaceSearchPageDto {
    pub(crate) results: Vec<SpaceSearchResultDto>,
    pub(crate) next_cursor: String,
}

/// Renderer-safe trust-bundle state without source or private storage paths.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CaBundleStatusDto {
    pub(crate) configured: bool,
    pub(crate) certificate_count: usize,
    pub(crate) fingerprints_sha256: Vec<String>,
}

impl CaBundleStatusDto {
    pub(crate) fn from_settings(settings: &DesktopSettings) -> Self {
        settings.additional_ca_bundle.as_ref().map_or_else(
            || Self {
                configured: false,
                certificate_count: 0,
                fingerprints_sha256: Vec::new(),
            },
            |bundle| Self {
                configured: true,
                certificate_count: bundle.certificate_count,
                fingerprints_sha256: bundle.fingerprints_sha256.clone(),
            },
        )
    }
}

/// Public certificate fingerprint and presence only; the key stays in native storage.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ClientIdentityStatusDto {
    pub(crate) configured: bool,
    pub(crate) leaf_fingerprint_sha256: Option<String>,
}

impl ClientIdentityStatusDto {
    pub(crate) fn from_settings(settings: &DesktopSettings) -> Self {
        Self {
            configured: settings.client_identity.is_some(),
            leaf_fingerprint_sha256: settings
                .client_identity
                .as_ref()
                .map(|identity| identity.leaf_fingerprint_sha256.clone()),
        }
    }
}

pub(crate) const CODE_MODE_CAPABILITY: &str = "tools.code_mode.v1";

/// Renderer-safe features advertised for the selected authenticated runtime.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
#[allow(clippy::struct_excessive_bools)] // Wire-compatible feature flags are independently optional.
pub(crate) struct DesktopCapabilitiesDto {
    pub(crate) goal: bool,
    pub(crate) research: bool,
    pub(crate) code_mode: bool,
    pub(crate) workspace_capabilities: Vec<String>,
    pub(crate) delegation: bool,
    pub(crate) plugins: bool,
    pub(crate) plugin_skill_selection: bool,
    pub(crate) model_selection: bool,
    pub(crate) tui: bool,
    pub(crate) shell_terminal: bool,
    pub(crate) process_sessions: bool,
    pub(crate) files: bool,
    pub(crate) artifacts: bool,
    pub(crate) plan_continuation: bool,
    pub(crate) session_activity: bool,
    pub(crate) session_activity_statistics: bool,
    pub(crate) workspace_activity_statistics: bool,
    pub(crate) conversation_export: bool,
    pub(crate) agent_inboxes: bool,
    pub(crate) update_available: bool,
    pub(crate) agent_workflows: bool,
    pub(crate) attachments: bool,
}

/// Renderer-safe result of an explicit native update check.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DesktopUpdateCheckDto {
    pub(crate) configured: bool,
    pub(crate) available: bool,
    pub(crate) current_version: String,
    pub(crate) version: Option<String>,
    pub(crate) channel: DesktopReleaseChannelDto,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ManagedProviderDto {
    pub(crate) profile: String,
    pub(crate) provider_kind: ProviderKindSetting,
    pub(crate) base_url: String,
    pub(crate) has_credential: bool,
    pub(crate) timeout_ms: Option<u64>,
    pub(crate) effective_timeout_ms: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ManagedModelDto {
    pub(crate) profile: String,
    pub(crate) provider_profile: String,
    pub(crate) model: String,
    pub(crate) context_window_tokens: u64,
    pub(crate) max_output_tokens: u64,
    pub(crate) capabilities: ModelCapabilitiesSetting,
    pub(crate) reasoning_effort: Option<ReasoningEffortSetting>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ManagedModelConfigurationDto {
    pub(crate) providers: Vec<ManagedProviderDto>,
    pub(crate) models: Vec<ManagedModelDto>,
    pub(crate) roles: BTreeMap<String, String>,
}

impl ManagedModelConfigurationDto {
    pub(crate) fn from_settings(settings: &DesktopSettings) -> Self {
        Self {
            providers: settings
                .providers
                .iter()
                .map(|provider| ManagedProviderDto {
                    profile: provider.profile.clone(),
                    provider_kind: provider.kind,
                    base_url: provider.base_url.clone(),
                    has_credential: provider.credential_id.is_some(),
                    timeout_ms: provider.timeout_ms,
                    effective_timeout_ms: provider.effective_timeout_ms(),
                })
                .collect(),
            models: settings
                .models
                .iter()
                .map(|model| ManagedModelDto {
                    profile: model.profile.clone(),
                    provider_profile: model.provider_profile.clone(),
                    model: model.model.clone(),
                    context_window_tokens: model.context_window_tokens,
                    max_output_tokens: model.max_output_tokens,
                    capabilities: model.capabilities,
                    reasoning_effort: model.reasoning_effort,
                })
                .collect(),
            roles: settings.model_roles.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum CredentialActionInput {
    None,
    Reuse,
    Replace,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ManagedProviderInput {
    pub(crate) profile: String,
    pub(crate) provider_kind: ProviderKindSetting,
    pub(crate) base_url: String,
    pub(crate) timeout_ms: Option<u64>,
    pub(crate) credential_action: CredentialActionInput,
    #[serde(default)]
    pub(crate) credential_id: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ManagedModelInput {
    pub(crate) profile: String,
    pub(crate) provider_profile: String,
    pub(crate) model: String,
    pub(crate) context_window_tokens: u64,
    pub(crate) max_output_tokens: u64,
    pub(crate) capabilities: ModelCapabilitiesSetting,
    #[serde(default)]
    pub(crate) reasoning_effort: Option<ReasoningEffortSetting>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ApplyManagedModelConfigurationInput {
    pub(crate) workspace_id: String,
    pub(crate) providers: Vec<ManagedProviderInput>,
    pub(crate) models: Vec<ManagedModelInput>,
    pub(crate) roles: BTreeMap<String, String>,
    pub(crate) access_profile: AccessProfileSetting,
    pub(crate) execution_boundary: ExecutionBoundarySetting,
}

impl ApplyManagedModelConfigurationInput {
    pub(crate) fn validate(&self) -> Result<(), CommandErrorDto> {
        if uuid::Uuid::parse_str(&self.workspace_id).is_err() {
            return Err(CommandErrorDto::invalid(
                "workspaceId",
                "The workspace selection is no longer valid.",
            ));
        }
        if self.providers.is_empty()
            || self.providers.len() > MAX_MANAGED_PROVIDERS
            || self.models.is_empty()
            || self.models.len() > MAX_MANAGED_MODELS
        {
            return Err(CommandErrorDto::invalid(
                "models",
                "Managed Local requires 1–16 providers and 1–64 models.",
            ));
        }
        let mut providers = BTreeSet::new();
        for provider in &self.providers {
            if provider.credential_id.is_some()
                && (provider.credential_action != CredentialActionInput::Reuse
                    || provider.provider_kind == ProviderKindSetting::Codex)
            {
                return Err(CommandErrorDto::invalid(
                    "credentialId",
                    "Only an API provider reusing a saved credential can select a credential.",
                ));
            }
            let provider_connection_valid = if provider.provider_kind == ProviderKindSetting::Codex
            {
                provider.base_url == provider_base_url(provider.provider_kind)
                    && provider.credential_action == CredentialActionInput::None
            } else {
                validate_managed_provider_base_url(&provider.base_url).is_ok()
            };
            if !valid_profile(&provider.profile)
                || !providers.insert(provider.profile.as_str())
                || provider.timeout_ms == Some(0)
                || !provider_connection_valid
            {
                return Err(CommandErrorDto::invalid(
                    "providers",
                    "A provider profile, URL, or timeout is invalid.",
                ));
            }
        }

        let mut models = BTreeSet::new();
        for model in &self.models {
            let safety = model.context_window_tokens.div_ceil(10).max(512);
            if !valid_profile(&model.profile)
                || !models.insert(model.profile.as_str())
                || !providers.contains(model.provider_profile.as_str())
            {
                return Err(CommandErrorDto::invalid(
                    "models",
                    "Each model needs a unique configuration ID and a configured provider connection.",
                ));
            }
            if validate_managed_model_identifier(&model.model).is_err() {
                return Err(CommandErrorDto::invalid("model", MODEL_ID_GUIDANCE));
            }
            if model.context_window_tokens < 1_024 {
                return Err(CommandErrorDto::invalid(
                    "contextWindowTokens",
                    "Context window must be at least 1,024 tokens.",
                ));
            }
            if model.max_output_tokens == 0 {
                return Err(CommandErrorDto::invalid(
                    "maxOutputTokens",
                    "Maximum output must be at least 1 token.",
                ));
            }
            if model
                .context_window_tokens
                .checked_sub(model.max_output_tokens)
                .and_then(|remaining| remaining.checked_sub(safety))
                .is_none_or(|input| input == 0)
            {
                return Err(CommandErrorDto::invalid(
                    "maxOutputTokens",
                    "Maximum output is too large for this context window. Leave room for input plus a safety reserve of 10% of the context window (at least 512 tokens).",
                ));
            }
        }
        if !self.roles.contains_key("primary")
            || self.roles.iter().any(|(role, profile)| {
                !MANAGED_MODEL_ROLES.contains(&role.as_str()) || !models.contains(profile.as_str())
            })
        {
            return Err(CommandErrorDto::invalid(
                "roles",
                "Model roles must reference configured model profiles and include primary.",
            ));
        }
        Ok(())
    }

    pub(crate) fn providers_with_credentials(
        &self,
        credential_ids: &BTreeMap<String, Option<String>>,
    ) -> Vec<ProviderSetting> {
        self.providers
            .iter()
            .map(|provider| ProviderSetting {
                credential_required: false,
                profile: provider.profile.clone(),
                kind: provider.provider_kind,
                base_url: provider.base_url.clone(),
                credential_id: credential_ids.get(&provider.profile).cloned().flatten(),
                timeout_ms: provider.timeout_ms,
            })
            .collect()
    }

    pub(crate) fn model_settings(&self) -> Vec<ModelSetting> {
        self.models
            .iter()
            .map(|model| ModelSetting {
                profile: model.profile.clone(),
                provider_profile: model.provider_profile.clone(),
                model: model.model.clone(),
                context_window_tokens: model.context_window_tokens,
                max_output_tokens: model.max_output_tokens,
                capabilities: model.capabilities,
                reasoning_effort: model.reasoning_effort,
            })
            .collect()
    }
}

fn valid_profile(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_PROFILE_BYTES
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ConfigureManagedRuntimeInput {
    pub(crate) workspace_id: String,
    pub(crate) provider_kind: ProviderKindSetting,
    pub(crate) model: String,
    pub(crate) access_profile: AccessProfileSetting,
    pub(crate) execution_boundary: ExecutionBoundarySetting,
    #[serde(default)]
    pub(crate) replace_credential: bool,
    #[serde(default)]
    pub(crate) base_url: Option<String>,
    #[serde(default)]
    pub(crate) credential_id: Option<String>,
    #[serde(default)]
    pub(crate) no_credential: bool,
    #[serde(default)]
    pub(crate) model_metadata: Option<SetupModelMetadataInput>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SetupModelMetadataInput {
    pub(crate) capabilities: Option<ModelCapabilitiesSetting>,
    pub(crate) context_window_tokens: Option<u64>,
    pub(crate) max_output_tokens: Option<u64>,
    pub(crate) tool_calls: Option<bool>,
    pub(crate) image_inputs: Option<bool>,
    pub(crate) streaming: Option<bool>,
}

impl ConfigureManagedRuntimeInput {
    pub(crate) fn validate(&self) -> Result<(), CommandErrorDto> {
        if let Some(base_url) = self.base_url.as_deref() {
            crate::provider_catalog::validate_setup_endpoint(self.provider_kind, base_url)?;
        }
        if self.credential_id.is_some()
            && (self.no_credential
                || self.replace_credential
                || self.provider_kind == ProviderKindSetting::Codex)
        {
            return Err(CommandErrorDto::invalid(
                "credentialId",
                "The credential selection conflicts with the provider authentication choice.",
            ));
        }
        if uuid::Uuid::parse_str(&self.workspace_id).is_err() {
            return Err(CommandErrorDto::invalid(
                "workspaceId",
                "The workspace selection is no longer valid.",
            ));
        }
        if validate_managed_model_identifier(&self.model).is_err() {
            return Err(CommandErrorDto::invalid("model", MODEL_ID_GUIDANCE));
        }
        if self.provider_kind == ProviderKindSetting::Codex && self.replace_credential {
            return Err(CommandErrorDto::invalid(
                "replaceCredential",
                "Codex uses the official ChatGPT sign-in instead of an API key.",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> ConfigureManagedRuntimeInput {
        ConfigureManagedRuntimeInput {
            workspace_id: uuid::Uuid::now_v7().to_string(),
            provider_kind: ProviderKindSetting::Compatible,
            model: "test-model".into(),
            access_profile: AccessProfileSetting::Development,
            execution_boundary: ExecutionBoundarySetting::WorkspaceIsolated,
            replace_credential: false,
            base_url: None,
            credential_id: None,
            no_credential: false,
            model_metadata: None,
        }
    }

    fn managed_input(base_url: &str) -> ApplyManagedModelConfigurationInput {
        ApplyManagedModelConfigurationInput {
            workspace_id: uuid::Uuid::now_v7().to_string(),
            providers: vec![ManagedProviderInput {
                profile: "local-provider".into(),
                provider_kind: ProviderKindSetting::Compatible,
                base_url: base_url.into(),
                timeout_ms: Some(30_000),
                credential_action: CredentialActionInput::None,
                credential_id: None,
            }],
            models: vec![ManagedModelInput {
                profile: "primary".into(),
                provider_profile: "local-provider".into(),
                model: "local-model".into(),
                context_window_tokens: 32_768,
                max_output_tokens: 4_096,
                capabilities: ModelCapabilitiesSetting {
                    tool_calls: false.into(),
                    streaming: true.into(),
                    image_inputs: false.into(),
                    ..Default::default()
                },
                reasoning_effort: None,
            }],
            roles: BTreeMap::from([
                ("primary".into(), "primary".into()),
                ("context_summarizer".into(), "primary".into()),
            ]),
            access_profile: AccessProfileSetting::Minimal,
            execution_boundary: ExecutionBoundarySetting::OfflineIsolated,
        }
    }

    #[test]
    fn managed_input_has_no_renderer_secret_surface() {
        let input = input();
        let debug = format!("{input:?}");
        assert!(!debug.contains("api_key"));
        assert!(input.validate().is_ok());
    }

    #[test]
    fn approval_modes_round_trip_to_the_worker() {
        for (mode, wire, worker) in [
            (
                DesktopApprovalModeDto::Deny,
                "\"deny\"",
                colossus_worker_protocol::WorkerApprovalMode::Deny,
            ),
            (
                DesktopApprovalModeDto::Ask,
                "\"ask\"",
                colossus_worker_protocol::WorkerApprovalMode::Ask,
            ),
            (
                DesktopApprovalModeDto::RiskAuto,
                "\"risk_auto\"",
                colossus_worker_protocol::WorkerApprovalMode::RiskAuto,
            ),
            (
                DesktopApprovalModeDto::FullAccess,
                "\"full_access\"",
                colossus_worker_protocol::WorkerApprovalMode::FullAccess,
            ),
        ] {
            assert_eq!(serde_json::to_string(&mode).expect("serialize"), wire);
            assert_eq!(
                serde_json::from_str::<DesktopApprovalModeDto>(wire).expect("deserialize"),
                mode
            );
            assert_eq!(mode.worker_mode(), worker);
            assert_eq!(DesktopApprovalModeDto::from_worker_mode(worker), mode);
        }
    }

    #[test]
    fn managed_input_accepts_the_renderer_provider_wire_values() {
        for (wire, expected) in [
            ("openai_responses", ProviderKindSetting::Responses),
            ("openai_compatible", ProviderKindSetting::Compatible),
            ("open_ai_codex", ProviderKindSetting::Codex),
        ] {
            let input: ConfigureManagedRuntimeInput = serde_json::from_value(serde_json::json!({
                "workspaceId": uuid::Uuid::now_v7().to_string(),
                "providerKind": wire,
                "model": "test-model",
                "accessProfile": "development",
                "executionBoundary": "workspace_isolated",
                "replaceCredential": false
            }))
            .expect("renderer request");

            assert_eq!(input.provider_kind, expected);
            assert!(input.validate().is_ok());
        }
    }

    #[test]
    fn allow_all_is_a_desktop_managed_profile() {
        let mut input = input();
        input.access_profile = AccessProfileSetting::AllowAll;
        assert!(input.validate().is_ok());
    }

    #[test]
    fn managed_configuration_accepts_https_and_loopback_http_without_credentials() {
        assert!(
            managed_input("https://models.example.test/v1")
                .validate()
                .is_ok()
        );
        assert!(
            managed_input("http://127.0.0.1:11434/v1")
                .validate()
                .is_ok()
        );
        assert!(
            managed_input("http://localhost:11434/v1")
                .validate()
                .is_ok()
        );
    }

    #[test]
    fn managed_configuration_rejects_unsafe_urls_and_invalid_model_routes() {
        for url in [
            "http://models.example.test/v1",
            "https://user@example.test/v1",
            "https://example.test/v1?key=secret",
            "https://example.test/v1#fragment",
        ] {
            assert!(managed_input(url).validate().is_err(), "accepted {url}");
        }
        let mut input = managed_input("https://models.example.test/v1");
        input.models[0].provider_profile = "missing".into();
        assert!(input.validate().is_err());
        input.models[0].provider_profile = "local-provider".into();
        input.roles.insert("primary".into(), "missing".into());
        assert!(input.validate().is_err());
        input.roles.insert("primary".into(), "primary".into());
        input.models[0].model = "model with spaces".into();
        assert!(input.validate().is_err());
    }

    #[test]
    fn managed_configuration_accepts_an_automatic_timeout() {
        let mut input = managed_input("http://127.0.0.1:11434/v1");
        input.providers[0].timeout_ms = None;
        input.validate().expect("automatic timeout");
        let settings = input.providers_with_credentials(&BTreeMap::new());
        assert_eq!(settings[0].timeout_ms, None);
        assert_eq!(settings[0].effective_timeout_ms(), 900_000);
    }

    #[test]
    fn setup_model_id_errors_identify_the_field_without_echoing_input() {
        for identifier in [
            "~deepseek/deepseek-v4-flash-latest".to_owned(),
            "model with spaces".to_owned(),
            "vendor/model@revision".to_owned(),
            "x".repeat(257),
        ] {
            let mut simple = input();
            simple.model.clone_from(&identifier);
            let mut advanced = managed_input("https://models.example.test/v1");
            advanced.models[0].model.clone_from(&identifier);
            advanced.models[0].context_window_tokens = 1_310_720;
            advanced.models[0].max_output_tokens = 655_360;
            for error in [
                simple.validate().expect_err("unsupported simple model ID"),
                advanced
                    .validate()
                    .expect_err("unsupported advanced model ID"),
            ] {
                assert_eq!(error.violations[0].field, "model");
                assert_eq!(error.violations[0].description, MODEL_ID_GUIDANCE);
                assert!(!format!("{error:?}").contains(&identifier));
            }
        }
    }

    #[test]
    fn setup_accepts_supported_model_ids_and_large_valid_token_budgets() {
        for identifier in [
            "deepseek/deepseek-v4-flash-latest".to_owned(),
            "local/model_name.v2:latest".to_owned(),
            "x".repeat(256),
        ] {
            let mut simple = input();
            simple.model.clone_from(&identifier);
            simple.validate().expect("supported simple model ID");
            let mut advanced = managed_input("https://models.example.test/v1");
            advanced.models[0].model = identifier;
            advanced.models[0].context_window_tokens = 1_310_720;
            advanced.models[0].max_output_tokens = 655_360;
            advanced.validate().expect("supported ID and token budget");
        }
    }

    #[test]
    fn setup_token_errors_identify_the_limit_to_correct() {
        for (context, output, field, guidance) in [
            (1_023, 1, "contextWindowTokens", "at least 1,024"),
            (32_768, 0, "maxOutputTokens", "at least 1 token"),
            (32_768, 32_768, "maxOutputTokens", "Leave room for input"),
            (1_024, 512, "maxOutputTokens", "at least 512 tokens"),
        ] {
            let mut advanced = managed_input("https://models.example.test/v1");
            advanced.models[0].context_window_tokens = context;
            advanced.models[0].max_output_tokens = output;
            let error = advanced.validate().expect_err("invalid model limit");
            assert_eq!(error.violations[0].field, field);
            assert!(error.violations[0].description.contains(guidance));
        }
    }

    #[test]
    fn managed_codex_configuration_has_a_fixed_origin_and_no_key_action() {
        let mut input = managed_input(crate::desktop_settings::CODEX_BASE_URL);
        input.providers[0].provider_kind = ProviderKindSetting::Codex;
        input.validate().expect("Codex input");

        input.providers[0].credential_action = CredentialActionInput::Replace;
        assert!(input.validate().is_err());
        input.providers[0].credential_action = CredentialActionInput::None;
        input.providers[0].base_url = "https://example.test/v1".into();
        assert!(input.validate().is_err());
    }

    #[test]
    fn renderer_configuration_summary_omits_native_credential_ids() {
        let credential_id = uuid::Uuid::now_v7().to_string();
        let settings = DesktopSettings {
            providers: vec![ProviderSetting {
                credential_required: false,
                profile: "provider".into(),
                kind: ProviderKindSetting::Compatible,
                base_url: "https://models.example.test/v1".into(),
                credential_id: Some(credential_id.clone()),
                timeout_ms: Some(30_000),
            }],
            models: vec![ModelSetting {
                profile: "primary".into(),
                provider_profile: "provider".into(),
                model: "model".into(),
                context_window_tokens: 32_768,
                max_output_tokens: 4_096,
                capabilities: ModelCapabilitiesSetting {
                    tool_calls: true.into(),
                    streaming: false.into(),
                    image_inputs: false.into(),
                    ..Default::default()
                },
                reasoning_effort: Some(ReasoningEffortSetting::High),
            }],
            model_roles: BTreeMap::from([("primary".into(), "primary".into())]),
            ..DesktopSettings::default()
        };

        let serialized =
            serde_json::to_string(&ManagedModelConfigurationDto::from_settings(&settings))
                .expect("summary");
        assert!(!serialized.contains(&credential_id));
        assert!(serialized.contains(r#""hasCredential":true"#));
        assert!(serialized.contains(r#""timeoutMs":30000"#));
        assert!(serialized.contains(r#""effectiveTimeoutMs":30000"#));
    }

    #[test]
    fn release_channel_dto_exposes_only_sanitized_channel_names() {
        for (channel, expected) in [
            (DesktopReleaseChannelDto::Development, "\"development\""),
            (DesktopReleaseChannelDto::Stable, "\"stable\""),
            (
                DesktopReleaseChannelDto::DeveloperPreview,
                "\"developer_preview\"",
            ),
            (
                DesktopReleaseChannelDto::ValidationOnly,
                "\"validation_only\"",
            ),
        ] {
            assert_eq!(
                serde_json::to_string(&channel).expect("serialize"),
                expected
            );
        }
    }
}
