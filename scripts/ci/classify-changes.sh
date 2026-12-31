#!/bin/sh

set -eu

if [ "$#" -eq 0 ]; then
    printf 'change classification requires at least one path\n' >&2
    exit 1
fi

rust_required=false
docs_required=false
dependency_required=false
sdk_required=false
desktop_required=false

for changed_path in "$@"; do
    case "$changed_path" in
        docs/* | documentation/* | README.md | CHANGELOG.md | SECURITY.md | AGENTS.md | CLAUDE.md | zensical.toml | scripts/docs-site | scripts/generate-doc-redirects)
            docs_required=true
            ;;
        *)
            rust_required=true
            ;;
    esac

    case "$changed_path" in
        ci/dependency-policy/* | scripts/ci/dependency-policy.py | scripts/ci/test-dependency-policy.py)
            dependency_required=true
            rust_required=true
            ;;
        Cargo.toml | Cargo.lock | */Cargo.toml | */Cargo.lock | deny.toml | rust-toolchain | rust-toolchain.toml)
            dependency_required=true
            rust_required=true
            ;;
        package*.json | */package*.json | go.mod | go.sum | */go.mod | */go.sum | pyproject.toml | */pyproject.toml | requirements*.txt | */requirements*.txt)
            dependency_required=true
            rust_required=true
            ;;
    esac

    case "$changed_path" in
        api/* | sdk/* | examples/sdk/* | apps/vscode/* | apps/ui/*)
            sdk_required=true
            ;;
    esac

    case "$changed_path" in
        scripts/desktop-browser-macos.py | scripts/desktop-browser-macos.entitlements.plist)
            desktop_required=true
            ;;
        apps/desktop/* | apps/web/* | apps/control-plane-client/* | apps/ui/* | native/browser/* | native/computer/* | crates/colossus-browser-presentation/* | crates/colossus-native-dictation/* | crates/colossus-tui/* | release/dictation/* | scripts/stage-dictation-model.mjs | release/ripgrep.json | scripts/desktop-dev | scripts/desktop-chromium-preview | scripts/desktop-chromium-preview-windows.ps1 | scripts/browser-native-host-windows.ps1 | scripts/open-desktop-chromium-preview | scripts/package-desktop-macos | scripts/package-desktop-windows.ps1 | scripts/stage-ripgrep.mjs | scripts/patch-desktop-manifest-binding.mjs | scripts/prepare-desktop-binaries | scripts/write-desktop-bundle-manifest.mjs | scripts/verify-desktop-bundle.mjs | scripts/verify-desktop-unsigned-archive.mjs | crates/colossus-cli/* | crates/colossus-darwin-process/* | crates/colossus-windows-native/* | crates/colossus-windows-process/* | crates/colossus-sdk/* | crates/colossus-sidecar/* | crates/colossus-sidecar-protocol/*)
            desktop_required=true
            ;;
    esac

    case "$changed_path" in
        .github/workflows/* | .github/rulesets/* | scripts/ci/* | crates/colossus-cli/tests/ci_contract.rs | crates/colossus-cli/tests/support/*)
            sdk_required=true
            desktop_required=true
            ;;
        # Shared provisioning and task dispatch can affect every component. Keep
        # these paths covered before consumers move here: hosted PR selection
        # executes the classifier from the trusted base revision.
        mise.toml | mise.lock | mise.*.toml | .mise.toml | .mise.lock | .mise.*.toml | .mise/* | mise-tasks/* | .github/actions/* | .devcontainer/* | rust-toolchain | rust-toolchain.toml)
            rust_required=true
            docs_required=true
            dependency_required=true
            sdk_required=true
            desktop_required=true
            ;;
        xtask/*)
            dependency_required=true
            sdk_required=true
            desktop_required=true
            ;;
    esac
done

printf 'rust_required=%s\n' "$rust_required"
printf 'docs_required=%s\n' "$docs_required"
printf 'dependency_required=%s\n' "$dependency_required"
printf 'sdk_required=%s\n' "$sdk_required"
printf 'desktop_required=%s\n' "$desktop_required"
