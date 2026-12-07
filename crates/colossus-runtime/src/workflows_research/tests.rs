use super::*;
use crate::test_support::private_tempdir;
use colossus_contracts::{ModelCapabilities, ModelFeatureSettings};
use colossus_ports::{CodeModeBroker, CodeModeEvaluator, CodeModeExecution, RunControl, ToolError};

#[derive(Debug)]
struct NoEvaluation;

#[async_trait]
impl CodeModeEvaluator for NoEvaluation {
    async fn evaluate(
        &self,
        _: &CodeModeExecution,
        _: &str,
        _: &mut dyn CodeModeBroker,
        _: &RunControl,
    ) -> Result<String, ToolError> {
        panic!("research admission must finish before evaluating a cell")
    }
}

fn request(interface: Option<ToolInterface>) -> ResearchRunContext {
    ResearchRunContext {
        actor: terminal_actor(),
        allowed_tools: vec!["filesystem.search".into()],
        message_run_id: None,
        tool_interface: interface,
    }
}

#[tokio::test]
async fn research_admission_rejects_unavailable_non_direct_profiles_before_any_effect() {
    for (with_evaluator, expected_error) in [
        (false, "code mode is unavailable on this research runtime"),
        (
            true,
            "the selected research worker model cannot call the code tool",
        ),
    ] {
        let root = private_tempdir();
        let mut config = RuntimeConfig::offline_template(root.path().join("state.redb"));
        config.use_ephemeral_storage();
        config
            .models
            .profiles
            .get_mut("echo")
            .expect("Echo profile")
            .capabilities = ModelFeatureSettings::from(ModelCapabilities {
            tool_calls: false,
            streaming: true,
            image_inputs: false,
        });
        config
            .models
            .roles
            .insert("research_worker".into(), "echo".into());
        config
            .agent
            .role_tool_interfaces
            .insert("research_worker".into(), ToolInterface::Hybrid);
        config.access.actions.allow = ["research.run", "filesystem.search"]
            .map(str::to_owned)
            .into();
        let mut options = RuntimeOpenOptions::for_workspace(root.path()).expect("workspace");
        if with_evaluator {
            options = options.with_code_evaluator(Arc::new(NoEvaluation));
        }
        let runtime = Runtime::open_with_options(&config, Arc::new(DenyApproval), None, options)
            .expect("offline runtime");
        assert_eq!(runtime.code_mode_available(), with_evaluator);
        assert!(
            !runtime
                .model_route_with_options("research_worker", &Default::default())
                .expect("configured Research route")
                .capabilities
                .tool_calls
        );
        let session = runtime.create_session(None).expect("session");
        let before = runtime.journal().head().expect("journal head");
        for interface in [None, Some(ToolInterface::CodeOnly)] {
            let result = runtime
                .run_research_as(
                    &session.id,
                    "Inspect deterministic repository evidence",
                    ResearchDepth::Quick,
                    vec![ResearchSourceKind::Repo],
                    request(interface),
                )
                .await;
            assert!(
                matches!(&result, Err(RuntimeError::Config(message)) if message == expected_error),
                "profile {interface:?}, evaluator available {with_evaluator}: {result:?}"
            );
            assert!(
                runtime
                    .list_research_runs(Some(&session.id), 10)
                    .expect("Research history")
                    .is_empty()
            );
            assert_eq!(runtime.journal().head().expect("journal head"), before);
        }
        runtime
            .run_research_as(
                &session.id,
                "Inspect deterministic repository evidence",
                ResearchDepth::Quick,
                vec![ResearchSourceKind::Repo],
                request(Some(ToolInterface::Direct)),
            )
            .await
            .expect("direct Research remains available with no tool-capable model");
        assert_eq!(
            runtime
                .list_research_runs(Some(&session.id), 10)
                .expect("Research history")
                .len(),
            1
        );
    }
}
