//! Safe, bounded Windows primitives shared by trusted Colossus host processes.
//!
//! Win32 calls are isolated here so the runtime, SDK, sidecar, and Desktop native
//! backend can remain `unsafe_code = "forbid"`. Path binding opens every component
//! without following a reparse point and retains those handles for the binding's
//! lifetime.

#![cfg_attr(windows, allow(unsafe_code))]

mod error;
mod path;

#[cfg(windows)]
mod clipboard;
#[cfg(windows)]
pub use clipboard::try_copy_local_text;

pub use error::WindowsNativeError;
#[cfg(windows)]
pub use path::is_dos_device_name;
pub use path::{
    BoundPath, FileIdentity, create_private_directory, create_private_file, replace_private_file,
};

#[cfg(windows)]
mod desktop_instance;
#[cfg(windows)]
pub use desktop_instance::{DesktopInstance, DesktopInstanceOwner, DesktopLaunchGuard};

#[cfg(windows)]
mod console;
#[cfg(windows)]
pub use console::{ConsoleObserver, ConsoleScreenSnapshot, ConsoleSnapshot};

#[cfg(windows)]
mod conpty;
#[cfg(windows)]
mod process;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::AppContainerPrincipal;
#[cfg(windows)]
pub use windows::{
    ExclusiveAppContainerProfile, OwnedAppContainerWindowStation, PrivateDirectoryCreation,
    WorkspacePackageAccess, current_user_local_app_data_directory, current_user_profile_directory,
    system_windows_directory,
};

#[cfg(windows)]
pub use conpty::{
    ConptyChild, ConptyControl, DesktopTuiAuthenticationChannels, SpawnedConpty,
    SpawnedShellConpty, spawn_system_shell_conpty, spawn_verified_conpty, system_powershell,
    take_desktop_tui_authentication_channels,
};
#[cfg(windows)]
pub use process::{
    KillOnCloseJob, configure_suspended_process, install_bootstrap_pipe_as_standard_io,
    validate_named_pipe_client, validate_named_pipe_server,
};

#[cfg(test)]
mod tests;
