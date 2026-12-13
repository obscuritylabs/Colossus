use super::*;
use colossus_contracts::CodeCellLineage;
use std::os::unix::fs::PermissionsExt as _;

#[tokio::test]
async fn scratch_grant_requires_matching_live_placement_action_and_project_authority() {
    let project = tempfile::tempdir().unwrap();
    let scratch = tempfile::Builder::new()
        .prefix(&format!(".colossus-code-{}", Uuid::now_v7()))
        .rand_bytes(0)
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir()
        .unwrap();
    let project = fs::canonicalize(project.path()).unwrap();
    let root = fs::canonicalize(scratch.path()).unwrap();
    let mut request = effect_request(
        Actor {
            actor_type: ActorType::Model,
            id: "child".into(),
        },
        "filesystem.write",
        root.join("report").to_str().unwrap(),
        json!({"text":"ok"}),
    );
    request.context.run_id = Some("run".into());
    request.context.session_id = Some("session".into());
    request.context.code_workspace = Some(CodeWorkspaceTarget::Isolated);
    request.context.code_cell = Some(CodeCellLineage {
        cell_id: "cell".into(),
        outer_call_id: "outer".into(),
        ordinal: 1,
        child_tool: "filesystem.write".into(),
    });
    let original = PolicyObligations {
        sandbox_backend: "native".into(),
        filesystem: vec![FilesystemGrant {
            root: project.to_str().unwrap().into(),
            mode: "write".into(),
        }],
        ..PolicyObligations::default()
    };
    let grants = |request: &EffectRequest, mut policy: PolicyObligations| {
        grant_run_scratch(request, &mut policy);
        policy.filesystem
    };
    assert_eq!(grants(&request, original.clone()), original.filesystem);
    with_code_workspace(ConfinedRoot::bind(&root).unwrap(), project.clone(), async {
        assert_eq!(opa_input(&request)["code_workspace"]["root"], json!(root));
        assert_eq!(
            grants(&request, original.clone()).last().unwrap().root,
            root.to_str().unwrap()
        );
        let mut read_only = original.clone();
        read_only.filesystem[0].mode = "read".into();
        assert_eq!(grants(&request, read_only.clone()), read_only.filesystem);
        let mut wrong = request.clone();
        wrong.resource = project.join("other").display().to_string();
        assert_eq!(grants(&wrong, original.clone()), original.filesystem);
        assert!(opa_input(&wrong).get("code_workspace").is_none());
        let restored = serde_json::from_value(serde_json::to_value(&request).unwrap()).unwrap();
        assert_eq!(grants(&restored, original.clone()), original.filesystem);
        assert!(opa_input(&restored).get("code_workspace").is_none());

        let mut nested = request.clone();
        nested.resource = root.join("src/missing/report").display().to_string();
        let mut granted = original.clone();
        grant_run_scratch(&nested, &mut granted);
        let validate = crate::kernel::validate_filesystem_containment;
        validate(&nested, &granted).unwrap();
        assert!(!root.join("src").exists());
        assert!(validate(&nested, &original).is_err());
        nested.context.code_workspace = None;
        assert!(validate(&nested, &granted).is_err());
        nested.context.code_workspace = Some(CodeWorkspaceTarget::Host);
        assert!(validate(&nested, &granted).is_err());
        nested.context.code_workspace = Some(CodeWorkspaceTarget::Isolated);
        nested.resource = project.join("src/missing/report").display().to_string();
        assert!(validate(&nested, &granted).is_err());
        nested.resource = root.join("src/../missing/report").display().to_string();
        assert!(validate(&nested, &granted).is_err());
        std::os::unix::fs::symlink(&project, root.join("sibling")).unwrap();
        nested.resource = root.join("sibling/missing/report").display().to_string();
        assert!(validate(&nested, &granted).is_err());
    })
    .await;
}
