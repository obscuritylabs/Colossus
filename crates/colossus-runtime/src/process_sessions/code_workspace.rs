//! Run-owned scratch and the foreground gateway boundary for Code Mode OS effects.
use super::*;
use colossus_contracts::CodeWorkspaceTarget;
use colossus_home::ConfinedRoot;

#[cfg(test)]
mod tests;

pub(crate) struct RunDirectory {
    root: ConfinedRoot,
    project: workspace_lease::WorkspaceIdentity,
    serial: TokioMutex<()>,
}

impl RunDirectory {
    fn create(project: &workspace_lease::WorkspaceIdentity) -> Result<Self, ToolError> {
        project.revalidate().map_err(process_failure)?;
        #[cfg(windows)]
        let temporary =
            colossus_windows_native::current_user_profile_directory().map_err(process_failure)?;
        #[cfg(unix)]
        let temporary = fs::canonicalize(std::env::temp_dir()).map_err(process_failure)?;
        if temporary.starts_with(project.canonical_path()) {
            return Err(ToolError::Denied(
                "Code Mode requires a private scratch location outside the selected project".into(),
            ));
        }
        let path = temporary.join(format!(".colossus-code-{}", Uuid::now_v7()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            fs::DirBuilder::new()
                .mode(0o700)
                .create(&path)
                .map_err(process_failure)?;
        }
        #[cfg(windows)]
        colossus_windows_native::create_private_directory(&path).map_err(process_failure)?;
        let root = ConfinedRoot::bind(&path).map_err(|error| {
            // This exclusive allocation has not been published to any run yet.
            // Remove only the empty leaf if namespace validation is unavailable.
            let _ = fs::remove_dir(&path);
            process_failure(error)
        })?;
        let directory = Self {
            root,
            project: project.clone(),
            serial: TokioMutex::new(()),
        };
        directory.revalidate()?;
        Ok(directory)
    }

    fn revalidate(&self) -> Result<(), ToolError> {
        self.project.revalidate().map_err(process_failure)?;
        self.root.revalidate().map_err(process_failure)
    }

    // Hold or address the original directory object throughout recursive removal.
    // Replacing its public name must never redirect cleanup into a different tree.
    #[cfg(windows)]
    fn empty(&self) -> Result<(), ToolError> {
        use std::os::windows::fs::MetadataExt as _;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        let pin = colossus_windows_native::BoundPath::open_stable_directory(self.root.path())
            .map_err(process_failure)?;
        self.root.revalidate().map_err(process_failure)?;
        for entry in fs::read_dir(self.root.path()).map_err(process_failure)? {
            let entry = entry.map_err(process_failure)?;
            let metadata = fs::symlink_metadata(entry.path()).map_err(process_failure)?;
            let kind = metadata.file_type();
            let directory =
                kind.is_dir() || std::os::windows::fs::FileTypeExt::is_symlink_dir(&kind);
            if directory && metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                fs::remove_dir(entry.path()).map_err(process_failure)?;
            } else if directory {
                fs::remove_dir_all(entry.path()).map_err(process_failure)?;
            } else {
                fs::remove_file(entry.path()).map_err(process_failure)?;
            }
        }
        pin.revalidate().map_err(process_failure)
    }

    #[cfg(unix)]
    fn empty(&self) -> Result<(), ToolError> {
        fn empty_fd(directory: &std::fs::File, remaining_depth: usize) -> std::io::Result<()> {
            use rustix::fs::{
                AtFlags, Dir, FileType, Mode, OFlags, fstat, openat, statat, unlinkat,
            };
            let device = fstat(directory)?.st_dev;
            for entry in Dir::read_from(directory)? {
                let entry = entry?;
                let leaf = entry.file_name();
                if matches!(leaf.to_bytes(), b"." | b"..") {
                    continue;
                }
                let meta = statat(directory, leaf, AtFlags::SYMLINK_NOFOLLOW)?;
                let flags = if FileType::from_raw_mode(meta.st_mode) == FileType::Directory {
                    let fd = openat(
                        directory,
                        leaf,
                        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                        Mode::empty(),
                    )?;
                    let opened = fstat(&fd)?;
                    if remaining_depth == 0
                        || opened.st_dev != device
                        || opened.st_ino != meta.st_ino
                    {
                        return Err(std::io::Error::other("unverified scratch directory"));
                    }
                    empty_fd(&std::fs::File::from(fd), remaining_depth - 1)?;
                    AtFlags::REMOVEDIR
                } else {
                    AtFlags::empty()
                };
                unlinkat(directory, leaf, flags)?;
            }
            Ok(())
        }
        empty_fd(&self.root.directory_handle().map_err(process_failure)?, 256)
            .map_err(process_failure)
    }
}

impl Drop for RunDirectory {
    fn drop(&mut self) {
        let cleanup = || {
            self.root.revalidate().map_err(process_failure)?;
            self.empty()?;
            self.root.revalidate().map_err(process_failure)?;
            fs::remove_dir(self.root.path()).map_err(process_failure)
        };
        if cleanup().is_err() {
            tracing::warn!("could not safely remove a Code Mode run workspace");
        }
    }
}

pub(crate) struct WorkspaceAction {
    sessions: Arc<ProcessSessions>,
    control: RunControl,
    directory: Option<Arc<RunDirectory>>,
}

impl WorkspaceAction {
    pub(crate) fn root(&self) -> Option<&Path> {
        self.directory
            .as_ref()
            .map(|directory| directory.root.path())
    }

    fn validate(&self, context: &ExecutionContext) -> Result<(), ToolError> {
        let registry = self.sessions.registry();
        let owner = context.run_id.as_ref().and_then(|id| registry.runs.get(id));
        let owner = owner
            .filter(|owner| self.control.same_run(&owner.control))
            .ok_or_else(|| ToolError::Denied("Code Mode run ownership has expired".into()))?;
        owner.require_active(context)?;
        drop(registry);
        if let Some(directory) = &self.directory {
            directory.revalidate()
        } else {
            self.sessions.identity.revalidate().map_err(process_failure)
        }
    }
}

impl GatewayToolExecutor {
    pub(crate) fn workspace_action(
        &self,
        call: &ToolCall,
        context: &ExecutionContext,
    ) -> Result<Option<WorkspaceAction>, ToolError> {
        let Some(target) = context.code_workspace else {
            return Ok(None);
        };
        if context.session_id.is_none()
            || !call.call_id.starts_with(target.child_call_prefix())
            || context.causation_id.as_deref() != Some(call.call_id.as_str())
            || context
                .code_cell
                .as_ref()
                .is_none_or(|cell| cell.child_tool != call.name)
            || !matches!(
                call.name.as_str(),
                "filesystem.read" | "filesystem.write" | "shell.run"
            )
        {
            return Err(ToolError::Denied(
                "invalid Code Mode workspace child".into(),
            ));
        }
        let sessions = self
            .process_sessions
            .as_ref()
            .ok_or_else(|| ToolError::Denied("Code Mode requires a registered local run".into()))?;
        match target {
            CodeWorkspaceTarget::Isolated if self.gateway.sandbox_boundary_mode().is_some() => {
                return Err(ToolError::Denied(
                    "an isolated code workspace requires a native OS sandbox".into(),
                ));
            }
            CodeWorkspaceTarget::Host if !self.danger_full_access(context) => {
                return Err(ToolError::Denied(
                    "host Code Mode requires acknowledged danger_full_access for this session"
                        .into(),
                ));
            }
            _ => {}
        }
        let mut registry = sessions.registry();
        let owner = context
            .run_id
            .as_ref()
            .and_then(|id| registry.runs.get_mut(id))
            .ok_or_else(|| ToolError::Denied("active run ownership is required".into()))?;
        owner.require_active(context)?;
        let directory = match target {
            CodeWorkspaceTarget::Isolated => {
                if owner.code_directory.is_none() {
                    owner.code_directory =
                        Some(Arc::new(RunDirectory::create(&sessions.identity)?));
                }
                owner.code_directory.clone()
            }
            CodeWorkspaceTarget::Host => None,
        };
        Ok(Some(WorkspaceAction {
            sessions: Arc::clone(sessions),
            control: owner.control.clone(),
            directory,
        }))
    }

    pub(crate) async fn execute_workspace_effect(
        &self,
        request: EffectRequest,
        executor: &dyn EffectExecutor,
        workspace: Option<&WorkspaceAction>,
    ) -> Result<ReleasedEffectResult, ToolError> {
        let Some(action) = workspace else {
            if request.context.code_workspace.is_some() {
                return Err(ToolError::Denied(
                    "Code Mode workspace binding is missing".into(),
                ));
            }
            return self
                .gateway
                .execute(request, executor)
                .await
                .map_err(tool_gateway_error);
        };
        let guarded = OwnedExecutor { action, executor };
        let execute = self
            .gateway
            .execute_controlled(request, &guarded, &action.control);
        if let Some(directory) = &action.directory {
            let _serial = directory.serial.lock().await;
            colossus_sandbox::with_code_workspace(
                directory.root.clone(),
                directory.project.canonical_path().to_owned(),
                execute,
            )
            .await
            .map_err(tool_gateway_error)
        } else {
            execute.await.map_err(tool_gateway_error)
        }
    }
}

struct OwnedExecutor<'a> {
    action: &'a WorkspaceAction,
    executor: &'a dyn EffectExecutor,
}

#[async_trait]
impl EffectExecutor for OwnedExecutor<'_> {
    async fn execute(
        &self,
        request: &EffectRequest,
        permit: ExecutionPermit,
    ) -> Result<QuarantinedEffectResult, ExecutionError> {
        // No adapter has been invoked yet. A failed live binding is a terminal
        // authorization denial, including when it expires during approval.
        self.action
            .validate(&request.context)
            .map_err(|_| ExecutionError::AuthorityRevoked)?;
        self.executor.execute(request, permit).await
    }
}
