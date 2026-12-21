use super::*;

#[test]
fn tree_digest_keeps_portable_framing_across_read_boundaries() {
    let temp = tempfile::tempdir().unwrap();
    let payload = vec![42_u8; 128 * 1024 + 7];
    fs::create_dir(temp.path().join("nested")).unwrap();
    fs::write(temp.path().join("nested/file"), &payload).unwrap();
    fs::write(temp.path().join("empty"), []).unwrap();
    let mut expected = Sha256::new();
    expected.update(b"empty\0");
    expected.update(Sha256::digest([]));
    expected.update(b"nested/file\0");
    expected.update(Sha256::digest(&payload));
    assert_eq!(
        hash_plugin_tree(temp.path()).unwrap(),
        (2, payload.len() as u64, hex::encode(expected.finalize()))
    );
    for size in [2, 4] {
        assert!(matches!(
            hash_exact_file(&b"abc"[..], size, &mut [0; 2], "size changed"),
            Err(StoreError::Verification(_))
        ));
    }
    let mut oversized = &payload[..];
    assert!(hash_exact_file(&mut oversized, 3, &mut [0; 64], "oversized").is_err());
    assert_eq!(oversized.len(), payload.len() - 4);
}

#[cfg(unix)]
#[test]
fn packaging_preserves_executable_mode_from_the_opened_file() {
    use std::os::unix::fs::PermissionsExt as _;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("source");
    let dest = temp.path().join("extracted");
    crate::tests::write_plugin(&root);
    let executable = root.join("helper");
    fs::write(&executable, b"fixture").unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o750)).unwrap();
    let artifact = build_plugin_artifact(&root).unwrap();
    extract_plugin_artifact(&artifact, &dest).unwrap();
    for (file, mode) in [("helper", 0o755), ("plugin.json", 0o644)] {
        let metadata = fs::metadata(dest.join(file)).unwrap();
        assert_eq!(metadata.permissions().mode() & 0o777, mode);
    }
    assert_eq!(fs::read(dest.join("helper")).unwrap(), b"fixture");
}

#[cfg(unix)]
#[test]
fn bound_reads_reject_replaced_roots_ancestors_links_and_special_files() {
    use std::os::unix::fs::symlink;
    let temporary = tempfile::tempdir().expect("temporary");
    let root = temporary.path().join("plugin");
    let outside = temporary.path().join("outside");
    fs::create_dir_all(root.join("resources")).expect("resources");
    fs::create_dir(&outside).expect("outside");
    fs::write(outside.join("secret"), "must never be returned").expect("secret");
    let reader = ReadRoot::bind(&root).expect("root binding");
    fs::rename(root.join("resources"), root.join("original")).expect("move ancestor");
    symlink(&outside, root.join("resources")).expect("ancestor symlink");
    assert!(reader.read(Path::new("resources/secret"), 1024).is_err());
    symlink(outside.join("secret"), root.join("leaf")).expect("leaf symlink");
    assert!(reader.read(Path::new("leaf"), 1024).is_err());
    assert!(reader.entries(Path::new("")).is_err());
    assert!(reader.read(Path::new("original"), 1024).is_err());
    for path in ["../outside/secret", "/etc/passwd", "resources/../leaf"] {
        assert!(reader.read(Path::new(path), 1024).is_err());
    }
    fs::rename(&root, temporary.path().join("retained")).expect("move original root");
    fs::create_dir(&root).expect("replacement root");
    fs::write(root.join("replacement"), "different tree").expect("replacement content");
    assert!(reader.read(Path::new("replacement"), 1024).is_err());
    assert!(reader.entries(Path::new("")).is_err());
}

#[test]
fn bounded_reads_use_opened_file_size_and_preserve_source_permissions() {
    let temporary = tempfile::tempdir().expect("temporary");
    fs::write(temporary.path().join("small"), "1234").expect("source");
    let before = fs::metadata(temporary.path())
        .expect("metadata")
        .permissions();
    let reader = ReadRoot::bind(temporary.path()).expect("read-only root");
    assert_eq!(
        reader.read(Path::new("small"), 4).expect("exact bound"),
        b"1234"
    );
    assert!(reader.read(Path::new("small"), 3).is_err());
    assert_eq!(
        before,
        fs::metadata(temporary.path())
            .expect("metadata")
            .permissions()
    );
}
