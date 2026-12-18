use super::*;

pub(crate) fn file_effect(
    root: &ConfinedRoot,
    target: &Path,
    request: &EffectRequest,
    max_output: usize,
    protected: &ProtectedFilesystemSnapshot,
) -> Result<QuarantinedEffectResult, ExecutionError> {
    let relative = root.relative(target).map_err(adapter_failure)?;
    if !matches!(
        request.action.as_str(),
        "filesystem.read" | "filesystem.write"
    ) {
        return Err(adapter_failure("unsupported workspace file operation"));
    }
    let transfer_write = request.action == "filesystem.write"
        && request.content["operation"] == "workspace_transfer";
    let missing_parent = request.action == "filesystem.write"
        && target.parent().is_some_and(|parent| {
            fs::symlink_metadata(parent).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        });
    let existing = match (!missing_parent).then(|| root.open_existing_file(relative)) {
        None => None,
        Some(Ok(bound)) => {
            protected.check_file(bound.file())?;
            let mut data = Vec::new();
            if !transfer_write {
                bound
                    .file()
                    .take((max_output as u64).saturating_add(1))
                    .read_to_end(&mut data)
                    .map_err(adapter_failure)?;
                if data.len() > max_output {
                    return Err(adapter_failure(
                        "workspace file exceeds the permitted bound",
                    ));
                }
            }
            bound.revalidate(root).map_err(adapter_failure)?;
            Some(data)
        }
        Some(Err(colossus_home::HomeError::Io { source, .. }))
            if source.kind() == std::io::ErrorKind::NotFound
                && request.action == "filesystem.write" =>
        {
            None
        }
        Some(Err(e)) => return Err(adapter_failure(e)),
    };
    if request.action == "filesystem.read" {
        return Ok(QuarantinedEffectResult {
            media_type: "application/octet-stream".into(),
            bytes: existing.unwrap_or_default(),
            effect_succeeded: true,
        });
    }
    let (bytes, create, result) = if transfer_write {
        prepare_transfer(&request.content, max_output)?
    } else {
        let text = existing
            .map(String::from_utf8)
            .transpose()
            .map_err(adapter_failure)?;
        let (updated, create, result) =
            prepare_text_mutation(target, &request.content, text, max_output)?;
        (updated.into_bytes(), create, result)
    };
    if missing_parent {
        // Defer directory creation until the permit and payload are validated.
        // A new path never overwrites a file that appeared while preparing it.
        root.prepare_file(relative).map_err(adapter_failure)?;
    }
    root.revalidate().map_err(adapter_failure)?;
    publish(root, relative, &bytes, create || missing_parent)?;
    root.revalidate().map_err(|_| unconfirmed_write())?;
    Ok(result)
}

pub(crate) fn unconfirmed_write() -> ExecutionError {
    ExecutionError::OutcomeUnknown(
        "workspace file was published but its final binding could not be verified".into(),
    )
}

#[cfg(unix)]
fn publish(
    root: &ConfinedRoot,
    relative: &Path,
    bytes: &[u8],
    create: bool,
) -> Result<(), ExecutionError> {
    let parent = match relative.parent().filter(|p| !p.as_os_str().is_empty()) {
        Some(parent) => root.descendant_directory_handle(parent),
        None => root.directory_handle(),
    }
    .map_err(adapter_failure)?;
    let leaf = relative
        .file_name()
        .ok_or_else(|| adapter_failure("workspace file name missing"))?;
    filesystem::publication::publish(&parent, leaf, bytes, create, |_| Ok(())).map(drop)
}

#[cfg(windows)]
fn publish(
    root: &ConfinedRoot,
    relative: &Path,
    bytes: &[u8],
    create: bool,
) -> Result<(), ExecutionError> {
    let target = root.path().join(relative);
    let directory = target
        .parent()
        .ok_or_else(|| adapter_failure("workspace parent missing"))?;
    let binding = colossus_windows_native::BoundPath::open_stable_directory(directory)
        .map_err(adapter_failure)?;
    root.revalidate().map_err(adapter_failure)?;
    let leaf = relative
        .file_name()
        .ok_or_else(|| adapter_failure("workspace file name missing"))?;
    filesystem::publication::publish(&binding, leaf, bytes, create, |_| Ok(()))?;
    binding.revalidate().map_err(|_| unconfirmed_write())
}
