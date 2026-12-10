use super::*;
use colossus_ports::CODE_VISUAL_INPUT;

// Run the agent's shipped driver in the real restricted evaluator while the
// broker supplies deterministic browser and native-window observations.
const DRIVER: &str = include_str!("../../../colossus-agent/src/code_mode/visual.js");
const CODE: &str = r#"
const tab = {
  session_id: "browser-session", control_generation: 1,
  tab_id: "tab", document_id: "document",
};
const { snapshot } = (await tools.browser.snapshot(tab)).data;
const element = snapshot.nodes[0].element;
await tools.browser.click({ ...tab, ...element });
const page = await tools.browser.screenshot(tab);
const { windows } = (await tools.computer.windows()).data;
const { session } = (await tools.computer.open({ window_id: windows[0].window_id })).data;
const app = await tools.computer.screenshot(session);
if (tools.browser.evaluate || tools.computer.type) throw new Error("unexpected binding");
return { colossus_image_handles: [page.images[0], app.images[0]], output: "Compare captures" };
"#;

#[derive(Default)]
struct VisualBroker {
    calls: Vec<String>,
}

#[async_trait::async_trait]
impl CodeModeBroker for VisualBroker {
    async fn request(&mut self, operation: CodeModeOperation) -> Result<Value, ToolError> {
        let (name, arguments) = match operation {
            CodeModeOperation::Describe { name } if name == CODE_VISUAL_INPUT => {
                assert!(self.calls.is_empty());
                return Ok(json!({
                    "code": CODE,
                    "namespaces": {
                        "browser": ["snapshot", "click", "screenshot"],
                        "computer": ["windows", "open", "screenshot"],
                    }
                }));
            }
            CodeModeOperation::Call { name, arguments } => (name, arguments),
            _ => panic!("unexpected guest request"),
        };
        let (output, images) = match name.as_str() {
            "browser.snapshot" => {
                assert_eq!(arguments["document_id"], "document");
                (
                    json!({"snapshot":{"nodes":[{"element":{
                        "snapshot_id":"fresh-snapshot", "element_id":"button"
                    }}]}}),
                    Vec::new(),
                )
            }
            "browser.click" => {
                assert_eq!(arguments["snapshot_id"], "fresh-snapshot");
                assert_eq!(arguments["element_id"], "button");
                (json!({"clicked":true}), Vec::new())
            }
            "browser.screenshot" => (json!({"captured":true}), vec!["page-image"]),
            "computer.windows" => {
                assert_eq!(arguments, json!({}));
                (
                    json!({"windows":[{"window_id":"native-window"}]}),
                    Vec::new(),
                )
            }
            "computer.open" => {
                assert_eq!(arguments["window_id"], "native-window");
                (
                    json!({"session":{"session_id":"native-session","control_generation":1}}),
                    Vec::new(),
                )
            }
            "computer.screenshot" => {
                assert_eq!(arguments["session_id"], "native-session");
                assert_eq!(arguments["control_generation"], 1);
                (json!({"captured":true}), vec!["app-image"])
            }
            _ => panic!("unexpected tool"),
        };
        self.calls.push(name);
        Ok(json!({"output": output.to_string(), "exit_code": 0, "images": images}))
    }
}

pub(super) async fn chain_through_guest(
    evaluator: &RestrictedCodeEvaluator,
    execution: &CodeModeExecution,
    control: &RunControl,
) {
    let mut broker = VisualBroker::default();
    let output = evaluator
        .evaluate(execution, DRIVER, &mut broker, control)
        .await
        .unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&output).unwrap(),
        json!({"colossus_image_handles":["page-image","app-image"],"output":"Compare captures"})
    );
    assert_eq!(
        broker.calls,
        [
            "browser.snapshot",
            "browser.click",
            "browser.screenshot",
            "computer.windows",
            "computer.open",
            "computer.screenshot",
        ]
    );
}
