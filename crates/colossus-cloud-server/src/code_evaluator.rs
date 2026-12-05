//! Authenticated, local-only transport for Hosted code evaluation.

use serde::{Deserialize, Serialize};
use std::{
    path::{Component, Path, PathBuf},
    process::ExitCode,
};

mod client;
mod protocol;
#[cfg(target_os = "linux")]
mod service;

pub(crate) use client::{BoundEvaluator, EvaluatorClient};

/// Deployment-owned IPC paths. Both are scoped to a private volume shared only
/// by the Control Plane and its evaluator service.
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CodeEvaluatorConfig {
    /// Private Unix socket for the authenticated evaluator channel.
    pub socket: PathBuf,
    /// Owner-readable file containing exactly 32 random key bytes.
    pub key_file: PathBuf,
}

impl CodeEvaluatorConfig {
    pub(crate) fn validate(&self) -> Result<(), &'static str> {
        fn absolute(path: &Path) -> bool {
            path.is_absolute()
                && path.file_name().is_some()
                && !path.components().any(|part| part == Component::ParentDir)
        }
        if !absolute(&self.socket)
            || !absolute(&self.key_file)
            || self.socket.as_os_str().len() > 103
            || self.socket == self.key_file
            || self.socket.parent() != self.key_file.parent()
        {
            return Err("invalid Hosted code evaluator paths");
        }
        Ok(())
    }
}

/// Launch the isolated worker or the evaluator's private endpoint.
pub fn run() -> ExitCode {
    #[cfg(target_os = "linux")]
    {
        if let Some(exit) = colossus_code_mode::worker_entry() {
            return exit;
        }
        if service::run().is_ok() {
            return ExitCode::SUCCESS;
        }
        eprintln!("Hosted code evaluator is unavailable.");
    }
    #[cfg(not(target_os = "linux"))]
    eprintln!("Hosted code evaluation requires the Linux evaluator service.");
    ExitCode::FAILURE
}
