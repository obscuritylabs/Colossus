use super::*;
use colossus_contracts::{
    ProviderContinuationPlan, ProviderContinuationView, WorkflowAgentOptions,
};
use colossus_ports::ProviderContinuationRequest;

struct FrozenTurn {
    provider: ScriptedProvider,
    frozen: Vec<ModelToolDefinition>,
}

#[async_trait]
impl ModelProvider for FrozenTurn {
    fn route(&self, role: &str) -> Result<ProviderRoute, ModelProviderError> {
        self.provider.route(role)
    }

    fn continuation_request_with_tool_scope(
        &self,
        _: &str,
        current: &ModelRequest,
        context: &ExecutionContext,
        _: &WorkflowAgentOptions,
        _: bool,
        scope: ProviderReplayToolScope<'_>,
    ) -> Result<Option<ProviderContinuationRequest>, ModelProviderError> {
        if !self.provider.requests.lock().unwrap().is_empty() {
            return Ok(None);
        }
        assert!(scope.eligible.iter().any(|tool| tool.name == "shell.run"));
        assert!(crate::code_mode::workspace_offered(&current.tools));
        let mut request = current.clone();
        request.tools.clone_from(&self.frozen);
        let source_count = request.messages.len();
        let plan = ProviderContinuationPlan {
            session_id: context.session_id.clone().unwrap(),
            binding: "protected-fixture".into(),
            context_binding_hash: "scope".into(),
            source_count,
            source_hash: "prefix".into(),
            snapshot_epoch: 0,
            selected: Some(ProviderContinuationView {
                replay: true,
                id: "old-tool-turn".into(),
                covered_count: source_count,
                context_binding_hash: "scope".into(),
                reserved_tokens: 0,
                bytes: 0,
            }),
        };
        Ok(Some(ProviderContinuationRequest::Exact {
            request,
            plan: Box::new(plan),
        }))
    }

    async fn turn(
        &self,
        role: &str,
        request: ModelRequest,
        context: ExecutionContext,
    ) -> Result<ProviderTurn, ModelProviderError> {
        self.provider.turn(role, request, context).await
    }
}

#[tokio::test]
async fn protected_provider_turn_keeps_legacy_help_and_cannot_execute_new_workspace_calls() {
    let grants = ["shell.run", "echo"];
    let registry = StaticToolRegistry::builtins(&grants.map(String::from)).unwrap();
    let eligible = colossus_tools::model_definitions(&registry);
    for interface in [ToolInterface::Hybrid, ToolInterface::CodeOnly] {
        let provider = Arc::new(FrozenTurn {
            frozen: previous_shell_declaration(&eligible, interface),
            provider: ScriptedProvider::new(vec![
                turn(vec![
                    cell("old-call", "describe-frozen"),
                    ProviderEvent::ToolCallRequested {
                        call_id: "new-call".into(),
                        name: colossus_tools::CODE_EXEC.into(),
                        arguments: json!({"op":"workspace","command":"echo unexpected","justification":"Probe the legacy turn."}),
                    },
                ]),
                done(),
            ]),
        });
        let children = Arc::new(WorkspaceChildren::default());
        with_cells(provider.clone(), children.clone(), &grants, interface)
            .with_code_workspace(Arc::new(Placement(CodeWorkspaceTarget::Isolated)))
            .with_code_mode(
                Some(Arc::new(WorkspaceDriver)),
                interface,
                Default::default(),
                vec![interface],
            )
            .run("primary", "", "resume", 2)
            .await
            .unwrap();
        assert!(children.0.lock().unwrap().is_empty());
        let requests = provider.provider.requests.lock().unwrap();
        assert_eq!(requests.len(), 2);
        assert_eq!(requests[0].tools, provider.frozen);
        assert!(crate::code_mode::workspace_offered(&requests[1].tools));
        let results: Vec<_> = requests[1]
            .messages
            .iter()
            .filter(|msg| msg.role == ModelMessageRole::Tool)
            .map(|msg| msg.content.plain_text())
            .collect();
        assert_eq!(results.len(), 2);
        assert_eq!(results[0], "protected cell ran");
        assert!(results[1].contains("workspace was not offered on this turn"));
    }
}
