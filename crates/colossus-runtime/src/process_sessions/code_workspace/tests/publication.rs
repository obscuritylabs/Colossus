use super::*;
use colossus_ports::CodeWorkspaceOwner as _;

struct Editor {
    save_during_approval: AtomicBool,
}

#[async_trait]
impl ApprovalProvider for Editor {
    async fn request_approval(
        &self,
        request: &EffectRequest,
        hash: &str,
        decision: &colossus_contracts::PolicyDecision,
        command: Option<&colossus_contracts::CommandApprovalContext>,
    ) -> Result<Option<colossus_contracts::ApprovalProof>, colossus_ports::PolicyError> {
        if request.context.code_workspace.is_none()
            && self.save_during_approval.swap(false, Ordering::AcqRel)
        {
            assert_eq!(request.action, "filesystem.write");
            assert_eq!(request.content["mode"], "overwrite");
            assert!(request.content["base_version"].is_string());
            assert_eq!(
                decision.reason,
                "Replace project file \"src/nested test/café/input.bin\" (3 bytes)."
            );
            fs::write(&request.resource, b"editor").unwrap();
        }
        colossus_policy::AllowApproval {
            approved_by: "operator".into(),
        }
        .request_approval(request, hash, decision, command)
        .await
    }
}

fn transfer(
    path: &str,
    ordinal: u32,
    scratch: bool,
    mode: Option<&str>,
) -> (ToolCall, ExecutionContext) {
    let (mut call, mut context) = request("publication", CodeWorkspaceTarget::Isolated);
    if !scratch {
        context.code_workspace = None;
        call.call_id = Uuid::now_v7().to_string();
        context.causation_id = Some(call.call_id.clone());
    }
    call.arguments = json!({"path": path});
    if let Some(mode) = mode {
        call.name = "filesystem.write".into();
        call.arguments["mode"] = json!(mode);
    }
    let child = context.code_cell.as_mut().unwrap();
    child.child_tool = call.name.clone();
    child.ordinal = ordinal;
    (call, context)
}

fn assert_conflict(result: Result<(), ToolError>) {
    let error = result.unwrap_err();
    assert!(
        matches!(&error, ToolError::Failed(reason) if reason == "workspace publication conflict"),
        "{error}"
    );
}

#[tokio::test]
async fn nested_import_and_checked_publication_use_confirmed_run_versions() {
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
    let path = "src/nested test/café/input.bin";
    let target = runtime.workspace.join(path);
    fs::create_dir_all(target.parent().unwrap()).unwrap();
    fs::write(&target, [0, 255, 17]).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&target, fs::Permissions::from_mode(0o751)).unwrap();
    }
    let mut tools = crate::test_support::gateway_tool_executor(&runtime, &runtime.workspace);
    let editor = Arc::new(Editor {
        save_during_approval: AtomicBool::new(false),
    });
    let policy = BuiltInPolicy::offline_default()
        .with_sandbox(&runtime.sandbox_backend, "test", false)
        .with_action("filesystem.read", DecisionOutcome::Allow)
        .with_action("filesystem.write", DecisionOutcome::RequireApproval)
        .with_post_effect(true)
        .with_filesystem_root(runtime.workspace.display().to_string(), "write");
    tools.gateway = Arc::new(EffectGateway::new(
        Arc::new(colossus_testkit::InMemoryEventJournal::default()),
        Arc::new(policy),
        editor.clone(),
        SafetyKernel::new(["filesystem.read".into(), "filesystem.write".into()]),
        [9; 32],
    ));
    let tools = Arc::new(tools);
    let files = crate::gateway_tool_dispatch::WorkspaceFiles::new(tools.clone(), || true);
    let (_, owner) = transfer(path, 1, false, None);
    let start = || {
        runtime
            .process_sessions
            .begin_run(&owner, &terminal_actor(), RunControl::default())
            .unwrap();
    };
    start();
    let import = async |ordinal, scratch: &str, mode: &str| {
        let (call, context) = transfer(path, ordinal, false, None);
        let bytes = files.read(&call, context).await.unwrap();
        let (call, context) = transfer(scratch, ordinal + 1, true, Some(mode));
        files.write(&call, context, bytes).await
    };
    let edit = async |ordinal, mode: &str, bytes| {
        let (call, context) = transfer(path, ordinal, true, Some(mode));
        files.write(&call, context, bytes).await.unwrap();
    };
    let export = async |ordinal, scratch: &str, mode: &str| {
        let (call, context) = transfer(scratch, ordinal, true, None);
        let bytes = files.read(&call, context).await.unwrap();
        let (call, context) = transfer(path, ordinal + 1, false, Some(mode));
        files.write(&call, context, bytes).await
    };
    let (call, context) = transfer(path, 1, false, Some("overwrite"));
    assert_conflict(files.write(&call, context, vec![1]).await);
    import(2, path, "create").await.unwrap();
    let (call, context) = transfer(path, 4, true, None);
    assert_eq!(files.read(&call, context).await.unwrap(), [0, 255, 17]);
    edit(5, "overwrite", vec![1, 2, 3]).await;
    editor.save_during_approval.store(true, Ordering::Release);
    assert_conflict(export(6, path, "overwrite").await);
    assert_eq!(fs::read(&target).unwrap(), b"editor");

    // A project read followed by a failed scratch write is not a new baseline.
    assert!(import(8, path, "create").await.is_err());
    assert_conflict(export(10, path, "overwrite").await);
    assert_eq!(fs::read(&target).unwrap(), b"editor");

    // A comparison import cannot update the baseline for the edited copy.
    import(12, "comparison.bin", "create").await.unwrap();
    assert_conflict(export(14, path, "overwrite").await);
    assert_eq!(fs::read(&target).unwrap(), b"editor");
    import(16, path, "overwrite").await.unwrap();
    edit(18, "overwrite", vec![11]).await;
    export(19, path, "overwrite").await.unwrap();
    assert_conflict(export(21, "comparison.bin", "overwrite").await);
    assert_eq!(fs::read(&target).unwrap(), [11]);
    edit(23, "overwrite", vec![12]).await;
    export(24, path, "overwrite").await.unwrap();
    assert_eq!(fs::read(&target).unwrap(), [12]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(&target).unwrap().permissions().mode();
        assert_eq!(mode & 0o7777, 0o751);
    }

    // A different object carrying the exact same bytes still conflicts.
    fs::rename(&target, target.with_extension("old")).unwrap();
    fs::write(&target, [12]).unwrap();
    assert_conflict(export(26, path, "overwrite").await);
    assert_eq!(fs::read(&target).unwrap(), [12]);
    fs::remove_file(&target).unwrap();
    assert_conflict(export(28, path, "overwrite").await);
    assert_conflict(export(30, path, "create").await);
    assert!(!target.exists());

    // A new run may create a new output and revise it. Reusing the run ID
    // after settlement does not inherit the prior owner's replacement right.
    runtime.process_sessions.finish_run("publication").await;
    start();
    edit(1, "create", vec![15]).await;
    export(2, path, "overwrite").await.unwrap();
    edit(4, "overwrite", vec![16]).await;
    export(5, path, "overwrite").await.unwrap();
    runtime.process_sessions.finish_run("publication").await;
    start();
    edit(1, "create", vec![17]).await;
    assert_conflict(export(2, path, "overwrite").await);
    assert_eq!(fs::read(&target).unwrap(), [16]);
    runtime.process_sessions.finish_run("publication").await;
}
