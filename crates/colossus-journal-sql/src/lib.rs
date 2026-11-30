//! SQLite storage for the local event journal, projection outbox and indexes.

mod checkpoints;
mod driver;
mod journal;
mod lease;
mod projections;
mod reads;
mod schema;
mod verification;

#[cfg(test)]
mod tests;

pub use journal::SqliteEventJournal;
