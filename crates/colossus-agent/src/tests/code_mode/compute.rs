use super::*;

#[derive(Debug)]
struct ExhaustedCell;

#[async_trait]
impl CodeModeEvaluator for ExhaustedCell {
    async fn evaluate(
        &self,
        _: &colossus_ports::CodeModeExecution,
        source: &str,
        broker: &mut dyn CodeModeBroker,
        _: &RunControl,
    ) -> Result<String, ToolError> {
        if source == "check_scratch" {
            let scratch = broker
                .request(CodeModeOperation::Load {
                    key: "uncommitted".into(),
                })
                .await?;
            assert!(scratch.is_null());
            return Ok("empty".into());
        }
        let private = broker
            .request(CodeModeOperation::Call {
                name: "echo".into(),
                arguments: json!({"text":"private child response"}),
            })
            .await?;
        broker
            .request(CodeModeOperation::Store {
                key: "uncommitted".into(),
                value: private,
            })
            .await?;
        Err(ToolError::CodeComputeBudgetExceeded)
    }
}

#[derive(Default)]
struct ComputeRelease {
    allow: bool,
    messages: Mutex<Vec<String>>,
}

#[async_trait]
impl colossus_ports::CodeModeOutputRelease for ComputeRelease {
    async fn release(
        &self,
        output: &str,
        _: &ExecutionContext,
        _: colossus_ports::CodeModeReleaseIdentity<'_>,
    ) -> Result<(), ToolError> {
        self.messages.lock().unwrap().push(output.into());
        if self.allow {
            Ok(())
        } else {
            Err(ToolError::Denied("private release decision".into()))
        }
    }
}

struct ChildClaimsComputeExhaustion;

#[async_trait]
impl ToolExecutor for ChildClaimsComputeExhaustion {
    async fn execute(&self, _: ToolCall, _: ExecutionContext) -> Result<ToolResult, ToolError> {
        Err(ToolError::CodeComputeBudgetExceeded)
    }
}

#[tokio::test]
async fn child_errors_cannot_supply_the_evaluator_compute_category() {
    let provider = Arc::new(ScriptedProvider::new(vec![
        turn(vec![cell("child", "work")]),
        done(),
    ]));
    let interface = ToolInterface::CodeOnly;
    with_cells(
        provider.clone(),
        Arc::new(ChildClaimsComputeExhaustion),
        &["echo"],
        interface,
    )
    .with_code_mode(
        Some(Arc::new(ExhaustedCell)),
        interface,
        Default::default(),
        vec![interface],
    )
    .run("primary", "", "test", 2)
    .await
    .unwrap();
    let requests = provider.requests.lock().unwrap();
    let observation = requests[1]
        .messages
        .iter()
        .find(|m| m.role == ModelMessageRole::Tool)
        .unwrap()
        .content
        .plain_text();
    assert!(observation.contains("execution_error"));
    assert!(!observation.contains("compute_budget_exceeded"));
}

#[tokio::test]
async fn compute_exhaustion_releases_only_authorized_guidance_and_discards_scratch() {
    for allow in [false, true] {
        let provider = Arc::new(ScriptedProvider::new(vec![
            turn(vec![cell("budget", "work")]),
            turn(vec![cell("scratch", "check_scratch")]),
            done(),
        ]));
        let interface = ToolInterface::CodeOnly;
        let release = Arc::new(ComputeRelease {
            allow,
            ..Default::default()
        });
        let result = with_cells(provider.clone(), Arc::new(EchoTools), &["echo"], interface)
            .with_code_mode(
                Some(Arc::new(ExhaustedCell)),
                interface,
                Default::default(),
                vec![interface],
            )
            .with_code_output_release(release.clone())
            .run("primary", "", "test", 3)
            .await;
        let messages = release.messages.lock().unwrap();
        assert!(messages[0].contains("Reduce the work per cell"));
        assert!(
            messages[0]
                .contains("Review the recorded child outcomes before retrying (1 completed)")
        );
        assert!(!messages[0].contains("private child response"));
        let requests = provider.requests.lock().unwrap();
        if allow {
            result.unwrap();
            let observation = requests[1]
                .messages
                .iter()
                .find(|m| m.role == ModelMessageRole::Tool)
                .unwrap();
            let value: Value = serde_json::from_str(&observation.content.plain_text()).unwrap();
            let error = value.get("data").unwrap_or(&value).get("error").unwrap();
            assert_eq!(error["type"], "compute_budget_exceeded");
            assert_eq!(error["message"], messages[0]);
            assert_eq!(messages[1], "empty");
        } else {
            assert!(result.is_err());
            assert_eq!(
                requests.len(),
                1,
                "release denial must stop provider continuation"
            );
            assert_eq!(messages.len(), 1);
        }
    }
}
