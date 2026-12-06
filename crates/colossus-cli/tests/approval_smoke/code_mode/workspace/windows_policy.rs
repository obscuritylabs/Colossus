//! Give only the model transport its loopback origin. Offline Windows Jobs can
//! run as an ordinary user without installing a machine-wide loopback exemption.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) fn with_offline_shell(config: &Path, execute: impl FnOnce() -> Output) -> Output {
    let mut settings: Value = serde_json::from_slice(&fs::read(config).unwrap()).unwrap();
    if settings["sandbox"]["backend"] != "windows_job" {
        return execute();
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    settings["policy"] = json!({"kind":"opa","base_url":format!("http://{address}"),"decision_path":"test/workspace",
        "full_content_disclosure_acknowledged":true,"decision_log_masking_verified":true,"timeout_ms":5000});
    settings["sandbox"]["profile"] = json!("offline-workspace-test");
    let allowed = settings["access"]["actions"]["allow"].take();
    settings["access"]["actions"] = json!({});
    fs::write(config, serde_json::to_vec(&settings).unwrap()).unwrap();
    let project = fs::canonicalize(config.parent().unwrap()).unwrap();
    let stop = AtomicBool::new(false);
    thread::scope(|scope| {
        let service = scope.spawn(|| {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                if stop.load(Ordering::Acquire) { break; }
                let http = read_request(&mut stream);
                let (headers, body) = http.split_once("\r\n\r\n").unwrap();
                if headers.starts_with("GET /health") {
                    respond_json(&mut stream,"{}");
                    continue;
                }
                assert!(headers.starts_with("POST /v1/data/test/workspace "));
                let body: Value = serde_json::from_str(body).unwrap();
                let request = &body["input"];
                let action = &request["action"];
                let permit = allowed.as_array().unwrap().contains(action);
                let mut grants = vec![json!({"root":project,"mode":"write"}), json!({"root":fs::canonicalize(shell()).unwrap(),"mode":"execute"})];
                let placement = &request["code_workspace"];
                if placement["target"] == "isolated" {
                    assert_eq!(placement["project"],json!(project));
                    grants.push(json!({"root":placement["root"],"mode":"write"}));
                }
                let network = if action == "provider.openai.chat" { settings["sandbox"]["networkDestinations"].clone() } else { json!([]) };
                let decision = json!({"decision_id":"fixture","policy_revision":"test/workspace","outcome":if permit {"allow"} else {"deny"},"reason":"scoped fixture policy",
                    "obligations":{"sandbox_backend":"windows_job","sandbox_profile":"offline-workspace-test","filesystem":grants,
                    "network_destinations":network,"allowed_environment":[],"allow_sandbox_downgrade":false,"timeout_ms":30000,"max_output_bytes":1048576,
                    "max_processes":8,"max_memory_bytes":268435456,"max_concurrency":1,"required_redactions":[],"require_post_effect":true,"audit_labels":{},"retention":"standard"}});
                respond_json(&mut stream,&json!({"result":decision}).to_string());
            }
        });
        let output = execute();
        stop.store(true, Ordering::Release);
        let _ = TcpStream::connect(address);
        service.join().unwrap();
        output
    })
}
