use super::*;
use colossus_contracts::{
    ModelFeatureDeclarations, ModelFeatureSettings, ProviderModelInfo, ReasoningEffort,
    TerminalModelProfile, WorkflowAgentOptions,
};
use colossus_provider::ResolvedModel;
use std::future::Future;

tokio::task_local! {
    static TERMINAL_MODEL: TerminalModelScope;
}

struct TerminalModelScope {
    registry: Arc<ProviderRegistry>,
    role: String,
    selection: String,
    model: ResolvedModel,
}

enum TerminalSelectionSource {
    CurrentCatalog,
    Issued,
}

pub(super) fn scoped_terminal_model(
    registry: &ProviderRegistry,
    role: &str,
    selection: &str,
) -> Option<ResolvedModel> {
    TERMINAL_MODEL
        .try_with(|scope| {
            (std::ptr::eq(registry, scope.registry.as_ref())
                && role == scope.role
                && selection == scope.selection)
                .then(|| scope.model.clone())
        })
        .ok()
        .flatten()
}

impl Runtime {
    /// Advisory capabilities for the caller's current tool ceiling. A session may
    /// separately acknowledge host execution, which is never inferred here.
    pub fn workspace_capabilities(&self, allowed: impl Fn(&str) -> bool) -> Vec<&'static str> {
        if self
            .allowed_tool_interfaces()
            .iter()
            .all(|i| *i == colossus_contracts::ToolInterface::Direct)
        {
            return Vec::new();
        }
        self.agent.workspace_capabilities(allowed)
    }

    /// Resolve only existing configured models, without making a provider request.
    /// Reasoning preferences never change role or execution authority.
    pub fn model_route_with_options(
        &self,
        role: &str,
        options: &WorkflowAgentOptions,
    ) -> Result<ModelRoute, RuntimeError> {
        self.providers.require_role_available(role)?;
        let model = match &options.model_profile {
            Some(profile) if !profile.is_empty() && profile.len() <= 128 => {
                self.providers.model(profile)?
            }
            Some(_) => {
                return Err(RuntimeError::Config(
                    "invalid configured model profile".into(),
                ));
            }
            None => self.providers.resolve(role)?,
        };
        let mut route = model.route();
        route.role = role.into();
        if let Some(effort) = options.reasoning_effort {
            if route.provider == "echo" {
                return Err(RuntimeError::Config(
                    "Echo does not support reasoning effort".into(),
                ));
            }
            route.reasoning_effort = Some(effort);
        }
        Ok(route)
    }

    /// Release the operator defaults and usable overrides for an authenticated caller.
    pub fn tool_interface_profile(
        &self,
        role: &str,
        code_granted: bool,
    ) -> colossus_contracts::ToolInterfaceProfile {
        use colossus_contracts::{ToolInterface, ToolInterfaceProfile};
        let configured = self.allowed_tool_interfaces();
        let evaluator = self.code_mode_available();
        let mut allowed_interfaces: Vec<_> = ToolInterface::ALL
            .into_iter()
            .filter(|value| {
                configured.contains(value)
                    && (*value == ToolInterface::Direct || (evaluator && code_granted))
            })
            .collect();
        let route = self.provider_route(role);
        let model_can_call_tools = route
            .as_ref()
            .is_ok_and(|route| route.capabilities.tool_calls);
        let mut model_override_interfaces = Vec::new();
        if !model_can_call_tools {
            if self.providers.require_role_available(role).is_ok()
                && self
                    .model_profiles()
                    .iter()
                    .any(|model| model.capabilities.tool_calls)
                && allowed_interfaces
                    .iter()
                    .any(|interface| *interface != ToolInterface::Direct)
            {
                model_override_interfaces.clone_from(&allowed_interfaces);
            }
            allowed_interfaces.retain(|interface| *interface == ToolInterface::Direct);
        }
        if route.is_err() {
            allowed_interfaces.clear();
        }
        let reason = if route.is_err() {
            Some("The model role is unavailable on this runtime.")
        } else if !evaluator {
            Some("Code execution is unavailable on this runtime.")
        } else if !code_granted {
            Some("The application is not authorized to use code execution.")
        } else if !model_can_call_tools {
            Some("The role's default model cannot call tools.")
        } else if ToolInterface::DEFAULT_ALLOWED
            .iter()
            .any(|interface| !configured.contains(interface))
        {
            Some("The operator has restricted tool interfaces.")
        } else {
            None
        };
        ToolInterfaceProfile {
            role: role.into(),
            default_interface: self.resolve_tool_interface(role, None),
            allowed_interfaces,
            model_override_interfaces,
            unavailable_reason: reason.map(str::to_owned),
        }
    }

    /// Snapshot a user's model preferences for this operation and its Goal iterations.
    /// Callers validate the configured route before accepting an operation. Internal
    /// workflow and child-agent routes remain independently configured.
    pub fn with_model_selection<F: Future>(
        &self,
        options: WorkflowAgentOptions,
        future: F,
    ) -> impl Future<Output = F::Output> {
        // Bound stack use before nesting the execution inside task-local scopes.
        // Goal futures include the agent loop and can otherwise exceed a normal
        // Windows worker thread's stack in debug builds.
        colossus_agent::scope_model_selection(options, Box::pin(future))
    }

    /// Confirm a discovered model for one session against the current released catalog.
    pub fn terminal_model_route(
        &self,
        role: &str,
        session_id: &str,
        profile: &TerminalModelProfile,
        reasoning_effort: Option<ReasoningEffort>,
    ) -> Result<ModelRoute, RuntimeError> {
        self.resolve_terminal_model(
            role,
            session_id,
            profile,
            reasoning_effort,
            TerminalSelectionSource::CurrentCatalog,
        )
        .map(|model| model.route())
    }

    /// Revalidate reasoning for this session's exact issued configuration without a catalog fetch.
    pub fn pinned_terminal_model_route(
        &self,
        role: &str,
        session_id: &str,
        profile: &TerminalModelProfile,
        reasoning_effort: Option<ReasoningEffort>,
    ) -> Result<ModelRoute, RuntimeError> {
        self.resolve_terminal_model(
            role,
            session_id,
            profile,
            reasoning_effort,
            TerminalSelectionSource::Issued,
        )
        .map(|model| model.route())
    }

    /// Snapshot a discovered model for the root agent turns of one terminal operation.
    /// The selection is private to this runtime and future. Callers must retain the
    /// editable profile in their own terminal session if they want to use it again.
    pub fn with_terminal_model_selection<F: Future>(
        &self,
        role: &str,
        session_id: &str,
        profile: &TerminalModelProfile,
        reasoning_effort: Option<ReasoningEffort>,
        future: F,
    ) -> Result<impl Future<Output = F::Output>, RuntimeError> {
        let model = self.resolve_terminal_model(
            role,
            session_id,
            profile,
            reasoning_effort,
            TerminalSelectionSource::Issued,
        )?;
        Ok(self.with_resolved_terminal_model(role, model, future))
    }

    pub(super) fn with_resolved_terminal_model<F: Future>(
        &self,
        role: &str,
        model: ResolvedModel,
        future: F,
    ) -> impl Future<Output = F::Output> {
        // Only agent turns that explicitly inherit this task's selection may resolve
        // the transient route. Other workflow and delegated routes use their own
        // configured options, even when executed in the same task.
        let selection = format!("terminal-selection-{}", Uuid::now_v7());
        let options = WorkflowAgentOptions {
            tool_interface: None,
            model_profile: Some(selection.clone()),
            reasoning_effort: model.model_profile().reasoning_effort,
        };
        let scope = TerminalModelScope {
            registry: Arc::clone(&self.providers),
            role: role.into(),
            selection,
            model,
        };
        TERMINAL_MODEL.scope(scope, self.with_model_selection(options, future))
    }

    fn resolve_terminal_model(
        &self,
        role: &str,
        session_id: &str,
        profile: &TerminalModelProfile,
        reasoning_effort: Option<ReasoningEffort>,
        source: TerminalSelectionSource,
    ) -> Result<ResolvedModel, RuntimeError> {
        self.providers.require_role_available(role)?;
        let provider = self.providers.profile(&profile.provider_profile)?;
        if provider.profile().kind == ProviderKind::Echo && reasoning_effort.is_some() {
            return Err(RuntimeError::Config(
                "Echo does not support reasoning effort".into(),
            ));
        }
        let mut model = match source {
            TerminalSelectionSource::CurrentCatalog => {
                self.terminal_model_catalog
                    .confirm_model(session_id, profile, |card| {
                        prepare_terminal_model(profile, card)
                    })?
            }
            TerminalSelectionSource::Issued => self
                .terminal_model_catalog
                .pinned_model(session_id, profile)?,
        };
        model.reasoning_effort = reasoning_effort;
        self.providers
            .resolve_terminal_model(role, model)
            .map_err(Into::into)
    }
}

fn prepare_terminal_model(
    profile: &TerminalModelProfile,
    card: &ProviderModelInfo,
) -> Result<ModelProfile, RuntimeError> {
    if let Some(limit) = card.context_window_tokens
        && profile.context_window_tokens > limit
    {
        return Err(RuntimeError::Config(format!(
            "The context window exceeds the model's advertised limit of {limit} tokens."
        )));
    }
    if let Some(limit) = card.max_output_tokens
        && profile.max_output_tokens > limit
    {
        return Err(RuntimeError::Config(format!(
            "The output limit exceeds the model's advertised limit of {limit} tokens."
        )));
    }
    let settings = ModelFeatureSettings {
        declared: ModelFeatureDeclarations {
            tool_calls: card.tool_calls,
            streaming: card.streaming,
            image_inputs: card.image_inputs,
            server_compaction: card.server_compaction,
        },
        ..ModelFeatureSettings::default()
    };
    let identity = serde_json::to_vec(&(
        &profile.provider_profile,
        &profile.model,
        profile.context_window_tokens,
        profile.max_output_tokens,
        settings.declared,
    ))
    .map_err(|error| RuntimeError::Config(error.to_string()))?;
    let model = ModelProfile::new(
        format!(
            "{}{}",
            TerminalModelProfile::CONFIRMED_PROFILE_PREFIX,
            hex::encode(Sha256::digest(identity))
        ),
        &profile.provider_profile,
        &profile.model,
        profile.context_window_tokens,
        profile.max_output_tokens,
        settings.capabilities(),
        None,
    )?
    .with_feature_settings(settings);
    Ok(model)
}
