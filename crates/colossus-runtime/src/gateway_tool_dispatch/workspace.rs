//! Runtime-owned transfer of policy-released bytes between project and run files.
use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use colossus_contracts::{CodeWorkspaceTarget, WORKSPACE_TRANSFER_LIMIT};
use sha2::{Digest, Sha256};
use std::sync::LazyLock;

pub(crate) struct WorkspaceFiles {
    tools: Arc<GatewayToolExecutor>,
    isolated: LazyLock<bool, Box<dyn FnOnce() -> bool + Send + Sync>>,
}

impl WorkspaceFiles {
    pub(crate) fn new(
        tools: Arc<GatewayToolExecutor>,
        isolated: impl FnOnce() -> bool + Send + Sync + 'static,
    ) -> Self {
        Self {
            tools,
            isolated: LazyLock::new(Box::new(isolated)),
        }
    }

    async fn transfer_effect(
        &self,
        call: &ToolCall,
        mut context: ExecutionContext,
        mut content: Value,
    ) -> Result<ReleasedEffectResult, ToolError> {
        if context
            .code_cell
            .as_ref()
            .is_none_or(|child| child.child_tool != call.name)
            || context.causation_id.as_deref() != Some(&call.call_id)
            || context.session_id.is_none()
        {
            return Err(ToolError::Denied("invalid workspace transfer child".into()));
        }
        let action = match self.tools.workspace_action(call, &context)? {
            Some(action) => action,
            None => self.tools.project_transfer_action(&context)?,
        };
        let input = required_tool_string(call, "path")?;
        let path = if let Some(root) = action.root() {
            filesystem::run_file_path(root, input)?
        } else {
            // Transfer endpoints are project-relative even on an acknowledged host.
            // The normal host tools retain their ambient authority.
            filesystem::run_file_path(&self.tools.workspace, input)?;
            model_resource_path(&self.tools.workspace, input, false)?
        };
        content["operation"] = json!("workspace_transfer");
        context.code_workspace_transfer = true;
        content["display_path"] = json!(input);
        let mut request = effect_request(
            model_actor(call, &context),
            &call.name,
            path.display().to_string(),
            content,
        );
        request.capabilities = vec![call.name.clone()];
        request.context = context;
        self.tools
            .execute_workspace_effect(request, self.tools.filesystem.as_ref(), Some(&action))
            .await
    }
}

#[async_trait]
impl colossus_ports::CodeWorkspaceOwner for WorkspaceFiles {
    fn target(&self, context: &ExecutionContext) -> Option<CodeWorkspaceTarget> {
        if self.tools.danger_full_access(context) {
            Some(CodeWorkspaceTarget::Host)
        } else {
            self.isolated.then_some(CodeWorkspaceTarget::Isolated)
        }
    }

    async fn read(&self, call: &ToolCall, context: ExecutionContext) -> Result<Vec<u8>, ToolError> {
        if call.name != "filesystem.read" {
            return Err(ToolError::Denied("invalid workspace transfer read".into()));
        }
        let result = self.transfer_effect(call, context, json!({})).await?;
        if result.media_type != "application/octet-stream"
            || result.bytes.len() > WORKSPACE_TRANSFER_LIMIT
        {
            return Err(ToolError::Failed(
                "workspace transfer read was not released in full".into(),
            ));
        }
        Ok(result.bytes)
    }

    async fn write(
        &self,
        call: &ToolCall,
        context: ExecutionContext,
        bytes: Vec<u8>,
    ) -> Result<(), ToolError> {
        let mode = required_tool_string(call, "mode")?;
        if call.name != "filesystem.write"
            || !matches!(mode, "create" | "overwrite")
            || bytes.len() > WORKSPACE_TRANSFER_LIMIT
        {
            return Err(ToolError::Denied("invalid workspace transfer write".into()));
        }
        let expected = json!({"bytes": bytes.len(), "sha256": hex::encode(Sha256::digest(&bytes))});
        let content = json!({"mode":mode, "content_base64": BASE64.encode(&bytes), "sha256": expected["sha256"], "bytes": bytes.len()});
        let result = self.transfer_effect(call, context, content).await?;
        if serde_json::from_slice::<Value>(&result.bytes).ok() != Some(expected) {
            return Err(ToolError::OutcomeUnknown(
                "workspace write receipt did not confirm the published bytes".into(),
            ));
        }
        Ok(())
    }
}
