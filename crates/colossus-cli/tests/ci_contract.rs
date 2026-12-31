//! Repository contracts for cost-bounded PR and pre-merge validation.

mod support;

#[cfg(windows)]
use std::path::PathBuf;
use std::{collections::BTreeSet, fs, path::Path, process::Command};
use support::{field, job, jobs, mapping, named_step, repository_root, strings, workflow};

fn script_command(path: &Path) -> Command {
    #[cfg(windows)]
    {
        let mut command = Command::new(git_bash());
        command.arg(path);
        command
    }
    #[cfg(not(windows))]
    {
        Command::new(path)
    }
}

#[cfg(windows)]
fn git_bash() -> PathBuf {
    let output = Command::new("git")
        .arg("--exec-path")
        .output()
        .expect("query Git executable path");
    assert!(output.status.success(), "query Git executable path");
    let exec_path = String::from_utf8(output.stdout).expect("Git executable path is UTF-8");
    for ancestor in Path::new(exec_path.trim()).ancestors() {
        let candidate = ancestor.join("bin").join("bash.exe");
        if candidate.is_file() {
            return candidate;
        }
    }
    panic!("Git for Windows Bash is required for shell-script contract tests");
}

#[test]
fn workflows_are_split_and_the_catch_all_is_removed() {
    let root = repository_root().join(".github/workflows");
    assert!(!root.join("ci.yml").exists());
    for name in [
        "pr.yml",
        "premerge.yml",
        "release.yml",
        "docs.yml",
        "docs-external-links.yml",
    ] {
        workflow(name);
    }
}

#[test]
fn actionlint_recognizes_provisioned_and_ubuntu_26_runners() {
    let path = repository_root().join(".github/actionlint.yaml");
    let source = fs::read_to_string(&path).expect("read actionlint configuration");
    let config: serde_json::Value =
        serde_saphyr::from_str(&source).expect("parse actionlint configuration");
    let labels = strings(
        field(
            mapping(
                field(
                    mapping(&config, "actionlint configuration"),
                    "self-hosted-runner",
                ),
                "custom runner configuration",
            ),
            "labels",
        ),
        "custom runner labels",
    );
    assert_eq!(
        labels,
        [
            "ubuntu-latest-m",
            "windows-latest-l",
            "ubuntu-26.04",
            "ubuntu-26.04-arm",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect()
    );
}

#[test]
fn main_cache_warmup_feeds_read_only_pr_and_macos_builds() {
    let warm = workflow("cache-warm.yml");
    let warm_root = mapping(&warm, "cache warm workflow");
    let triggers = mapping(field(warm_root, "on"), "cache warm triggers");
    assert_eq!(
        triggers.keys().map(String::as_str).collect::<BTreeSet<_>>(),
        ["push", "workflow_dispatch"].into_iter().collect()
    );
    let push = mapping(field(triggers, "push"), "cache warm push trigger");
    assert_eq!(
        strings(field(push, "branches"), "cache warm branches"),
        ["main".to_owned()].into_iter().collect()
    );
    assert!(
        strings(field(push, "paths"), "cache warm paths").contains(".github/workflows/release.yml")
    );

    let pr = workflow("pr.yml");
    let premerge = workflow("premerge.yml");
    let release = workflow("release.yml");
    for (warm_job, consumer_job, consumer_workflow, cache_step, shared_key, workspace, runner) in [
        (
            "linux-pr",
            "lint",
            &pr,
            "Restore main Rust dependency build cache",
            "pr-linux",
            ". -> target",
            "ubuntu-latest",
        ),
        (
            "linux-pr",
            "rust",
            &pr,
            "Restore main Rust dependency build cache",
            "pr-linux",
            ". -> target",
            "ubuntu-latest",
        ),
        (
            "macos-desktop-acceptance",
            "macos-desktop-acceptance",
            &premerge,
            "Restore main Desktop acceptance build cache",
            "macos-15-desktop-acceptance-v1",
            "apps/desktop/src-tauri -> target",
            "macos-15",
        ),
        (
            "macos-desktop-bundle",
            "macos-desktop-bundle",
            &premerge,
            "Restore main Desktop bundle build cache",
            "macos-15-desktop-bundle-recipe-v3",
            "apps/desktop/src-tauri -> target",
            "macos-15",
        ),
        (
            "macos-desktop-bundle",
            "desktop_macos_build",
            &release,
            "Restore main Desktop bundle build cache",
            "macos-15-desktop-bundle-recipe-v3",
            "apps/desktop/src-tauri -> target",
            "macos-15",
        ),
    ] {
        let warm_job = job(jobs(&warm), warm_job);
        let consumer_job = job(jobs(consumer_workflow), consumer_job);
        assert_eq!(field(warm_job, "runs-on").as_str(), Some(runner));
        assert_eq!(field(consumer_job, "runs-on").as_str(), Some(runner));
        let warm_cache_name = if runner == "ubuntu-latest" {
            "Save Linux PR dependency build cache"
        } else if shared_key == "macos-15-desktop-acceptance-v1" {
            "Save macOS Desktop acceptance build cache"
        } else {
            "Save macOS Desktop bundle build cache"
        };
        let warm_inputs = mapping(
            field(named_step(warm_job, warm_cache_name), "with"),
            "main cache inputs",
        );
        let consumer_inputs = mapping(
            field(named_step(consumer_job, cache_step), "with"),
            "consumer cache inputs",
        );
        for inputs in [warm_inputs, consumer_inputs] {
            assert_eq!(field(inputs, "shared-key").as_str(), Some(shared_key));
            if shared_key == "macos-15-desktop-bundle-recipe-v3" {
                assert!(
                    !inputs.contains_key("key"),
                    "rust-cache ignores key when shared-key is set; version the shared namespace"
                );
            } else {
                assert_eq!(field(inputs, "key").as_str(), Some("recipe-v1"));
            }
            assert_eq!(field(inputs, "workspaces").as_str(), Some(workspace));
            assert_eq!(field(inputs, "cache-targets").as_bool(), Some(true));
        }
        assert_eq!(field(consumer_inputs, "save-if").as_bool(), Some(false));
        if runner == "macos-15" {
            for cache_job in [warm_job, consumer_job] {
                assert!(
                    !mapping(field(cache_job, "env"), "macOS cache environment")
                        .contains_key("RUSTC_WRAPPER")
                );
            }
            for name in ["CARGO_INCREMENTAL", "CARGO_TARGET_DIR"] {
                assert_eq!(
                    field(mapping(field(warm_job, "env"), "warm environment"), name),
                    field(
                        mapping(field(consumer_job, "env"), "consumer environment"),
                        name
                    ),
                    "macOS cache environment must match the main warmer"
                );
            }
            let consumer_steps = serde_json::to_string(field(consumer_job, "steps"))
                .expect("serialize macOS build steps");
            assert!(
                !consumer_steps.contains("RUSTC_WRAPPER")
                    && !consumer_steps.contains("sccache-action"),
                "a compiler wrapper changes the warmer's cache environment hash"
            );
        }
    }

    let acceptance = job(jobs(&warm), "macos-desktop-acceptance");
    let steps = field(acceptance, "steps")
        .as_array()
        .expect("macOS acceptance warm steps");
    let step_index = |name| {
        steps
            .iter()
            .position(|step| step.get("name").and_then(|name| name.as_str()) == Some(name))
            .expect("required macOS acceptance warm step")
    };
    assert!(
        step_index("Prepare verified debug desktop executables")
            < step_index("Build Desktop native test dependencies")
    );

    let bundle = job(jobs(&warm), "macos-desktop-bundle");
    assert_eq!(
        field(
            named_step(bundle, "Build credential-free unsigned macOS bundle"),
            "run"
        )
        .as_str(),
        Some("./scripts/package-desktop-macos build"),
        "the warmer must compile the same final Tauri configuration as packaging"
    );
    let bundle_steps =
        serde_json::to_string(field(bundle, "steps")).expect("serialize macOS bundle cache steps");
    assert!(!bundle_steps.contains("npm run tauri:build"));
    assert!(!bundle_steps.contains("COLOSSUS_DESKTOP_SIGNING_IDENTITY"));

    for (workflow, names) in [
        (&pr, &["sdk", "desktop"][..]),
        (
            &premerge,
            &[
                "linux-rust-integration",
                "macos-native",
                "windows-runtime",
                "windows-desktop",
                "fuzz",
            ][..],
        ),
    ] {
        for name in names {
            let env = mapping(field(job(jobs(workflow), name), "env"), name);
            assert_eq!(
                field(env, "SCCACHE_GHA_RW_MODE").as_str(),
                Some("READ_ONLY"),
                "{name} must not spend the repository's cache upload rate limit"
            );
        }
    }
}

#[test]
fn compiler_cache_producers_and_consumers_pin_the_same_binary_version() {
    let directory = repository_root().join(".github/workflows");
    let mut cache_jobs = BTreeSet::new();
    for entry in fs::read_dir(directory).expect("read workflow directory") {
        let path = entry.expect("workflow entry").path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("yml") {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .expect("workflow filename");
        let definition = workflow(name);
        for (job_name, value) in jobs(&definition) {
            let job = mapping(value, "workflow job");
            let Some(steps) = job.get("steps").and_then(|steps| steps.as_array()) else {
                continue;
            };
            for step in steps {
                let Some(action) = step.get("uses").and_then(|action| action.as_str()) else {
                    continue;
                };
                if action.starts_with("mozilla-actions/sccache-action@") {
                    assert_eq!(
                        action,
                        "mozilla-actions/sccache-action@9e7fa8a12102821edf02ca5dbea1acd0f89a2696"
                    );
                    assert_eq!(
                        step.get("with")
                            .and_then(|inputs| inputs.get("version"))
                            .and_then(|version| version.as_str()),
                        Some("v0.19.0"),
                        "{name}:{job_name} must match the compiler cache writer's binary version"
                    );
                    cache_jobs.insert((name.to_owned(), job_name.to_owned()));
                }
            }
        }
    }
    assert!(cache_jobs.contains(&("sccache-warm.yml".to_owned(), "warm".to_owned())));
    assert!(cache_jobs.contains(&("premerge.yml".to_owned(), "windows-desktop".to_owned())));
}

#[test]
fn r2_compiler_cache_writes_only_from_protected_main_or_release_tags() {
    let warm = workflow("sccache-warm.yml");
    let root = mapping(&warm, "R2 warmer");
    let triggers = mapping(field(root, "on"), "R2 warm triggers");
    assert_eq!(
        triggers.keys().map(String::as_str).collect::<BTreeSet<_>>(),
        ["push", "workflow_dispatch"].into_iter().collect()
    );
    let push = mapping(field(triggers, "push"), "R2 cache warm push");
    assert_eq!(
        strings(field(push, "branches"), "R2 cache warm branches"),
        ["main".to_owned()].into_iter().collect()
    );
    let paths = strings(field(push, "paths"), "R2 cache warm paths");
    for required in [
        "Cargo.toml",
        "Cargo.lock",
        "**/Cargo.toml",
        "**/Cargo.lock",
        "rust-toolchain.toml",
        ".cargo/config.toml",
        ".github/workflows/sccache-warm.yml",
        ".github/workflows/pr.yml",
        ".github/workflows/premerge.yml",
        ".github/workflows/release.yml",
        ".github/workflows/publish-sdk.yml",
        "scripts/ci/configure-sccache-r2.sh",
    ] {
        assert!(
            paths.contains(required),
            "R2 warm-up must refresh after {required} changes"
        );
    }
    assert!(
        !paths.contains("**"),
        "cache warming must remain change selected"
    );
    let warm_job = job(jobs(&warm), "warm");
    assert!(
        field(warm_job, "if")
            .as_str()
            .is_some_and(|guard| guard.contains("github.ref == 'refs/heads/main'")
                && guard.contains("vars.SCCACHE_R2_ENABLED == 'true'"))
    );
    assert_eq!(
        field(
            mapping(field(warm_job, "environment"), "R2 write environment"),
            "name"
        )
        .as_str(),
        Some("sccache-r2-write")
    );
    let write_env = mapping(
        field(named_step(warm_job, "Configure R2 compiler cache"), "env"),
        "R2 write credentials",
    );
    assert_eq!(
        field(write_env, "R2_ACCESS_KEY_ID").as_str(),
        Some("${{ secrets.SCCACHE_R2_WRITE_ACCESS_KEY_ID }}")
    );
    assert_eq!(
        field(write_env, "R2_SECRET_ACCESS_KEY").as_str(),
        Some("${{ secrets.SCCACHE_R2_WRITE_SECRET_ACCESS_KEY }}")
    );

    let pr = workflow("pr.yml");
    let premerge = workflow("premerge.yml");
    for (workflow, names) in [
        (&pr, &["sdk", "desktop"][..]),
        (
            &premerge,
            &[
                "linux-rust-integration",
                "macos-native",
                "windows-runtime",
                "windows-desktop",
                "fuzz",
            ][..],
        ),
    ] {
        for name in names {
            let consumer = job(jobs(workflow), name);
            let step = named_step(consumer, "Configure read-only R2 compiler cache");
            assert_eq!(
                field(step, "run").as_str(),
                Some("./scripts/ci/configure-sccache-r2.sh read")
            );
            let env = mapping(field(step, "env"), "R2 read credentials");
            assert_eq!(
                field(env, "R2_ACCESS_KEY_ID").as_str(),
                Some("${{ secrets.SCCACHE_R2_READ_ACCESS_KEY_ID }}")
            );
            assert_eq!(
                field(env, "R2_SECRET_ACCESS_KEY").as_str(),
                Some("${{ secrets.SCCACHE_R2_READ_SECRET_ACCESS_KEY }}")
            );
        }
    }

    let release = workflow("release.yml");
    for name in ["artifacts", "sdk_release"] {
        let release_job = job(jobs(&release), name);
        let environment = mapping(field(release_job, "environment"), "release R2 environment");
        let environment_name = field(environment, "name")
            .as_str()
            .expect("conditional release R2 environment");
        assert!(environment_name.contains("needs.validate.outputs.publish_draft == 'true'"));
        assert!(environment_name.contains("vars.SCCACHE_R2_ENABLED == 'true'"));
        assert!(environment_name.contains("sccache-r2-write"));
        let write = named_step(
            release_job,
            "Configure R2 compiler cache for tagged release",
        );
        let condition = field(write, "if")
            .as_str()
            .expect("tagged release R2 condition");
        assert!(condition.contains("needs.validate.outputs.publish_draft == 'true'"));
        assert!(condition.contains("vars.SCCACHE_R2_ENABLED == 'true'"));
        assert_eq!(
            field(write, "run").as_str(),
            Some("./scripts/ci/configure-sccache-r2.sh write")
        );
        let env = mapping(field(write, "env"), "release R2 write credentials");
        assert_eq!(
            field(env, "R2_ACCESS_KEY_ID").as_str(),
            Some("${{ secrets.SCCACHE_R2_WRITE_ACCESS_KEY_ID }}")
        );
        assert_eq!(
            field(env, "R2_SECRET_ACCESS_KEY").as_str(),
            Some("${{ secrets.SCCACHE_R2_WRITE_SECRET_ACCESS_KEY }}")
        );
    }

    let publisher = workflow("publish-sdk.yml");
    let publish = job(jobs(&publisher), "publish");
    let read = named_step(publish, "Configure read-only R2 compiler cache");
    assert_eq!(
        field(read, "run").as_str(),
        Some("./scripts/ci/configure-sccache-r2.sh read")
    );
    let env = mapping(field(read, "env"), "SDK publication R2 read credentials");
    assert_eq!(
        field(env, "R2_ACCESS_KEY_ID").as_str(),
        Some("${{ secrets.SCCACHE_R2_READ_ACCESS_KEY_ID }}")
    );
}

#[test]
fn pr_workflow_selects_only_the_required_validation_tier() {
    let workflow = workflow("pr.yml");
    let root = mapping(&workflow, "PR workflow");
    let triggers = mapping(field(root, "on"), "PR triggers");
    assert_eq!(triggers.keys().collect::<Vec<_>>(), [&"pull_request"]);
    let pull_request = mapping(field(triggers, "pull_request"), "pull request trigger");
    assert_eq!(
        strings(field(pull_request, "types"), "PR event types"),
        [
            "edited",
            "opened",
            "ready_for_review",
            "reopened",
            "synchronize",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect()
    );

    let jobs = jobs(&workflow);
    assert_eq!(
        jobs.keys().map(String::as_str).collect::<BTreeSet<_>>(),
        [
            "classify",
            "dependency-policy",
            "desktop",
            "documentation",
            "format",
            "gate",
            "lint",
            "rust",
            "sdk",
        ]
        .into_iter()
        .collect()
    );
    assert_eq!(
        field(job(jobs, "rust"), "runs-on").as_str(),
        Some("ubuntu-latest")
    );
    for name in ["format", "lint", "rust"] {
        assert_eq!(
            field(job(jobs, name), "runs-on").as_str(),
            Some("ubuntu-latest")
        );
        assert_eq!(
            field(job(jobs, name), "if").as_str(),
            Some("needs.classify.outputs.rust_required == 'true'")
        );
        assert_eq!(field(job(jobs, name), "needs").as_str(), Some("classify"));
    }
    for (name, selector, runner) in [
        ("sdk", "sdk_required", "ubuntu-24.04"),
        ("desktop", "desktop_required", "ubuntu-latest"),
    ] {
        assert_eq!(field(job(jobs, name), "runs-on").as_str(), Some(runner));
        assert_eq!(
            field(job(jobs, name), "if").as_str(),
            Some(format!("needs.classify.outputs.{selector} == 'true'").as_str())
        );
        assert_eq!(field(job(jobs, name), "needs").as_str(), Some("classify"));
    }
    assert_eq!(
        field(job(jobs, "documentation"), "if").as_str(),
        Some("needs.classify.outputs.docs_required == 'true'")
    );
    assert_eq!(
        field(job(jobs, "gate"), "name").as_str(),
        Some("Colossus PR gate")
    );
    assert_eq!(field(job(jobs, "gate"), "if").as_str(), Some("always()"));
    let gate_needs = strings(field(job(jobs, "gate"), "needs"), "PR gate needs");
    for name in [
        "format",
        "lint",
        "rust",
        "sdk",
        "desktop",
        "documentation",
        "dependency-policy",
    ] {
        assert!(gate_needs.contains(name), "PR gate must require {name}");
    }
    let rust_source = serde_json::to_string(job(jobs, "rust")).expect("serialize Rust PR job");
    assert!(rust_source.contains("cargo test --locked --workspace --lib"));
    assert!(!rust_source.contains("install-apparmor.sh"));
    assert!(!rust_source.contains("cargo xtask check rust"));
    assert!(!rust_source.contains("cargo xtask check sdk"));
    assert!(!rust_source.contains("cargo xtask check desktop"));
    assert!(
        serde_json::to_string(job(jobs, "sdk"))
            .expect("serialize SDK PR job")
            .contains("cargo xtask check sdk")
    );
    let desktop_source =
        serde_json::to_string(job(jobs, "desktop")).expect("serialize Desktop PR job");
    assert!(desktop_source.contains("cargo xtask check sidecar"));
    assert!(desktop_source.contains("cargo xtask check desktop"));
    let gate_run = field(
        named_step(job(jobs, "gate"), "Require every selected PR validation"),
        "run",
    )
    .as_str()
    .expect("PR gate must run the base-revision selector");
    assert_eq!(gate_run.matches("sh \"$trusted_gate\"").count(), 3);
    assert!(gate_run.contains("\"$RUST_REQUIRED\" \"$FORMAT_RESULT\""));
    assert!(gate_run.contains("\"$RUST_REQUIRED\" \"$LINT_RESULT\""));
    assert!(gate_run.contains("\"$SDK_REQUIRED\" \"$SDK_RESULT\""));
    assert!(gate_run.contains("\"$DESKTOP_REQUIRED\" \"$DESKTOP_RESULT\""));

    let source = fs::read_to_string(repository_root().join(".github/workflows/pr.yml"))
        .expect("read PR workflow");
    for forbidden in ["macos-", "windows-", "ubuntu-24.04-arm", "merge_group"] {
        assert!(!source.contains(forbidden), "PR tier contains {forbidden}");
    }
    for required in [
        "cargo fmt --all -- --check",
        "cargo clippy --locked --workspace --all-targets -- -D warnings",
        "cargo test --locked --workspace --lib",
        "cargo xtask check sidecar",
        "cargo xtask check sdk --base \"$EVENT_BASE_SHA\"",
        "cargo xtask check desktop",
        "cargo xtask check dependencies",
        "ACTIONLINT_VERSION: 1.7.12",
        "ACTIONLINT_SHA256: 8aca8db96f1b94770f1b0d72b6dddcb1ebb8123cb3712530b08cc387b349a3d8",
        "sha256sum --check --strict",
        "--diff-filter=ACDMRTUXB",
        "ref: ${{ github.event.pull_request.base.sha }}",
        "path: .ci-trusted",
        ".ci-trusted/scripts/ci/classify-changes.sh",
        ".ci-trusted/scripts/ci/require-pr-results.sh",
        "rust_required=true",
        "docs_required=true",
        "dependency_required=true",
        "sdk_required: ${{ steps.changes.outputs.sdk_required }}",
        "desktop_required: ${{ steps.changes.outputs.desktop_required }}",
        "! grep -q '^sdk_required='",
        "! grep -q '^desktop_required='",
        "sdk_required=true",
        "desktop_required=true",
        "actions/setup-node@49933ea5288caeca8642d1e84afbd3f7d6820020 # v4.4.0",
        "actions/setup-python@a26af69be951a213d495a4c3e4e4022e16d87065 # v5.6.0",
        "actions/setup-go@40f1582b2485089dde7abd97c1529aa768e1baff # v5.6.0",
        "true:success",
    ] {
        assert!(source.contains(required), "PR tier is missing {required}");
    }
}

#[test]
fn rust_codegen_uses_an_exact_vendored_protoc_on_every_runner() {
    let workspace =
        fs::read_to_string(repository_root().join("Cargo.toml")).expect("read workspace manifest");
    assert!(
        workspace.contains("protoc-bin-vendored = \"=3.2.0\""),
        "the build-time protoc must remain exact and cross-platform"
    );

    let manifest =
        fs::read_to_string(repository_root().join("crates/colossus-api-proto/Cargo.toml"))
            .expect("read public API proto manifest");
    assert!(manifest.contains("protoc-bin-vendored.workspace = true"));

    let build = fs::read_to_string(repository_root().join("crates/colossus-api-proto/build.rs"))
        .expect("read public API proto build script");
    for required in [
        "protoc_bin_vendored::protoc_bin_path()",
        "prost_config.protoc_executable(protoc_path)",
        "compile_with_config(prost_config",
    ] {
        assert!(
            build.contains(required),
            "public API proto build is missing {required}"
        );
    }
}

#[test]
fn premerge_requires_an_authorized_label_and_representative_platforms() {
    let workflow = workflow("premerge.yml");
    let root = mapping(&workflow, "pre-merge workflow");
    let permissions = mapping(field(root, "permissions"), "pre-merge permissions");
    assert_eq!(
        field(permissions, "pull-requests").as_str(),
        Some("read"),
        "eligibility must be able to read the pull request without a broad write grant"
    );
    let pull_request = mapping(
        field(
            mapping(field(root, "on"), "pre-merge triggers"),
            "pull_request",
        ),
        "pre-merge pull request trigger",
    );
    assert_eq!(
        strings(field(pull_request, "types"), "pre-merge event types"),
        ["labeled", "synchronize"]
            .into_iter()
            .map(str::to_owned)
            .collect()
    );

    let jobs = jobs(&workflow);
    assert_eq!(
        field(job(jobs, "linux-rust-integration"), "runs-on").as_str(),
        Some("ubuntu-24.04")
    );
    assert_eq!(
        field(
            named_step(
                job(jobs, "linux-rust-integration"),
                "Run complete Rust validation"
            ),
            "run"
        )
        .as_str(),
        Some("cargo xtask check rust")
    );
    assert_eq!(
        field(job(jobs, "macos-native"), "runs-on").as_str(),
        Some("macos-15")
    );
    assert_eq!(
        field(job(jobs, "macos-desktop-acceptance"), "runs-on").as_str(),
        Some("macos-15")
    );
    assert_eq!(
        field(job(jobs, "macos-desktop-acceptance"), "timeout-minutes").as_u64(),
        Some(90),
        "macOS Desktop acceptance must allow native and browser tests to finish"
    );
    assert_eq!(
        field(job(jobs, "macos-desktop-bundle"), "runs-on").as_str(),
        Some("macos-15")
    );
    assert_eq!(
        field(job(jobs, "macos-desktop-bundle"), "timeout-minutes").as_u64(),
        Some(120),
        "macOS packaging includes the Chromium build and installed browser test"
    );
    assert_eq!(
        field(job(jobs, "windows-runtime"), "runs-on").as_str(),
        Some("windows-2025")
    );
    assert_eq!(
        field(job(jobs, "windows-runtime"), "timeout-minutes").as_u64(),
        Some(75),
        "Windows runtime acceptance must allow cold standard-runner compilation"
    );
    assert_eq!(
        field(job(jobs, "windows-desktop"), "runs-on").as_str(),
        Some("windows-2025")
    );
    assert_eq!(
        field(job(jobs, "windows-desktop"), "timeout-minutes").as_u64(),
        Some(120),
        "Windows Desktop acceptance must allow cold native builds and browser acceptance"
    );
    assert_eq!(
        field(job(jobs, "gate"), "name").as_str(),
        Some("Colossus pre-merge gate")
    );
    assert_eq!(
        field(job(jobs, "gate"), "if").as_str(),
        Some("always()"),
        "the required gate must fail closed on synchronize and non-ci:full label events"
    );
    let gate_needs = strings(field(job(jobs, "gate"), "needs"), "pre-merge gate needs");
    assert!(gate_needs.contains("vscode-sdk"));
    assert!(gate_needs.contains("vscode-native"));
    let bindings = job(jobs, "vscode-sdk");
    assert_eq!(field(bindings, "runs-on").as_str(), Some("ubuntu-24.04"));
    assert_eq!(field(bindings, "needs").as_str(), Some("eligibility"));
    let bindings_source = serde_json::to_string(bindings).expect("serialize VSIX SDK generation");
    for required in [
        "sdk/scripts/install-codegen-tools",
        "sdk/scripts/generate",
        "vscode-sdk-bindings",
        "sdk/typescript/src/gen",
    ] {
        assert!(
            bindings_source.contains(required),
            "clean native VSIX jobs require generated SDK bindings: {required}"
        );
    }
    let vscode = job(jobs, "vscode-native");
    assert_eq!(
        strings(field(vscode, "needs"), "native VSIX prerequisites"),
        BTreeSet::from(["eligibility".to_owned(), "vscode-sdk".to_owned()])
    );
    let native_source = serde_json::to_string(vscode).expect("serialize native VSIX acceptance");
    for required in [
        "test:managed",
        "build-native.mjs",
        "package.mjs",
        "macos-15",
        "windows-latest",
        "vscode-sdk-bindings",
        "sdk/typescript/src/gen",
        "sdk/scripts/check-generated typescript",
    ] {
        assert!(
            native_source.contains(required),
            "native VSIX gate must include {required}"
        );
    }
    let native_builder =
        fs::read_to_string(repository_root().join("apps/vscode/scripts/build-native.mjs"))
            .expect("read native VSIX builder");
    for required in [
        "colossus-app-host",
        "colossus-sidecar",
        "stage-native.mjs",
        "nativeExecutables",
        "vscode",
    ] {
        assert!(
            native_builder.contains(required),
            "native VSIX builder must include {required}"
        );
    }
    for name in [
        "linux-rust-integration",
        "linux-desktop",
        "macos-desktop-acceptance",
        "macos-desktop-bundle",
        "windows-runtime",
        "windows-desktop",
    ] {
        assert!(
            gate_needs.contains(name),
            "pre-merge gate must require {name}"
        );
    }
    for name in [
        "linux-rust-integration",
        "linux-desktop",
        "macos-native",
        "macos-desktop-acceptance",
        "macos-desktop-bundle",
        "windows-runtime",
        "windows-desktop",
        "fuzz",
        "supply-chain",
        "storage",
        "live-security",
    ] {
        assert_eq!(
            field(job(jobs, name), "needs").as_str(),
            Some("eligibility"),
            "{name} must not allocate a runner before eligibility"
        );
    }

    let source = fs::read_to_string(repository_root().join(".github/workflows/premerge.yml"))
        .expect("read pre-merge workflow");
    for required in [
        "github.event.label.name == 'ci:full'",
        "repos/$GITHUB_REPOSITORY/pulls/$PR_NUMBER",
        "jq -r .draft",
        "EXPECTED_HEAD_SHA: ${{ github.event.pull_request.head.sha }}",
        "head_sha=$(jq",
        "test \"$head_sha\" = \"$EXPECTED_HEAD_SHA\"",
        "commits/$head_sha/check-runs?per_page=100",
        "collaborators/$LABEL_ACTOR/permission",
        "Colossus PR gate",
        "pull-requests: write",
        "github.event.action == 'synchronize'",
        "--method DELETE",
        ".ci-trusted/scripts/ci/require-success.sh",
        "release/install-apparmor.sh",
        "actions/setup-node@49933ea5288caeca8642d1e84afbd3f7d6820020 # v4.4.0",
        "components: clippy,rustfmt",
        "CARGO_INCREMENTAL: \"0\"",
        "CARGO_TARGET_DIR: ${{ github.workspace }}/apps/desktop/src-tauri/target",
        "cargo xtask check desktop",
        "./scripts/prepare-desktop-binaries debug",
        "npm run tauri:bundle:macos",
        "COLOSSUS_DESKTOP_SIGNING_IDENTITY: \"-\"",
        "COLOSSUS_DESKTOP_TEAM_ID: \"ADHOC\"",
        "COLOSSUS_DESKTOP_RELEASE_CHANNEL: \"validation_only\"",
        "--package colossus-sidecar-protocol",
        "--package colossus-sidecar",
        "--test native_lifecycle -- --ignored --nocapture",
        "cargo clippy --locked --manifest-path apps/desktop/src-tauri/Cargo.toml --all-targets -- -D warnings",
        "cargo test --locked --manifest-path apps/desktop/src-tauri/Cargo.toml --lib",
        "cargo xtask check dependencies",
        "type -a podman || true",
        "sudo apt-get install --yes musl-tools podman slirp4netns",
        "containers_conf=\"$RUNNER_TEMP/colossus-containers-${GITHUB_RUN_ID}-${GITHUB_RUN_ATTEMPT}.conf\"",
        "sudo install -d -o root -g root -m 0755 /etc/containers/containers.conf.d",
        "sudo install -o root -g root -m 0644 \"$containers_conf\"",
        "/etc/containers/containers.conf.d/99-colossus-ci.conf",
        "log_driver=\"k8s-file\"",
        "events_logger=\"file\"",
        "/usr/bin/podman --version",
        "{{.Host.LogDriver}}",
        "{{.Host.EventLogger}}",
        "/usr/bin/podman pull",
        "/usr/bin/podman build",
        "proxy=$(/usr/bin/podman image inspect",
        "for readiness_attempt in 1 2 3",
        "timeout --kill-after=10s 90s",
        "env -i PATH=/usr/bin /usr/bin/podman run",
        "--name \"$readiness_name\"",
        "/usr/bin/podman container exists \"$readiness_name\"",
        "/usr/bin/podman container rm --force --time 0 \"$readiness_name\"",
        "124|137) ;;",
        "test \"$readiness\" = true",
        "::error::rootless Podman readiness exhausted its retry budget",
        "/usr/bin/podman info",
        "printf ready > podman-readiness.txt && cat podman-readiness.txt",
        "test \"$(cat \"$warmup/podman-readiness.txt\")\" = ready",
    ] {
        assert!(
            source.contains(required),
            "pre-merge tier is missing {required}"
        );
    }
    let packages = job(jobs, "code-mode-packages");
    assert_eq!(field(packages, "needs").as_str(), Some("eligibility"));
    assert_eq!(
        field(packages, "if").as_str(),
        Some(
            "needs.eligibility.result == 'success' && needs.eligibility.outputs.code_mode_packages == 'true'"
        )
    );
    assert_eq!(
        field(packages, "runs-on").as_str(),
        Some("${{ matrix.runner }}")
    );
    let targets = packages["strategy"]["matrix"]["include"]
        .as_array()
        .expect("installer platform matrix");
    for runner in ["macos-15-intel", "windows-11-arm", "ubuntu-24.04-arm"] {
        assert!(
            targets
                .iter()
                .any(|entry| entry["runner"].as_str() == Some(runner))
        );
        assert_eq!(
            source.matches(runner).count(),
            1,
            "only the gated installer matrix may allocate {runner}"
        );
    }
    assert_eq!(
        field(job(jobs, "live-security"), "runs-on").as_str(),
        Some("ubuntu-24.04")
    );
    let podman_readiness = field(
        named_step(
            job(jobs, "live-security"),
            "Build immutable Podman acceptance images",
        ),
        "run",
    )
    .as_str()
    .expect("Podman image preparation must be a script");
    for required in [
        "/usr/bin/podman pull",
        "/usr/bin/podman build",
        "proxy=$(/usr/bin/podman image inspect",
        "for readiness_attempt in 1 2 3",
        "timeout --kill-after=10s 90s",
        "env -i PATH=/usr/bin /usr/bin/podman run",
        "--name \"$readiness_name\"",
        "/usr/bin/podman container exists \"$readiness_name\"",
        "/usr/bin/podman container rm --force --time 0 \"$readiness_name\"",
        "124|137) ;;",
        "test \"$readiness\" = true",
        "::error::rootless Podman readiness exhausted its retry budget",
        "/usr/bin/podman info",
        "test \"$(cat \"$warmup/podman-readiness.txt\")\" = ready",
    ] {
        assert!(
            podman_readiness.contains(required),
            "Podman readiness is missing the sandbox launch contract {required}"
        );
    }
    assert!(!podman_readiness.contains("timeout --foreground"));
    assert!(!source.contains("CONTAINERS_CONF"));
    assert!(!source.contains("/usr/local/bin/podman"));
    assert!(!source.contains(">/dev/null 2>&1 || true"));

    let native_source =
        serde_json::to_string(job(jobs, "macos-native")).expect("serialize macOS native job");
    assert!(!native_source.contains("npm run tauri:"));
    assert!(!native_source.contains("apps/desktop/src-tauri/target"));

    let desktop_acceptance = serde_json::to_string(job(jobs, "macos-desktop-acceptance"))
        .expect("serialize macOS desktop acceptance job");
    let desktop_bundle = serde_json::to_string(job(jobs, "macos-desktop-bundle"))
        .expect("serialize macOS desktop bundle job");
    assert!(desktop_acceptance.contains("npm run test:browser-native"));
    assert!(!desktop_acceptance.contains("npm run tauri:build"));
    assert!(!desktop_bundle.contains("npm run tauri:build"));
    assert!(desktop_bundle.contains("npm run tauri:bundle:macos"));
    assert!(desktop_bundle.contains("scripts/ci/prepare-macos-signing.sh"));
    assert!(desktop_bundle.contains("scripts/ci/verify-macos-desktop.sh"));
    assert!(desktop_bundle.contains("CARGO_TARGET_DIR"));
    assert!(!desktop_bundle.contains("npm run test:browser-native"));

    let concurrency = mapping(field(root, "concurrency"), "pre-merge concurrency");
    assert_eq!(
        field(concurrency, "cancel-in-progress").as_bool(),
        Some(true)
    );
}

#[test]
fn release_gates_installed_desktop_artifacts_for_stable_and_preview_tags() {
    let workflow = workflow("release.yml");
    let release_jobs = jobs(&workflow);
    assert_eq!(
        field(job(release_jobs, "validate"), "runs-on").as_str(),
        Some("ubuntu-24.04")
    );
    assert_eq!(
        field(job(release_jobs, "vscode"), "runs-on").as_str(),
        Some("ubuntu-24.04")
    );
    assert_eq!(
        field(job(release_jobs, "desktop_windows_signed"), "runs-on").as_str(),
        Some("windows-2025")
    );
    assert_eq!(
        field(job(release_jobs, "desktop_windows_preview"), "runs-on").as_str(),
        Some("windows-latest-l")
    );
    for (job_name, target, runner) in [
        ("artifacts", "x86_64-unknown-linux-musl", "ubuntu-24.04"),
        ("artifacts", "x86_64-pc-windows-msvc", "windows-2025"),
        ("control_plane", "x86_64-unknown-linux-gnu", "ubuntu-24.04"),
    ] {
        let strategy = mapping(
            field(job(release_jobs, job_name), "strategy"),
            "release strategy",
        );
        let matrix = mapping(field(strategy, "matrix"), "release matrix");
        let entries = field(matrix, "include")
            .as_array()
            .expect("release matrix entries");
        let matching = entries
            .iter()
            .filter(|entry| entry.get("target").and_then(serde_json::Value::as_str) == Some(target))
            .collect::<Vec<_>>();
        assert_eq!(matching.len(), 1, "{job_name} must have one {target} entry");
        assert_eq!(
            matching[0]
                .get("runner")
                .and_then(serde_json::Value::as_str),
            Some(runner),
            "{job_name} {target} runner"
        );
    }
    let desktop_build = job(release_jobs, "desktop_macos_build");
    let desktop = job(release_jobs, "desktop_macos");
    let stable_desktop = job(release_jobs, "desktop_macos_signed");
    let installed = job(release_jobs, "desktop_macos_smoke");
    let sdk = job(release_jobs, "sdk_release");
    assert_eq!(field(sdk, "runs-on").as_str(), Some("ubuntu-24.04"));
    assert_eq!(field(sdk, "needs").as_str(), Some("validate"));
    assert_eq!(
        field(sdk, "if").as_str(),
        Some("needs.validate.outputs.target_channel == 'stable'")
    );
    assert_eq!(field(desktop_build, "runs-on").as_str(), Some("macos-15"));
    assert_eq!(field(desktop_build, "needs").as_str(), Some("validate"));
    assert!(!desktop_build.contains_key("if"));
    assert_eq!(
        field(desktop, "if").as_str(),
        Some("needs.validate.outputs.release_channel != 'stable'")
    );
    assert!(!desktop.contains_key("environment"));
    assert_eq!(
        field(stable_desktop, "environment").as_str(),
        Some("release-signing")
    );
    assert_eq!(
        field(stable_desktop, "if").as_str(),
        Some(
            "github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v') && needs.validate.outputs.publish_draft == 'true' && needs.validate.outputs.release_channel == 'stable'"
        )
    );
    for signer in [desktop, stable_desktop] {
        assert_eq!(field(signer, "runs-on").as_str(), Some("macos-15"));
        assert_eq!(
            strings(field(signer, "needs"), "Desktop signing needs"),
            ["desktop_macos_build", "validate"]
                .into_iter()
                .map(str::to_owned)
                .collect()
        );
    }
    assert_eq!(field(installed, "runs-on").as_str(), Some("macos-15"));
    assert!(!installed.contains_key("environment"));
    assert_eq!(
        strings(field(installed, "needs"), "installed Desktop test needs"),
        ["desktop_macos", "desktop_macos_signed", "validate"]
            .into_iter()
            .map(str::to_owned)
            .collect()
    );
    assert_eq!(
        strings(
            field(job(release_jobs, "gate"), "needs"),
            "release gate needs"
        ),
        [
            "artifacts",
            "bootstrap_installers",
            "control_plane",
            "desktop_macos",
            "desktop_macos_build",
            "desktop_macos_signed",
            "desktop_macos_smoke",
            "desktop_windows_preview",
            "desktop_windows_signed",
            "sdk_release",
            "validate",
            "vscode",
            "windows_cli_sign",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect()
    );

    let source = fs::read_to_string(repository_root().join(".github/workflows/release.yml"))
        .expect("read release workflow");
    for required in [
        "target_channel: ${{ steps.request.outputs.target_channel }}",
        "printf 'target_channel=%s\\n' \"$tag_channel\"",
        "if: needs.validate.outputs.target_channel == 'stable'",
        "if: needs.validate.outputs.release_channel != 'stable'",
        "sdk_base_tag: ${{ steps.request.outputs.sdk_base_tag }}",
        "source_date_epoch: ${{ steps.request.outputs.source_date_epoch }}",
        "git tag --merged \"$source_commit\"",
        "cargo xtask check sdk --base \"$SDK_BASE_TAG\"",
        "npm install --global npm@11.5.1",
        "node scripts/ci/package-sdk-release.mjs",
        "SOURCE_DATE_EPOCH",
        "node scripts/ci/verify-sdk-release.mjs",
        "name: colossus-sdk-release",
        "sdk_release=\"$SDK_RELEASE_RESULT\"",
        "desktop_macos_build=\"$MACOS_DESKTOP_BUILD_RESULT\"",
        "desktop_macos_smoke=\"$MACOS_SMOKE_RESULT\"",
        "desktop_macos_signed=\"$MACOS_SIGNED_RESULT\"",
        "desktop_macos=\"$MACOS_DESKTOP_RESULT\"",
        "test \"$MACOS_DESKTOP_RESULT\" = skipped",
        "test \"$MACOS_SIGNED_RESULT\" = skipped",
        "test \"$WINDOWS_DESKTOP_RESULT\" = skipped",
        "windows_cli_sign=\"$WINDOWS_CLI_SIGN_RESULT\"",
        "desktop_windows_signed=\"$WINDOWS_SIGNED_DESKTOP_RESULT\"",
        "control_plane=${{ needs.control_plane.result }}",
        "vscode=${{ needs.vscode.result }}",
        "test \"$SDK_RELEASE_RESULT\" = skipped",
        "obscuritylabs-colossus-sdk-${RELEASE_VERSION}.tgz",
        "obscuritylabs_colossus_sdk-${RELEASE_VERSION}-py3-none-any.whl",
        "obscuritylabs_colossus_sdk-${RELEASE_VERSION}.tar.gz",
        "colossus-sdk-${RELEASE_TAG}-manifest.json",
        "colossus-sdk-${RELEASE_TAG}-SHA256SUMS",
        "COLOSSUS_DESKTOP_SIGNING_IDENTITY: \"-\"",
        "macos_team=ADHOC",
        "COLOSSUS_DESKTOP_TEAM_ID: ${{ needs.validate.outputs.macos_team }}",
        "COLOSSUS_DESKTOP_RELEASE_VERSION: ${{ needs.validate.outputs.version }}",
        "./scripts/package-desktop-macos build",
        "./scripts/package-desktop-macos sign \"$COLOSSUS_DESKTOP_UNSIGNED_APP\"",
        "Colossus Desktop.unsigned.zip",
        "desktop-macos-unsigned-aarch64-apple-darwin",
        "bash scripts/ci/prepare-macos-signing.sh",
        "bash scripts/ci/sign-macos-desktop.sh",
        "bash scripts/ci/verify-macos-desktop.sh",
        "Colossus-Desktop-STABLE-${RELEASE_TAG}-aarch64-apple-darwin.zip",
        "Colossus-Desktop-DEVELOPER-PREVIEW-${RELEASE_TAG}-aarch64-apple-darwin.zip",
        "Colossus-Desktop-VALIDATION-ONLY-ADHOC-${RELEASE_TAG}-aarch64-apple-darwin.zip",
        "colossus-desktop-validation-only-adhoc-aarch64-apple-darwin",
        "Upload non-runnable ADHOC validation archive and checksum",
        "shasum -a 256",
        "./scripts/package-desktop-windows.ps1",
        "codeSigning = \"unsigned_validation_only\"",
        "smartScreenWarningExpected = $true",
        "Colossus-Desktop-UNSIGNED-VALIDATION-ONLY-$env:RELEASE_TAG-x86_64-pc-windows-msvc-setup.exe",
        "codeSigning = 'azure_artifact_signing'",
        "Colossus-Desktop-STABLE-${RELEASE_TAG}-x86_64-pc-windows-msvc-setup.exe",
        "Colossus-Desktop-DEVELOPER-PREVIEW-${RELEASE_TAG}-x86_64-pc-windows-msvc-setup.exe",
        "-eq 47",
        "expected_assets=42",
        "expected_assets=38",
    ] {
        assert!(
            source.contains(required),
            "core/preview release split is missing {required}"
        );
    }
    assert!(
        !source.contains("check sdk --base origin/main"),
        "release API compatibility must not be checked against the moving origin/main"
    );

    let build_start = source.find("  desktop_macos_build:").expect("build job");
    let sign_start = source[build_start..]
        .find("  desktop_macos:")
        .map(|offset| build_start + offset)
        .expect("sign job");
    let windows_start = source[sign_start..]
        .find("  desktop_windows_preview:")
        .map(|offset| sign_start + offset)
        .expect("Windows validation job");
    let signed_windows_start = source[windows_start..]
        .find("  desktop_windows_signed:")
        .map(|offset| windows_start + offset)
        .expect("Windows signed job");
    let control_plane_start = source[signed_windows_start..]
        .find("  control_plane:")
        .map(|offset| signed_windows_start + offset)
        .expect("Control Plane job");
    let build_job = &source[build_start..sign_start];
    let smoke_start = source.find("  desktop_macos_smoke:").expect("smoke job");
    let sign_job = &source[sign_start..smoke_start];
    let windows_job = &source[windows_start..signed_windows_start];
    let signed_windows_job = &source[signed_windows_start..control_plane_start];
    for forbidden in [
        "${{ secrets.",
        "MACOS_DEVELOPER_ID_P12",
        "MACOS_NOTARY_API_KEY",
        "security import",
    ] {
        assert!(
            !build_job.contains(forbidden),
            "credential-free Desktop build contains {forbidden}"
        );
    }
    assert!(sign_job.contains("actions/setup-node@"));
    for forbidden in ["rust-toolchain@", "cargo build", "tauri build"] {
        assert!(
            !sign_job.contains(forbidden),
            "Desktop signing job contains build authority {forbidden}"
        );
    }
    assert!(windows_job.contains("publish_draft != 'true'"));
    assert!(windows_job.contains("COLOSSUS_DESKTOP_TEAM_ID: UNSIGNED"));
    assert!(signed_windows_job.contains("environment: release-signing"));
    assert!(signed_windows_job.contains("COLOSSUS_DESKTOP_TEAM_ID: OBSCURITY_LABS_LLC"));
    for phase in [
        "-Phase build",
        "-Phase bind",
        "-Phase bundle",
        "-Phase finalize",
    ] {
        assert!(signed_windows_job.contains(phase));
    }
    let cli_sign_job = job(release_jobs, "windows_cli_sign");
    assert_eq!(
        field(cli_sign_job, "runs-on").as_str(),
        Some("windows-2025")
    );
    assert_eq!(
        field(cli_sign_job, "environment").as_str(),
        Some("release-signing")
    );
    let channel_source =
        fs::read_to_string(repository_root().join(".github/workflows/desktop-update-channels.yml"))
            .expect("read Desktop update channel workflow");
    assert!(channel_source.contains("contains(github.event.release.assets.*.name, 'stable.json')"));
}

#[test]
fn sdk_publication_is_oidc_protected_recoverable_and_byte_exact() {
    let workflow = workflow("publish-sdk.yml");
    let publication_jobs = jobs(&workflow);
    let validate = job(publication_jobs, "validate");
    let validate_permissions = mapping(
        field(validate, "permissions"),
        "SDK candidate validation permissions",
    );
    assert_eq!(
        field(validate_permissions, "actions").as_str(),
        Some("read")
    );
    assert_eq!(
        field(validate_permissions, "contents").as_str(),
        Some("read")
    );
    let publish = job(publication_jobs, "publish");
    assert_eq!(field(publish, "runs-on").as_str(), Some("ubuntu-24.04"));
    assert_eq!(
        field(publish, "environment").as_str(),
        Some("sdk-production")
    );
    let permissions = mapping(field(publish, "permissions"), "SDK publish permissions");
    assert_eq!(field(permissions, "contents").as_str(), Some("write"));
    assert_eq!(field(permissions, "id-token").as_str(), Some("write"));

    let source = fs::read_to_string(repository_root().join(".github/workflows/publish-sdk.yml"))
        .expect("read SDK publication workflow");
    for required in [
        "types: [published]",
        "SDK publication requires a stable vX.Y.Z release tag",
        "git merge-base --is-ancestor \"$source_commit\" origin/main",
        "sdk_base_tag: ${{ steps.release.outputs.sdk_base_tag }}",
        "source_date_epoch: ${{ steps.release.outputs.source_date_epoch }}",
        "cargo xtask check sdk --base \"$SDK_BASE_TAG\"",
        "timeout-minutes: 45",
        "npm install --global npm@11.5.1",
        "--output dist/sdk-rebuilt",
        "dist/sdk-release \"$RELEASE_VERSION\" \"$SOURCE_COMMIT\" dist/sdk-rebuilt",
        "node scripts/ci/verify-sdk-release.mjs",
        "dist/sdk-release \"$RELEASE_VERSION\" \"$SOURCE_COMMIT\" dist/sdk-trusted",
        "repos/$GH_REPO/actions/workflows/release.yml/runs?event=push&status=success&head_sha=$SOURCE_COMMIT",
        "--name colossus-sdk-release --dir dist/sdk-trusted",
        "node scripts/ci/check-sdk-registry-state.mjs npm",
        "node scripts/ci/check-sdk-registry-state.mjs pypi",
        "--access public --provenance",
        "pypa/gh-action-pypi-publish@dc37677b2e1c63e2034f94d8a5b11f265b73ba33",
        "skip-existing: true",
        "GO_TAG: sdk/go/${{ needs.validate.outputs.tag }}",
        "test \"$(git rev-list -n 1 \"$GO_TAG\")\" = \"$SOURCE_COMMIT\"",
    ] {
        assert!(
            source.contains(required),
            "SDK publication is missing {required}"
        );
    }
    let packager = fs::read_to_string(repository_root().join("scripts/ci/package-sdk-release.mjs"))
        .expect("read SDK packager");
    for required in ["SOURCE_DATE_EPOCH", "normalize_python_sdist.py"] {
        assert!(
            packager.contains(required),
            "SDK packager is missing {required}"
        );
    }
    let sdk_check = fs::read_to_string(repository_root().join("xtask/src/checks/sdk.rs"))
        .expect("read SDK check");
    assert!(sdk_check.contains("scripts/ci/sdk-release.test.mjs"));
    for forbidden in [
        "NODE_AUTH_TOKEN",
        "NPM_TOKEN",
        "NPM_CONFIG_PROVENANCE: \"false\"",
        "--provenance=false",
        "PYPI_API_TOKEN",
        "password:",
    ] {
        assert!(
            !source.contains(forbidden),
            "SDK publication must not use long-lived registry secret {forbidden}"
        );
    }
}

#[test]
fn change_classifier_and_gates_fail_closed() {
    let status = script_command(&repository_root().join("scripts/ci/test-contracts.sh"))
        .status()
        .expect("run CI shell contract tests");
    assert!(status.success());
}

#[test]
fn every_workflow_action_is_immutably_pinned() {
    let workflows = repository_root().join(".github/workflows");
    for entry in fs::read_dir(workflows).expect("read workflows") {
        let path = entry.expect("workflow entry").path();
        if path.extension().and_then(|value| value.to_str()) != Some("yml") {
            continue;
        }
        let source = fs::read_to_string(&path).expect("read workflow");
        for line in source.lines() {
            let Some(action) = line.trim().strip_prefix("uses: ") else {
                continue;
            };
            let reference = action
                .split_once('@')
                .unwrap_or_else(|| panic!("action is missing a reference in {path:?}: {action}"))
                .1
                .split_whitespace()
                .next()
                .expect("action reference");
            assert_eq!(reference.len(), 40, "action is not SHA-pinned: {action}");
            assert!(
                reference.bytes().all(|byte| byte.is_ascii_hexdigit()),
                "action is not SHA-pinned: {action}"
            );
            assert!(
                action.contains(" # "),
                "action pin is missing its audited release comment: {action}"
            );
        }
    }
}

fn job_timeout_upper_bound(timeout: &serde_json::Value) -> Option<u64> {
    let bounded = |minutes| (1..=360).contains(&minutes).then_some(minutes);
    if let Some(minutes) = timeout.as_u64() {
        return bounded(minutes);
    }

    // Support only a matrix.target equality choosing between two literal minute
    // values. Arbitrary expressions cannot establish a bounded job lifetime.
    let expression = timeout
        .as_str()?
        .trim()
        .strip_prefix("${{")?
        .strip_suffix("}}")?
        .trim();
    let (condition, branches) = expression.split_once("&&")?;
    let target = condition
        .trim()
        .strip_prefix("matrix.target")?
        .trim_start()
        .strip_prefix("==")?
        .trim()
        .strip_prefix('\'')?
        .strip_suffix('\'')?;
    if target.is_empty()
        || !target
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
    {
        return None;
    }
    let (matching, fallback) = branches.split_once("||")?;
    let literal_minutes = |value: &str| {
        let value = value.trim();
        if value.is_empty()
            || value.starts_with('0')
            || !value.bytes().all(|byte| byte.is_ascii_digit())
        {
            return None;
        }
        bounded(value.parse().ok()?)
    };
    Some(literal_minutes(matching)?.max(literal_minutes(fallback)?))
}

#[test]
fn job_timeouts_bound_numeric_values_and_both_conditional_branches() {
    for (timeout, expected) in [
        (serde_json::json!(1), 1),
        (serde_json::json!(360), 360),
        (
            serde_json::json!("${{ matrix.target == 'x86_64-apple-darwin' && 90 || 60 }}"),
            90,
        ),
        (
            serde_json::json!("${{matrix.target=='aarch64-apple-darwin'&&30||75}}"),
            75,
        ),
        (
            serde_json::json!(" ${{\n matrix.target\t== 'linux_x64.v1'\n&& 1 || 360\n}} "),
            360,
        ),
    ] {
        assert_eq!(job_timeout_upper_bound(&timeout), Some(expected));
    }

    for timeout in [
        serde_json::Value::Null,
        serde_json::json!(true),
        serde_json::json!(0),
        serde_json::json!(-1),
        serde_json::json!(1.5),
        serde_json::json!(361),
        serde_json::json!("60"),
        serde_json::json!("${{ inputs.timeout }}"),
        serde_json::json!("${{ matrix.target == 'macos' && 0 || 60 }}"),
        serde_json::json!("${{ matrix.target == 'macos' && 60 || 0 }}"),
        serde_json::json!("${{ matrix.target == 'macos' && 361 || 60 }}"),
        serde_json::json!("${{ matrix.target == 'macos' && 60 || 361 }}"),
        serde_json::json!("${{ matrix.target == 'macos' && 18446744073709551616 || 60 }}"),
        serde_json::json!("${{ matrix.target == 'macos' && inputs.timeout || 60 }}"),
        serde_json::json!("${{ matrix.target == 'macos' && 90 || inputs.timeout }}"),
        serde_json::json!("${{ matrix.target == 'macos' && '90' || 60 }}"),
        serde_json::json!("${{ matrix.target == 'macos' && 90 || '60' }}"),
        serde_json::json!("${{ matrix.target == 'macos' && 090 || 60 }}"),
        serde_json::json!("${{ matrix.target == 'macos' && 90 || +60 }}"),
        serde_json::json!("${{ matrix.target == 'macos' && 30 + 60 || 60 }}"),
        serde_json::json!("${{ matrix.target == 'macos' && 90 || 30 + 30 }}"),
        serde_json::json!("${{ inputs.target == 'macos' && 90 || 60 }}"),
        serde_json::json!("${{ matrix.target == '' && 90 || 60 }}"),
        serde_json::json!("${{ matrix.target == 'macos' || true && 90 || 60 }}"),
        serde_json::json!("${{ matrix.target == 'macos' && 90 || 60 || 999 }}"),
        serde_json::json!("${{ matrix.target == 'macos' && 90 }}"),
    ] {
        assert_eq!(job_timeout_upper_bound(&timeout), None, "{timeout}");
    }
}

#[test]
fn workflows_have_bounded_jobs_and_deterministic_concurrency() {
    for name in [
        "docs-external-links.yml",
        "docs.yml",
        "pr.yml",
        "premerge.yml",
        "publish-sdk.yml",
        "release.yml",
    ] {
        let workflow = workflow(name);
        let root = mapping(&workflow, name);
        let concurrency = mapping(field(root, "concurrency"), "workflow concurrency");
        assert!(field(concurrency, "group").as_str().is_some());
        assert!(field(concurrency, "cancel-in-progress").is_boolean());
        for (job_name, value) in jobs(&workflow) {
            let job = mapping(value, job_name);
            assert!(
                job_timeout_upper_bound(field(job, "timeout-minutes")).is_some(),
                "{name}:{job_name} needs a positive timeout of at most 360 minutes in every branch"
            );
        }
    }
}

#[test]
fn tracked_ruleset_starts_in_evaluation_and_has_no_bypass() {
    let path = repository_root().join(".github/rulesets/main.json");
    let value: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(path).expect("read ruleset"))
            .expect("parse ruleset");
    let ruleset = mapping(&value, "main ruleset");
    assert_eq!(field(ruleset, "enforcement").as_str(), Some("evaluate"));
    assert_eq!(
        field(ruleset, "bypass_actors").as_array().map(Vec::len),
        Some(0)
    );
    let source = value.to_string();
    for required in [
        "refs/heads/main",
        "required_review_thread_resolution",
        "strict_required_status_checks_policy",
        "Colossus PR gate",
        "Colossus pre-merge gate",
        "non_fast_forward",
        "deletion",
    ] {
        assert!(source.contains(required), "ruleset is missing {required}");
    }
    let status_checks = field(ruleset, "rules")
        .as_array()
        .expect("ruleset rules")
        .iter()
        .find(|rule| rule["type"] == "required_status_checks")
        .expect("required status checks rule");
    let parameters = mapping(
        field(mapping(status_checks, "status checks"), "parameters"),
        "status checks parameters",
    );
    assert_eq!(
        field(parameters, "strict_required_status_checks_policy").as_bool(),
        Some(false),
    );

    let bootstrap =
        fs::read_to_string(repository_root().join("scripts/ci/configure-repository.sh"))
            .expect("read ruleset bootstrap");
    for required in [
        "ci:full",
        "evaluate",
        "enforcement=active",
        "gh label create",
    ] {
        assert!(
            bootstrap.contains(required),
            "bootstrap is missing {required}"
        );
    }
}

#[test]
fn documentation_deployment_no_longer_duplicates_pr_validation() {
    let workflow = workflow("docs.yml");
    let triggers = mapping(
        field(mapping(&workflow, "docs workflow"), "on"),
        "docs triggers",
    );
    assert!(!triggers.contains_key("pull_request"));
    assert!(triggers.contains_key("push"));
    assert_eq!(triggers.len(), 1, "documentation deploys only from main");
}

#[test]
fn local_test_tiers_and_sccache_wrapper_remain_optional() {
    let cargo_config = fs::read_to_string(repository_root().join(".cargo/config.toml"))
        .expect("read Cargo configuration");
    assert!(cargo_config.contains("xtask = \"run --package xtask --\""));
    assert!(cargo_config.contains("test-fast = \"test --workspace --lib\""));
    assert!(cargo_config.contains("test-full = \"test --workspace\""));
    assert!(!cargo_config.contains("rustc-wrapper"));

    let wrapper = fs::read_to_string(repository_root().join("scripts/cargo-sccache"))
        .expect("read local sccache wrapper");
    for required in ["RUSTC_WRAPPER", "exec \"$cargo_bin\" \"$@\""] {
        assert!(wrapper.contains(required));
    }
    for inherited_setting in [
        "CARGO_INCREMENTAL",
        "SCCACHE_CACHE_SIZE",
        "SCCACHE_BASEDIRS",
    ] {
        assert!(
            !wrapper.contains(inherited_setting),
            "the optional wrapper must preserve inherited {inherited_setting}"
        );
    }
}

#[test]
fn devcontainer_pins_the_supported_cross_language_toolchains() {
    let root = repository_root();
    let config: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(root.join(".devcontainer/devcontainer.json"))
            .expect("read dev container configuration"),
    )
    .expect("parse dev container configuration");
    let config = mapping(&config, "dev container configuration");
    assert_eq!(
        field(
            mapping(field(config, "build"), "dev container build"),
            "dockerfile"
        )
        .as_str(),
        Some("Dockerfile")
    );

    let features = mapping(field(config, "features"), "dev container features");
    let rust = mapping(
        field(features, "ghcr.io/devcontainers/features/rust:1"),
        "Rust dev container feature",
    );
    assert_eq!(field(rust, "version").as_str(), Some("1.96.0"));
    assert!(features.contains_key("ghcr.io/devcontainers/features/docker-in-docker:4"));
    assert_eq!(
        features.len(),
        2,
        "language runtimes must not pull unpinned global tool suites through features"
    );

    let environment = mapping(field(config, "containerEnv"), "dev container environment");
    assert_eq!(field(environment, "CC").as_str(), Some("clang"));
    assert_eq!(field(environment, "CXX").as_str(), Some("clang++"));

    let lock: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(root.join(".devcontainer/devcontainer-lock.json"))
            .expect("read dev container feature lock"),
    )
    .expect("parse dev container feature lock");
    let locked_features = mapping(
        field(mapping(&lock, "dev container feature lock"), "features"),
        "locked dev container features",
    );
    assert_eq!(locked_features.len(), features.len());
    for feature in features.keys() {
        let locked = mapping(
            field(locked_features, feature),
            "locked dev container feature",
        );
        let resolved = field(locked, "resolved")
            .as_str()
            .expect("locked feature resolution must be a string");
        let integrity = field(locked, "integrity")
            .as_str()
            .expect("locked feature integrity must be a string");
        assert!(
            resolved.contains("@sha256:"),
            "{feature} must resolve to an immutable digest"
        );
        let (feature_name, _) = feature
            .rsplit_once(':')
            .expect("feature reference must include a major version");
        assert_eq!(
            resolved,
            format!("{feature_name}@{integrity}"),
            "{feature} resolution and integrity must match"
        );
    }

    let dockerfile = fs::read_to_string(root.join(".devcontainer/Dockerfile"))
        .expect("read dev container Dockerfile");
    let base_images = dockerfile
        .lines()
        .filter(|line| line.starts_with("FROM "))
        .collect::<Vec<_>>();
    assert_eq!(base_images.len(), 5);
    for image in base_images {
        assert!(
            image.contains("@sha256:"),
            "dev container base image must be immutable: {image}"
        );
    }
    for required in [
        "node:22.18.0-bookworm-slim",
        "python:3.10.18-slim-bookworm",
        "golang:1.25.0-bookworm",
        "rust:1.96.0-bookworm",
        "mcr.microsoft.com/devcontainers/base:2-bookworm",
        "github.com/rhysd/actionlint/cmd/actionlint@v1.7.12",
        "cargo-deny --version 0.20.2 --locked",
        "cargo-audit --version 0.22.2 --locked",
        "clang",
        "libsecret-1-dev",
        "libwebkit2gtk-4.1-dev",
        "libayatana-appindicator3-dev",
    ] {
        assert!(
            dockerfile.contains(required),
            "dev container Dockerfile is missing {required}"
        );
    }
}

#[test]
fn xtask_centralizes_portable_development_and_ci_checks() {
    let root = repository_root();
    let rust = fs::read_to_string(root.join("xtask/src/checks/rust.rs")).expect("read Rust tasks");
    for required in [
        "./scripts/check_crate_roots.sh",
        "\"clippy\"",
        "\"--workspace\"",
        "\"--all-targets\"",
        "\"test\", \"--locked\", \"--workspace\"",
        "fuzz/Cargo.toml",
    ] {
        assert!(rust.contains(required), "Rust xtask is missing {required}");
    }

    let sdk = fs::read_to_string(root.join("xtask/src/checks/sdk.rs")).expect("read SDK tasks");
    for required in [
        "./sdk/scripts/install-codegen-tools",
        "./sdk/scripts/check-breaking",
        "./sdk/scripts/generate",
        "./sdk/scripts/check-generated",
        "npm",
        "ruff",
        "mypy",
        "gofmt",
        "\"test\", \"-mod=readonly\", \"./...\"",
        "\"vet\", \"-mod=readonly\", \"./...\"",
    ] {
        assert!(sdk.contains(required), "SDK xtask is missing {required}");
    }

    let surfaces =
        fs::read_to_string(root.join("xtask/src/checks/surfaces.rs")).expect("read surface tasks");
    for required in [
        "\"fmt\"",
        "apps/desktop/src-tauri/Cargo.toml",
        "\"--check\"",
        "npm",
        "\"audit\", \"--audit-level=high\"",
        "scripts/docs-site",
        "scripts/ci/test-contracts.sh",
        "actionlint",
    ] {
        assert!(
            surfaces.contains(required),
            "surface xtask is missing {required}"
        );
    }

    let dependencies = surfaces
        .split_once("pub(super) fn dependencies(")
        .expect("dependency recipe")
        .1
        .split_once("\nfn cargo<const")
        .expect("end of dependency recipe")
        .0;
    for invocation in [
        ".args([\"-B\", \"scripts/ci/test-dependency-policy.py\"])",
        ".args([\"-B\", \"scripts/ci/dependency-policy.py\"])",
    ] {
        assert!(
            dependencies.contains(invocation),
            "dependency recipe must invoke its canonical policy owner: {invocation}"
        );
    }
    let policy = fs::read_to_string(root.join("scripts/ci/dependency-policy.py"))
        .expect("read canonical dependency policy");
    for required in [
        "GRAPHS = {\"root\": \"Cargo.toml\", \"desktop\": \"apps/desktop/src-tauri/Cargo.toml\"}",
        "graphs = {\"root\": GRAPHS[\"root\"]} if arguments.root_only else GRAPHS",
        "str(Path(GRAPHS[graph]).with_name(\"Cargo.lock\"))",
        "for graph, manifest in graphs.items():\n            audits[graph] = run_raw(root, evidence, f\"{graph}-audit\", audit_command(cargo, database, graph))",
    ] {
        assert!(
            policy.contains(required),
            "canonical dependency policy must audit both default graphs: {required}"
        );
    }
    let policy_tests = fs::read_to_string(root.join("scripts/ci/test-dependency-policy.py"))
        .expect("read dependency policy fixtures");
    let literal_audits = policy_tests
        .split_once(
            "    def test_generated_audit_commands_match_independent_literal_graph_flags(self):",
        )
        .expect("independent literal audit argument fixture")
        .1
        .split("\n    def ")
        .next()
        .expect("literal audit fixture body");
    for required in [
        "self.assertEqual(POLICY.audit_command(\"cargo\", database, \"root\"), [",
        "self.assertEqual(POLICY.audit_command(\"cargo\", database, \"desktop\"), [",
        "\"-D\", \"warnings\", \"--ignore\", \"RUSTSEC-2023-0071\", \"--file\", \"Cargo.lock\"",
        "\"--file\", str(Path(\"apps/desktop/src-tauri/Cargo.lock\"))",
    ] {
        assert!(
            literal_audits.contains(required),
            "literal argv fixture must preserve each delegated graph's audit policy: {required}"
        );
    }

    let audit_arguments: Vec<Vec<&str>> = dependencies
        .split("\"audit\"")
        .skip(1)
        .map(|command| {
            command
                .split_once(']')
                .expect("Cargo audit argument array")
                .0
                .split('"')
                .skip(1)
                .step_by(2)
                .collect()
        })
        .collect();
    assert_eq!(
        audit_arguments,
        [
            vec!["-D", "warnings", "--file", "fuzz/Cargo.lock"],
            vec![
                "--no-fetch",
                "-D",
                "warnings",
                "--file",
                "native/browser/driver/Cargo.lock",
            ],
            vec!["--no-fetch", "-D", "warnings", "--file"],
        ],
        "fuzz must initialize the default database before later native audits reuse it with unchanged warning flags"
    );

    assert_eq!(
        fs::read_to_string(root.join(".gitattributes"))
            .expect("read repository line-ending policy")
            .lines()
            .find(|line| !line.starts_with('#') && !line.is_empty()),
        Some("* text=auto eol=lf")
    );

    let hook =
        fs::read_to_string(root.join(".githooks/pre-commit")).expect("read local pre-commit hook");
    assert!(hook.contains("cargo xtask pre-commit"));
}

#[test]
fn conventional_commit_checker_remains_python_free() {
    let checker = repository_root().join("scripts/check_conventional_commit.sh");
    for valid in [
        "ci: split validation tiers",
        "fix(ci): fail closed on stale labels",
        "security!: tighten release policy",
        "Merge branch 'main' into feature",
    ] {
        let mut child = script_command(&checker)
            .arg("--stdin")
            .stdin(std::process::Stdio::piped())
            .spawn()
            .expect("start commit checker");
        use std::io::Write as _;
        child
            .stdin
            .as_mut()
            .expect("checker stdin")
            .write_all(valid.as_bytes())
            .expect("write valid title");
        assert!(child.wait().expect("wait for checker").success(), "{valid}");
    }

    let mut invalid = script_command(&checker)
        .arg("--stdin")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("start commit checker");
    use std::io::Write as _;
    invalid
        .stdin
        .as_mut()
        .expect("checker stdin")
        .write_all(b"Update CI")
        .expect("write invalid title");
    assert!(!invalid.wait().expect("wait for checker").success());
}

#[test]
fn windows_native_acceptance_cannot_be_masked_by_a_later_command() {
    let premerge = workflow("premerge.yml");
    let premerge_windows = job(jobs(&premerge), "windows-runtime");
    let premerge_desktop = job(jobs(&premerge), "windows-desktop");
    assert_eq!(
        field(
            named_step(
                premerge_windows,
                "Run authenticated Windows native acceptance"
            ),
            "run"
        )
        .as_str(),
        Some("cargo test --locked -p colossus-windows-native -- --nocapture")
    );
    assert_eq!(
        field(
            named_step(premerge_windows, "Run Windows Colossus-home acceptance"),
            "run"
        )
        .as_str(),
        Some("cargo test --locked -p colossus-home --lib -- --nocapture")
    );
    assert_eq!(
        field(
            named_step(
                premerge_windows,
                "Run Windows Codex credential-store acceptance"
            ),
            "run"
        )
        .as_str(),
        Some("cargo test --locked -p colossus-codex-auth --lib -- --nocapture")
    );
    assert_eq!(
        field(
            named_step(
                premerge_windows,
                "Run Windows worker and AppContainer escape acceptance"
            ),
            "run"
        )
        .as_str(),
        Some(
            "cargo test --locked -p colossus-cli --test worker_smoke --test windows_sandbox --test mcp_smoke --test release_install_smoke -- --nocapture"
        )
    );
    for name in [
        "Run authenticated Windows native acceptance",
        "Run Windows Colossus-home acceptance",
        "Run Windows Codex credential-store acceptance",
        "Run Windows worker and AppContainer escape acceptance",
    ] {
        assert_eq!(
            field(named_step(premerge_windows, name), "continue-on-error").as_bool(),
            Some(true),
            "{name} must preserve later independent outcomes"
        );
    }
    for name in [
        "Prepare Windows Managed Local executables",
        "Lint the Windows native Desktop bridge",
        "Test the Windows native Desktop bridge",
    ] {
        assert_eq!(
            field(named_step(premerge_desktop, name), "continue-on-error").as_bool(),
            Some(true),
            "{name} must preserve later independent outcomes"
        );
    }
    let aggregate = named_step(
        premerge_windows,
        "Require every Windows runtime acceptance check",
    );
    let aggregate_run = field(aggregate, "run")
        .as_str()
        .expect("Windows acceptance aggregate must be a script");
    for outcome in [
        "TYPECHECK_OUTCOME",
        "RENDERER_TEST_OUTCOME",
        "CONTRACT_OUTCOME",
        "NATIVE_OUTCOME",
        "HOME_OUTCOME",
        "CODEX_AUTH_OUTCOME",
        "WORKER_OUTCOME",
    ] {
        assert!(
            aggregate_run.contains(outcome),
            "Windows acceptance aggregate is missing {outcome}"
        );
    }
    let desktop_aggregate = named_step(
        premerge_desktop,
        "Require every Windows Desktop acceptance check",
    );
    let desktop_run = field(desktop_aggregate, "run")
        .as_str()
        .expect("Windows Desktop acceptance aggregate must be a script");
    for outcome in [
        "PREPARE_OUTCOME",
        "CLIPPY_OUTCOME",
        "NATIVE_TEST_OUTCOME",
        "PLUGIN_RUNTIME_OUTCOME",
        "APPROVAL_RUNTIME_OUTCOME",
    ] {
        assert!(
            desktop_run.contains(outcome),
            "Windows Desktop acceptance aggregate is missing {outcome}"
        );
    }

    let release = workflow("release.yml");
    let release_job = job(jobs(&release), "artifacts");
    assert_eq!(
        field(
            named_step(release_job, "Run Windows native runtime acceptance"),
            "run"
        )
        .as_str(),
        Some("cargo test --locked -p colossus-windows-native -- --nocapture")
    );
    assert_eq!(
        field(
            named_step(release_job, "Run Windows Colossus-home acceptance"),
            "run"
        )
        .as_str(),
        Some("cargo test --locked -p colossus-home --lib -- --nocapture")
    );
    assert_eq!(
        field(
            named_step(release_job, "Run Windows Codex credential-store acceptance"),
            "run"
        )
        .as_str(),
        Some("cargo test --locked -p colossus-codex-auth --lib -- --nocapture")
    );
    assert_eq!(
        field(
            named_step(release_job, "Run Windows worker and sandbox acceptance"),
            "run"
        )
        .as_str(),
        Some(
            "cargo test --locked -p colossus-cli --test worker_smoke --test windows_sandbox -- --nocapture"
        )
    );
}

#[test]
fn bounded_fuzzing_uses_the_pinned_nightly_and_limits() {
    let workflow = workflow("premerge.yml");
    let fuzz = job(jobs(&workflow), "fuzz");
    let install = named_step(fuzz, "Install pinned nightly Rust");
    assert_eq!(
        field(
            mapping(field(install, "with"), "nightly inputs"),
            "toolchain"
        )
        .as_str(),
        Some("nightly-2026-07-10")
    );
    let run = field(
        named_step(fuzz, "Run bounded security parser fuzzing"),
        "run",
    )
    .as_str()
    .expect("fuzz command");
    for required in [
        "cargo +nightly-2026-07-10 fuzz run",
        "-runs=5000",
        "-max_len=65536",
        "-timeout=10",
        "-rss_limit_mb=2048",
    ] {
        assert!(run.contains(required), "fuzz command is missing {required}");
    }
}

#[test]
fn pull_request_decisions_use_base_revision_contracts() {
    let pr = workflow("pr.yml");
    let premerge = workflow("premerge.yml");

    for (workflow, job_name, step_name) in [
        (&pr, "classify", "Check out trusted CI contracts"),
        (&pr, "gate", "Check out gate contract"),
        (&premerge, "gate", "Check out gate contract"),
    ] {
        let checkout = named_step(job(jobs(workflow), job_name), step_name);
        let inputs = mapping(field(checkout, "with"), "trusted checkout inputs");
        assert_eq!(
            field(inputs, "ref").as_str(),
            Some("${{ github.event.pull_request.base.sha }}")
        );
        assert_eq!(field(inputs, "path").as_str(), Some(".ci-trusted"));
    }

    assert!(
        field(
            named_step(
                job(jobs(&pr), "gate"),
                "Require every selected PR validation"
            ),
            "run"
        )
        .as_str()
        .is_some_and(|run| run.contains(".ci-trusted/scripts/ci/require-pr-results.sh"))
    );
    assert!(
        field(
            named_step(
                job(jobs(&premerge), "gate"),
                "Require every pre-merge acceptance job"
            ),
            "run"
        )
        .as_str()
        .is_some_and(|run| run.contains(".ci-trusted/scripts/ci/require-success.sh"))
    );

    let classify = field(
        named_step(job(jobs(&pr), "classify"), "Classify changed paths"),
        "run",
    )
    .as_str()
    .expect("classification command");
    assert!(classify.contains(".ci-trusted/scripts/ci/classify-changes.sh"));
    assert!(!classify.contains("./scripts/ci/classify-changes.sh"));
}

#[test]
fn owned_windows_chromium_is_real_required_native_acceptance_with_bounded_evidence() {
    let workflow = workflow("premerge.yml");
    let desktop = job(jobs(&workflow), "windows-desktop");
    let native = named_step(
        desktop,
        "Build pinned CEF and accept the supervised owned Windows browser",
    );
    assert_eq!(field(native, "id").as_str(), Some("owned_chromium"));
    assert_eq!(field(native, "timeout-minutes").as_u64(), Some(45));
    assert_eq!(field(native, "continue-on-error").as_bool(), Some(true));
    assert_eq!(
        field(native, "run").as_str(),
        Some("./scripts/ci/browser-windows-native.ps1 -HostProfile Release")
    );
    let aggregate = named_step(desktop, "Require every Windows Desktop acceptance check");
    assert_eq!(
        field(
            mapping(field(aggregate, "env"), "Windows aggregate outcomes"),
            "OWNED_CHROMIUM_OUTCOME"
        )
        .as_str(),
        Some("${{ steps.owned_chromium.outcome }}"),
    );
    assert!(
        field(aggregate, "run")
            .as_str()
            .unwrap()
            .contains("owned-chromium=$OWNED_CHROMIUM_OUTCOME")
    );
    let evidence = named_step(desktop, "Retain bounded owned Windows browser evidence");
    assert_eq!(field(evidence, "if").as_str(), Some("always()"));
    assert_eq!(
        field(
            mapping(field(evidence, "with"), "native evidence upload"),
            "path"
        )
        .as_str(),
        Some(
            ".local/windows-owned-browser-evidence/native-factory.json\n.local/windows-owned-browser-evidence/native-factory.log\n.local/windows-owned-browser-evidence/browser-component.json\n.local/windows-owned-browser-evidence/*startup*.log\n.local/windows-owned-browser-evidence/core-death-*.log\n"
        ),
    );
    let helper =
        fs::read_to_string(repository_root().join("scripts/ci/browser-windows-native.ps1"))
            .unwrap();
    for required in [
        "scripts/browser-native-host-windows.ps1",
        "cargo test --locked -p colossus-sandbox --test browser_windows_native",
        "owned_windows_chromium_frames_input_viewer_and_full_cleanup",
        "-- --ignored --exact --nocapture",
        "low_appcontainer_token",
        "low_package_profile_label",
        "native_upload_actual_http_bytes",
        "native_download_actual_http_bytes",
        "$Bytes -gt 256KB",
        "acceptedDesktop = $false",
        "acceptedHeadless = $false",
        "[IO.Directory]::Delete($Parent)",
    ] {
        assert!(
            helper.contains(required),
            "native CI helper must preserve {required}"
        );
    }
    assert!(
        !helper.contains("Remove-Item"),
        "native CI cleanup cannot recurse into uncertain private state"
    );
}
