use crate::protocol::{FromWorker, ToWorker, evaluate_stream, read_sync, write_sync};
use colossus_ports::{CodeModeBroker, CodeModeOperation, RunControl, ToolError};
use serde_json::{Value, json};

#[derive(Default)]
struct CountChildren(usize);

#[async_trait::async_trait]
impl CodeModeBroker for CountChildren {
    async fn request(&mut self, _: CodeModeOperation) -> Result<Value, ToolError> {
        self.0 += 1;
        Ok(json!({"committed":true}))
    }
}

async fn exchange(
    version: u32,
    child: bool,
    terminal: FromWorker,
) -> (Result<String, ToolError>, usize, Vec<u8>) {
    let mut wire = Vec::new();
    write_sync(&mut wire, &FromWorker::Ready { version }).unwrap();
    if child {
        write_sync(
            &mut wire,
            &FromWorker::Request {
                id: 1,
                operation: CodeModeOperation::Call {
                    name: "write".into(),
                    arguments: json!({}),
                },
            },
        )
        .unwrap();
    }
    write_sync(&mut wire, &terminal).unwrap();
    let mut sent = Vec::new();
    let mut broker = CountChildren::default();
    let result = evaluate_stream(
        wire.as_slice(),
        &mut sent,
        "private source",
        &mut broker,
        &RunControl::default(),
    )
    .await;
    (result, broker.0, sent)
}

#[tokio::test]
async fn unknown_worker_version_receives_no_source_and_dispatches_no_effects() {
    let (error, count, sent) = exchange(
        3,
        true,
        FromWorker::Done {
            output: "untrusted".into(),
        },
    )
    .await;
    assert!(matches!(error, Err(ToolError::Failed(_))));
    assert_eq!(count, 0);
    assert!(sent.is_empty());
}

#[tokio::test]
async fn both_versions_accept_normal_results_and_legacy_failure_text_stays_generic() {
    for version in [1, 2] {
        let (result, count, sent) = exchange(
            version,
            true,
            FromWorker::Done {
                output: "ok".into(),
            },
        )
        .await;
        assert_eq!(result.unwrap(), "ok");
        assert_eq!(count, 1);
        let mut messages = sent.as_slice();
        assert!(
            matches!(read_sync::<ToWorker>(&mut messages).unwrap(),ToWorker::Start {source} if source=="private source")
        );
        assert!(matches!(
            read_sync::<ToWorker>(&mut messages).unwrap(),
            ToWorker::Reply { id: 1, .. }
        ));
        assert!(messages.is_empty());
        let (result, _, _) = exchange(
            version,
            false,
            FromWorker::Failed {
                message: "all fuel consumed by WebAssembly".into(),
            },
        )
        .await;
        assert!(matches!(result, Err(ToolError::Failed(_))));
    }
}

#[tokio::test]
async fn visual_setup_keeps_the_operation_budget_and_has_no_effect_to_settle() {
    let mut wire = Vec::new();
    write_sync(&mut wire, &FromWorker::Ready { version: 2 }).unwrap();
    write_sync(
        &mut wire,
        &FromWorker::Request {
            id: 1,
            operation: CodeModeOperation::Describe {
                name: colossus_ports::CODE_VISUAL_INPUT.into(),
            },
        },
    )
    .unwrap();
    let mut broker = CountChildren::default();
    let result = evaluate_stream(
        wire.as_slice(),
        Vec::new(),
        "fixture",
        &mut broker,
        &RunControl::default(),
    )
    .await;
    assert!(matches!(result, Err(ToolError::Failed(_))));
    assert_eq!(broker.0, 1);

    for id in 2..=65 {
        write_sync(
            &mut wire,
            &FromWorker::Request {
                id,
                operation: CodeModeOperation::Load {
                    key: "state".into(),
                },
            },
        )
        .unwrap();
    }
    write_sync(
        &mut wire,
        &FromWorker::Done {
            output: "full budget".into(),
        },
    )
    .unwrap();
    broker.0 = 0;
    let result = evaluate_stream(
        wire.as_slice(),
        Vec::new(),
        "fixture",
        &mut broker,
        &RunControl::default(),
    )
    .await;
    assert_eq!(result.unwrap(), "full budget");
    assert_eq!(broker.0, 65);
}

#[tokio::test]
async fn only_an_announced_v2_worker_can_send_a_typed_budget_terminal() {
    let (result, count, _) = exchange(2, true, FromWorker::ComputeBudgetExceeded {}).await;
    assert!(matches!(result, Err(ToolError::CodeComputeBudgetExceeded)));
    assert_eq!(count, 1);
    let (result, _, _) = exchange(1, false, FromWorker::ComputeBudgetExceeded {}).await;
    assert!(matches!(result, Err(ToolError::Failed(_))));
    let (result, count, _) = exchange(1, true, FromWorker::ComputeBudgetExceeded {}).await;
    assert!(matches!(result, Err(ToolError::OutcomeUnknown(_))));
    assert_eq!(count, 1);
}
