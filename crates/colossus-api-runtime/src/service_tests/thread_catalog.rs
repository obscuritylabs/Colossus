use super::*;
use colossus_api::{ListThreadsRequest, THREAD_CATALOG_PROJECTION, ThreadCatalogReader};
use colossus_runtime::StorageAdapter;

#[test]
fn thread_catalog_upgrades_in_background_and_reopens_on_both_local_backends() {
    const CHILD: &str = "COLOSSUS_API_THREAD_CATALOG_TEST_CHILD";
    if env::var_os(CHILD).is_none() {
        let status = Command::new(env::current_exe().unwrap())
            .args(["--exact", "service_tests::thread_catalog::thread_catalog_upgrades_in_background_and_reopens_on_both_local_backends", "--nocapture"])
            .env(CHILD, "1")
            .env("COLOSSUS_API_RUNTIME_TEST_JOURNAL", "11".repeat(32))
            .env("COLOSSUS_API_RUNTIME_TEST_SIGNING", "22".repeat(32))
            .status().unwrap();
        assert!(status.success());
        return;
    }
    let executor = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    for adapter in [StorageAdapter::Redb, StorageAdapter::Sqlite] {
        let directory = runtime_tempdir();
        let root = fs::canonicalize(directory.path()).unwrap();
        let mut config = RuntimeConfig::offline_template(root.join("journals").join("state"));
        config.storage.adapter = adapter;
        config.storage.keys = KeyConfig::Environment {
            journal_variable: "COLOSSUS_API_RUNTIME_TEST_JOURNAL".into(),
            journal_key_id: "thread-test".into(),
            signing_variable: "COLOSSUS_API_RUNTIME_TEST_SIGNING".into(),
            anchor_path: root.join("anchor.json"),
        };
        config.workflows.repository = root.join("workflows");
        config.workflows.user = root.join("user-workflows");
        for path in [&config.workflows.repository, &config.workflows.user] {
            fs::create_dir_all(path).unwrap();
        }
        let open = || {
            Arc::new(
                Runtime::open_with_options(
                    &config,
                    Arc::new(DenyApproval),
                    None,
                    RuntimeOpenOptions::for_workspace(&root).unwrap(),
                )
                .unwrap(),
            )
        };
        let owner = caller("app:catalog-test", "list-test");
        {
            let runtime = open();
            let repo = EventSourcedRunRepository::new(runtime.journal());
            for index in 0..12 {
                let name = format!("distinct-{index:02}");
                let create = request(&name, &name);
                repo.create_run(
                    &owner,
                    &create,
                    &NewRun::from_request(&name, &name, "primary", &create).unwrap(),
                )
                .unwrap();
            }
        }
        {
            let runtime = open();
            let status = runtime
                .projection_status()
                .unwrap()
                .into_iter()
                .find(|p| p.projection == THREAD_CATALOG_PROJECTION)
                .unwrap();
            assert!(
                status.lag > 32,
                "startup must leave the legacy index to background work"
            );
            let api = service(runtime.clone(), RunAdmissionConfig::default());
            executor.block_on(async {
                let waiting = api
                    .list_threads(&owner, ListThreadsRequest::default())
                    .await
                    .unwrap_err();
                assert_eq!(
                    (waiting.reason, waiting.retryable),
                    (colossus_api::ApiErrorReason::ThreadIndexRebuilding, true)
                );
                tokio::time::timeout(std::time::Duration::from_secs(30), async {
                    loop {
                        if runtime
                            .projection_status()
                            .unwrap()
                            .iter()
                            .any(|p| p.projection == THREAD_CATALOG_PROJECTION && p.ready)
                        {
                            break;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                    }
                })
                .await
                .unwrap();
                let rows = api
                    .list_threads(&owner, ListThreadsRequest::default())
                    .await
                    .unwrap();
                assert_eq!(rows.threads.len(), 12);
                assert_eq!(rows.threads[0].latest_run_id, "distinct-11");
                let oldest = api
                    .list_runs(
                        &owner,
                        colossus_api::ListRunsRequest {
                            session_id: Some("distinct-00".into()),
                            statuses: vec![],
                            page_size: 3,
                            page_token: None,
                            include_archived: false,
                        },
                    )
                    .await
                    .unwrap();
                assert_eq!(oldest.runs.len(), 1);
                assert_eq!(oldest.runs[0].id, "distinct-00");
                assert!(oldest.next_page_token.is_none());
            });
        }
        let runtime = open();
        let page = runtime
            .list_threads(&owner, &ListThreadsRequest::default())
            .unwrap();
        assert_eq!(page.threads.len(), 12);
        assert_eq!(page.threads[11].session_id, "distinct-00");

        // A damaged historical record must reach Desktop as a storage error once
        // the background reader finds it. Do not report an endless upgrade.
        let mut events = Vec::new();
        for version in 0..40 {
            events.push(NewEvent {
                event_version: 1,
                stream_id: "api-run:damaged".into(),
                expected_stream_version: version,
                classification: colossus_contracts::EventClassification::Domain,
                event_type: "api.run.created.v1".into(),
                actor: owner.actor(),
                context: colossus_contracts::ExecutionContext {
                    run_id: Some("damaged".into()),
                    session_id: Some("damaged".into()),
                    ..Default::default()
                },
                payload: serde_json::Value::Null,
            });
        }
        runtime.journal().append_batch(events).unwrap();
        executor.block_on(async {
            let api = service(runtime.clone(), RunAdmissionConfig::default());
            let initial = api
                .list_threads(&owner, Default::default())
                .await
                .unwrap_err();
            assert_eq!(
                initial.reason,
                colossus_api::ApiErrorReason::ThreadIndexRebuilding
            );
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    let failed = runtime
                        .list_threads(&owner, &Default::default())
                        .unwrap_err();
                    if failed.reason != colossus_api::ApiErrorReason::ThreadIndexRebuilding {
                        assert_eq!(failed.reason, colossus_api::ApiErrorReason::RecoveryMode);
                        assert!(!failed.retryable);
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap();
        });
    }
}
