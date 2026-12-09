use super::event;
use crate::{
    ProjectedSessionActivityReader, ProjectionWorker,
    activity_statistics::ActivityStatisticsProjection,
};
use colossus_ports::EventJournal;
use colossus_testkit::{InMemoryEventJournal, InMemoryProjectionStore};
use serde_json::{Value, json};
use std::sync::Arc;

struct Fixture {
    journal: Arc<InMemoryEventJournal>,
    worker: ProjectionWorker,
    reader: ProjectedSessionActivityReader,
}

impl Fixture {
    fn new() -> Self {
        let journal = Arc::new(InMemoryEventJournal::default());
        let store = Arc::new(InMemoryProjectionStore::default());
        Self {
            worker: ProjectionWorker::new(
                journal.clone(),
                store.clone(),
                vec![Arc::new(ActivityStatisticsProjection)],
            )
            .expect("projection worker"),
            journal,
            reader: ProjectedSessionActivityReader::new(store),
        }
    }

    fn append(
        &self,
        stream: &str,
        version: u64,
        event_type: &str,
        session_id: &str,
        run_id: Option<&str>,
        payload: Value,
    ) {
        let mut record = event(stream, version, event_type, payload);
        record.context.session_id = Some(session_id.into());
        record.context.run_id = run_id.map(str::to_owned);
        self.journal.append(record).expect("append fixture event");
    }
}

#[test]
fn statistics_rebuild_all_sessions_and_count_each_canonical_report_once() {
    let fixture = Fixture::new();
    fixture.append("session:a", 0, "session.created.v1", "a", None, json!({}));
    fixture
        .journal
        .append(event("session:b", 0, "session.created.v1", json!({})))
        .expect("append legacy creation without session context");
    fixture.append("run:a", 0, "run.started.v1", "a", Some("a"), json!({}));
    fixture.append(
        "run:a",
        1,
        "provider.usage.v1",
        "a",
        Some("a"),
        json!({"input_tokens":0,"output_tokens":0,"total_tokens":0,
            "cached_input_tokens":0,"reasoning_tokens":0}),
    );
    fixture.append(
        "run:a",
        2,
        "provider.usage.v1",
        "a",
        Some("a"),
        json!({"input_tokens":7,"output_tokens":5,"total_tokens":12,
            "cached_input_tokens":null,"reasoning_tokens":1}),
    );
    fixture.append(
        "api-run:a",
        0,
        "api.run.update.v1",
        "a",
        Some("a"),
        json!({"kind":{"type":"usage","usage":{"input_tokens":7,"output_tokens":5,"total_tokens":12}}}),
    );
    fixture.append(
        "run:a",
        3,
        "run.completed.v1",
        "a",
        Some("a"),
        json!({"elapsed_seconds":1.25}),
    );
    fixture.append(
        "run:a",
        4,
        "run.cancelled.v1",
        "a",
        Some("a"),
        json!({"elapsed_seconds":9}),
    );
    fixture.append("session:a", 1, "session.archived.v1", "a", None, json!({}));
    fixture.append("run:b", 0, "run.started.v1", "b", Some("b"), json!({}));
    fixture.append(
        "run:b",
        1,
        "run.cancelled.v1",
        "b",
        Some("b"),
        json!({"elapsed_seconds":0}),
    );
    fixture.append(
        "run:active",
        0,
        "run.started.v1",
        "b",
        Some("active"),
        json!({}),
    );

    fixture.worker.drain(2, 1).expect("bounded catch-up");
    let (partial, through) = fixture.reader.statistics(None).expect("partial snapshot");
    assert_eq!(through, 2);
    assert_eq!(partial.session_count, 2);
    assert_eq!(partial.run_count, 0);
    assert_eq!(partial.usage, None);
    assert_eq!(partial.run_time_ms, None);

    fixture.worker.drain(2, 16).expect("catch up");
    let (totals, through) = fixture.reader.statistics(None).expect("workspace totals");
    assert_eq!(through, fixture.journal.head().unwrap().0);
    assert_eq!(totals.session_count, 2);
    assert_eq!(totals.run_count, 3);
    assert_eq!(totals.usage_run_count, 1);
    assert_eq!(totals.usage_report_count, 2);
    assert_eq!(totals.usage.as_ref().unwrap().total_tokens, 12);
    assert_eq!(totals.usage.as_ref().unwrap().cached_input_tokens, None);
    assert_eq!(totals.usage.as_ref().unwrap().reasoning_tokens, Some(1));
    assert_eq!(totals.timed_run_count, 2);
    assert_eq!(totals.run_time_ms, Some(1_250));
    let (archived, _) = fixture
        .reader
        .statistics(Some("a"))
        .expect("archived session");
    assert_eq!(archived.usage_run_count, 1);
    assert_eq!(archived.run_time_ms, Some(1_250));
    let (unreported, _) = fixture
        .reader
        .statistics(Some("b"))
        .expect("second session");
    assert_eq!(unreported.run_count, 2);
    assert_eq!(unreported.usage, None);
    assert_eq!(unreported.timed_run_count, 1);
    assert_eq!(unreported.run_time_ms, Some(0));

    fixture.worker.rebuild_all().expect("rebuild");
    assert_eq!(fixture.reader.statistics(None).unwrap(), (totals, through));
}
