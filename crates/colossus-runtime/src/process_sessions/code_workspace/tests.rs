use super::*;
use colossus_contracts::CodeCellLineage;

fn request(run: &str, target: CodeWorkspaceTarget) -> (ToolCall, ExecutionContext) {
    let call = ToolCall {
        call_id: format!("{}{}", target.child_call_prefix(), Uuid::now_v7()),
        name: "filesystem.read".into(),
        arguments: json!({"path": "helper.txt"}),
    };
    let context = ExecutionContext {
        run_id: Some(run.into()),
        session_id: Some("chat".into()),
        code_workspace: Some(target),
        causation_id: Some(call.call_id.clone()),
        code_cell: Some(CodeCellLineage {
            cell_id: "cell".into(),
            outer_call_id: "provider-call".into(),
            ordinal: 1,
            child_tool: call.name.clone(),
        }),
        ..ExecutionContext::default()
    };
    (call, context)
}

#[test]
fn run_workspace_has_independent_files_lifetime_and_ownership() {
    let project = crate::test_support::private_tempdir();
    let mut config = RuntimeConfig::offline_template(project.path().join("journal"));
    config.use_ephemeral_storage();
    let runtime = Runtime::open_with_options(
        &config,
        Arc::new(DenyApproval),
        None,
        RuntimeOpenOptions::for_workspace(project.path()).unwrap(),
    )
    .unwrap();
    let tools = &runtime.user_shell.tools;
    let sessions = &runtime.process_sessions;
    let (call, context) = request("run-1", CodeWorkspaceTarget::Isolated);
    assert!(tools.workspace_action(&call, &context).is_err());
    let control = RunControl::default();
    sessions
        .begin_run(&context, &terminal_actor(), control.clone())
        .unwrap();
    let action = tools.workspace_action(&call, &context).unwrap().unwrap();
    let root = action.root().unwrap().to_owned();
    assert!(!root.starts_with(&runtime.workspace));
    fs::write(root.join("helper.txt"), "saved").unwrap();
    let next = tools.workspace_action(&call, &context).unwrap().unwrap();
    assert_eq!(
        fs::read_to_string(next.root().unwrap().join("helper.txt")).unwrap(),
        "saved"
    );
    drop(next);
    let other_session = ExecutionContext {
        session_id: Some("other-chat".into()),
        ..context.clone()
    };
    assert!(tools.workspace_action(&call, &other_session).is_err());
    let (host_call, host_context) = request("run-1", CodeWorkspaceTarget::Host);
    let durable: ExecutionContext =
        serde_json::from_value(serde_json::to_value(&host_context).unwrap()).unwrap();
    assert!(durable.code_workspace.is_none());
    assert!(
        durable
            .code_child_approval_label()
            .unwrap()
            .starts_with("Host operating system")
    );
    assert!(
        context
            .code_child_approval_label()
            .unwrap()
            .starts_with("Isolated run workspace")
    );
    assert!(tools.workspace_action(&call, &host_context).is_err());
    assert!(tools.workspace_action(&host_call, &host_context).is_err());
    let (second_call, second) = request("run-2", CodeWorkspaceTarget::Isolated);
    sessions
        .begin_run(&second, &terminal_actor(), RunControl::default())
        .unwrap();
    let second_action = tools
        .workspace_action(&second_call, &second)
        .unwrap()
        .unwrap();
    assert!(!second_action.root().unwrap().join("helper.txt").exists());
    control.cancel();
    assert!(action.validate(&context).is_err());
    sessions.cancel_run("run-1");
    sessions
        .begin_run(&context, &terminal_actor(), RunControl::default())
        .unwrap();
    assert!(action.validate(&context).is_err());
    drop(action);
    assert!(!root.exists());
    assert!(second_action.root().unwrap().is_dir());
}

#[tokio::test]
async fn workspace_approval_cannot_outlive_its_run() {
    struct ExpireRun(Arc<ProcessSessions>);
    #[async_trait]
    impl ApprovalProvider for ExpireRun {
        async fn request_approval(
            &self,
            request: &EffectRequest,
            hash: &str,
            decision: &colossus_contracts::PolicyDecision,
            command: Option<&colossus_contracts::CommandApprovalContext>,
        ) -> Result<Option<colossus_contracts::ApprovalProof>, colossus_ports::PolicyError>
        {
            // Finish the registration independently of its cooperative stop
            // signal. The approved permit reaches the adapter's live owner check.
            self.0
                .finish_run(request.context.run_id.as_deref().unwrap())
                .await;
            colossus_policy::AllowApproval {
                approved_by: "operator".into(),
            }
            .request_approval(request, hash, decision, command)
            .await
        }
    }
    let project = crate::test_support::private_tempdir();
    let mut config = RuntimeConfig::offline_template(project.path().join("journal"));
    config.use_ephemeral_storage();
    let runtime = Runtime::open_with_options(
        &config,
        Arc::new(DenyApproval),
        None,
        RuntimeOpenOptions::for_workspace(project.path()).unwrap(),
    )
    .unwrap();
    let mut tools = crate::test_support::gateway_tool_executor(&runtime, &runtime.workspace);
    let journal: Arc<dyn EventJournal> =
        Arc::new(colossus_testkit::InMemoryEventJournal::default());
    tools.gateway = Arc::new(EffectGateway::new(
        Arc::clone(&journal),
        Arc::new(
            BuiltInPolicy::offline_default()
                .with_action("filesystem.read", DecisionOutcome::RequireApproval)
                .with_sandbox(&runtime.sandbox_backend, "test", false)
                .with_filesystem_read_root(runtime.workspace.display().to_string()),
        ),
        Arc::new(ExpireRun(Arc::clone(&runtime.process_sessions))),
        SafetyKernel::new(["filesystem.read".into()]),
        [5; 32],
    ));
    let (call, context) = request("run-awaiting-approval", CodeWorkspaceTarget::Isolated);
    runtime
        .process_sessions
        .begin_run(&context, &terminal_actor(), RunControl::default())
        .unwrap();
    let workspace = tools.workspace_action(&call, &context).unwrap().unwrap();
    fs::write(workspace.root().unwrap().join("helper.txt"), b"private").unwrap();
    let error = tools.execute(call, context).await.unwrap_err();
    assert!(matches!(error, ToolError::Denied(_)), "{error}");
    let events = journal.read_global(1, 64).unwrap();
    let position = |name: &str| {
        events
            .iter()
            .position(|event| event.event_type == name)
            .unwrap()
    };
    assert!(position("approval.granted.v1") < position("effect.started.v1"));
    let terminal = events.last().unwrap();
    assert_eq!(terminal.event_type, "effect.failed.v1");
    let payload = journal.decrypt_payload(terminal).unwrap();
    assert_eq!(payload["recoverable"], false);
    assert_eq!(
        payload["code_hash"],
        hex::encode(Sha256::digest(b"authority_revoked_before_execution"))
    );
    let store = Arc::new(colossus_testkit::InMemoryProjectionStore::default());
    ProjectionWorker::new(
        journal,
        store.clone(),
        vec![Arc::new(colossus_projection::EffectRecoveryProjection)],
    )
    .unwrap()
    .drain(64, 64)
    .unwrap();
    assert!(
        colossus_projection::pending_effects(store.as_ref(), 8)
            .unwrap()
            .is_empty()
    );
}

#[cfg(unix)]
#[test]
fn replaced_run_workspace_is_never_recursively_removed() {
    let project = crate::test_support::private_tempdir();
    let lease = workspace_lease::WorkspaceOwnershipLease::acquire_at(
        project.path(),
        &project.path().join("leases"),
    )
    .unwrap();
    let scratch = RunDirectory::create(&lease.identity()).unwrap();
    let path = scratch.root.path().to_path_buf();
    let moved = path.with_extension("moved");
    fs::rename(&path, &moved).unwrap();
    fs::create_dir(&path).unwrap();
    fs::write(path.join("keep"), b"unrelated").unwrap();
    assert!(scratch.revalidate().is_err());
    drop(scratch);
    assert_eq!(fs::read(path.join("keep")).unwrap(), b"unrelated");
    fs::remove_file(path.join("keep")).unwrap();
    fs::remove_dir(path).unwrap();
    fs::remove_dir(moved).unwrap();
}
