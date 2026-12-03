use super::*;
use colossus_contracts::{ProjectionBatch, SecureAnchor};
use colossus_ports::{KeyProvider, ProjectionHandler, ProjectionStore};
use colossus_testkit::InMemoryProjectionStore;
use sha2::Digest as _;

struct TestKeys;
impl KeyProvider for TestKeys {
    fn active_key(&self) -> Result<(String, [u8; 32]), StoreError> {
        Ok(("test".into(), [17; 32]))
    }
    fn key_by_id(&self, id: &str) -> Result<[u8; 32], StoreError> {
        assert_eq!(id, "test");
        Ok([17; 32])
    }
    fn load_anchor(&self) -> Result<Option<SecureAnchor>, StoreError> {
        Ok(None)
    }
    fn store_anchor(&self, _: &SecureAnchor) -> Result<(), StoreError> {
        Ok(())
    }
}

fn catch_up(journal: &dyn EventJournal, store: &dyn ProjectionStore, catalog: &ThreadCatalog) {
    let from = store.position(catalog.name()).unwrap() + 1;
    for event in journal.read_global(from, 4096).unwrap() {
        let mutations = if catalog.applies_to(&event) {
            catalog
                .project(store, &event, &journal.decrypt_payload(&event).unwrap())
                .unwrap()
        } else {
            vec![]
        };
        store
            .apply(ProjectionBatch {
                projection: catalog.name().into(),
                expected_position: event.global_sequence - 1,
                through_sequence: event.global_sequence,
                mutations,
            })
            .unwrap();
    }
}

#[test]
fn thread_catalog_lists_a_hundred_distinct_threads_without_touching_the_journal() {
    let journal = Arc::new(ReadCountingJournal::default());
    let repo = EventSourcedRunRepository::new(journal.clone());
    let catalog = ThreadCatalog::new(Arc::new(TestKeys)).unwrap();
    let store = InMemoryProjectionStore::default();
    let owner = caller_context(
        "app:thousand",
        "catalog-owner",
        &[scopes::RUNS_READ, scopes::RUNS_EXECUTE],
    );
    let foreign = caller_context(
        "app:foreign",
        "catalog-foreign",
        &[scopes::RUNS_READ, scopes::RUNS_EXECUTE],
    );
    for i in 0..101 {
        create_run(
            &repo,
            &owner,
            &create_request(&format!("create-{i}"), &format!("Opening {i}")),
            &format!("r-{i}"),
            &format!("s-{i}"),
        );
    }
    create_run(
        &repo,
        &owner,
        &create_request("follow-up", "Later prompt"),
        "follow-up",
        "s-42",
    );
    create_run(
        &repo,
        &foreign,
        &create_request("foreign-create", "Foreign only"),
        "foreign-run",
        "s-42",
    );
    catch_up(journal.as_ref(), &store, &catalog);
    journal.reset_read_counts();
    let first = catalog
        .read_page(&store, &owner, &ListThreadsRequest::default())
        .unwrap();
    assert_eq!(first.threads.len(), 100);
    let first_row = &first.threads[0];
    assert_eq!(
        (
            &*first_row.session_id,
            &*first_row.latest_run_id,
            &*first_row.title
        ),
        ("s-42", "follow-up", "Opening 42")
    );
    let ids: BTreeSet<_> = first.threads.iter().map(|row| &row.session_id).collect();
    assert_eq!(ids.len(), 100);
    let next = ListThreadsRequest {
        page_token: first.next_page_token,
        ..Default::default()
    };
    let second = catalog.read_page(&store, &owner, &next).unwrap();
    assert_eq!(second.threads.len(), 1);
    assert_eq!(second.threads[0].session_id, "s-0");
    assert!(second.next_page_token.is_none());
    assert_eq!(
        catalog.read_page(&store, &foreign, &next).unwrap_err().code,
        ApiErrorCode::InvalidArgument
    );
    assert_eq!(
        catalog
            .read_page(
                &store,
                &owner,
                &ListThreadsRequest {
                    include_archived: true,
                    ..next.clone()
                }
            )
            .unwrap_err()
            .code,
        ApiErrorCode::InvalidArgument
    );
    assert_eq!(
        catalog
            .read_page(&store, &foreign, &ListThreadsRequest::default())
            .unwrap()
            .threads[0]
            .title,
        "Foreign only"
    );
    let new_host = ThreadCatalog::new(Arc::new(TestKeys)).unwrap();
    assert_eq!(
        new_host.read_page(&store, &owner, &next).unwrap_err().code,
        ApiErrorCode::InvalidArgument
    );
    let rows = store.list(catalog.name(), "", 1000).unwrap();
    assert!(!serde_json::to_string(&rows).unwrap().contains("Opening 42"));
    assert_eq!(journal.decrypted_payloads.load(Ordering::Relaxed), 0);
    assert_eq!(journal.ranged_events_returned.load(Ordering::Relaxed), 0);
    assert_eq!(journal.global_reads.load(Ordering::Relaxed), 0);
    let denied = caller_context("app:thousand", "no-read", &[scopes::RUNS_EXECUTE]);
    assert_eq!(
        catalog
            .read_page(&store, &denied, &Default::default())
            .unwrap_err()
            .reason,
        ApiErrorReason::ScopeDenied
    );
    let owner_prefix = format!(
        "active:{}:",
        hex::encode(sha2::Sha256::digest(
            owner.principal().application_id().as_bytes()
        ))
    );
    let foreign_prefix = format!(
        "active:{}:",
        hex::encode(sha2::Sha256::digest(
            foreign.principal().application_id().as_bytes()
        ))
    );
    let (foreign_key, _) = store
        .list(catalog.name(), &foreign_prefix, 1)
        .unwrap()
        .pop()
        .unwrap();
    let (_, owner_ciphertext) = store
        .list(catalog.name(), &owner_prefix, 1)
        .unwrap()
        .pop()
        .unwrap();
    let position = store.position(catalog.name()).unwrap();
    store
        .apply(ProjectionBatch {
            projection: catalog.name().into(),
            expected_position: position,
            through_sequence: position + 1,
            mutations: vec![colossus_contracts::ProjectionMutation::Upsert {
                key: foreign_key,
                value: owner_ciphertext,
            }],
        })
        .unwrap();
    assert_eq!(
        catalog
            .read_page(&store, &foreign, &Default::default())
            .unwrap_err()
            .reason,
        ApiErrorReason::RecoveryMode
    );
}

#[test]
fn thread_catalog_tracks_late_updates_titles_archive_restore_and_rebuild() {
    let (journal, repo, owner) = fixture();
    let catalog = ThreadCatalog::new(Arc::new(TestKeys)).unwrap();
    let store = InMemoryProjectionStore::default();
    for (run, session) in [
        ("first", "shared"),
        ("latest", "shared"),
        ("other", "separate"),
    ] {
        create_run(&repo, &owner, &create_request(run, run), run, session);
    }
    for run in ["latest", "first"] {
        repo.append_update(
            &owner,
            run,
            1,
            RunUpdateKind::State {
                status: RunStatus::Running,
            },
        )
        .unwrap();
        repo.append_update(
            &owner,
            run,
            2,
            RunUpdateKind::Failure {
                status: RunStatus::Interrupted,
                failure: RunFailure {
                    code: "interrupted".into(),
                    message: "Test interrupted".into(),
                    outcome: OutcomeCertainty::Known,
                    recoverable: false,
                    http_status: None,
                    retry_after_ms: None,
                },
            },
        )
        .unwrap();
    }
    journal
        .append(NewEvent {
            event_version: 1,
            stream_id: "session-title:shared".into(),
            expected_stream_version: 0,
            classification: EventClassification::Domain,
            event_type: "session.title.indexed.v1".into(),
            actor: owner.actor(),
            context: ExecutionContext {
                session_id: Some("shared".into()),
                ..Default::default()
            },
            payload: serde_json::json!({"title": "Renamed"}),
        })
        .unwrap();
    catch_up(journal.as_ref(), &store, &catalog);
    let page = catalog
        .read_page(&store, &owner, &Default::default())
        .unwrap();
    let row = &page.threads[0];
    assert_eq!(
        (
            &*row.latest_run_id,
            &*row.title,
            row.title_revision,
            row.last_sequence,
            row.status
        ),
        ("first", "Renamed", 1, 3, RunStatus::Interrupted)
    );
    assert_eq!(
        repo.get_run(&owner, "first").unwrap().unwrap().etag,
        row.etag
    );
    repo.archive_thread(&owner, "first", &IdempotencyKey::new("archive").unwrap())
        .unwrap();
    catch_up(journal.as_ref(), &store, &catalog);
    assert_eq!(
        catalog
            .read_page(&store, &owner, &Default::default())
            .unwrap()
            .threads
            .len(),
        1
    );
    let all = ListThreadsRequest {
        include_archived: true,
        ..Default::default()
    };
    assert!(catalog.read_page(&store, &owner, &all).unwrap().threads[0].archived);
    repo.restore_thread(&owner, "latest", &IdempotencyKey::new("restore").unwrap())
        .unwrap();
    store.reset(catalog.name()).unwrap();
    catch_up(journal.as_ref(), &store, &catalog);
    assert_eq!(
        catalog
            .read_page(&store, &owner, &Default::default())
            .unwrap(),
        page
    );
}

#[test]
fn opening_one_thread_reads_only_its_run_streams() {
    let journal = Arc::new(ReadCountingJournal::default());
    let repo = EventSourcedRunRepository::new(journal.clone());
    let owner = caller_context(
        "app:desktop",
        "open-one",
        &[scopes::RUNS_EXECUTE, scopes::RUNS_READ],
    );
    for i in 0..12 {
        create_run(
            &repo,
            &owner,
            &create_request(&format!("allocate-{i}"), "Prompt"),
            &format!("run-{i}"),
            &format!("session-{i}"),
        );
    }
    journal.reset_read_counts();
    let page = repo
        .list_runs(
            &owner,
            &ListRunsRequest {
                session_id: Some("session-0".into()),
                statuses: vec![],
                page_size: 3,
                page_token: None,
                include_archived: false,
            },
        )
        .unwrap();
    assert_eq!(page.runs.len(), 1);
    assert_eq!(page.runs[0].id, "run-0");
    assert_eq!(journal.ranged_events_returned.load(Ordering::Relaxed), 1);
    assert_eq!(journal.full_stream_reads.load(Ordering::Relaxed), 0);
}
