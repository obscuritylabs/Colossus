//! Canonical local journal envelope protection and record hashing.

mod envelope;
mod protection;

pub use envelope::{GENESIS_HASH, PersistedEnvelope, checkpoint_message, seal_event, utc_now};
pub use protection::{open_projection_value, protect_projection_value, verify_payload};

/// Reserved external anchor namespace for instance-bound SQLite journals.
pub const SQLITE_ANCHOR_PROFILE_PREFIX: &str = "colossus-sqlite-v2:";
