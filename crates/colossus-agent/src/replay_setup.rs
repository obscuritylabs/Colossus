//! Negotiate the model-facing interface for an already released Messages exchange.
use super::*;
use colossus_contracts::{ReplaySetupChange, ToolInterface};
use colossus_ports::ProviderReplayToolScope;

impl AgentService {
    pub(super) fn select_replay_interface<T>(
        &self,
        requested: ToolInterface,
        can_resume_saved: bool,
        mut check: impl FnMut(ToolInterface) -> Result<T, ModelProviderError>,
    ) -> Result<(ToolInterface, T), ModelProviderError> {
        let mut change = match check(requested) {
            Ok(result) => return Ok((requested, result)),
            Err(ModelProviderError::ReplaySetupChanged(change)) => change,
            Err(error) => return Err(error),
        };
        if let Some(saved) = change.saved_interface {
            change.saved_interface_unavailable = !self.allowed_tool_interfaces().contains(&saved)
                || (saved != ToolInterface::Direct && !self.code_mode_available());
            // Changing the Workspace-only boundary requires an explicit selection.
            if can_resume_saved
                && !change.route_changed
                && !change.saved_interface_unavailable
                && saved != requested
                && saved != ToolInterface::WorkspaceOnly
                && requested != ToolInterface::WorkspaceOnly
            {
                match check(saved) {
                    Ok(result) => return Ok((saved, result)),
                    Err(ModelProviderError::ReplaySetupChanged(rechecked)) => {
                        change.route_changed |= rechecked.route_changed;
                    }
                    Err(error) => return Err(error),
                }
            }
        }
        Err(ModelProviderError::ReplaySetupChanged(change))
    }

    /// Inspect a local operator's Execute selection before moving its draft into a run.
    ///
    /// This is a read-only preview. Run admission independently checks the actual
    /// request, current tool authority, and the protected journal under its lease.
    pub fn inspect_terminal_replay_setup(
        &self,
        session_id: &str,
    ) -> Result<Option<ReplaySetupChange>, AgentError> {
        let role = "primary";
        let options = crate::model_selection::current_model_selection().unwrap_or_default();
        let route = self.provider.route_with_options(role, &options)?;
        let requested = self.resolve_tool_interface(role, options.tool_interface);
        let mut definitions = model_definitions(self.tools.as_ref());
        definitions.retain(|definition| {
            route.capabilities.tool_calls
                && crate::code_mode::permits_registered_effect(requested, &definition.name)
                && (definition.name != "image.view" || route.capabilities.image_inputs)
                && !matches!(definition.name.as_str(), "goal.show" | "goal.update")
        });
        let context = ExecutionContext {
            session_id: Some(session_id.into()),
            offered_tools: definitions.iter().map(|tool| tool.name.clone()).collect(),
            ..Default::default()
        };
        let mut request = ModelRequest {
            instructions: String::new(),
            messages: Vec::new(),
            tools: Vec::new(),
            max_output_tokens: None,
        };
        match self.select_replay_interface(requested, route.capabilities.tool_calls, |interface| {
            request.tools = self.project_run_tools(&definitions, interface, &context);
            self.provider.inspect_replay_setup(
                role,
                &request,
                &context,
                &options,
                ProviderReplayToolScope {
                    interface,
                    eligible: &definitions,
                },
            )
        }) {
            Ok(_) => Ok(None),
            Err(ModelProviderError::ReplaySetupChanged(change)) => Ok(Some(change)),
            Err(error) => Err(error.into()),
        }
    }
}
