//! Online resource execution beneath the connector's independent public SDK grant.
use colossus_cloud_protocol::{ResourceOperation, ResourceReply};
use colossus_sdk::{
    ApiError, ApiErrorCode, ApiErrorReason, ApiResult, PluginClient, WorkflowClient,
};
use std::sync::Arc;

/// Explicit resources of the dedicated cloud application, never the host's primary client.
#[derive(Clone, Default)]
pub struct ExecutionResources {
    /// Optional caller-bound workflow API.
    pub workflows: Option<Arc<dyn WorkflowClient>>,
    /// Optional caller-bound plugin discovery.
    pub plugins: Option<Arc<dyn PluginClient>>,
    /// Authenticated capabilities of that same application connection.
    pub capabilities: Vec<String>,
    /// Credential-free choices captured from that same authenticated connection.
    pub model_profiles: Vec<colossus_sdk::ConfiguredModelProfile>,
    /// Role choices resolved under this same application's tool grant and placement.
    pub tool_interface_profiles: Vec<colossus_sdk::ToolInterfaceProfile>,
}
impl ExecutionResources {
    /// Authenticated model capability evidence for this connector generation.
    pub fn model_interface_support(&self) -> colossus_cloud_protocol::ModelInterfaceSupport {
        let workspace_capabilities = colossus_cloud_protocol::workspace_hints(&self.capabilities);
        if !self
            .capabilities
            .iter()
            .any(|capability| capability == "agent_runs.model_selection")
        {
            return colossus_cloud_protocol::ModelInterfaceSupport {
                workspace_capabilities,
                ..Default::default()
            };
        }
        colossus_cloud_protocol::ModelInterfaceSupport {
            workspace_capabilities,
            model_tool_calls: self
                .model_profiles
                .iter()
                .filter_map(|model| model.tool_calls.map(|tools| (model.profile.clone(), tools)))
                .collect(),
            role_interfaces: self
                .tool_interface_profiles
                .iter()
                .filter(|profile| !profile.model_override_interfaces.is_empty())
                .map(|profile| {
                    (
                        profile.role.clone(),
                        profile.model_override_interfaces.clone(),
                    )
                })
                .collect(),
        }
    }
    /// Read a transcript with the same dedicated caller-bound run client as Cloud work.
    /// Other management operations keep their existing independently injected resources.
    pub async fn execute_with_runs(
        &self,
        operation: ResourceOperation,
        runs: &dyn colossus_sdk::AgentRunClient,
    ) -> ResourceReply {
        if let ResourceOperation::ReadSessionTranscript {
            source_run_id,
            page_token,
            page_size,
        } = operation
        {
            if !self
                .capabilities
                .iter()
                .any(|capability| capability == colossus_cloud_protocol::TRANSCRIPT_CAPABILITY)
            {
                return ResourceReply::Failed {
                    error: unsupported(),
                };
            }
            return match crate::transcript::read(runs, source_run_id, page_token, page_size).await {
                Ok(value) => ResourceReply::Result { value },
                Err(error) => ResourceReply::Failed { error },
            };
        }
        self.execute(operation).await
    }

    /// Execute a bounded resource operation beneath the injected SDK clients' grants.
    pub async fn execute(&self, operation: ResourceOperation) -> ResourceReply {
        let result = self.perform(operation).await;
        match result {
            Ok(value) => ResourceReply::Result { value },
            Err(error) => ResourceReply::Failed { error },
        }
    }
    async fn perform(&self, operation: ResourceOperation) -> ApiResult<serde_json::Value> {
        if !operation.validate() {
            return Err(ApiError::invalid(
                ApiErrorReason::InvalidArgument,
                "operation",
                "Invalid resource operation.",
            ));
        }
        if matches!(operation, ResourceOperation::Context) {
            return Ok(serde_json::json!({
                "capabilities": self.context_capabilities(),
                "tool_interface_profiles": colossus_cloud_protocol::legacy_role_interfaces(&self.tool_interface_profiles),
                "model_override_interfaces": self.model_interface_support().role_interfaces,
            }));
        }
        if matches!(operation, ResourceOperation::ModelCatalog {}) {
            let mut legacy_models = Vec::new();
            if self
                .capabilities
                .iter()
                .any(|capability| capability == "agent_runs.model_selection")
            {
                legacy_models.clone_from(&self.model_profiles);
                for profile in &mut legacy_models {
                    profile.tool_calls = None;
                }
            }
            return Ok(serde_json::json!({
                "capabilities": self.context_capabilities(),
                "model_profiles": legacy_models,
                "model_tool_calls": self.model_interface_support().model_tool_calls,
            }));
        }
        if matches!(operation, ResourceOperation::ListPlugins) {
            return json(
                self.plugins
                    .as_ref()
                    .ok_or_else(unsupported)?
                    .list()
                    .await?,
            );
        }
        let client = self.workflows.as_ref().ok_or_else(unsupported)?;
        match operation {
            ResourceOperation::ListWorkflows { after } => {
                json(client.list_workflows(after, 16).await?)
            }
            ResourceOperation::GetWorkflow { id } => json(client.get_workflow(id).await?),
            ResourceOperation::ValidateWorkflow { yaml } => {
                json(client.validate_definition(yaml).await?)
            }
            ResourceOperation::RegisterWorkflow {
                yaml,
                expected_hash,
                idempotency_key,
            } => json(
                client
                    .register_definition(yaml, expected_hash, idempotency_key)
                    .await?,
            ),
            ResourceOperation::ListSchedules { after } => {
                json(client.list_schedules(after, 16).await?)
            }
            ResourceOperation::GetSchedule { id } => json(client.get_schedule(id).await?),
            ResourceOperation::CreateSchedule { request } => {
                json(client.create_schedule(*request).await?)
            }
            ResourceOperation::SetScheduleEnabled { request } => {
                json(client.set_schedule_enabled(request).await?)
            }
            ResourceOperation::DeleteSchedule { request } => {
                json(client.delete_schedule(request).await?)
            }
            ResourceOperation::ListWorkflowRuns { workflow_id, after } => {
                json(client.list_runs(workflow_id, after, 16).await?)
            }
            ResourceOperation::GetWorkflowRun { id } => run_json(client.get_run(id).await?),
            ResourceOperation::StartWorkflowRun { request } => {
                run_json(client.start_run(request).await?)
            }
            ResourceOperation::Context
            | ResourceOperation::ReadSessionTranscript { .. }
            | ResourceOperation::ModelCatalog {}
            | ResourceOperation::ListPlugins => Err(unsupported()),
        }
    }
    fn context_capabilities(&self) -> Vec<&str> {
        self.capabilities
            .iter()
            .map(String::as_str)
            .filter(|capability| {
                !matches!(
                    *capability,
                    colossus_cloud_protocol::MODEL_CATALOG_CAPABILITY
                        | colossus_cloud_protocol::DIRECT_INTERFACE_CAPABILITY
                )
            })
            .chain(
                colossus_cloud_protocol::advertises_direct(&self.tool_interface_profiles)
                    .then_some(colossus_cloud_protocol::DIRECT_INTERFACE_CAPABILITY),
            )
            .chain(std::iter::once(
                colossus_cloud_protocol::MODEL_CATALOG_CAPABILITY,
            ))
            .collect()
    }
}
fn json(value: impl serde::Serialize) -> ApiResult<serde_json::Value> {
    serde_json::to_value(value).map_err(|_| {
        known_error(
            ApiErrorCode::Internal,
            ApiErrorReason::InternalInvariant,
            "Resource projection unavailable.",
            false,
        )
    })
}
fn run_json(mut run: colossus_sdk::WorkflowRunSnapshot) -> ApiResult<serde_json::Value> {
    // Preserve exact JSON integers across the browser's numeric boundary.
    let result = run.result.take().map(|value| value.to_string());
    let mut value = json(run)?;
    value["result_json"] = json(result)?;
    Ok(value)
}
fn unsupported() -> ApiError {
    ApiError::permission_denied(
        ApiErrorReason::ScopeDenied,
        "The dedicated cloud application has no grant for this resource. Enable the required local scopes before connecting.",
    )
}

fn known_error(
    code: ApiErrorCode,
    reason: ApiErrorReason,
    message: &str,
    retryable: bool,
) -> ApiError {
    ApiError {
        code,
        reason,
        message: message.into(),
        correlation_id: None,
        retryable,
        outcome: colossus_sdk::ApiOutcomeCertainty::Known,
        violations: Vec::new(),
    }
}

#[cfg(test)]
mod tests;
