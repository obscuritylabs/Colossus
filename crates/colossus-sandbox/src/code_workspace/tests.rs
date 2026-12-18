use super::*;
use colossus_contracts::CodeCellLineage;
use colossus_policy::{effect_request, system_actor};
use std::os::unix::fs::{PermissionsExt as _, symlink};

fn workspace_request(action: &str, path: &Path) -> EffectRequest {
    let mut request = effect_request(
        system_actor("workspace-test"),
        action,
        path.display().to_string(),
        json!({}),
    );
    request.context.code_workspace = Some(CodeWorkspaceTarget::Isolated);
    request.context.run_id = Some("run".into());
    request.context.session_id = Some("session".into());
    request.context.code_cell = Some(CodeCellLineage {
        cell_id: "cell".into(),
        outer_call_id: "parent".into(),
        ordinal: 1,
        child_tool: action.into(),
    });
    request
}

#[tokio::test]
async fn process_permit_retains_only_granted_executables_and_the_bound_run_directory() {
    let project = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(scratch.path()).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    let bound = ConfinedRoot::bind(&root).unwrap();
    let shell = fs::canonicalize("/bin/sh").unwrap();
    let request = workspace_request("shell.run", &shell);
    let spec: ProcessSpec = serde_json::from_value(json!({"cwd":root})).unwrap();
    let grant = |mode: &str, path: &Path| FilesystemGrant {
        root: path.display().to_string(),
        mode: mode.into(),
    };
    let mut policy = PolicyObligations {
        sandbox_backend: "native".into(),
        network_destinations: vec!["https://provider.example".into()],
        filesystem: vec![
            grant("write", &root),
            grant("write", project.path()),
            grant("read", Path::new("/")),
            grant("execute", &shell),
        ],
        ..PolicyObligations::default()
    };
    assert!(restrict_process(&request, &spec, &mut policy).is_err());
    with_code_workspace(bound, fs::canonicalize(project.path()).unwrap(), async {
        let mut absent_write = policy.clone();
        absent_write.filesystem.retain(|g| g.mode != "write");
        assert!(restrict_process(&request, &spec, &mut absent_write).is_err());
        for backend in ["external", "broker", "danger_full_access", "oci"] {
            let mut unavailable = policy.clone();
            unavailable.sandbox_backend = backend.into();
            assert!(restrict_process(&request, &spec, &mut unavailable).is_err());
        }
        let mut networked = request.clone();
        networked.context.code_workspace_network = true;
        let mut explicit = policy.clone();
        restrict_process(&networked, &spec, &mut explicit).unwrap();
        assert_eq!(explicit.network_destinations, policy.network_destinations);
        assert!(
            restrict_process(&request, &spec, &mut policy)
                .unwrap()
                .is_some()
        );
        assert_eq!(
            policy.filesystem,
            [grant("execute", &shell), grant("write", &root)]
        );
        assert!(!policy.allow_sandbox_downgrade);
        assert!(policy.network_destinations.is_empty());
    })
    .await;
}

#[test]
fn workspace_file_operations_leave_sibling_files_and_link_targets_untouched() {
    let project = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(project.path()).unwrap().join("run");
    fs::create_dir(&root).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    let bound = ConfinedRoot::bind(&root).unwrap();
    let protected = ProtectedFilesystem::default().snapshot().unwrap();
    let project_file = project.path().join("input");
    fs::write(&project_file, "project bytes").unwrap();
    fs::hard_link(&project_file, root.join("alias")).unwrap();
    symlink(project.path(), root.join("sibling")).unwrap();
    for target in [
        project_file.clone(),
        root.join("alias"),
        root.join("alias/new-file"),
        root.join("sibling/input"),
        root.join("sibling/new-dir/input"),
    ] {
        let mut request = workspace_request("filesystem.write", &target);
        request.content = json!({"text":"new", "mode":"overwrite"});
        assert!(file_effect(&bound, &target, &request, 8192, &protected).is_err());
    }
    assert_eq!(fs::read_to_string(project_file).unwrap(), "project bytes");
    assert!(!project.path().join("new-dir").exists());
    let target = root.join("new-dir/sub/record.txt");
    let mut request = workspace_request("filesystem.write", &target);
    request.content = json!({"text":"new", "mode":"invalid"});
    assert!(file_effect(&bound, &target, &request, 8192, &protected).is_err());
    assert!(!root.join("new-dir").exists());
    request.content["mode"] = json!("create");
    file_effect(&bound, &target, &request, 8192, &protected).unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"new");
    let permissions = fs::metadata(target.parent().unwrap())
        .unwrap()
        .permissions();
    assert_eq!(permissions.mode() & 0o077, 0);
    assert!(file_effect(&bound, &target, &request, 8192, &protected).is_err());
}

#[tokio::test]
async fn foreground_workspace_requires_a_terminal_helper_receipt() {
    use crate::helper::SandboxJobResult;
    use colossus_contracts::{Actor, ActorType, DecisionOutcome};
    use colossus_policy::{BuiltInPolicy, DenyApproval, EffectGateway, GatewayError, SafetyKernel};
    use colossus_ports::EventJournal as _;
    use colossus_testkit::InMemoryEventJournal;

    let fixture = tempfile::tempdir().unwrap();
    let fixture_root = fs::canonicalize(fixture.path()).unwrap();
    let project = fixture_root.join("project");
    fs::create_dir(&project).unwrap();
    let root = fixture_root.join(format!(".colossus-code-{}", Uuid::now_v7()));
    fs::create_dir(&root).unwrap();
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    let workspace = ConfinedRoot::bind(&root).unwrap();
    let shell = fs::canonicalize("/bin/sh").unwrap();
    let action = "shell.run";
    let process: ProcessSpec =
        serde_json::from_value(json!({"cwd": root, "args": ["-c", "exit 7"]})).unwrap();
    let policy = BuiltInPolicy::offline_default()
        .with_sandbox("native", "workspace-receipt-test", false)
        .with_action(action, DecisionOutcome::Allow)
        .with_filesystem_root(project.display().to_string(), "write")
        .with_filesystem_root(shell.display().to_string(), "execute")
        .with_post_effect(true);
    let journal = Arc::new(InMemoryEventJournal::default());
    let gateway = EffectGateway::new(
        journal.clone(),
        Arc::new(policy),
        Arc::new(DenyApproval),
        SafetyKernel::new([action.into()]),
        [71; 32],
    );
    let confirmed_failure = SandboxJobResult {
        backend: "native".into(),
        exit_code: Some(7),
        success: false,
        timed_out: false,
        stopped: false,
        resource_limit_exceeded: None,
        output_truncated: false,
        stdout_base64: BASE64.encode("before exit"),
        stderr_base64: BASE64.encode("child failed"),
        observed_origins: Vec::new(),
    };
    let receipt = serde_json::to_string(&confirmed_failure).unwrap();
    for (case, stdout, helper_exit, has_receipt) in [
        ("missing-receipt", "", 0, false),
        ("malformed-receipt", "{", 0, false),
        ("helper-exited", "", 9, false),
        ("child-exited", receipt.as_str(), 0, true),
    ] {
        let helper = fixture_root.join(case);
        // Consume the signed job before exiting. Only the foreground batch job
        // carrying an isolated workspace can produce the launch marker.
        let script = format!(
            r#"#!/bin/sh
[ "$1" = __sandbox-helper ] || exit 97
IFS= read -r job || :
case "$job" in
  *'"workspace_identity":'*'"schema_version":2,'*) ;;
  *) exit 98 ;;
esac
printf '%s' launched > "$0.started"
printf '%s' '{stdout}'
exit {helper_exit}
"#
        );
        fs::write(&helper, script).unwrap();
        fs::set_permissions(&helper, fs::Permissions::from_mode(0o700)).unwrap();
        let executor = SandboxProcessExecutor::new(
            SandboxExecutorConfig {
                helper_executable: helper.clone(),
                oci_runtime: None,
                oci_image: None,
                oci_proxy_image: None,
            },
            [72; 32],
        );
        let mut request = workspace_request(action, &shell);
        request.actor = Actor {
            actor_type: ActorType::Model,
            id: "workspace-receipt-model".into(),
        };
        request.capabilities = vec![action.into()];
        request.content = serde_json::to_value(&process).unwrap();
        let stream = format!("effect:{}", request.request_id);
        let result = tokio::time::timeout(
            Duration::from_secs(10),
            with_code_workspace(
                workspace.clone(),
                project.clone(),
                gateway.execute(request, &executor),
            ),
        )
        .await
        .expect("workspace helper must settle before the test deadline");
        let marker = fs::read_to_string(helper.with_extension("started"));
        assert!(
            marker.as_deref().is_ok_and(|value| value == "launched"),
            "{case} must exercise the foreground helper: marker {marker:?}, effect {result:?}"
        );
        let events = journal.read_stream(&stream).unwrap();
        if has_receipt {
            let released = result.expect("a confirmed child failure is a known result");
            let observed: SandboxJobResult = serde_json::from_slice(&released.bytes).unwrap();
            assert_eq!(observed, confirmed_failure);
            assert_eq!(events.last().unwrap().event_type, "effect.completed.v1");
        } else {
            assert!(
                matches!(result, Err(GatewayError::OutcomeUnknown(_))),
                "{case}: {result:?}"
            );
            assert_eq!(
                events.last().unwrap().event_type,
                "effect.outcome_unknown.v1"
            );
        }
    }
}
