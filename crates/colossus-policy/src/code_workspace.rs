//! In-process authority for the run owner's fresh scratch directory.
use super::*;
use colossus_contracts::{CodeWorkspaceTarget, FilesystemGrant};
use colossus_home::ConfinedRoot;
use std::path::PathBuf;

#[cfg(all(test, unix))]
mod tests;

/// The run owner's live scratch directory and the project whose grants apply.
#[derive(Clone)]
pub struct CodeWorkspacePlacement {
    /// Canonical selected project at run admission.
    pub project: PathBuf,
    /// Owner-private directory binding retained across policy and execution.
    pub root: ConfinedRoot,
}

tokio::task_local! {
    static WORKSPACE: CodeWorkspacePlacement;
}

/// Bind the trusted placement for one foreground gateway call, including
/// approval and post-effect review. Neither path is supplied by guest code.
pub async fn with_code_workspace<F: Future>(
    root: ConfinedRoot,
    project: PathBuf,
    effect: F,
) -> F::Output {
    WORKSPACE
        .scope(CodeWorkspacePlacement { project, root }, effect)
        .await
}

impl CodeWorkspacePlacement {
    /// Return the owner's trusted binding for the current foreground operation.
    pub fn current() -> Option<Self> {
        WORKSPACE.try_with(Clone::clone).ok()
    }

    /// Resolve the nearest existing ancestor for a nested scratch write. Both
    /// the kernel and adapter must authorize that directory before the adapter
    /// may create private descendants. Project and host writes never qualify.
    pub fn missing_write_parent(request: &EffectRequest) -> Option<PathBuf> {
        if request.action != "filesystem.write" {
            return None;
        }
        let placement = isolated_paths(request)?;
        let target = Path::new(&request.resource);
        let relative = placement.root.relative(target).ok()?;
        // Run retirement bounds recursive cleanup to 256 directories.
        if relative.components().count() > 256 {
            return None;
        }
        let parent = target.parent()?;
        for ancestor in parent.ancestors() {
            match fs::symlink_metadata(ancestor) {
                Ok(metadata) => {
                    return (ancestor != parent
                        && ancestor.starts_with(placement.root.path())
                        && metadata.is_dir()
                        && fs::canonicalize(ancestor).ok()? == ancestor)
                        .then(|| ancestor.to_owned());
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => return None,
            }
        }
        None
    }
}

fn child_target(request: &EffectRequest) -> Option<CodeWorkspaceTarget> {
    let target = request.context.code_workspace?;
    let cell = request.context.code_cell.as_ref()?;
    (cell.child_tool == request.action
        && request.context.run_id.is_some()
        && request.context.session_id.is_some()
        && matches!(
            request.actor.actor_type,
            ActorType::Model | ActorType::Subagent
        )
        && matches!(
            request.action.as_str(),
            "shell.run" | "filesystem.read" | "filesystem.write"
        ))
    .then_some(target)
}

fn isolated_paths(request: &EffectRequest) -> Option<CodeWorkspacePlacement> {
    if child_target(request)? != CodeWorkspaceTarget::Isolated {
        return None;
    }
    WORKSPACE
        .try_with(|paths| {
            let root = paths.root.path();
            if root.starts_with(&paths.project)
                || paths.project.starts_with(root)
                || !root
                    .file_name()
                    .and_then(|name| name.to_str())
                    .and_then(|name| name.strip_prefix(".colossus-code-"))
                    .is_some_and(|id| {
                        Uuid::parse_str(id).is_ok_and(|uuid| uuid.get_version_num() == 7)
                    })
                || paths.root.revalidate().is_err()
            {
                return None;
            }
            let matches_resource = match request.action.as_str() {
                // The gateway replaces the authenticated command content with the
                // quarantined result for release review, retaining the same scope.
                "shell.run" if request.phase == EffectPhase::PostEffect => true,
                "shell.run" => request
                    .content
                    .get("cwd")
                    .and_then(Value::as_str)
                    .is_some_and(|p| Path::new(p) == root),
                "filesystem.read" | "filesystem.write" => Path::new(&request.resource)
                    .strip_prefix(root)
                    .is_ok_and(|p| {
                        p.file_name().is_some()
                            && p.components()
                                .all(|part| matches!(part, std::path::Component::Normal(_)))
                    }),
                _ => false,
            };
            matches_resource.then(|| paths.clone())
        })
        .ok()
        .flatten()
}

pub(super) fn grant_run_scratch(request: &EffectRequest, obligations: &mut PolicyObligations) {
    if !matches!(
        obligations.sandbox_backend.as_str(),
        "native" | "windows_job"
    ) || obligations.resource_authority != ResourceAuthority::Declared
    {
        return;
    }
    let Some(paths) = isolated_paths(request) else {
        return;
    };
    let read = request.action == "filesystem.read";
    if obligations.filesystem.iter().any(|grant| {
        (grant.mode == "write" || (read && grant.mode == "read"))
            && fs::canonicalize(&grant.root).is_ok_and(|p| paths.project.starts_with(p))
    }) && let Some(path) = paths.root.path().to_str()
    {
        obligations.filesystem.push(FilesystemGrant {
            root: path.to_owned(),
            mode: if read { "read" } else { "write" }.into(),
        });
    }
}

/// An external policy receives the trusted placement separately from model content.
pub(super) fn opa_input(request: &EffectRequest) -> Value {
    let mut input = json!(request);
    match child_target(request) {
        Some(CodeWorkspaceTarget::Isolated) => {
            if let Some(paths) = isolated_paths(request) {
                input["code_workspace"] =
                    json!({"target":"isolated","project": paths.project,"root":paths.root.path()});
            }
        }
        Some(CodeWorkspaceTarget::Host) => input["code_workspace"] = json!({"target":"host"}),
        None => {}
    }
    input
}
