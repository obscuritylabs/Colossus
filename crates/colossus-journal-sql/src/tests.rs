use std::{
    path::Path,
    process::Command,
    sync::{
        Arc, Barrier,
        atomic::{AtomicBool, Ordering},
    },
};

use colossus_contracts::{
    Actor, ActorType, EventClassification, ExecutionContext, NewEvent, ProjectionBatch,
    ProjectionMutation, SecureAnchor, SecureAnchorStatus, StartupVerificationMode,
};
use colossus_home::ConfinedRoot;
use colossus_journal_redb::{
    DisabledCheckpointSigner, Ed25519CheckpointSigner, PlaintextKeyProvider, RedbEventJournal,
    StaticKeyProvider,
};
use colossus_ports::{
    EventJournal, ExternalWorkQueue, KeyProvider, MAX_STREAM_LIST_BATCH, MAX_STREAM_READ_BATCH,
    ProjectionStore, StoreError,
};
use colossus_projection::JournalExternalWorkQueue;
use colossus_session::EventSourcedSessionRepository;
use colossus_testkit::{
    assert_external_work_queue_conformance, assert_journal_conformance,
    assert_projection_store_conformance, assert_session_repository_conformance,
};
use serde_json::json;

use crate::{SqliteEventJournal, driver::Connection};

const INCREMENTAL: StartupVerificationMode = StartupVerificationMode::Incremental;
const CRASH_AT: &str = "COLOSSUS_EMBEDDED_JOURNAL_CRASH_AT";
const CRASH_PATH: &str = "COLOSSUS_EMBEDDED_JOURNAL_CRASH_PATH";
const CRASH_EXIT: i32 = 77;

struct Fixture {
    root: ConfinedRoot,
    _temporary: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        #[cfg(windows)]
        let temporary = tempfile::Builder::new()
            .prefix("colossus-sqlite-")
            .tempdir_in(
                std::env::var_os("COLOSSUS_NATIVE_TEST_ROOT")
                    .or_else(|| std::env::var_os("USERPROFILE"))
                    .expect("Windows test root"),
            )
            .unwrap();
        #[cfg(not(windows))]
        let temporary = tempfile::tempdir().unwrap();
        let root =
            ConfinedRoot::bind(temporary.path().canonicalize().unwrap().join("state")).unwrap();
        Self {
            root,
            _temporary: temporary,
        }
    }

    fn path(&self) -> &Path {
        self.root.path()
    }
}

pub(super) fn crash_at(point: &str) {
    if std::env::var(CRASH_AT).as_deref() == Ok(point) {
        // Exit without Rust destructors, connection close, or a clean WAL checkpoint.
        std::process::exit(CRASH_EXIT);
    }
}

fn event(stream: &str, version: u64) -> NewEvent {
    NewEvent {
        event_version: 1,
        stream_id: stream.into(),
        expected_stream_version: version,
        classification: EventClassification::Domain,
        event_type: "embedded-test.appended".into(),
        actor: Actor {
            actor_type: ActorType::System,
            id: "embedded-test".into(),
        },
        context: ExecutionContext::default(),
        payload: json!({"version": version, "text": "sensitive fixture"}),
    }
}

fn plaintext(path: &Path) -> Result<SqliteEventJournal, StoreError> {
    SqliteEventJournal::open(
        path,
        Arc::new(PlaintextKeyProvider),
        Arc::new(DisabledCheckpointSigner),
        INCREMENTAL,
    )
}

fn protected(
    path: &Path,
    keys: Arc<dyn KeyProvider>,
    mode: StartupVerificationMode,
) -> Result<SqliteEventJournal, StoreError> {
    SqliteEventJournal::open(
        path,
        keys,
        Arc::new(Ed25519CheckpointSigner::new("test", [5; 32])),
        mode,
    )
}

#[test]
fn session_repository_conformance_after_reopen() {
    let directory = Fixture::new();
    let path = directory.path().join("session.db");
    let keys = Arc::new(StaticKeyProvider::new("session-conformance", [11; 32]));
    assert_session_repository_conformance(|| {
        let journal = protected(&path, keys.clone(), INCREMENTAL).unwrap();
        assert!(!journal.is_recovery_mode());
        Box::new(EventSourcedSessionRepository::new(Arc::new(journal)))
    });
}

#[test]
fn selecting_sqlite_preserves_an_existing_redb_database_and_secure_anchor() {
    let fixture = Fixture::new();
    let keys = Arc::new(StaticKeyProvider::new("protected", [19; 32]));
    let signer = Arc::new(Ed25519CheckpointSigner::new("test", [5; 32]));
    let redb_path = fixture.path().join("state.redb");
    let redb = RedbEventJournal::open(&redb_path, keys.clone(), signer.clone()).unwrap();
    redb.append(event("existing", 0)).unwrap();
    redb.checkpoint().unwrap();
    drop(redb);
    let original = std::fs::read(&redb_path).unwrap();
    let anchor = serde_json::to_vec(&keys.load_anchor().unwrap().unwrap()).unwrap();

    // Reusing the actual redb file, a missing SQLite destination and an existing
    // empty destination all leave the previous journal and its key authority intact.
    assert!(protected(&redb_path, keys.clone(), INCREMENTAL).is_err());
    let sqlite_path = fixture.path().join("state.sqlite");
    assert!(protected(&sqlite_path, keys.clone(), INCREMENTAL).is_err());
    assert!(!sqlite_path.exists());
    drop(fixture.root.open_file(Path::new("state.sqlite")).unwrap());
    assert!(protected(&sqlite_path, keys.clone(), INCREMENTAL).is_err());
    assert_eq!(std::fs::metadata(&sqlite_path).unwrap().len(), 0);
    assert_eq!(std::fs::read(&redb_path).unwrap(), original);
    assert_eq!(
        serde_json::to_vec(&keys.load_anchor().unwrap().unwrap()).unwrap(),
        anchor
    );
    let own_keys = Arc::new(StaticKeyProvider::new("protected", [19; 32]));
    let sqlite = protected(&sqlite_path, own_keys, INCREMENTAL).unwrap();
    sqlite.append(event("separate", 0)).unwrap();
    sqlite.checkpoint().unwrap();
    drop(sqlite);
    let mut legacy = keys.load_anchor().unwrap().unwrap();
    legacy.format_version = 1;
    legacy.verification_profile = None;
    keys.store_anchor(&legacy).unwrap();
    assert!(protected(&sqlite_path, keys.clone(), INCREMENTAL).is_err());
    assert_eq!(keys.load_anchor().unwrap().unwrap(), legacy);
    let redb = RedbEventJournal::open(&redb_path, keys, signer).unwrap();
    assert!(!redb.is_recovery_mode());
    assert_eq!(redb.verify().unwrap().event_count, 1);
}

#[test]
fn established_stores_reject_each_others_anchor_and_checkpoint_domain() {
    use colossus_ports::CheckpointSigner;
    let fixture = Fixture::new();
    let signer = Ed25519CheckpointSigner::new("test", [5; 32]);
    let a = fixture.path().join("a.sqlite");
    let b = fixture.path().join("b.sqlite");
    let a_keys = Arc::new(StaticKeyProvider::new("shared", [19; 32]));
    let b_keys = Arc::new(StaticKeyProvider::new("shared", [19; 32]));
    let first = protected(&a, a_keys.clone(), INCREMENTAL).unwrap();
    first.append(event("stream", 0)).unwrap();
    let checkpoint = first.checkpoint().unwrap().unwrap();
    drop(first);
    let second = protected(&b, b_keys.clone(), INCREMENTAL).unwrap();
    second.append(event("stream", 0)).unwrap();
    second.checkpoint().unwrap();
    drop(second);
    let a_anchor = a_keys.load_anchor().unwrap().unwrap();
    let b_anchor = b_keys.load_anchor().unwrap().unwrap();
    assert_ne!(a_anchor.verification_profile, b_anchor.verification_profile);
    let signature = hex::decode(&checkpoint.signature).unwrap();
    let message = |anchor: &SecureAnchor| {
        format!(
            "{}:checkpoint:{}:{}",
            anchor.verification_profile.as_ref().unwrap(),
            checkpoint.global_sequence,
            checkpoint.record_hash
        )
    };
    assert!(
        signer
            .verify(message(&a_anchor).as_bytes(), &signature)
            .is_ok()
    );
    assert!(
        signer
            .verify(message(&b_anchor).as_bytes(), &signature)
            .is_err()
    );

    for mode in [INCREMENTAL, StartupVerificationMode::Full] {
        assert!(matches!(
            protected(&a, b_keys.clone(), mode),
            Err(StoreError::Adapter(_))
        ));
        assert!(matches!(
            protected(&b, a_keys.clone(), mode),
            Err(StoreError::Adapter(_))
        ));
    }
    assert_eq!(a_keys.load_anchor().unwrap().unwrap(), a_anchor);
    assert_eq!(b_keys.load_anchor().unwrap().unwrap(), b_anchor);
    let redb_path = fixture.path().join("unrelated.redb");
    let signer = Arc::new(signer);
    assert!(RedbEventJournal::open(&redb_path, a_keys.clone(), signer.clone()).is_err());
    assert!(!redb_path.exists());
    let file = fixture.root.open_file(Path::new("unrelated.redb")).unwrap();
    assert!(
        RedbEventJournal::open_file_with_startup_verification(
            file.into_file(),
            a_keys.clone(),
            signer.clone(),
            StartupVerificationMode::Full
        )
        .is_err()
    );
    assert_eq!(std::fs::metadata(&redb_path).unwrap().len(), 0);
    let redb_keys = Arc::new(StaticKeyProvider::new("shared", [19; 32]));
    let redb = RedbEventJournal::open(&redb_path, redb_keys.clone(), signer.clone()).unwrap();
    redb.append(event("existing", 0)).unwrap();
    redb.checkpoint().unwrap();
    drop(redb);
    let bytes = std::fs::read(&redb_path).unwrap();
    assert!(RedbEventJournal::open(&redb_path, a_keys.clone(), signer.clone()).is_err());
    assert_eq!(std::fs::read(&redb_path).unwrap(), bytes);
    assert_eq!(a_keys.load_anchor().unwrap().unwrap(), a_anchor);
    assert_eq!(
        RedbEventJournal::open(&redb_path, redb_keys, signer)
            .unwrap()
            .verify()
            .unwrap()
            .event_count,
        1
    );
    assert!(
        !protected(&a, a_keys, INCREMENTAL)
            .unwrap()
            .is_recovery_mode()
    );
    assert!(
        !protected(&b, b_keys, INCREMENTAL)
            .unwrap()
            .is_recovery_mode()
    );
}

#[test]
fn plaintext_incremental_verifies_one_head_and_rejects_an_interior_outbox_gap() {
    let fixture = Fixture::new();
    let path = fixture.path().join("plain.sqlite");
    let journal = plaintext(&path).unwrap();
    let events = (0..1024)
        .map(|i| event(&format!("session-{i}"), 0))
        .collect();
    journal.append_batch(events).unwrap();
    drop(journal);
    let journal = plaintext(&path).unwrap();
    let report = journal.startup_verification_report();
    assert_eq!(report.path, "local_integrity");
    assert_eq!(report.verified_event_count, 1);
    assert_eq!(report.verified_from_sequence, Some(1024));
    assert_eq!(journal.verify().unwrap().event_count, 1024);
    drop(journal);
    let db = Connection::open(&path).unwrap();
    db.execute("DELETE FROM projection_outbox WHERE sequence = 12", [])
        .unwrap();
    drop(db);
    assert!(plaintext(&path).unwrap().is_recovery_mode());
}

#[test]
fn rejects_foreign_sqlite_schema_and_wrong_backend_tag() {
    let fixture = Fixture::new();
    let path = fixture.path().join("state.sqlite");
    drop(fixture.root.open_file(Path::new("state.sqlite")).unwrap());
    let db = Connection::open(&path).unwrap();
    db.execute("CREATE TABLE unrelated (id INTEGER PRIMARY KEY)", [])
        .unwrap();
    drop(db);
    assert!(matches!(plaintext(&path), Err(StoreError::Verification(_))));
    let db = Connection::open(&path).unwrap();
    assert_eq!(
        db.one("SELECT COUNT(*) FROM unrelated", [], |row| row.sequence(0))
            .unwrap(),
        Some(0)
    );
    drop(db);

    let other = fixture.path().join("other.sqlite");
    drop(plaintext(&other).unwrap());
    let db = Connection::open(&other).unwrap();
    db.execute("UPDATE journal_state SET backend = 'other'", [])
        .unwrap();
    drop(db);
    assert!(matches!(
        plaintext(&other),
        Err(StoreError::Verification(_))
    ));
}

#[test]
fn confined_journal_rejects_shared_files_and_detached_side_files() {
    for suffix in ["", ".writer.lock", "-shm", "-wal", "-journal"] {
        let fixture = Fixture::new();
        let source = fixture.path().join("existing");
        std::fs::write(&source, b"preserved").unwrap();
        std::fs::hard_link(
            &source,
            fixture.path().join(format!("state.sqlite{suffix}")),
        )
        .unwrap();
        assert!(
            plaintext(&fixture.path().join("state.sqlite")).is_err(),
            "{suffix}"
        );
        assert_eq!(std::fs::read(source).unwrap(), b"preserved");
    }
    let fixture = Fixture::new();
    let wal = fixture
        .root
        .open_file(Path::new("state.sqlite-wal"))
        .unwrap();
    assert!(plaintext(&fixture.path().join("state.sqlite")).is_err());
    assert!(!fixture.path().join("state.sqlite").exists());
    drop(wal);
}

#[test]
fn live_write_checks_the_retained_directory_and_sqlite_side_files() {
    let fixture = Fixture::new();
    let nested = Path::new("nested/state.sqlite");
    let journal = SqliteEventJournal::open_confined(
        &fixture.root,
        nested,
        Arc::new(PlaintextKeyProvider),
        Arc::new(DisabledCheckpointSigner),
        INCREMENTAL,
    )
    .unwrap();
    journal.append(event("s", 0)).unwrap();
    let rollback = fixture
        .root
        .open_file(Path::new("nested/state.sqlite-journal"))
        .unwrap();
    assert!(matches!(
        journal.append(event("s", 1)),
        Err(StoreError::Adapter(_))
    ));
    assert!(journal.is_recovery_mode());
    assert_eq!(journal.head().unwrap().0, 1);
    drop(rollback);

    #[cfg(unix)]
    for suffix in ["-wal", "-shm"] {
        let fixture = Fixture::new();
        let path = fixture.path().join("live.sqlite");
        let journal = plaintext(&path).unwrap();
        journal.append(event("s", 0)).unwrap();
        let alias = fixture.path().join("alias");
        std::fs::hard_link(fixture.path().join(format!("live.sqlite{suffix}")), &alias).unwrap();
        assert!(journal.append(event("s", 1)).is_err());
        assert!(journal.is_recovery_mode());
    }
}

#[test]
fn journal_and_projection_ports_remain_consistent_after_reopen() {
    let dir = Fixture::new();
    let path = dir.path().join("journal.db");
    {
        let store = Arc::new(plaintext(&path).unwrap());
        assert!(!store.is_recovery_mode(), "{:?}", store.recovery_reason());
        assert_journal_conformance(store.as_ref(), event("session", 0), event("session", 0));
        store.append(event("session", 1)).unwrap();
        assert_projection_store_conformance(store.as_ref());
        let first = store.read_stream("session").unwrap().remove(0);
        assert_eq!(
            store.decrypt_payload(&first).unwrap(),
            event("session", 0).payload
        );
        assert!(store.checkpoint().unwrap().is_none());
    }
    let store = plaintext(&path).unwrap();
    assert_eq!(store.startup_verification_report().verified_event_count, 1);
    assert_eq!(store.verify().unwrap().event_count, 2);
    assert_eq!(store.read_projection_work(1, 10).unwrap().len(), 2);
    assert!(!store.is_recovery_mode());

    let queue_path = dir.path().join("queue.db");
    let store = Arc::new(plaintext(&queue_path).unwrap());
    let queue = JournalExternalWorkQueue::new(store.clone(), store.clone());
    assert_external_work_queue_conformance(store.as_ref(), &queue, event("q", 0), event("q", 1));
    queue
        .record_failure(
            "blocked",
            None,
            "2026-11-25T00:00:00Z",
            false,
            "test",
            "uncertain",
        )
        .unwrap();
    drop(queue);
    drop(store);
    let store = Arc::new(plaintext(&queue_path).unwrap());
    let queue = JournalExternalWorkQueue::new(store.clone(), store.clone());
    assert_eq!(queue.position("conformance.left-v1").unwrap(), 2);
    assert_eq!(queue.pending("conformance.right-v1", 10).unwrap().len(), 2);
    let retry = queue.retry_state("blocked").unwrap().unwrap();
    assert!(!retry.retryable);
    assert!(retry.next_retry_at.is_none());
}

#[test]
fn append_conflict_and_projection_conflict_roll_back_complete_batches() {
    let dir = Fixture::new();
    let path = dir.path().join("journal.db");
    let journal = plaintext(&path).unwrap();
    journal.append(event("root", 0)).unwrap();
    assert!(matches!(
        journal.append_batch(vec![event("new", 0), event("root", 0)]),
        Err(StoreError::Conflict { actual: 1, .. }),
    ));
    assert!(journal.read_stream("new").unwrap().is_empty());
    assert_eq!(journal.head().unwrap().0, 1);
    assert_eq!(journal.read_projection_work(1, 10).unwrap().len(), 1);
    let good = ProjectionBatch {
        projection: "one".into(),
        expected_position: 0,
        through_sequence: 1,
        mutations: vec![ProjectionMutation::Upsert {
            key: "α:1".into(),
            value: json!(1),
        }],
    };
    let stale = ProjectionBatch {
        projection: "two".into(),
        expected_position: 1,
        through_sequence: 2,
        mutations: vec![],
    };
    assert!(matches!(
        journal.apply_all(&[good.clone(), stale]),
        Err(StoreError::Conflict { .. })
    ));
    assert_eq!(journal.position("one").unwrap(), 0);
    assert_eq!(journal.get("one", "α:1").unwrap(), None);
    journal.apply(good).unwrap();
    assert_eq!(
        journal.list_after("one", "α", Some("a"), 10).unwrap().len(),
        1
    );
    assert!(
        journal
            .list_after("one", "α", Some("ω"), 10)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn ordered_ranges_clamp_limits_and_support_utf8_and_exclusive_cursors() {
    let dir = Fixture::new();
    let journal = plaintext(&dir.path().join("journal.db")).unwrap();
    journal
        .append_batch(
            (0..MAX_STREAM_READ_BATCH as u64 + 1)
                .map(|i| event("α:tail", i))
                .collect(),
        )
        .unwrap();
    journal
        .append_batch(
            (0..MAX_STREAM_LIST_BATCH + 1)
                .map(|i| event(&format!("α:item:{i:05}"), 0))
                .collect(),
        )
        .unwrap();
    journal.append(event("α;outside", 0)).unwrap();
    journal.append(event("β:item", 0)).unwrap();
    let ids = journal.list_stream_ids("α:", None, usize::MAX).unwrap();
    assert_eq!(ids.len(), MAX_STREAM_LIST_BATCH);
    assert_eq!(ids[0], "α:item:00000");
    let more = journal
        .list_stream_ids("α:", ids.last().map(String::as_str), 10)
        .unwrap();
    assert_eq!(
        more,
        [
            format!("α:item:{MAX_STREAM_LIST_BATCH:05}"),
            "α:tail".into()
        ]
    );
    assert_eq!(
        journal
            .list_stream_ids("α:item:", Some("α:item:00000!"), 1)
            .unwrap(),
        ["α:item:00001"]
    );
    assert!(journal.list_stream_ids("β", Some("α"), 1).is_err());
    assert_eq!(
        journal
            .read_stream_from("α:tail", 0, usize::MAX)
            .unwrap()
            .len(),
        MAX_STREAM_READ_BATCH
    );
    let reverse = journal
        .read_stream_backwards("α:tail", Some(u64::MAX), usize::MAX)
        .unwrap();
    assert_eq!(reverse.len(), MAX_STREAM_READ_BATCH);
    assert_eq!(reverse[0].stream_version, MAX_STREAM_READ_BATCH as u64 + 1);
    assert_eq!(reverse.last().unwrap().stream_version, 2);
    assert!(
        journal
            .read_stream_from("α:tail", u64::MAX, 1)
            .unwrap()
            .is_empty()
    );
    assert!(
        journal
            .read_global(u64::MAX, usize::MAX)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn concurrent_writers_commit_without_gaps_or_optimistic_conflict_loss() {
    let dir = Fixture::new();
    let journal = plaintext(&dir.path().join("journal.db")).unwrap();
    let start = Barrier::new(8);
    let winners = std::thread::scope(|scope| {
        let workers: Vec<_> = (0..8)
            .map(|worker| {
                let journal = &journal;
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    let winner = match journal.append(event("shared", 0)) {
                        Ok(_) => true,
                        Err(StoreError::Conflict { actual: 1, .. }) => false,
                        Err(error) => panic!("{error}"),
                    };
                    let stream = format!("worker:{worker}");
                    journal
                        .append_batch(vec![event(&stream, 0), event(&stream, 1)])
                        .unwrap();
                    winner
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .filter(|winner| *winner)
            .count()
    });
    assert_eq!(winners, 1);
    assert_eq!(journal.verify().unwrap().event_count, 17);
}

#[test]
fn protected_reopen_verifies_checkpoint_boundary_outbox() {
    let dir = Fixture::new();
    let path = dir.path().join("journal.db");
    let keys = Arc::new(StaticKeyProvider::new("test", [7; 32]));
    let journal = protected(&path, keys.clone(), INCREMENTAL).unwrap();
    journal.append(event("s", 0)).unwrap();
    journal.checkpoint().unwrap();
    drop(journal);
    let db = Connection::open(&path).unwrap();
    db.execute(
        "UPDATE projection_outbox SET event_id = 'mismatch' WHERE sequence = 1",
        [],
    )
    .unwrap();
    drop(db);
    let journal = protected(&path, keys.clone(), INCREMENTAL).unwrap();
    assert!(journal.is_recovery_mode());
    assert!(
        journal
            .recovery_reason()
            .unwrap()
            .unwrap()
            .contains("outbox")
    );
    assert_eq!(
        keys.load_anchor().unwrap().unwrap().status,
        SecureAnchorStatus::Quarantined
    );
}

#[test]
fn protected_prefix_tampering_quarantines_anchor_and_blocks_writes() {
    let dir = Fixture::new();
    let path = dir.path().join("journal.db");
    let keys = Arc::new(StaticKeyProvider::new("test", [7; 32]));
    let journal = protected(&path, keys.clone(), INCREMENTAL).unwrap();
    let mut first = journal.append(event("session", 0)).unwrap();
    assert_eq!(
        journal.decrypt_payload(&first).unwrap(),
        event("session", 0).payload
    );
    journal.append(event("session", 1)).unwrap();
    assert_eq!(journal.checkpoint().unwrap().unwrap().global_sequence, 2);
    journal.append(event("session", 2)).unwrap();
    drop(journal);

    let journal = protected(&path, keys.clone(), INCREMENTAL).unwrap();
    assert_eq!(journal.startup_verification_report().path, "incremental");
    assert_eq!(
        journal.startup_verification_report().verified_event_count,
        2
    );
    assert_eq!(journal.verify().unwrap().event_count, 3);
    assert!(matches!(plaintext(&path), Err(StoreError::WriterLeaseHeld)));
    drop(journal);
    assert!(matches!(plaintext(&path), Err(StoreError::Verification(_))));

    let replacement = if first.payload.ciphertext.starts_with("00") {
        "01"
    } else {
        "00"
    };
    first.payload.ciphertext.replace_range(..2, replacement);
    let bytes = serde_json::to_vec(&first).unwrap();
    let db = Connection::open(&path).unwrap();
    db.execute(
        "UPDATE events SET envelope = ?1 WHERE sequence = 1",
        rusqlite::params![&bytes],
    )
    .unwrap();
    drop(db);

    let journal = protected(&path, keys.clone(), INCREMENTAL).unwrap();
    assert!(!journal.is_recovery_mode());
    let stored = journal.read_global(1, 1).unwrap().remove(0);
    assert!(matches!(
        journal.decrypt_payload(&stored),
        Err(StoreError::Verification(_))
    ));
    assert!(journal.is_recovery_mode());
    assert!(matches!(
        journal.append(event("session", 3)),
        Err(StoreError::RecoveryMode)
    ));
    assert!(matches!(
        journal.checkpoint(),
        Err(StoreError::RecoveryMode)
    ));
    assert_eq!(
        keys.load_anchor().unwrap().unwrap().status,
        SecureAnchorStatus::Quarantined
    );
    assert!(journal.verify().is_err());
    drop(journal);
    let reopened = protected(&path, keys.clone(), StartupVerificationMode::Full).unwrap();
    assert!(reopened.is_recovery_mode());
}

#[test]
fn protected_anchor_rejects_a_consistent_database_rollback() {
    let dir = Fixture::new();
    let path = dir.path().join("journal.db");
    let keys = Arc::new(StaticKeyProvider::new("test", [7; 32]));
    let journal = protected(&path, keys.clone(), INCREMENTAL).unwrap();
    let first = journal.append(event("s", 0)).unwrap();
    journal.append(event("s", 1)).unwrap();
    journal.checkpoint().unwrap();
    drop(journal);
    let db = Connection::open(&path).unwrap();
    db.write(|| {
        db.execute("DELETE FROM events WHERE sequence = 2", [])?;
        db.execute("DELETE FROM projection_outbox WHERE sequence = 2", [])?;
        db.execute("DELETE FROM checkpoints", [])?;
        db.execute("UPDATE streams SET version = 1, tail_sequence = 1", [])?;
        db.execute(
            "UPDATE journal_state SET sequence = 1, record_hash = ?1",
            rusqlite::params![&first.record_hash],
        )
    })
    .unwrap();
    drop(db);
    let reopened = protected(&path, keys.clone(), INCREMENTAL).unwrap();
    assert!(reopened.is_recovery_mode());
    assert!(
        reopened
            .recovery_reason()
            .unwrap()
            .unwrap()
            .contains("secure anchor")
    );
    assert_eq!(
        keys.load_anchor().unwrap().unwrap().status,
        SecureAnchorStatus::Quarantined
    );
}

struct FailingAnchor {
    keys: StaticKeyProvider,
    fail: AtomicBool,
}

impl KeyProvider for FailingAnchor {
    fn active_key(&self) -> Result<(String, [u8; 32]), StoreError> {
        self.keys.active_key()
    }
    fn key_by_id(&self, id: &str) -> Result<[u8; 32], StoreError> {
        self.keys.key_by_id(id)
    }
    fn load_anchor(&self) -> Result<Option<SecureAnchor>, StoreError> {
        self.keys.load_anchor()
    }
    fn store_anchor(&self, anchor: &SecureAnchor) -> Result<(), StoreError> {
        if self.fail.load(Ordering::Relaxed) {
            return Err(StoreError::Adapter("injected anchor write error".into()));
        }
        self.keys.store_anchor(anchor)
    }
}

#[test]
fn committed_checkpoint_recovers_when_external_anchor_acknowledgement_failed() {
    let dir = Fixture::new();
    let path = dir.path().join("journal.db");
    let keys = Arc::new(FailingAnchor {
        keys: StaticKeyProvider::new("test", [7; 32]),
        fail: AtomicBool::new(false),
    });
    let journal = protected(&path, keys.clone(), INCREMENTAL).unwrap();
    journal.append(event("s", 0)).unwrap();
    journal.checkpoint().unwrap();
    journal.append(event("s", 1)).unwrap();
    keys.fail.store(true, Ordering::Relaxed);
    assert!(matches!(
        journal.checkpoint(),
        Err(StoreError::OutcomeUnknown(_))
    ));
    assert!(journal.is_recovery_mode());
    assert_eq!(keys.load_anchor().unwrap().unwrap().sequence, 1);
    drop(journal);
    keys.fail.store(false, Ordering::Relaxed);
    let reopened = protected(&path, keys.clone(), INCREMENTAL).unwrap();
    assert!(!reopened.is_recovery_mode());
    assert_eq!(
        reopened.startup_verification_report().verified_event_count,
        2
    );
    assert_eq!(keys.load_anchor().unwrap().unwrap().sequence, 2);
    assert_eq!(reopened.verify().unwrap().event_count, 2);
}

#[test]
fn process_interruption_recovers_both_sides_of_the_commit_boundary() {
    for (point, expected) in [("before_commit", 1), ("after_commit", 3)] {
        let dir = Fixture::new();
        let path = dir.path().join("journal.db");
        let journal = plaintext(&path).unwrap();
        journal.append(event("s", 0)).unwrap();
        drop(journal);
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::journal_crash_child"])
            .env(CRASH_AT, point)
            .env(CRASH_PATH, &path)
            .status()
            .unwrap();
        assert_eq!(child.code(), Some(CRASH_EXIT), "{point}");
        let recovered = plaintext(&path).unwrap();
        assert!(
            !recovered.is_recovery_mode(),
            "{point}: {:?}",
            recovered.recovery_reason()
        );
        assert_eq!(recovered.verify().unwrap().event_count, expected);
        assert_eq!(
            recovered.read_projection_work(1, 10).unwrap().len() as u64,
            expected
        );
        recovered.append(event("s", expected)).unwrap();
    }
}

#[test]
fn journal_crash_child() {
    let Some(path) = std::env::var_os(CRASH_PATH) else {
        return;
    };

    let journal = plaintext(Path::new(&path)).unwrap();
    journal
        .append_batch(vec![event("s", 1), event("s", 2)])
        .unwrap();
    panic!("configured fault did not interrupt the child");
}
