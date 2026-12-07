use super::*;
use colossus_contracts::CodeWorkspaceTarget;
use colossus_home::ConfinedRoot;
use colossus_policy::CodeWorkspacePlacement;

mod files;
pub(super) use files::{file_effect, unconfirmed_write};
#[cfg(all(test, unix))]
mod tests;

/// Validate the child and its effective permit again at the adapter boundary.
pub(super) fn root_for(
    request: &EffectRequest,
    obligations: &PolicyObligations,
    child: &str,
) -> Result<Option<ConfinedRoot>, ExecutionError> {
    let Some(target) = request.context.code_workspace else {
        if CodeWorkspacePlacement::current().is_some() {
            return Err(adapter_failure(
                "workspace dispatch lost its selected target",
            ));
        }
        return Ok(None);
    };
    if request
        .context
        .code_cell
        .as_ref()
        .is_none_or(|cell| cell.child_tool != child)
        || request.action != child
        || request.context.run_id.is_none()
        || request.context.session_id.is_none()
    {
        return Err(adapter_failure(
            "workspace effect requires its owning run and child",
        ));
    }
    match target {
        CodeWorkspaceTarget::Host
            if obligations.sandbox_backend == "danger_full_access"
                && obligations.resource_authority == ResourceAuthority::Ambient
                && CodeWorkspacePlacement::current().is_none() =>
        {
            Ok(None)
        }
        CodeWorkspaceTarget::Host => Err(adapter_failure(
            "host workspace requires the acknowledged full-access backend",
        )),
        CodeWorkspaceTarget::Isolated => {
            if !matches!(
                obligations.sandbox_backend.as_str(),
                "native" | "windows_job"
            ) || !protected_filesystem::isolating_backend(&obligations.sandbox_backend)
                || obligations.resource_authority != ResourceAuthority::Declared
            {
                return Err(adapter_failure(
                    "isolated workspace requires a native enforcing backend",
                ));
            }
            let root = CodeWorkspacePlacement::current()
                .ok_or_else(|| adapter_failure("isolated workspace lost its run directory"))?
                .root;
            root.revalidate().map_err(adapter_failure)?;
            Ok(Some(root))
        }
    }
}

/// A workspace job signs the identity that the helper must reopen. Its only
/// writable filesystem grant is an attenuation of an existing write grant.
pub(super) fn restrict_process(
    request: &EffectRequest,
    spec: &ProcessSpec,
    obligations: &mut PolicyObligations,
) -> Result<Option<String>, ExecutionError> {
    let Some(root) = root_for(request, obligations, "shell.run")? else {
        return Ok(None);
    };
    if spec.cwd != root.path() || spec.lifetime.is_some() || spec.stdin_completion.is_some() {
        return Err(adapter_failure(
            "workspace processes must run in the foreground at the run root",
        ));
    }
    let project = CodeWorkspacePlacement::current()
        .ok_or_else(|| adapter_failure("missing project root"))?
        .project;
    if root.path().starts_with(&project) || project.starts_with(root.path()) {
        return Err(adapter_failure(
            "run scratch must be outside the selected project",
        ));
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if native_runtime_paths()
        .into_iter()
        .filter_map(|p| fs::canonicalize(p).ok())
        .any(|runtime| {
            runtime.is_dir() && (project.starts_with(&runtime) || runtime.starts_with(&project))
        })
    {
        return Err(adapter_failure(
            "selected project overlaps a required OS runtime directory",
        ));
    }
    authorized_path(root.path(), "write", obligations)?;
    if !request.context.code_workspace_network {
        obligations.network_destinations.clear();
    }
    // Keep previously permitted programs and read-only resources (such as a
    // Python installation). A grant overlapping the selected project would
    // expose sibling inputs and other runs. Never carry another write root.
    obligations.filesystem.retain(|grant| {
        fs::canonicalize(&grant.root).is_ok_and(|path| {
            !path.starts_with(&project)
                && !project.starts_with(&path)
                && !root.path().starts_with(&path)
                && ((cfg!(unix) && grant.mode == "read")
                    || (grant.mode == "execute" && path.is_file()))
        })
    });
    obligations.filesystem.push(FilesystemGrant {
        mode: "write".into(),
        root: root
            .path()
            .to_str()
            .ok_or_else(|| adapter_failure("workspace path is not UTF-8"))?
            .into(),
    });
    obligations.allow_sandbox_downgrade = false;
    #[cfg(unix)]
    let identity = unix_directory_id(&root.directory_handle().map_err(adapter_failure)?)
        .map_err(adapter_failure)?;
    #[cfg(windows)]
    let identity = colossus_home::detect_workspace_identity(root.path())
        .map_err(adapter_failure)?
        .sha256()
        .to_owned();
    root.revalidate().map_err(adapter_failure)?;
    Ok(Some(identity))
}

// The owner holds the original descriptor throughout the effect, preventing
// inode reuse until the signed helper job has exited.
#[cfg(unix)]
fn unix_directory_id(file: &fs::File) -> std::io::Result<String> {
    use std::os::unix::fs::MetadataExt as _;
    let metadata = file.metadata()?;
    Ok(format!("{}:{}", metadata.dev(), metadata.ino()))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(super) fn native_root(job: &SandboxJob) -> Result<Option<fs::File>, SandboxHelperError> {
    let Some(expected) = &job.workspace_identity else {
        return Ok(None);
    };
    let directory = ConfinedRoot::bind(&job.process.cwd)
        .map_err(|e| SandboxHelperError::Setup(e.to_string()))?;
    let handle = directory
        .directory_handle()
        .map_err(|e| SandboxHelperError::Setup(e.to_string()))?;
    if unix_directory_id(&handle)? != *expected {
        return Err(SandboxHelperError::Setup(
            "workspace directory was replaced".into(),
        ));
    }
    directory
        .revalidate()
        .map_err(|e| SandboxHelperError::Setup(e.to_string()))?;
    // The native inner helper is a dedicated one-job process. Its child inherits
    // the pinned cwd and creates files compatible with descriptor-relative reads.
    rustix::process::fchdir(&handle).map_err(std::io::Error::from)?;
    rustix::process::umask(rustix::fs::Mode::from_bits_truncate(0o077));
    Ok(Some(handle))
}
