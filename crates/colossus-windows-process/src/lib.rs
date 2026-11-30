//! Minimal safe interface over the Win32 primitives required by the Colossus sandbox.
//!
//! The Windows implementation is intentionally isolated from the main sandbox crate. It
//! creates an AppContainer process with its Job Object and inherited standard-I/O handles
//! present in the same `STARTUPINFOEX` attribute list. That removes the create-then-assign
//! race that would otherwise let a child escape process ownership before Job assignment.

#![cfg_attr(windows, allow(unsafe_code))]

use std::{collections::BTreeMap, fs::File, path::PathBuf, time::Duration};
use thiserror::Error;

mod api;
pub use api::*;
mod channels;
#[cfg(all(windows, debug_assertions))]
pub use channels::spawn_user_browser_with_private_channels;
pub use channels::{PrivateProcessChannel, SupervisedChild, spawn_with_private_channels};
#[cfg(all(
    windows,
    target_arch = "x86_64",
    feature = "windows-browser-functional-preview"
))]
pub use channels::{
    spawn_functional_browser_with_private_channels, validate_functional_browser_context,
};

#[cfg(windows)]
mod private_io;
#[cfg(windows)]
pub use private_io::{PrivateIoLease, PrivatePipe, PrivatePipeError, PrivateReader, PrivateWriter};

#[cfg(windows)]
mod windows_impl;
/// Present a canonical path to Windows child tools using its shortest equivalent spelling.
#[cfg(windows)]
pub use dunce::simplified as compatible_process_path;
#[cfg(windows)]
pub use windows_impl::configure_command_arguments;
#[cfg(windows)]
pub use windows_impl::context::dispatch_browser_context_helper;

#[cfg(test)]
mod tests;
