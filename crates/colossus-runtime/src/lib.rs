//! Runtime composition root. Interfaces call this layer and own no product logic.

pub use colossus_media::ValidatedImage;

const SESSION_MESSAGE_PAGE_LIMIT: usize = 100;
const SESSION_MESSAGE_PAGE_MAX_BYTES: usize = 2 * 1024 * 1024;
const RUN_INPUT_FILE_READ_ACTION: &str = "filesystem.read_run_input";
pub use colossus_provider::{
    ChatCompletionsOutputTokenParameter, CodexAuthStore, CredentialResolver,
    EnvironmentCredentialResolver, HostCredentialResolver,
};
mod access_policy;
mod adapter_composition;
mod agent_runs;
mod agent_tools;
mod always_on;
mod browser_tools;
mod computer_tools;
pub use browser_tools::{
    NativeBrowserOpenRequest, RuntimeBrowserHost, RuntimeBrowserPresenter,
    RuntimeNativeBrowserAuthority, RuntimeNativeBrowserError, RuntimeNativeBrowserGranted,
    RuntimeNativeBrowserSession,
};
pub use computer_tools::RuntimeComputerHost;
pub mod browser_package;
mod communication;
mod composition;
mod config;
mod context_tools;
mod controlled_chat;
mod credential_vault;
pub use credential_vault::{RuntimeOAuthVaultBinding, runtime_oauth_vault_binding};
mod development_credentials;
mod development_sandbox;
pub use development_credentials::validate_development_credential_boundary;
mod diagnostics;
mod direct_effects;
#[cfg(test)]
mod documentation_policy_tests;
mod error;
mod extensions;
mod gateway_tool_dispatch;
mod gateway_tool_helpers;
mod generic_effects;
mod goal_runs;
mod instruction_snapshots;
mod managed_ripgrep;
mod mcp_browser_oauth;
mod mcp_diagnostics;
pub use colossus_mcp::{McpOAuthBrowserCallbackPolicy, McpOAuthBrowserLogin};
mod mcp_search;
mod memory;
mod model_selection;
mod terminal_model_cards;
mod terminal_model_catalog;
pub use mcp_diagnostics::McpHealthCheck;
#[cfg(test)]
mod anthropic_recovery_tests;
#[cfg(test)]
mod anthropic_tests;
mod development_journal;
mod memory_gateway;
mod native_session_lifecycle;
mod operations;
mod plan_runs;
#[cfg(test)]
mod plugin_authorization_tests;
mod plugin_catalog;
#[cfg(test)]
mod plugin_catalog_tests;
mod plugin_extensions;
mod plugin_inventory;
mod plugin_management;
mod plugin_registry_effects;
#[cfg(test)]
mod plugin_registry_tests;
mod prelude;
mod presentation_work_effects;
mod process_sessions;
mod prompt_predictions;
mod transcript;
pub use prompt_predictions::RuntimePromptPrediction;
mod provider_continuation;
#[cfg(test)]
mod provider_continuation_tests;
mod provider_gateway;
#[cfg(test)]
mod provider_observation_tests;
mod provider_setup;
mod repository_tools;
mod research_gateway;
mod research_mcp;
mod research_skill_effects;
mod run_lifecycle;
mod runtime_helpers;
mod sandbox_boundary;
mod security_posture;
mod services;
mod session_activity;
mod session_catalog;
mod session_recovery;
pub use session_recovery::{SessionRecoveryAction, SessionRecoveryStatus};
mod sessions_context;
mod shared_storage;
mod shared_storage_fence;
mod storage_composition;
mod thread_catalog;
mod user_shell;
pub use shared_storage::RuntimeSharedStorage;
mod subagents;
mod tool_arguments;
mod trace_tools;
mod work;
mod workflow_tools;
mod workflows_research;
mod workspace;
#[cfg(test)]
mod workspace_plugin_tests;
mod workspace_plugins;
use process_sessions::ProcessSessions;

mod workspace_binding;
mod workspace_lease;

use prelude::*;

use access_policy::*;
use adapter_composition::*;

#[cfg(test)]
mod test_support;

pub use always_on::AlwaysOnWakeClaim;
pub use colossus_agent::tool_matches_model_and_goal;
pub use colossus_contracts::{ModelCapabilities, ModelFeatureSettings, ReasoningEffort};
pub use colossus_observability::{
    JournalPayloadMode, LogSignalConfig, MetricSignalConfig, ObservabilityConfig, OtlpConfig,
    OtlpProtocol, TraceSignalConfig,
};
pub use composition::Runtime;
pub use config::{
    AgentConfig, AuditConfig, AuditExporterConfig, BrowserConfig, BundlesConfig, ComputerConfig,
    DocumentationConfig, KeyConfig, MemoryConfig, ModelProfileConfig, ModelsConfig, NetworkConfig,
    PluginMcpServerConfig, PluginsConfig, PolicyConfig, ProviderProfileConfig, ProvidersConfig,
    ResearchConfig, RuntimeConfig, SandboxConfig, SearchConfig, SearchProfileConfig,
    StorageAdapter, StorageConfig, StorageLocation, SubagentConfig, WorkflowLibraryConfig,
};
pub use diagnostics::format_provider_response_diagnostic;
pub use error::RuntimeError;
pub use provider_setup::{
    ProviderSetupConnection, ProviderSetupModel, SETUP_MODEL_PROFILE, SETUP_PROVIDER_PROFILE,
};
pub use workflows_research::ResearchRunContext;
pub use workspace::RuntimeOpenOptions;
pub use workspace_lease::WorkspaceIdentityToken;

use agent_runs::*;
use agent_tools::*;
use config::*;
use context_tools::*;
use development_sandbox::*;
use error::explicit_secret;
use gateway_tool_helpers::*;
use generic_effects::*;
use instruction_snapshots::*;
use managed_ripgrep::*;
use memory_gateway::*;
use operations::*;
use plugin_catalog::*;
use plugin_extensions::*;
use plugin_registry_effects::*;
use presentation_work_effects::*;
use provider_gateway::*;
use repository_tools::*;
use research_gateway::*;
use research_skill_effects::*;
use runtime_helpers::*;
use storage_composition::*;
use tool_arguments::*;
use trace_tools::*;
use workspace_binding::*;

#[cfg(test)]
mod tests;
