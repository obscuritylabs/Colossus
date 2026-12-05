use super::engine;
use colossus_ports::CodeModeOperation;
use std::sync::{Arc, Mutex};

fn run(source: &str) -> Result<String, wasmi::Error> {
    engine::run(
        source,
        Box::new(|_| Err(wasmi::Error::new("unexpected broker request"))),
    )
}

#[test]
fn guest_executes_javascript_and_discards_the_realm() {
    assert_eq!(
        run("globalThis.sentinel = 7; return await Promise.resolve([1, 2].map(x => x * 2))")
            .unwrap(),
        "[2,4]"
    );
    assert_eq!(run("return typeof sentinel + ',' + typeof process + ',' + typeof fetch + ',' + typeof require").unwrap(), "undefined,undefined,undefined,undefined");
    assert!(
        run("await new Promise(() => {})")
            .unwrap_err()
            .to_string()
            .contains("unresolved")
    );
    assert!(run("return 'x'.repeat(65537)").is_err());
    assert!(
        run("throw new Error('bad cell')")
            .unwrap_err()
            .to_string()
            .contains("bad cell")
    );
}

#[test]
fn real_guest_composes_two_dependent_host_requests() {
    let observed = Arc::new(Mutex::new(Vec::new()));
    let witness = observed.clone();
    let result = engine::run(
        "const [name] = await tools.search('read'); return (await tools.call(name, {n: 3})).n + 2;",
        Box::new(move |op| {
            let (kind, value) = match op {
                CodeModeOperation::Search { query } if query == "read" => {
                    ("search", serde_json::json!(["file.read"]))
                }
                CodeModeOperation::Call { name, arguments } if name == "file.read" => {
                    ("call", arguments)
                }
                _ => return Err(wasmi::Error::new("unexpected operation")),
            };
            witness.lock().unwrap().push(kind);
            Ok(serde_json::to_vec(&serde_json::json!({"ok": true, "value": value})).unwrap())
        }),
    )
    .unwrap();
    assert_eq!(result, "5");
    assert_eq!(*observed.lock().unwrap(), ["search", "call"]);
}

#[test]
fn bounded_fuel_terminates_non_yielding_code() {
    assert!(
        run("while (true) {}")
            .unwrap_err()
            .to_string()
            .contains("fuel")
    );
}

#[test]
fn quickjs_accounts_for_large_live_array_buffers() {
    assert_eq!(
        run("return new ArrayBuffer(12 * 1024 * 1024).byteLength").unwrap(),
        "12582912"
    );
    let error = run("const buffers = [new ArrayBuffer(12 * 1024 * 1024), new ArrayBuffer(12 * 1024 * 1024)]; return buffers.length;").unwrap_err();
    assert!(error.to_string().contains("out of memory"), "{error}");
}

#[test]
fn guest_abi_and_distribution_notices_match_the_reviewed_artifact() {
    let module = wasmi::Module::new(
        &wasmi::Engine::default(),
        include_bytes!("../guest/quickjs-ng.wasm").as_slice(),
    )
    .unwrap();
    let mut imports: Vec<_> = module
        .imports()
        .map(|entry| (entry.module(), entry.name()))
        .collect();
    imports.sort_unstable();
    assert_eq!(
        imports,
        [("colossus", "request"), ("env", "__rquickjs_host_now_us")]
    );
    let mut exports: Vec<_> = module.exports().map(|entry| entry.name()).collect();
    exports.sort_unstable();
    assert_eq!(
        exports,
        ["memory", "output", "output_size", "run", "source"]
    );
    let notices = module
        .custom_sections()
        .find(|section| section.name() == "colossus.third-party-notices")
        .unwrap();
    let text = std::str::from_utf8(notices.data()).unwrap();
    for required in [
        "LICENSE-quickjs",
        "LICENSE-rquickjs",
        "LICENSE-wasi-libc",
        "LICENSE-musl",
        "LICENSE-zig",
    ] {
        assert!(text.contains(required), "missing {required}");
    }
}

#[tokio::test]
async fn stream_loss_after_dispatch_keeps_the_outer_outcome_unknown() {
    use crate::protocol::{FromWorker, evaluate_stream, write_sync};
    use colossus_ports::{CodeModeBroker, RunControl, ToolError};
    use serde_json::{Value, json};
    struct Broker(u32);
    #[async_trait::async_trait]
    impl CodeModeBroker for Broker {
        async fn request(&mut self, _: CodeModeOperation) -> Result<Value, ToolError> {
            self.0 += 1;
            Ok(json!({"committed":true}))
        }
    }
    let mut stream = Vec::new();
    write_sync(&mut stream, &FromWorker::Ready { version: 1 }).unwrap();
    let mut broker = Broker(0);
    let result = evaluate_stream(
        stream.as_slice(),
        tokio::io::sink(),
        "return 1",
        &mut broker,
        &RunControl::default(),
    )
    .await;
    assert!(matches!(result, Err(ToolError::Failed(_))));
    write_sync(
        &mut stream,
        &FromWorker::Request {
            id: 1,
            operation: CodeModeOperation::Call {
                name: "update".into(),
                arguments: json!({}),
            },
        },
    )
    .unwrap();
    let result = evaluate_stream(
        stream.as_slice(),
        tokio::io::sink(),
        "return 1",
        &mut broker,
        &RunControl::default(),
    )
    .await;
    assert!(matches!(result, Err(ToolError::OutcomeUnknown(_))));
    assert_eq!(broker.0, 1);
}

#[test]
fn failed_cleanup_preserves_a_denial_and_never_claims_a_clean_completion() {
    use colossus_ports::ToolError;
    let denied = ToolError::Denied("denied".into());
    assert!(matches!(
        super::worker::finish(Err(denied), false),
        Err(ToolError::Denied(_))
    ));
    assert!(matches!(
        super::worker::finish(Ok("computed".into()), false),
        Err(ToolError::OutcomeUnknown(_))
    ));
}

#[cfg(target_os = "macos")]
#[test]
fn suspended_foreign_image_cannot_become_the_worker() {
    let foreign = colossus_darwin_process::spawn_suspended_pipes(
        std::path::Path::new("/usr/bin/true"),
        &[],
        &[],
    )
    .expect("retained and stopped system executable");
    assert!(colossus_darwin_process::verify_code_worker_image(&foreign.child).is_err());
}
