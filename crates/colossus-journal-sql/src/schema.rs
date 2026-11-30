use colossus_journal_format::{GENESIS_HASH, SQLITE_ANCHOR_PROFILE_PREFIX};
use colossus_ports::{JournalPayloadProtection, KeyProvider, StoreError};

use crate::driver::Connection;

pub(crate) const MAX_SQL_SEQUENCE: u64 = i64::MAX as u64;

const SCHEMA: &[&str] = &[
    "CREATE TABLE journal_state (
        id INTEGER PRIMARY KEY CHECK (id = 1),
        format INTEGER NOT NULL CHECK (format = 2),
        backend TEXT NOT NULL,
        protection TEXT NOT NULL,
        instance_id BLOB NOT NULL CHECK (length(instance_id) = 16),
        sequence INTEGER NOT NULL CHECK (sequence >= 0),
        record_hash TEXT NOT NULL,
        event_count INTEGER NOT NULL CHECK (event_count >= 0),
        outbox_count INTEGER NOT NULL CHECK (outbox_count >= 0)
    )",
    "CREATE TABLE events (
        sequence INTEGER PRIMARY KEY CHECK (sequence > 0),
        stream_id BLOB NOT NULL,
        stream_version INTEGER NOT NULL CHECK (stream_version > 0),
        event_id TEXT NOT NULL,
        record_hash TEXT NOT NULL,
        envelope BLOB NOT NULL,
        UNIQUE (stream_id, stream_version)
    )",
    "CREATE TABLE streams (
        stream_id BLOB NOT NULL PRIMARY KEY,
        version INTEGER NOT NULL CHECK (version > 0),
        tail_sequence INTEGER NOT NULL CHECK (tail_sequence > 0)
    )",
    "CREATE TABLE projection_outbox (
        sequence INTEGER PRIMARY KEY CHECK (sequence > 0),
        event_id TEXT NOT NULL
    )",
    "CREATE TABLE checkpoints (
        sequence INTEGER PRIMARY KEY CHECK (sequence > 0),
        checkpoint BLOB NOT NULL
    )",
    "CREATE TABLE projection_positions (
        projection TEXT NOT NULL PRIMARY KEY,
        position INTEGER NOT NULL CHECK (position >= 0)
    )",
    "CREATE TABLE projection_records (
        projection TEXT NOT NULL,
        record_key BLOB NOT NULL,
        record BLOB NOT NULL,
        PRIMARY KEY (projection, record_key)
    )",
    // Unlike redb, SQLite has no constant-time table length. The sole
    // append path increments both cardinalities with its existing head write.
    // A removed canonical row also changes its count, including interior rows.
    "CREATE TRIGGER event_delete AFTER DELETE ON events BEGIN
        UPDATE journal_state SET event_count = event_count - 1 WHERE id = 1; END",
    "CREATE TRIGGER outbox_delete AFTER DELETE ON projection_outbox BEGIN
        UPDATE journal_state SET outbox_count = outbox_count - 1 WHERE id = 1; END",
];

pub(crate) fn initialize(db: &Connection, keys: &dyn KeyProvider) -> Result<String, StoreError> {
    let protection = keys.payload_protection();
    let established = db
        .one(
            "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'journal_state'",
            [],
            |row| row.sequence(0),
        )?
        .is_some();
    let existing_profile = if established {
        let stored = db.one(
            "SELECT format, backend, protection FROM journal_state WHERE id = 1",
            [],
            |row| {
                Ok((
                    row.sequence(0)?,
                    row.text(1)?.to_owned(),
                    row.text(2)?.to_owned(),
                ))
            },
        )?;
        if stored.as_ref().is_none_or(|(version, engine, mode)| {
            *version != 2 || engine != "sqlite" || mode != protection.as_str()
        }) {
            return Err(invalid(
                "journal format, backend, or protection mode does not match",
            ));
        }
        validate_schema(db)?;
        Some(verification_profile(db)?)
    } else if db
        .one("SELECT 1 FROM sqlite_master LIMIT 1", [], |row| {
            row.sequence(0)
        })?
        .is_some()
    {
        return Err(invalid("database already contains an unrelated schema"));
    } else {
        require_unused_anchor(keys)?;
        None
    };

    let wal_pragma = if established {
        "PRAGMA journal_mode"
    } else {
        "PRAGMA journal_mode = WAL"
    };
    let wal = db.one(wal_pragma, [], |row| {
        Ok(row.text(0)?.eq_ignore_ascii_case("wal"))
    })?;
    if wal != Some(true) {
        return Err(invalid("embedded journal requires WAL mode"));
    }
    db.execute("PRAGMA synchronous = FULL", [])?;
    if db.one("PRAGMA synchronous", [], |row| row.sequence(0))? != Some(2) {
        return Err(invalid("embedded journal requires FULL synchronization"));
    }
    db.visit("PRAGMA wal_autocheckpoint = 1000", [], |_| Ok(()))?;

    if let Some(profile) = existing_profile {
        return Ok(profile);
    }
    db.write(|| {
        for sql in SCHEMA {
            db.execute(sql, [])?;
        }
        db.execute(
            "INSERT INTO journal_state VALUES (1, 2, 'sqlite', ?1, randomblob(16), 0, ?2, 0, 0)",
            rusqlite::params![protection.as_str(), GENESIS_HASH],
        )
    })?;
    verification_profile(db)
}

fn verification_profile(db: &Connection) -> Result<String, StoreError> {
    db.one(
        "SELECT instance_id FROM journal_state WHERE id = 1",
        [],
        |row| {
            let id = row.bytes(0)?;
            if id.len() != 16 {
                return Err(invalid("invalid SQLite journal identity"));
            }
            Ok(format!("{SQLITE_ANCHOR_PROFILE_PREFIX}{}", hex::encode(id)))
        },
    )?
    .ok_or_else(|| invalid("SQLite journal identity is absent"))
}

pub(crate) fn foreign_anchor() -> StoreError {
    StoreError::Adapter("the secure anchor does not belong to this SQLite journal".into())
}

// Existing authority may belong to a different local store. Never initialize a
// second history or quarantine a healthy anchor while selecting a new backend.
pub(crate) fn require_unused_anchor(keys: &dyn KeyProvider) -> Result<(), StoreError> {
    if keys.payload_protection() == JournalPayloadProtection::Encrypted
        && keys.load_anchor()?.is_some()
    {
        return Err(invalid(
            "a new SQLite journal requires an unused secure anchor",
        ));
    }
    Ok(())
}

fn validate_schema(db: &Connection) -> Result<(), StoreError> {
    let mut objects = 0;
    db.visit(
        "SELECT sql FROM sqlite_schema WHERE sql IS NOT NULL AND name NOT GLOB 'sqlite_*'",
        [],
        |row| {
            if !SCHEMA.contains(&row.text(0)?) {
                return Err(invalid("unexpected object in the SQLite journal schema"));
            }
            objects += 1;
            Ok(())
        },
    )?;
    if objects != SCHEMA.len() {
        return Err(invalid("incomplete SQLite journal schema"));
    }
    Ok(())
}

pub(crate) fn head(db: &Connection) -> Result<(u64, String), StoreError> {
    db.one(
        "SELECT sequence, record_hash, event_count, outbox_count FROM journal_state WHERE id = 1",
        [],
        |row| {
            let sequence = row.sequence(0)?;
            if row.sequence(2)? != sequence || row.sequence(3)? != sequence {
                return Err(invalid("SQLite journal counts do not match the head"));
            }
            Ok((sequence, row.text(1)?.to_owned()))
        },
    )?
    .ok_or_else(|| invalid("journal head is absent"))
}

pub(crate) fn sql_sequence(sequence: u64) -> Result<i64, StoreError> {
    i64::try_from(sequence)
        .map_err(|_| StoreError::Adapter("sequence exceeds embedded journal range".into()))
}

pub(crate) fn sql_limit(limit: usize) -> i64 {
    i64::try_from(limit).unwrap_or(i64::MAX)
}

pub(crate) fn prefix_range(
    prefix: &str,
    after: Option<&str>,
) -> Result<(Vec<u8>, Vec<u8>), StoreError> {
    if prefix.contains('\0')
        || after.is_some_and(|key| key.contains('\0') || !key.starts_with(prefix))
    {
        return Err(StoreError::Adapter(
            "prefix and cursor must contain no NUL and share one prefix".into(),
        ));
    }
    let mut start = after.unwrap_or(prefix).as_bytes().to_vec();
    if after.is_some() {
        // The immediate successor of a byte string is that string followed by zero.
        start.push(0);
    }
    let mut end = prefix.as_bytes().to_vec();
    if let Some(last) = end.last_mut() {
        // A valid UTF-8 string cannot contain byte 255.
        *last += 1;
    } else {
        end.push(u8::MAX);
    }
    Ok((start, end))
}

pub(crate) fn invalid(reason: &str) -> StoreError {
    StoreError::Verification(reason.into())
}

pub(crate) fn decode<'a, T: serde::Deserialize<'a>>(bytes: &'a [u8]) -> Result<T, StoreError> {
    serde_json::from_slice(bytes).map_err(|_| invalid("invalid stored embedded journal JSON"))
}

pub(crate) fn encode(value: &impl serde::Serialize) -> Result<Vec<u8>, StoreError> {
    serde_json::to_vec(value)
        .map_err(|_| StoreError::Adapter("cannot encode embedded journal JSON".into()))
}
