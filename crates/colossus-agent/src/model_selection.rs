//! Immutable, task-scoped preferences for user-facing agent invocations.

use colossus_contracts::WorkflowAgentOptions;
use std::future::Future;

tokio::task_local! {
    static MODEL_SELECTION: WorkflowAgentOptions;
}

/// Apply configured model preferences to root agent invocations in this future.
///
/// The scope follows sequential Goal iterations, but is never inherited by spawned
/// tasks. Workflows and delegated children retain their own explicit routes. This
/// changes no role, tool ceiling, policy, credential, or execution authority.
pub fn scope_model_selection<F: Future>(
    mut options: WorkflowAgentOptions,
    future: F,
) -> impl Future<Output = F::Output> {
    options.tool_interface = options.tool_interface.or_else(current_tool_interface);
    MODEL_SELECTION.scope(options, future)
}

/// Tool interface explicitly selected for this root invocation.
pub fn current_tool_interface() -> Option<colossus_contracts::ToolInterface> {
    MODEL_SELECTION
        .try_with(|options| options.tool_interface)
        .ok()
        .flatten()
}

pub(super) fn current_model_selection() -> Option<WorkflowAgentOptions> {
    MODEL_SELECTION.try_with(Clone::clone).ok()
}
