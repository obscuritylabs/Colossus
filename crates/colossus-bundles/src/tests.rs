use super::*;
use crate::service::bundle_artifact_path;
use tempfile::TempDir;

fn fixture() -> (TempDir, BundleService, [u8; 32], String, String) {
    let root = TempDir::new().expect("temp");
    let seed = [7; 32];
    let info = bundle_signing_key_info(seed);
    let trust = BTreeMap::from([(
        "colossus".into(),
        BTreeMap::from([(info.key_id.clone(), info.public_key)]),
    )]);
    (
        root,
        BundleService::new(trust),
        seed,
        info.key_id,
        "colossus".into(),
    )
}

#[test]
fn signed_bundle_round_trip_rejects_tampering() {
    let (root, service, seed, key_id, publisher) = fixture();
    let staged = root.path().join("staged");
    let artifact = staged.join(bundle_artifact_path(
        current_release_target().expect("target"),
    ));
    fs::create_dir_all(artifact.parent().expect("parent")).expect("dirs");
    fs::write(&artifact, b"release").expect("artifact");
    let destination = root.path().join("bundle");
    let built = service
        .build(
            &staged,
            &destination,
            "colossus",
            "1.0.0",
            &publisher,
            "2026-01-01T00:00:00Z",
            None,
            seed,
        )
        .expect("build");
    assert_eq!(built.signing_key_id, key_id);
    assert_eq!(
        service.verify(&destination).expect("verify"),
        built.verification
    );
    fs::write(destination.join(&built.verification.name), b"undeclared").expect("tamper");
    assert!(service.verify(&destination).is_err());
}

#[test]
fn verifies_a_bundle_signed_by_dalek_2() {
    // BundleService::build in 0.13.1 signed this payload with the fixture's [7; 32] seed.
    const MANIFEST: &[u8] = include_bytes!("../tests/fixtures/dalek-2-manifest.json");
    let (root, service, _, key_id, _) = fixture();
    let artifact = root
        .path()
        .join("artifacts/x86_64-unknown-linux-musl/colossus");
    fs::create_dir_all(artifact.parent().unwrap()).unwrap();
    fs::write(artifact, b"release").unwrap();
    let manifest_path = root.path().join(BUNDLE_MANIFEST);
    fs::write(&manifest_path, MANIFEST).unwrap();
    let verified = service
        .verify(root.path())
        .expect("historical signed bundle");
    assert_eq!(verified.trust_key_id, key_id);

    let mut changed: BundleManifest = serde_json::from_slice(MANIFEST).unwrap();
    changed.version = "0.13.2".into();
    fs::write(manifest_path, serde_json::to_vec(&changed).unwrap()).unwrap();
    assert!(
        matches!(service.verify(root.path()), Err(BundleError::Invalid(message)) if message == "signature verification failed")
    );
}

#[test]
fn untrusted_signer_is_rejected() {
    let root = TempDir::new().expect("temp");
    let staged = root.path().join("staged");
    let artifact = staged.join(bundle_artifact_path(
        current_release_target().expect("target"),
    ));
    fs::create_dir_all(artifact.parent().expect("parent")).expect("dirs");
    fs::write(artifact, b"release").expect("artifact");
    assert!(
        BundleService::new(BTreeMap::new())
            .build(
                &staged,
                &root.path().join("bundle"),
                "colossus",
                "1.0.0",
                "colossus",
                "2026-01-01T00:00:00Z",
                None,
                [8; 32],
            )
            .is_err()
    );
}
