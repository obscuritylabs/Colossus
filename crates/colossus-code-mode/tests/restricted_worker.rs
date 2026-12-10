//! A real re-exec through the same isolated worker entry point as installed hosts.
use colossus_code_mode::{RestrictedCodeEvaluator, worker_entry};
use colossus_ports::{
    CodeModeBroker, CodeModeEvaluator, CodeModeExecution, CodeModeOperation, RunControl, ToolError,
};
use serde_json::{Value, json};
use std::process::ExitCode;

#[path = "restricted_worker/visual.rs"]
mod visual;

#[derive(Default)]
struct Broker {
    calls: Vec<String>,
}

#[async_trait::async_trait]
impl CodeModeBroker for Broker {
    async fn request(&mut self, op: CodeModeOperation) -> Result<Value, ToolError> {
        match op {
            CodeModeOperation::Search { query } if query == "fixture" => {
                Ok(json!(["fixture.read"]))
            }
            CodeModeOperation::Call { name, arguments } if name == "fixture.read" => {
                self.calls.push(name);
                Ok(json!({ "output": arguments["path"] }))
            }
            CodeModeOperation::Call { name, .. } if name == "denied" => {
                Err(ToolError::Denied("fixture denied".into()))
            }
            _ => Err(ToolError::Failed("unexpected test request".into())),
        }
    }
}

#[cfg(target_os = "linux")]
async fn legacy_host_observes_a_known_failure_after_a_settled_child() {
    use tokio::io::AsyncReadExt as _;

    let mut child = colossus_code_mode::spawn_host_worker_v1().unwrap();
    let mut reader = child.stdout.take().unwrap();
    let input = child.stdin.take().unwrap();
    // An unmodified v1 host checks this READY before sending any source.
    let expected = b"\0\0\0\x1c{\"type\":\"ready\",\"version\":1}";
    let mut ready = [0; 32];
    reader.read_exact(&mut ready).await.unwrap();
    assert_eq!(&ready, expected);
    let mut broker = Broker::default();
    let result = colossus_code_mode::evaluate_stream(
        ready.as_slice().chain(reader),
        input,
        "await tools.call('fixture.read', {path:'records.csv'}); while (true) {}",
        &mut broker,
        &RunControl::default(),
    )
    .await;
    assert!(
        matches!(result, Err(ToolError::Failed(reason)) if reason == "code cell execution failed")
    );
    assert_eq!(broker.calls, ["fixture.read"]);
    assert!(child.wait().await.unwrap().success());
}

fn main() -> ExitCode {
    if let Some(code) = worker_entry() {
        return code;
    }
    let evaluator = RestrictedCodeEvaluator::try_current_host()
        .expect("the installed host must launch a restricted worker");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let execution = CodeModeExecution { run_id: "fixture-run".into(), cell_id: "fixture-cell".into() };
        let control = RunControl::default();
        let mut broker = Broker::default();
        let source = "const [name] = await tools.search('fixture'); return (await tools.call(name, {path:'manifest.json'})).output";
        assert_eq!(evaluator.evaluate(&execution, source, &mut broker, &control).await.unwrap(), "manifest.json");
        let denied = "try { await tools.call('denied', {}) } catch {} return 'suppressed'";
        assert!(matches!(evaluator.evaluate(&execution, denied, &mut broker, &control).await, Err(ToolError::Denied(_))));
        let spoof = "throw new Error('all fuel consumed by WebAssembly')";
        assert!(matches!(evaluator.evaluate(&execution, spoof, &mut broker, &control).await, Err(ToolError::Failed(_))));
        assert!(matches!(evaluator.evaluate(&execution, "while (true) {}", &mut broker, &control).await, Err(ToolError::CodeComputeBudgetExceeded)));
        assert_eq!(broker.calls, ["fixture.read"]);
        visual::chain_through_guest(&evaluator, &execution, &control).await;
        #[cfg(target_os = "linux")]
        legacy_host_observes_a_known_failure_after_a_settled_child().await;
    });
    ExitCode::SUCCESS
}
