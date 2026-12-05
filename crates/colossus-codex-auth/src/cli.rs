use crate::{CodexAuthError, CodexAuthStore};
use std::{ffi::OsStr, path::Path, process::Stdio};
use tokio::{io::copy, process::Command};

const FILE_CREDENTIAL_STORE_OVERRIDE: &str = "cli_auth_credentials_store=\"file\"";

/// Operator-selected Codex account operation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CodexCliAction {
    /// Start the browser-based ChatGPT sign-in flow.
    Login,
    /// Start the device-code ChatGPT sign-in flow.
    LoginDeviceCode,
    /// Report whether the Codex CLI is signed in.
    Status,
    /// Remove the active Codex CLI sign-in.
    Logout,
}

/// Run an account operation through the official Codex CLI.
///
/// The child uses the same local `auth.json` location Colossus verifies. Login
/// prepares a missing directory and, on Windows, requires private permissions
/// before Codex can write the file. The official CLI owns OAuth and token issuance.
pub async fn run_codex_cli(
    executable: &Path,
    action: CodexCliAction,
    store: &CodexAuthStore,
) -> Result<(), CodexAuthError> {
    if executable.as_os_str().is_empty() {
        return Err(CodexAuthError::Cli(
            "Codex executable path cannot be empty".into(),
        ));
    }
    let auth_path = store.path();
    let home = auth_path
        .parent()
        .filter(|home| home.is_absolute() && auth_path.file_name() == Some(OsStr::new("auth.json")))
        .ok_or_else(|| {
            CodexAuthError::Storage(
                "Codex account commands require an absolute CODEX_HOME for auth.json".into(),
            )
        })?;
    // A non-Unicode override is treated as unset by the official CLI, which could
    // make it operate on a different sign-in. An explicit home also has to exist.
    let home_override = home.to_str().ok_or_else(|| {
        CodexAuthError::Storage("CODEX_HOME must be a Unicode path the Codex CLI can open".into())
    })?;
    match action {
        CodexCliAction::Login | CodexCliAction::LoginDeviceCode => prepare_login_home(home)?,
        CodexCliAction::Logout if matches!(home.try_exists(), Ok(false)) => return Ok(()),
        _ => {}
    }
    let mut command = Command::new(executable);
    command
        .args(codex_cli_arguments(action))
        .env("CODEX_HOME", home_override)
        .stdin(Stdio::inherit())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true);
    let mut child = command.spawn().map_err(|error| {
        CodexAuthError::Cli(format!(
            "failed to run the Codex CLI; install Codex or pass --codex-bin: {error}"
        ))
    })?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or_else(|| CodexAuthError::Cli("failed to capture Codex CLI output".into()))?;
    let forward = tokio::spawn(async move { copy(&mut stdout, &mut tokio::io::stderr()).await });
    let status = child
        .wait()
        .await
        .map_err(|error| CodexAuthError::Cli(format!("failed to wait for Codex CLI: {error}")))?;
    forward
        .await
        .map_err(|error| CodexAuthError::Cli(format!("Codex output task failed: {error}")))?
        .map_err(|error| CodexAuthError::Cli(format!("failed to display Codex output: {error}")))?;
    if status.success() {
        Ok(())
    } else {
        Err(CodexAuthError::Cli(format!(
            "Codex CLI account operation exited with {status}"
        )))
    }
}

#[cfg(windows)]
fn prepare_login_home(home: &Path) -> Result<(), CodexAuthError> {
    let unsafe_home = || {
        CodexAuthError::Storage(
            "Windows sign-in requires a private CODEX_HOME directory and private file inheritance. Set CODEX_HOME to a new absolute directory in your user profile and retry login."
                .into(),
        )
    };
    let directory = colossus_home::ConfinedRoot::bind(home).map_err(|_| unsafe_home())?;

    // Codex creates a temporary auth file with default inheritance on first login.
    // A private directory can still have a DACL that leaves newly created files shared.
    let probe = tempfile::NamedTempFile::new_in(home).map_err(|_| unsafe_home())?;
    colossus_windows_native::BoundPath::open_file(probe.path())
        .and_then(|binding| binding.validate_private_owner_dacl())
        .map_err(|_| unsafe_home())?;
    directory.revalidate().map_err(|_| unsafe_home())
}

#[cfg(unix)]
fn prepare_login_home(home: &Path) -> Result<(), CodexAuthError> {
    use std::os::unix::fs::DirBuilderExt as _;

    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(home)
        .map_err(|_| {
            CodexAuthError::Storage(
                "The Codex sign-in directory could not be prepared. Set CODEX_HOME to an absolute directory in your user profile and retry login."
                    .into(),
            )
        })
}

#[cfg(not(any(unix, windows)))]
fn prepare_login_home(_home: &Path) -> Result<(), CodexAuthError> {
    Err(CodexAuthError::Storage(
        "Safe file-backed Codex credentials are unavailable on this platform".into(),
    ))
}

fn codex_cli_arguments(action: CodexCliAction) -> Vec<&'static str> {
    let mut arguments = vec!["-c", FILE_CREDENTIAL_STORE_OVERRIDE];
    match action {
        CodexCliAction::Login => arguments.push("login"),
        CodexCliAction::LoginDeviceCode => arguments.extend(["login", "--device-auth"]),
        CodexCliAction::Status => arguments.extend(["login", "status"]),
        CodexCliAction::Logout => arguments.push("logout"),
    }
    arguments
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_commands_force_file_backed_credentials() {
        assert_eq!(
            codex_cli_arguments(CodexCliAction::LoginDeviceCode),
            [
                "-c",
                "cli_auth_credentials_store=\"file\"",
                "login",
                "--device-auth"
            ]
        );
        assert_eq!(
            codex_cli_arguments(CodexCliAction::Status),
            [
                "-c",
                "cli_auth_credentials_store=\"file\"",
                "login",
                "status"
            ]
        );
    }
}
