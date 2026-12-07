use super::*;
use crate::storage::ConnectionLease;
use colossus_cloud_protocol::{
    RESOURCE_CAPABILITY, ResourceOperation, ResourceReply, advertises_interface,
    permits_tool_interface,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(serde::Deserialize)]
struct FleetContext {
    capabilities: Vec<String>,
    tool_interface_profiles: Vec<colossus_sdk::ToolInterfaceProfile>,
    #[serde(default)]
    model_override_interfaces: std::collections::BTreeMap<String, Vec<colossus_sdk::ToolInterface>>,
}

fn now() -> CloudResult<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|time| time.as_secs())
        .map_err(|_| CloudError::Storage)
}

impl CloudRepository {
    async fn fleet_resource(
        &self,
        caller: &CloudCaller,
        lease: &ConnectionLease,
        operation: ResourceOperation,
    ) -> CloudResult<serde_json::Value> {
        let id = self
            .store
            .resource_submit(caller, lease, operation, now()?)
            .await?;
        loop {
            if let Some(reply) = self.store.resource_read(caller, &id).await? {
                return match reply {
                    ResourceReply::Result { value } => Ok(value),
                    ResourceReply::Failed { .. } => Err(CloudError::Conflict),
                };
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    pub(super) async fn fleet_tool_placement(
        &self,
        caller: &CloudCaller,
        node: &CloudNode,
        request: &CreateRunRequest,
    ) -> CloudResult<Option<ConnectionLease>> {
        let Some(interface) = request.tool_interface else {
            return Ok(None);
        };
        if node.execution_kind != crate::ExecutionKind::Connected {
            return Ok(None);
        }
        let verified = async {
            let lease = self
                .store
                .read_lease(caller.project_id(), &node.node_id, now()?)
                .await
                .map_err(|error| match error {
                    CloudError::NotFound => CloudError::Conflict,
                    other => other,
                })?;
            if !lease
                .capabilities
                .iter()
                .any(|cap| cap == RESOURCE_CAPABILITY)
                || !advertises_interface(&lease.capabilities, interface)
            {
                return Err(CloudError::Conflict);
            }
            let value = self
                .fleet_resource(caller, &lease, ResourceOperation::Context)
                .await?;
            let mut context: FleetContext =
                serde_json::from_value(value).map_err(|_| CloudError::Conflict)?;
            colossus_cloud_protocol::bind_role_overrides(
                &mut context.tool_interface_profiles,
                &context.model_override_interfaces,
            );
            let mut selected_tools = None;
            if let Some(selected) = &request.model_profile
                && request.tool_interface != Some(colossus_sdk::ToolInterface::Direct)
                && context
                    .capabilities
                    .iter()
                    .any(|cap| cap == colossus_cloud_protocol::MODEL_CATALOG_CAPABILITY)
            {
                let value = self
                    .fleet_resource(caller, &lease, ResourceOperation::ModelCatalog {})
                    .await?;
                let models = colossus_cloud_protocol::configured_models(value)
                    .map_err(|_| CloudError::Conflict)?;
                selected_tools = models
                    .iter()
                    .find(|model| model.profile == *selected)
                    .ok_or(CloudError::Conflict)?
                    .tool_calls;
            }
            if !permits_tool_interface(
                &context.capabilities,
                &context.tool_interface_profiles,
                request,
                selected_tools,
            ) {
                return Err(CloudError::Conflict);
            }
            self.store.verify_lease(&lease, now()?).await?;
            Ok(Some(lease))
        };
        tokio::time::timeout(Duration::from_secs(3), verified)
            .await
            .map_err(|_| CloudError::Conflict)?
    }
}

impl CloudRepository {
    /// Recheck a pending explicit profile against the authenticated current
    /// connection. A mismatch is durably settled and never reaches that peer.
    pub async fn prepare_fleet_dispatch(
        &self,
        node: &CloudNode,
        command: &PendingCommand,
        profiles: &[colossus_sdk::ToolInterfaceProfile],
        model_tool_calls: &std::collections::BTreeMap<String, bool>,
    ) -> CloudResult<bool> {
        let Command::Create { request } = &command.command else {
            return Ok(true);
        };
        if request.tool_interface.is_none() {
            return Ok(true);
        }
        let lease = self.lease.as_ref().ok_or(CloudError::Conflict)?;
        if lease.node_id != node.node_id
            || lease.project_id != node.project_id
            || node.execution_kind != crate::ExecutionKind::Connected
        {
            return Err(CloudError::Conflict);
        }
        if !lease
            .capabilities
            .iter()
            .any(|cap| cap == RESOURCE_CAPABILITY)
            || !permits_tool_interface(
                &lease.capabilities,
                profiles,
                request,
                request
                    .model_profile
                    .as_ref()
                    .and_then(|id| model_tool_calls.get(id).copied()),
            )
        {
            self.record_receipt(
                node,
                &command.command_id,
                &command.task_id,
                colossus_cloud_protocol::unsupported_tool_interface(command.revision > 1),
            )
            .await?;
            return Ok(false);
        }
        self.mark_tool_interface_dispatch(node, command).await?;
        Ok(true)
    }

    /// Persist first possible handoff before an explicit-interface command leaves
    /// this connector. A later incompatible peer cannot establish the result of
    /// a previous unacknowledged dispatch. Revision one is the unissued command.
    async fn mark_tool_interface_dispatch(
        &self,
        node: &CloudNode,
        command: &PendingCommand,
    ) -> CloudResult<()> {
        self.live_node(node).await?;
        if self.lease.is_none()
            || command.node_id != node.node_id
            || command.reply.is_some()
            || !matches!(&command.command, Command::Create { request } if request.tool_interface.is_some())
        {
            return Err(CloudError::Conflict);
        }
        if command.revision == 1 {
            let mut marked = command.clone();
            marked.revision = 2;
            self.append(
                &node.node_id,
                command_stream(&node.project_id, &node.node_id, &command.command_id),
                1,
                "cloud.command.interface-dispatch.v1",
                &marked,
            )
            .await?;
        }
        Ok(())
    }
}
