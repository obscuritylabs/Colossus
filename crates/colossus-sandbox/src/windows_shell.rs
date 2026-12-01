use super::*;

#[derive(Serialize)]
struct PowerShellCommand<'a> {
    source: &'a str,
    drive_root: &'a Path,
    location: &'a Path,
}

pub(super) fn prepare_arguments(
    spec: &mut ProcessSpec,
    request: &EffectRequest,
    obligations: &PolicyObligations,
) -> Result<(), ExecutionError> {
    if !spec.shell_command
        || request.action != "shell.run"
        || obligations.sandbox_backend != "windows_job"
    {
        return normalize_path_arguments(spec, obligations);
    }
    let executable = Path::new(&request.resource).file_name();
    let Some((source, flags)) = spec.args.split_last_mut() else {
        return normalize_path_arguments(spec, obligations);
    };
    // A command may begin with a path and contain arguments. The interpreter
    // resolves that source in its authorized cwd under the job's filesystem ACLs.
    if executable.is_some_and(|name| name.eq_ignore_ascii_case("cmd.exe"))
        && flags == ["/D", "/S", "/C"]
    {
        return Ok(());
    }
    if !executable.is_some_and(|name| {
        name.eq_ignore_ascii_case("powershell.exe") || name.eq_ignore_ascii_case("pwsh.exe")
    }) || flags != ["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"]
    {
        return normalize_path_arguments(spec, obligations);
    }
    // Command form has no caller stdin. Keep the approved source separate
    // from the trusted workspace setup so its quotes and grammar survive.
    if spec.stdin_base64.is_some() {
        return Err(adapter_failure(
            "PowerShell command form requires unused stdin",
        ));
    }
    let cwd = fs::canonicalize(&spec.cwd).map_err(adapter_failure)?;
    let root = obligations
        .filesystem
        .iter()
        .filter(|grant| matches!(grant.mode.as_str(), "read" | "write" | "metadata"))
        .filter_map(|grant| fs::canonicalize(&grant.root).ok())
        .filter(|root| cwd.starts_with(root))
        .min_by_key(|root| root.components().count())
        .ok_or_else(|| adapter_failure("PowerShell cwd has no authorized directory"))?;
    let command = PowerShellCommand {
        source,
        drive_root: colossus_windows_process::compatible_process_path(&root),
        location: cwd.strip_prefix(&root).map_err(adapter_failure)?,
    };
    spec.stdin_base64 = Some(BASE64.encode(serde_json::to_vec(&command).map_err(adapter_failure)?));
    *source = include_str!("windows_shell.ps1").into();
    Ok(())
}
