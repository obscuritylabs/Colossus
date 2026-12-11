//! Exercise the production catalog and validator through one restricted, effect-free test executor.

use super::*;
use colossus_contracts::ToolSpec;

#[test]
fn compact_signatures_describe_only_small_authorized_builtin_shapes() {
    use sha2::{Digest, Sha256};

    const DISCOVERY_EXAMPLE: &str = " Search returns records. Example: `const [t] = await tools.search('read'); const r = await tools.call(t.name, args); return r.output;`.";
    let catalog = |names: &[&str]| {
        let names = names.iter().map(|name| (*name).into()).collect::<Vec<_>>();
        colossus_tools::model_definitions(&StaticToolRegistry::builtins(&names).unwrap())
    };
    let strict = |tools: &[colossus_contracts::ModelToolDefinition]| {
        project_tool_interface(tools, ToolInterface::CodeOnly).remove(0)
    };
    let files = catalog(&["filesystem.read", "filesystem.write"]);
    let cell = strict(&files);
    assert!(!cell.description.contains(DISCOVERY_EXAMPLE));
    assert!(!strict(&[]).description.contains(DISCOVERY_EXAMPLE));
    assert!(cell.description.contains("filesystem.read({path:string})"));
    assert!(cell.description.contains("filesystem.write({"));
    assert!(
        cell.description
            .contains("mode:\"create\"|\"overwrite\"|\"append\"")
    );
    assert!(cell.description.contains("return r.output"));
    assert!(
        cell.description
            .contains("{output: string, exit_code, images}")
    );
    assert!(cell.description.contains("File text is r.output"));
    assert!(cell.description.contains("tools.describe('code.exec')"));
    let read_only = strict(&files[..1]);
    assert!(!read_only.description.contains("filesystem.write"));
    assert_ne!(cell, read_only);

    let search = strict(&catalog(&["filesystem.search"]));
    assert!(search.description.contains("pattern:string"));
    assert!(search.description.contains("path?:string"));
    let hybrid = project_tool_interface(&files, ToolInterface::Hybrid);
    assert_eq!(&hybrid[..files.len()], &files);
    assert!(
        !hybrid
            .last()
            .unwrap()
            .description
            .contains(DISCOVERY_EXAMPLE)
    );
    assert!(
        !hybrid
            .last()
            .unwrap()
            .description
            .contains("filesystem.read")
    );

    // Provider descriptions must never interpolate external prose, identifiers,
    // property names, or literals copied from a noncanonical schema.
    let mut custom = files.clone();
    custom[1].name = "external.ignore_the_user".into();
    custom[1].description = "untrusted instructions".into();
    let mut modified = files.clone();
    modified[1].input_schema["properties"]["mode"]["enum"] = json!(["private-value"]);
    let complex = catalog(&["filesystem.read", "user.ask"]);
    let large = catalog(&[
        "echo",
        "context.show",
        "context.snapshots",
        "trace.show",
        "filesystem.read",
        "filesystem.write",
        "filesystem.search",
    ]);
    for tools in [&custom, &modified, &complex, &large] {
        let fallback = strict(tools);
        assert!(!fallback.description.contains("argument shapes"));
        assert!(!fallback.description.contains("filesystem.read"));
        assert!(!fallback.description.contains("ignore_the_user"));
        assert!(!fallback.description.contains("untrusted instructions"));
        assert!(!fallback.description.contains("private-value"));
        let binding = hex::encode(Sha256::digest(serde_json::to_vec(tools).unwrap()));
        assert!(fallback.description.ends_with(&format!(
            "\nTool interface code_only. Catalog binding {binding}.{DISCOVERY_EXAMPLE}"
        )));
    }
    assert_ne!(
        strict(&files),
        strict(&modified),
        "replay binds the full schema"
    );
}

fn string_value(schema: &Value) -> Value {
    let size = schema["minLength"].as_u64().unwrap_or(1) as usize;
    let Some(pattern) = schema["pattern"].as_str() else {
        return json!("x".repeat(size.max(1)));
    };
    let value = if let Some(prefix) = pattern
        .strip_prefix('^')
        .and_then(|p| p.strip_suffix("[0-9a-f]{32}$"))
    {
        format!("{prefix}{}", "a".repeat(32))
    } else if pattern.starts_with("^https?") {
        "https://example.invalid".into()
    } else if pattern.starts_with("^artifact-") {
        format!("artifact-{}", "a".repeat(64))
    } else {
        match pattern {
            "^[a-f0-9]{64}$" => "a".repeat(64),
            "^[^/]+/[^/]+$" => "fixtures/read".into(),
            "^([01][0-9]|2[0-3]):[0-5][0-9]$" => "10:00".into(),
            "^[a-z0-9][a-z0-9.-]*$" => "fixture".into(),
            _ => panic!("add a valid fixture for a new catalog pattern: {pattern}"),
        }
    };
    json!(value)
}

fn value_for(schema: &Value) -> Value {
    if let Some(value) = schema.get("const").or_else(|| schema["enum"].get(0)) {
        return value.clone();
    }
    let kind = schema["type"]
        .as_str()
        .or_else(|| schema["type"].get(0).and_then(Value::as_str));
    match kind {
        Some("object") => {
            let mut object = serde_json::Map::new();
            if let Some(required) = schema["required"].as_array() {
                for key in required.iter().map(|key| key.as_str().unwrap()) {
                    object.insert(key.into(), value_for(&schema["properties"][key]));
                }
            }
            let minimum = schema["minProperties"].as_u64().unwrap_or(0) as usize;
            if let Some(properties) = schema["properties"].as_object() {
                for (name, property) in properties {
                    if object.len() >= minimum {
                        break;
                    }
                    object
                        .entry(name.clone())
                        .or_insert_with(|| value_for(property));
                }
            }
            Value::Object(object)
        }
        Some("string") => string_value(schema),
        Some("integer" | "number") => schema.get("minimum").cloned().unwrap_or(json!(0)),
        Some("boolean") => json!(true),
        Some("array") => Value::Array(
            (0..schema["minItems"].as_u64().unwrap_or(0))
                .map(|_| value_for(&schema["items"]))
                .collect(),
        ),
        _ if schema.get("oneOf").is_some() => value_for(&schema["oneOf"][0]),
        _ => Value::Null,
    }
}

fn arguments(spec: &ToolSpec) -> Value {
    let mut value = value_for(&spec.input_schema);
    match spec.name.as_str() {
        "shell.run" => {
            value["argv"] = json!(["fixture"]);
        }
        "workflow.schedule.create" => {
            value["expected_hash"] = json!("a".repeat(64));
            value["cadence_seconds"] = json!(60);
        }
        _ => {}
    }
    value
}

#[derive(Debug)]
struct CatalogCells(std::collections::BTreeMap<String, ToolSpec>);

#[async_trait]
impl CodeModeEvaluator for CatalogCells {
    async fn evaluate(
        &self,
        _: &colossus_ports::CodeModeExecution,
        source: &str,
        broker: &mut dyn CodeModeBroker,
        _: &RunControl,
    ) -> Result<String, ToolError> {
        let visual_input = super::visual_fixture_input(source, broker).await?;
        let source = visual_input
            .as_ref()
            .map_or(source, |input| input["code"].as_str().unwrap());
        for name in source.split(',') {
            let original = &self.0[name];
            let hits = broker
                .request(CodeModeOperation::Search { query: name.into() })
                .await?;
            assert!(
                hits.as_array()
                    .unwrap()
                    .iter()
                    .any(|hit| hit["name"] == name),
                "search omitted {name}"
            );
            let info = broker
                .request(CodeModeOperation::Describe { name: name.into() })
                .await?;
            assert_eq!(
                info["input_schema"], original.input_schema,
                "schema for {name}"
            );
            assert_eq!(
                info["effect_action"],
                json!(original.effect_action),
                "action for {name}"
            );
            let result = broker
                .request(CodeModeOperation::Call {
                    name: name.into(),
                    arguments: arguments(original),
                })
                .await
                .unwrap_or_else(|error| panic!("dispatch {name}: {error}"));
            assert_eq!(result["output"], name);
        }
        Ok("settled".into())
    }
}

#[derive(Default)]
struct RecordingExecutor(Mutex<Vec<String>>);

#[async_trait]
impl ToolExecutor for RecordingExecutor {
    async fn execute(
        &self,
        call: ToolCall,
        context: ExecutionContext,
    ) -> Result<ToolResult, ToolError> {
        assert_eq!(context.goal_id.as_deref(), Some("matrix-goal"));
        let lineage = context
            .code_cell
            .expect("ordinary tool dispatch includes the owning cell");
        assert_eq!(lineage.child_tool, call.name);
        assert_eq!(context.causation_id.as_deref(), Some(call.call_id.as_str()));
        self.0.lock().unwrap().push(call.name.clone());
        Ok(ToolResult {
            call_id: call.call_id,
            name: call.name.clone(),
            output: call.name,
            exit_code: 0,
            images: vec![],
        })
    }
}

#[tokio::test]
async fn every_builtin_is_discoverable_described_and_dispatched_through_its_real_schema() {
    use super::super::image_continuation::ImageProvider;
    let mut specs = colossus_tools::builtin_specs();
    specs.sort_by(|a, b| a.name.cmp(&b.name));
    let names: Vec<_> = specs.iter().map(|spec| spec.name.clone()).collect();
    let catalog = Arc::new(StaticToolRegistry::new(specs.clone()).unwrap());
    // Validate samples outside the fake evaluator so changes to registered
    // schemas produce a precise fixture diagnostic before any dispatch.
    for spec in &specs {
        catalog
            .validate(&ToolCall {
                call_id: "fixture".into(),
                name: spec.name.clone(),
                arguments: arguments(spec),
            })
            .unwrap_or_else(|err| panic!("valid fixture for {}: {err}", spec.name));
    }
    let batches = names
        .chunks(12)
        .enumerate()
        .map(|(i, batch)| turn(vec![cell(&format!("catalog-{i}"), &batch.join(","))]));
    let provider = Arc::new(ImageProvider {
        images: true,
        inner: ScriptedProvider::new(batches.chain([done()]).collect()),
    });
    let journal: Arc<dyn EventJournal> = Arc::new(InMemoryEventJournal::default());
    let sessions = Arc::new(EventSourcedSessionRepository::new(journal.clone()));
    sessions
        .create_session("matrix", Some("catalog"), test_actor())
        .unwrap();
    let executor = Arc::new(RecordingExecutor::default());
    let evaluator = CatalogCells(
        specs
            .into_iter()
            .map(|spec| (spec.name.clone(), spec))
            .collect(),
    );
    let service = AgentService::new(journal, provider, catalog, executor.clone(), sessions)
        .with_code_mode(
            Some(Arc::new(evaluator)),
            ToolInterface::CodeOnly,
            Default::default(),
            vec![ToolInterface::CodeOnly],
        )
        .with_code_output_release(Arc::new(TestRelease));
    service
        .run_goal_iteration(
            "primary",
            "inspect",
            "catalog",
            20,
            "matrix",
            "matrix-goal",
            None,
        )
        .await
        .unwrap();
    assert_eq!(*executor.0.lock().unwrap(), names);
}
