//! A real re-exec through the same isolated worker entry point as installed hosts.
use colossus_code_mode::{RestrictedCodeEvaluator, worker_entry};
use colossus_ports::{
    CodeModeBroker, CodeModeEvaluator, CodeModeExecution, CodeModeOperation, RunControl, ToolError,
};
use serde_json::{Value, json};
use std::process::ExitCode;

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
        assert_eq!(broker.calls, ["fixture.read"]);
    });
    ExitCode::SUCCESS
}
