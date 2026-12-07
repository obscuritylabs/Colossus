//! Real requests through Desktop's independently provisioned Fleet application.
use colossus_sdk::{
    ApiErrorReason, Colossus, CreateRunRequest, IdempotencyKey, InputContentPart,
    InteractionAnswer, InteractionContent, InteractionStatus, RespondInteractionRequest, RunMode,
    RunUpdateKind, ToolInterface, WatchRunRequest,
};
use serde_json::{Value, json};
use std::time::Duration;
use uuid::Uuid;

pub(super) const HELPER: &str = "x => x + 2";

pub(super) fn completion(body: &Value, turn: usize) -> Value {
    assert_ne!(body["stream"], true);
    let offered = body["tools"].as_array().unwrap();
    assert_eq!(offered.len(), 1);
    assert_eq!(offered[0]["function"]["name"], "code_exec");
    let (finish, message) = if turn == 0 {
        let code = r#"
            await tools.call("filesystem.write", {
                path:"fleet-helper.js", content:"x => x + 2", mode:"create"
            });
            const read = await tools.call("filesystem.read", {path:"fleet-helper.js"});
            const source = read.output.match(/x => x \+ 2/)[0];
            return "fleet-proof:" + eval("(" + source + ")")(40);
        "#;
        (
            "tool_calls",
            json!({"role":"assistant","tool_calls":[{
                "id":"fleet-helper-cell","type":"function","function":{
                    "name":"code_exec","arguments":json!({"code":code}).to_string()
                }
            }]}),
        )
    } else {
        let observation = body["messages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|message| message["tool_call_id"] == "fleet-helper-cell")
            .unwrap();
        assert!(
            observation["content"]
                .as_str()
                .unwrap()
                .contains("fleet-proof:42"),
            "the generated helper must return its result to the Fleet run: {observation}"
        );
        (
            "stop",
            json!({"role":"assistant","content":"Fleet helper completed."}),
        )
    };
    json!({"id":"managed-fleet-test","object":"chat.completion","created":0,"model":"profile-fixture",
        "choices":[{"index":0,"message":message,"finish_reason":finish}],
        "usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}})
}

pub(super) async fn check(client: &Colossus, allowed: bool) {
    let fleet = client.connector_runs().expect("dedicated Fleet grant");
    let unique = || IdempotencyKey::new(Uuid::now_v7().to_string()).unwrap();
    let admission = fleet
        .create_run(CreateRunRequest {
            model_profile: None,
            reasoning_effort: None,
            tool_interface: Some(ToolInterface::CodeOnly),
            plugin_skill_ids: vec![],
            input: vec![InputContentPart::Text(
                "Create and reuse a Fleet workspace helper.".into(),
            )],
            session_id: None,
            end_user_id: None,
            role: "primary".into(),
            mode: RunMode::Execute,
            goal_max_iterations: 0,
            research_depth: None,
            research_sources: vec![],
            plan_action: None,
            branch: None,
            max_turns: 2,
            idempotency_key: unique(),
        })
        .await;
    if !allowed {
        let denied = admission.unwrap_err();
        assert_eq!(denied.reason, ApiErrorReason::InvalidRunTransition);
        assert!(denied.message.contains("does not support code mode"));
        return;
    }
    let run = admission.expect("Fleet Code-only admission").run;
    assert_eq!(run.tool_interface, ToolInterface::CodeOnly);
    let mut updates = client
        .watch_connector_run(WatchRunRequest {
            run_id: run.run_id,
            after_sequence: 0,
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(90), async {
        while let Some(update) = updates.next_update().await {
            match update.unwrap().update {
                RunUpdateKind::Interaction(interaction)
                    if interaction.status == InteractionStatus::Pending =>
                {
                    let InteractionContent::Approval(approval) = interaction.content else {
                        panic!("unexpected Fleet prompt")
                    };
                    assert!(interaction.respondable_by_caller);
                    assert_eq!(approval.action, "filesystem.write");
                    fleet
                        .respond_interaction(RespondInteractionRequest {
                            run_id: interaction.run_id,
                            interaction_id: interaction.interaction_id,
                            etag: interaction.etag,
                            idempotency_key: unique(),
                            response: InteractionAnswer::Approval {
                                approved: true,
                                request_hash: approval.request_hash,
                            },
                        })
                        .await
                        .unwrap();
                }
                RunUpdateKind::Result(result) => {
                    assert_eq!(result.output, "Fleet helper completed.");
                    return;
                }
                RunUpdateKind::Failure { failure, .. } => {
                    panic!("Fleet helper failed: {failure:?}")
                }
                _ => {}
            }
        }
        panic!("Fleet helper ended without a public result");
    })
    .await
    .expect("bounded Fleet helper roundtrip");
}
