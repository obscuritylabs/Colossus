//! Source-only JavaScript cells in a fresh, restricted Wasmi worker.
mod engine;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
mod protocol;
#[cfg(test)]
mod tests;
#[cfg(windows)]
mod windows;
mod worker;

pub use protocol::evaluate_stream;
#[cfg(target_os = "linux")]
pub use worker::spawn_host_worker;
pub use worker::{RestrictedCodeEvaluator, worker_entry};
