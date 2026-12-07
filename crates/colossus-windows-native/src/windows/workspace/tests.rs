use super::*;

#[test]
fn two_job_packages_can_use_and_retire_access_to_the_same_private_tree() {
    let temporary = tempfile::tempdir_in(crate::tests::native_test_root()).unwrap();
    let root = temporary.path().join("working");
    crate::create_private_directory(&root).unwrap();
    let staged = root.join("staged.txt");
    crate::create_private_file(&staged, b"input").unwrap();
    let produced = root.join("generated.txt");
    for revision in 0..2 {
        let mut nonce = [0; 16];
        getrandom::fill(&mut nonce).unwrap();
        let mut profile = ExclusiveAppContainerProfile::create_code_worker(nonce).unwrap();
        let mut access = WorkspacePackageAccess::open(
            BoundPath::open_stable_directory(&root).unwrap(),
            &profile.sid_string().unwrap(),
            32,
        )
        .expect("admit the new job package");
        assert!(
            BoundPath::open_directory(&root)
                .unwrap()
                .validate_private_owner_dacl()
                .is_err()
        );
        mandatory::validate_low_label(&BoundPath::open_file(&staged).unwrap().inner.file).unwrap();
        if revision == 0 {
            fs::write(&produced, b"output").unwrap();
        }
        access
            .close()
            .expect("retire the old package on existing and created files");
        for path in [&staged, &produced] {
            let retired = BoundPath::open_file(path).unwrap();
            retired.validate_private_owner_dacl().unwrap();
            assert!(mandatory::validate_low_label(&retired.inner.file).is_err());
        }
        BoundPath::open_directory(&root)
            .unwrap()
            .validate_private_owner_dacl()
            .unwrap();
        profile.close().unwrap();
    }
}

#[test]
fn multiply_linked_workspace_entries_are_rejected_before_their_permissions_change() {
    let temporary = tempfile::tempdir_in(crate::tests::native_test_root()).unwrap();
    let root = temporary.path().join("working");
    crate::create_private_directory(&root).unwrap();
    let source = root.join("one.txt");
    crate::create_private_file(&source, b"owned").unwrap();
    fs::hard_link(&source, root.join("two.txt")).unwrap();
    let mut nonce = [0; 16];
    getrandom::fill(&mut nonce).unwrap();
    let mut profile = ExclusiveAppContainerProfile::create_code_worker(nonce).unwrap();
    assert!(matches!(
        WorkspacePackageAccess::open(
            BoundPath::open_stable_directory(&root).unwrap(),
            &profile.sid_string().unwrap(),
            32
        ),
        Err(WindowsNativeError::UnsafePermissions)
    ));
    BoundPath::open_file(&source)
        .unwrap()
        .validate_private_owner_dacl()
        .unwrap();
    BoundPath::open_directory(&root)
        .unwrap()
        .validate_private_owner_dacl()
        .unwrap();
    profile.close().unwrap();
}
