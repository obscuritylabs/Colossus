//! Codex account-command checks with an isolated Windows credential home.

#![cfg(windows)]

#[path = "support/process.rs"]
mod process_support;

use colossus_windows_native::{BoundPath, create_private_directory, create_private_file};
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn run_codex(root: &Path, home: &Path, action: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_colossus"));
    let _isolated_home = process_support::isolate_user_home(&mut command, root);
    command
        .current_dir(root)
        .env("CODEX_HOME", home)
        .args(["--output", "json", "codex", "--codex-bin"])
        .arg(root.join("missing-codex.exe"))
        .args(action)
        .output()
        .expect("run isolated Codex account command")
}

fn grant_group_read(path: &Path) {
    let output = Command::new("icacls.exe")
        .arg(path)
        .args(["/grant", "*S-1-5-11:(R)"])
        .output()
        .expect("grant Authenticated Users read access on the test fixture");
    assert!(output.status.success(), "{output:?}");
}

#[test]
fn device_login_prepares_a_home_with_private_inheritance_before_spawn() {
    let root = process_support::tempdir().expect("test root");
    let home = root.path().join("new-codex-home");
    let output = run_codex(root.path(), &home, &["login", "--device-code"]);

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("failed to run the Codex CLI"), "{stderr}");
    let binding = BoundPath::open_directory(&home).expect("login created the directory");
    binding
        .validate_private_owner_dacl()
        .expect("created home is private");

    // A first-time Codex file can inherit its DACL from the directory.
    let auth = home.join("auth.json");
    fs::write(&auth, b"synthetic credential file").expect("simulate first file creation");
    BoundPath::open_file(&auth)
        .expect("open synthetic credential file")
        .validate_private_owner_dacl()
        .expect("inherited file DACL is private");
}

#[test]
fn login_refuses_a_shared_home_before_launching_the_official_cli() {
    let root = process_support::tempdir().expect("test root");
    let home = root.path().join("shared-codex-home");
    create_private_directory(&home).expect("test credential directory");
    grant_group_read(&home);

    let output = run_codex(root.path(), &home, &["login"]);

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Windows sign-in requires a private CODEX_HOME directory"),
        "{stderr}"
    );
    assert!(!stderr.contains("failed to run the Codex CLI"));
    assert!(!stderr.contains(home.to_string_lossy().as_ref()));
}

#[test]
fn status_rejects_group_readable_credentials_with_windows_guidance() {
    let root = process_support::tempdir().expect("test root");
    let home = root.path().join("codex-home");
    create_private_directory(&home).expect("test credential directory");
    let auth = home.join("auth.json");
    let fixture = b"synthetic credential contents";
    create_private_file(&auth, fixture).expect("test credential file");
    grant_group_read(&auth);

    let output = run_codex(root.path(), &home, &["status"]);

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("credential store is unsafe"), "{stderr}");
    assert!(stderr.contains("On Windows"), "{stderr}");
    assert!(stderr.contains("single-link auth.json"), "{stderr}");
    assert!(
        stderr.contains("colossus codex login --device-code"),
        "{stderr}"
    );
    assert!(!stderr.contains("Unix"));
    assert!(!stderr.contains("synthetic credential"));
    assert!(!stderr.contains(home.to_string_lossy().as_ref()));
    assert_eq!(
        fs::read(auth).expect("read synthetic credential file"),
        fixture
    );
}
