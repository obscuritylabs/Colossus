use super::*;
use colossus_ports::{CodeModeOutputError, CodeModeOutputRelease, CodeModeReleaseIdentity};

#[derive(Default)]
struct Screening {
    block_notice: bool,
    notices: Mutex<Vec<String>>,
}

#[async_trait]
impl CodeModeOutputRelease for Screening {
    async fn release(
        &self,
        output: &str,
        _: &ExecutionContext,
        _: CodeModeReleaseIdentity<'_>,
    ) -> Result<(), ToolError> {
        self.notices.lock().unwrap().push(output.into());
        if self.block_notice {
            // Even a legacy adapter returning an ordinary failure must
            // stop the run instead of becoming a recoverable tool result.
            return Err(ToolError::Failed("private policy diagnostic".into()));
        }
        Ok(())
    }

    async fn release_cell(
        &self,
        output: &str,
        _: &ExecutionContext,
        _: CodeModeReleaseIdentity<'_>,
    ) -> Result<(), CodeModeOutputError> {
        match output {
            "protected output sentinel" => Err(CodeModeOutputError::ContentWithheld),
            "fresh result" => Ok(()),
            other => panic!("unexpected cell output: {other}"),
        }
    }
}

#[tokio::test]
async fn screened_value_releases_one_fixed_notice_and_continues_without_committing_scratch() {
    let provider = Arc::new(ScriptedProvider::new(vec![
        turn(vec![cell("withheld", "withhold")]),
        turn(vec![cell("next", "check_discarded")]),
        done(),
    ]));
    let release = Arc::new(Screening::default());
    let service = with_cells(
        provider.clone(),
        Arc::new(EchoTools),
        &[],
        ToolInterface::CodeOnly,
    )
    .with_code_output_release(release.clone());
    let result = service.run("primary", "", "test", 3).await.unwrap();
    assert_eq!(result.output, "done");
    let notices = release.notices.lock().unwrap();
    assert_eq!(notices.len(), 1);
    assert!(notices[0].contains("Continue other authorized work"));
    let requests = provider.requests.lock().unwrap();
    assert_eq!(requests.len(), 3);
    let observation = requests[1].messages.last().unwrap().content.plain_text();
    assert!(observation.contains("output_withheld") && observation.contains(&notices[0]));
    assert!(
        requests[2]
            .messages
            .last()
            .unwrap()
            .content
            .contains("fresh result")
    );
    for request in requests.iter() {
        assert!(request.messages.iter().all(|message| {
            !message.content.contains("protected output sentinel")
                && !message.content.contains("not committed")
        }));
    }
}

#[tokio::test]
async fn denied_notice_repeated_withholding_writes_and_sibling_calls_remain_terminal() {
    for (source, block_notice, sibling, expected_requests, notices) in [
        ("withhold", true, false, 1, 1),
        ("withhold", false, false, 2, 1),
        ("withhold_after_write", false, false, 1, 0),
        ("withhold", false, true, 1, 0),
    ] {
        let mut calls = vec![cell("first", source)];
        if sibling {
            calls.push(cell("sibling", "check_discarded"));
        }
        let provider = Arc::new(ScriptedProvider::new(vec![
            turn(calls),
            turn(vec![cell("again", "withhold")]),
            done(),
        ]));
        let release = Arc::new(Screening {
            block_notice,
            ..Default::default()
        });
        let service = with_cells(
            provider.clone(),
            Arc::new(EchoTools),
            &["filesystem.write"],
            ToolInterface::CodeOnly,
        )
        .with_code_output_release(release.clone());
        let error = service.run("primary", "", "test", 3).await.unwrap_err();
        assert!(
            matches!(error, AgentError::Tool(ToolError::Denied(_))),
            "{error}"
        );
        assert!(!error.to_string().contains("private policy diagnostic"));
        assert_eq!(provider.requests.lock().unwrap().len(), expected_requests);
        assert_eq!(release.notices.lock().unwrap().len(), notices);
    }
}

#[tokio::test]
async fn continue_after_denied_child_supplies_guidance_without_repeating_the_child() {
    let provider = Arc::new(ScriptedProvider::new(vec![
        turn(vec![cell("outer", "catch")]),
        done(),
    ]));
    let executor = Arc::new(DeniedChild {
        calls: AtomicUsize::new(0),
        unknown: false,
    });
    let service = with_cells(
        provider.clone(),
        executor.clone(),
        &["echo"],
        ToolInterface::CodeOnly,
    );
    let error = service.run("primary", "", "test", 2).await.unwrap_err();
    assert!(
        error
            .to_string()
            .contains("operation 1 inside the code cell was denied")
    );
    assert_eq!(provider.requests.lock().unwrap().len(), 1);
    let session = service.sessions.list_sessions(1).unwrap().remove(0);
    service
        .run_in_session("primary", "", "continue", 2, Some(&session.id))
        .await
        .unwrap();
    let requests = provider.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    let denied = requests[1]
        .messages
        .iter()
        .find(|message| message.role == ModelMessageRole::Tool)
        .unwrap()
        .content
        .plain_text();
    assert!(denied.contains("tool.denied") && denied.contains("remaining authorized work"));
    assert!(!denied.contains("private diagnostic sentinel"));
    assert!(
        requests[1]
            .messages
            .last()
            .unwrap()
            .content
            .contains("continue")
    );
    assert_eq!(executor.calls.load(Ordering::SeqCst), 1);
}
