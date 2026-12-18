//! Runtime-owned transfer of policy-released bytes between project and run files.
use super::*;
use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use colossus_contracts::{CodeCellLineage, CodeWorkspaceTarget, WORKSPACE_TRANSFER_LIMIT};
use sha2::{Digest, Sha256};
use std::sync::LazyLock;

/// Lives only as long as the owner's live run. A released project read must
/// also reach scratch before a later overwrite can rely on that version.
#[derive(Default)]
pub(crate) struct ProjectVersions {
    confirmed: BTreeMap<FilePair, [u8; 32]>,
    pending: Option<PendingRead>,
}

// A comparison import into a second scratch file must never advance the
// baseline of an edited copy still in the first file.
#[derive(Eq, Ord, PartialEq, PartialOrd)]
struct FilePair {
    project: PathBuf,
    scratch: PathBuf,
}

struct PendingRead {
    child: CodeCellLineage,
    path: PathBuf,
    project_version: Option<[u8; 32]>,
    sha256: String,
}

struct Transfer {
    pair: FilePair,
    imported: Option<[u8; 32]>,
}

impl ProjectVersions {
    fn bind_write(
        &mut self,
        child: &CodeCellLineage,
        path: &Path,
        project: bool,
        content: &mut Value,
    ) -> Result<Option<Transfer>, ToolError> {
        let source = self.pending.take().filter(|pending| {
            pending.child.cell_id == child.cell_id
                && pending.child.outer_call_id == child.outer_call_id
                && pending.child.ordinal.checked_add(1) == Some(child.ordinal)
                && content["sha256"].as_str() == Some(pending.sha256.as_str())
                && pending.project_version.is_some() != project
        });
        let transfer = source.map(|source| {
            let pair = if project {
                FilePair {
                    project: path.to_owned(),
                    scratch: source.path,
                }
            } else {
                FilePair {
                    project: source.path,
                    scratch: path.to_owned(),
                }
            };
            Transfer {
                pair,
                imported: source.project_version,
            }
        });
        let previous = transfer
            .as_ref()
            .and_then(|transfer| self.confirmed.get(&transfer.pair));
        if transfer.is_some() && previous.is_none() && self.confirmed.len() >= 1024 {
            return Err(ToolError::Failed(
                "workspace file version limit reached".into(),
            ));
        }
        if project {
            if let Some(version) = previous {
                content["base_version"] = json!(hex::encode(version));
            } else if self.confirmed.keys().any(|pair| pair.project == path) {
                // A different scratch source cannot revive a deleted destination.
                return Err(ToolError::Failed("workspace publication conflict".into()));
            } else if content["mode"] == "overwrite" {
                // Even a legacy overwrite request can only create a new file
                // until a confirmed import or publication supplies a baseline.
                content["mode"] = json!("create");
            }
        }
        Ok(transfer)
    }
}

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
        let child = context
            .code_cell
            .as_ref()
            .filter(|child| child.child_tool == call.name)
            .ok_or_else(|| ToolError::Denied("invalid workspace transfer child".into()))?
            .clone();
        if context.causation_id.as_deref() != Some(&call.call_id) || context.session_id.is_none() {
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
        let project = action.root().is_none();
        let write = call.name == "filesystem.write";
        let receipt = write.then(|| json!({"bytes":content["bytes"],"sha256":content["sha256"]}));
        let mut versions = action.project_versions.lock().await;
        let transfer = if write {
            versions.bind_write(&child, &path, project, &mut content)?
        } else {
            versions.pending = None;
            None
        };
        let mut request = effect_request(
            model_actor(call, &context),
            &call.name,
            path.display().to_string(),
            content,
        );
        request.capabilities = vec![call.name.clone()];
        request.context = context;
        let execute = self.tools.execute_workspace_effect(
            request,
            self.tools.filesystem.as_ref(),
            Some(&action),
        );
        let (result, version) = colossus_sandbox::with_project_file_version(execute).await;
        let result = result?;
        if let Some(expected) = receipt {
            if serde_json::from_slice::<Value>(&result.bytes).ok().as_ref() != Some(&expected) {
                return Err(ToolError::OutcomeUnknown(
                    "workspace write receipt did not confirm the published bytes".into(),
                ));
            }
            if let Some(Transfer { pair, imported }) = transfer {
                let version = imported.or(version).ok_or_else(|| {
                    ToolError::OutcomeUnknown(
                        "workspace write did not confirm the published version".into(),
                    )
                })?;
                versions.confirmed.insert(pair, version);
            }
        } else {
            if result.media_type != "application/octet-stream"
                || result.bytes.len() > WORKSPACE_TRANSFER_LIMIT
            {
                return Err(ToolError::Failed(
                    "workspace transfer read was not released in full".into(),
                ));
            }
            if project && version.is_none() {
                return Err(ToolError::Failed(
                    "workspace read did not confirm the project version".into(),
                ));
            }
            versions.pending = Some(PendingRead {
                child,
                path,
                project_version: version,
                sha256: hex::encode(Sha256::digest(&result.bytes)),
            });
        }
        Ok(result)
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

    fn runtimes(&self, context: &ExecutionContext) -> Vec<String> {
        if self.target(context) == Some(CodeWorkspaceTarget::Isolated) {
            self.tools.workspace_runtimes()
        } else {
            Vec::new()
        }
    }

    async fn read(&self, call: &ToolCall, context: ExecutionContext) -> Result<Vec<u8>, ToolError> {
        if call.name != "filesystem.read" {
            return Err(ToolError::Denied("invalid workspace transfer read".into()));
        }
        let result = self.transfer_effect(call, context, json!({})).await?;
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
        let content = json!({"mode":mode, "content_base64": BASE64.encode(&bytes),
            "sha256": hex::encode(Sha256::digest(&bytes)), "bytes": bytes.len()});
        self.transfer_effect(call, context, content).await?;
        Ok(())
    }
}
