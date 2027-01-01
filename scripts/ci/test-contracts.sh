#!/bin/sh

set -eu

script_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)

expect_classification() {
    expected=$1
    shift
    actual=$($script_dir/classify-changes.sh "$@")
    if [ "$actual" != "$expected" ]; then
        printf 'unexpected classification for %s\nexpected:\n%s\nactual:\n%s\n' "$*" "$expected" "$actual" >&2
        exit 1
    fi
}

expect_classification 'rust_required=false
docs_required=true
dependency_required=false
sdk_required=false
desktop_required=false' docs/index.md README.md
expect_classification 'rust_required=true
docs_required=false
dependency_required=false
sdk_required=false
desktop_required=false' crates/colossus-runtime/src/lib.rs
expect_classification 'rust_required=true
docs_required=true
dependency_required=false
sdk_required=false
desktop_required=false' docs/index.md crates/colossus-runtime/src/lib.rs
expect_classification 'rust_required=true
docs_required=false
dependency_required=true
sdk_required=false
desktop_required=false' Cargo.lock
expect_classification 'rust_required=true
docs_required=false
dependency_required=true
sdk_required=false
desktop_required=false' crates/colossus-runtime/Cargo.toml
expect_classification 'rust_required=true
docs_required=false
dependency_required=true
sdk_required=false
desktop_required=true' apps/desktop/package-lock.json
expect_classification 'rust_required=true
docs_required=false
dependency_required=true
sdk_required=true
desktop_required=false' sdk/go/go.sum
expect_classification 'rust_required=true
docs_required=false
dependency_required=true
sdk_required=true
desktop_required=false' sdk/python/pyproject.toml sdk/python/requirements-dev.txt

# Each policy input must select scanners independently of a simultaneous lockfile
# change. These shared CI helpers retain their SDK/Desktop selection as well.
for dependency_policy_helper in scripts/ci/dependency-policy.py scripts/ci/test-dependency-policy.py
do
    expect_classification 'rust_required=true
docs_required=false
dependency_required=true
sdk_required=true
desktop_required=true' "$dependency_policy_helper"
done
for dependency_policy_input in ci/dependency-policy/chrono-2026-0543.json \
    ci/dependency-policy/reviewed-advisory.md \
    ci/dependency-policy/chrono-2026-0543/advisory.md
do
    expect_classification 'rust_required=true
docs_required=false
dependency_required=true
sdk_required=false
desktop_required=false' "$dependency_policy_input"
done
expect_classification 'rust_required=true
docs_required=false
dependency_required=false
sdk_required=false
desktop_required=false' ci/dependency-policy-other/chrono-2026-0543.json
for unrelated_ci_helper in scripts/ci/dependency-policy-extra.py scripts/ci/test-dependency-policy-extra.py
do
    expect_classification 'rust_required=true
docs_required=false
dependency_required=false
sdk_required=true
desktop_required=true' "$unrelated_ci_helper"
done
expect_classification 'rust_required=true
docs_required=false
dependency_required=false
sdk_required=true
desktop_required=false' api/colossus/api/v1alpha1/agent_run.proto sdk/typescript/src/index.ts
expect_classification 'rust_required=true
docs_required=false
dependency_required=false
sdk_required=true
desktop_required=false' apps/vscode/src/extension.ts
expect_classification 'rust_required=true
docs_required=false
dependency_required=true
sdk_required=true
desktop_required=false' apps/vscode/package-lock.json

expect_classification 'rust_required=true
docs_required=false
dependency_required=false
sdk_required=true
desktop_required=true' apps/ui/src/components/Composer.tsx

expect_classification 'rust_required=true
docs_required=false
dependency_required=false
sdk_required=false
desktop_required=true' apps/desktop/src/App.tsx release/ripgrep.json scripts/desktop-dev scripts/package-desktop-macos scripts/package-desktop-windows.ps1 scripts/stage-ripgrep.mjs scripts/patch-desktop-manifest-binding.mjs scripts/prepare-desktop-binaries scripts/write-desktop-bundle-manifest.mjs scripts/verify-desktop-bundle.mjs scripts/verify-desktop-unsigned-archive.mjs crates/colossus-sdk/src/lib.rs crates/colossus-sidecar/src/main.rs crates/colossus-sidecar-protocol/src/lib.rs
expect_classification 'rust_required=true
docs_required=false
dependency_required=false
sdk_required=false
desktop_required=true' crates/colossus-cli/src/main.rs
expect_classification 'rust_required=true
docs_required=false
dependency_required=false
sdk_required=false
desktop_required=true' scripts/desktop-chromium-preview
expect_classification 'rust_required=true
docs_required=false
dependency_required=false
sdk_required=false
desktop_required=true' scripts/open-desktop-chromium-preview
expect_classification 'rust_required=true
docs_required=false
dependency_required=false
sdk_required=false
desktop_required=true' scripts/desktop-chromium-preview-windows.ps1
expect_classification 'rust_required=true
docs_required=false
dependency_required=false
sdk_required=false
desktop_required=true' scripts/browser-native-host-windows.ps1
for path in scripts/desktop-browser-macos.py scripts/desktop-browser-macos.entitlements.plist; do
    expect_classification 'rust_required=true
docs_required=false
dependency_required=false
sdk_required=false
desktop_required=true' "$path"
done
expect_classification 'rust_required=true
docs_required=false
dependency_required=false
sdk_required=false
desktop_required=true' apps/web/src/App.tsx
expect_classification 'rust_required=true
docs_required=false
dependency_required=false
sdk_required=false
desktop_required=true' apps/control-plane-client/src/index.ts
expect_classification 'rust_required=true
docs_required=false
dependency_required=false
sdk_required=false
desktop_required=true' crates/colossus-darwin-process/src/lib.rs

# Check each native browser owner independently; a Desktop file in the same
# change set must not conceal missing native shim, component, or harness coverage.
for native_browser_path in \
    native/browser/CMakeLists.txt native/browser/README.md \
    native/browser/include/colossus_cef.h native/browser/src/client.cc \
    native/browser/src/platform_mac.mm native/browser/component/cef.lock.json \
    native/browser/scripts/component.py native/browser/scripts/run_probe.py \
    native/browser/scripts/test_component.py native/browser/scripts/test_probe.py \
    native/browser/tests/fixture.html \
    native/browser/src/windows_entry.cc native/browser/src/platform_win.cc \
    native/browser/scripts/stage_windows.py native/browser/scripts/test_stage_windows.py \
    native/browser/scripts/windows_process_evidence.ps1 \
    native/browser/scripts/run_host_probe.py native/browser/scripts/test_host_probe.py \
    native/browser/scripts/host_capture_probe.py native/browser/scripts/test_host_capture_probe.py \
    native/browser/scripts/host_transfer_probe.py native/browser/scripts/test_host_transfer_probe.py \
    native/browser/scripts/elf_order.py native/browser/scripts/test_elf_order.py \
    native/browser/scripts/run_host_pki_probe.py native/browser/scripts/pki_fixture_proxy.py \
    native/browser/scripts/pki_fixture.py native/browser/scripts/pki_fixture_material.py \
    native/browser/scripts/pki_fixture_private.py native/browser/scripts/test_pki_fixture.py \
    native/browser/scripts/pki_fixture_retirement.py native/browser/scripts/test_pki_fixture_retirement.py \
    native/browser/scripts/run_renderer_custody_probe.py native/browser/scripts/test_renderer_custody_probe.py \
    native/browser/scripts/stage_nss_tools.py native/browser/nss-tools.lock.json \
    native/browser/scripts/test_stage_nss_tools.py \
    native/browser/driver/src/main.rs native/browser/pki/src/lib.rs
do
    expect_classification 'rust_required=true
docs_required=false
dependency_required=false
sdk_required=false
desktop_required=true' "$native_browser_path"
done

for presentation_path in crates/colossus-browser-presentation/src/frame.rs \
    crates/colossus-browser-presentation/src/lease.rs \
    crates/colossus-windows-native/src/windows/appcontainer_principal.rs \
    crates/colossus-windows-process/src/private_io.rs
do
    expect_classification 'rust_required=true
docs_required=false
dependency_required=false
sdk_required=false
desktop_required=true' "$presentation_path"
done

expect_classification 'rust_required=true
docs_required=false
dependency_required=false
sdk_required=false
desktop_required=false' native/browser-other/component.py

# Check each standalone path independently: a simultaneous CLI change must not
# conceal a missing native-computer classifier owner.
for native_computer_path in \
    native/computer/src/lib.rs native/computer/src/platform/capture.rs \
    native/computer/examples/computer_window_fixture.rs \
    native/computer/examples/computer_acceptance.rs native/computer/README.md
do
    expect_classification 'rust_required=true
docs_required=false
dependency_required=false
sdk_required=false
desktop_required=true' "$native_computer_path"
done
for native_computer_manifest in native/computer/Cargo.toml native/computer/Cargo.lock
do
    expect_classification 'rust_required=true
docs_required=false
dependency_required=true
sdk_required=false
desktop_required=true' "$native_computer_manifest"
done
expect_classification 'rust_required=true
docs_required=false
dependency_required=false
sdk_required=false
desktop_required=false' native/computer-other/src/lib.rs

expect_classification 'rust_required=true
docs_required=false
dependency_required=false
sdk_required=true
desktop_required=true' .github/workflows/pr.yml scripts/ci/classify-changes.sh crates/colossus-cli/tests/ci_contract.rs
expect_classification 'rust_required=true
docs_required=false
dependency_required=true
sdk_required=true
desktop_required=true' xtask/src/checks/sdk.rs xtask/src/checks/surfaces.rs
expect_classification 'rust_required=true
docs_required=false
dependency_required=false
sdk_required=false
desktop_required=false' unknown/new-boundary.file
expect_classification 'rust_required=false
docs_required=true
dependency_required=false
sdk_required=false
desktop_required=false' docs/renamed.md
expect_classification 'rust_required=false
docs_required=true
dependency_required=false
sdk_required=false
desktop_required=false' docs/deleted.md

# Exercise each path independently so another changed file cannot hide a
# missing selector. Classification is path-based for additions, edits and deletes.
for shared_toolchain_path in \
    mise.toml mise.lock mise.ci.toml .mise.toml .mise.lock .mise.ci.toml \
    .mise/config.toml .mise/tasks/docs/build mise-tasks/docs/build \
    .github/actions/setup/action.yml .github/actions/setup/install.sh \
    .devcontainer/Dockerfile .devcontainer/devcontainer.json \
    .devcontainer/devcontainer-lock.json rust-toolchain rust-toolchain.toml
do
    expect_classification 'rust_required=true
docs_required=true
dependency_required=true
sdk_required=true
desktop_required=true' "$shared_toolchain_path"
done

expect_classification 'rust_required=false
docs_required=true
dependency_required=false
sdk_required=false
desktop_required=false' CLAUDE.md

expect_classification 'rust_required=true
docs_required=false
dependency_required=false
sdk_required=false
desktop_required=false' unrelated/mise.toml

if $script_dir/classify-changes.sh >/dev/null 2>&1; then
    printf 'empty change classification unexpectedly succeeded\n' >&2
    exit 1
fi

$script_dir/require-pr-results.sh success true success false skipped false skipped
$script_dir/require-pr-results.sh success false skipped true success false skipped
$script_dir/require-success.sh rust=success windows=success macos=success

for invalid in \
    'failure true success false skipped false skipped' \
    'success true failure false skipped false skipped' \
    'success false success true success false skipped' \
    'success false skipped false skipped true cancelled'
do
    # Intentional field splitting exercises the positional shell interface.
    # shellcheck disable=SC2086
    if $script_dir/require-pr-results.sh $invalid >/dev/null 2>&1; then
        printf 'invalid PR result set unexpectedly succeeded: %s\n' "$invalid" >&2
        exit 1
    fi
done

if $script_dir/require-success.sh rust=success windows=cancelled >/dev/null 2>&1; then
    printf 'cancelled result unexpectedly satisfied the aggregate gate\n' >&2
    exit 1
fi

if $script_dir/require-success.sh eligibility=skipped >/dev/null 2>&1; then
    printf 'skipped eligibility unexpectedly satisfied the pre-merge gate\n' >&2
    exit 1
fi

# Policy-only jobs keep Python 3.10.18; release readiness also runs portable
# contracts requiring Python 3.11+ and cryptography. Each consumer provisions
# its own runtime on Ubuntu 24.04; actual 26.04 platform acceptance is separate.
"${NODE:-node}" --input-type=module - "$script_dir/../../.github/workflows/pr.yml" "$script_dir/../../.github/workflows/premerge.yml" "$script_dir/../../.github/workflows/release.yml" <<'NODE'
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

for (const [path, name, command, version] of [
  [process.argv[2], 'dependency-policy', 'run: cargo xtask check dependencies', '3.10.18'],
  [process.argv[3], 'supply-chain', 'run: cargo xtask check dependencies', '3.10.18'],
  [process.argv[4], 'validate', 'run: ./release/verify-release-readiness.sh', '3.12.16'],
]) {
  const source = readFileSync(path, 'utf8').replaceAll('\r\n', '\n');
  const start = source.indexOf('\n  ' + name + ':\n');
  assert.ok(start >= 0, 'Missing consuming job: ' + name);
  const rest = source.slice(start + 1);
  const end = rest.slice(1).search(/^  [\w-]+:$/mu);
  const job = end < 0 ? rest : rest.slice(0, end + 1);
  assert.match(job, /^    runs-on: ubuntu-24\.04$/mu,
    name + ' requires the reviewed Python host');
  const steps = job.split(/(?=^      - )/mu);
  const python = steps.filter(step => step.includes('uses: actions/setup-python@'));
  assert.equal(python.length, 1, name + ' must provision its own Python, independent of SDK jobs');
  assert.match(python[0], /uses: actions\/setup-python@a26af69be951a213d495a4c3e4e4022e16d87065 # v5\.6\.0/u);
  assert.match(python[0], new RegExp('^          python-version: ' + version.replaceAll('.', '\\.') + '$', 'mu'));
  assert.doesNotMatch(python[0], /continue-on-error:|^        if:/mu);
  const setup = job.indexOf(python[0]);
  const use = job.indexOf(command);
  assert.ok(setup >= 0 && use > setup + python[0].length,
    name + ' must finish mandatory Python provisioning before the policy consumer');
  if (name === 'validate') {
    assert.match(python[0], /^        id: contract_python$/mu);
    const prerequisites = steps.filter(step => step.startsWith('      - name: Provision release-contract Python prerequisites\n'));
    assert.equal(prerequisites.length, 1, 'release validation must provision portable-contract prerequisites');
    const provision = prerequisites[0];
    assert.match(provision, /^          PYTHON: \$\{\{ steps\.contract_python\.outputs\.python-path \}\}$/mu);
    assert.match(provision, /"\$PYTHON" -m pip install --disable-pip-version-check --only-binary=:all: "cryptography==50\.0\.2"/u);
    for (const required of ['set -euo pipefail', 'import cryptography', 'from cryptography import x509', 'sys.version_info < (3, 11)', 'getattr(hashlib, "file_digest", None)', 'cryptography.__version__ != "50.0.2"', 'raise SystemExit(', 'printf \'PYTHON=%s\\n\' "$PYTHON" >> "$GITHUB_ENV"']) {
      assert.ok(provision.includes(required), 'missing fail-fast release Python prerequisite: ' + required);
    }
    assert.doesNotMatch(provision, /continue-on-error:|^        if:/mu);
    assert.ok(job.indexOf(provision) > setup && job.indexOf(provision) + provision.length < use,
      'runtime install/import checks and PYTHON export must finish before expensive readiness Cargo checks');
    const firstCargo = job.search(/\bcargo (?:metadata|build|test|run|clippy|fmt|xtask)\b/u);
    assert.ok(firstCargo >= 0 && job.indexOf(provision) + provision.length < firstCargo,
      'release Python preflight must finish before even the first inline Cargo invocation');
  }
  const retained = steps.filter(step => step.startsWith('      - name: Retain raw dependency policy evidence\n'));
  assert.equal(retained.length, 1, name + ' must retain its own raw policy diagnostics');
  const evidence = retained[0];
  assert.ok(job.indexOf(evidence) > use, name + ' must collect evidence after policy execution');
  assert.match(evidence, /^        if: always\(\)$/mu);
  assert.match(evidence, /uses: actions\/upload-artifact@043fb46d1a93c77aae656e7c1c64a875d1fc6a0a # v7\.0\.1/u);
  assert.match(evidence, /^          name: dependency-policy-\$\{\{ github\.job \}\}-\$\{\{ github\.run_id \}\}-\$\{\{ github\.run_attempt \}\}$/mu);
  assert.doesNotMatch(evidence, /^          name: colossus-/mu,
    name + ' diagnostics must stay outside draft-release colossus-* candidate ingestion');
  const paths = evidence.split('          path: |\n')[1]?.split('\n')
    .filter(line => line.startsWith('            ')).map(line => line.trim());
  assert.deepEqual(paths, [
    '.local/dependency-policy/*/*.json',
    '.local/dependency-policy/*/*.stdout',
    '.local/dependency-policy/*/*.stderr',
    '.local/dependency-policy/*/deny.toml',
    '!.local/dependency-policy/*/advisory-dbs/**',
  ], name + ' must retain only direct run evidence, excluding the advisory database checkout');
  assert.match(evidence, /^          include-hidden-files: true$/mu);
  assert.match(evidence, /^          if-no-files-found: warn$/mu);
  assert.match(evidence, /^          retention-days: 30$/mu);
  assert.doesNotMatch(evidence, /continue-on-error:/u);
}
NODE

# rust-cache uses shared-key instead of key, so the bundle recipe must be part
# of the effective shared namespace in the trusted producer and every consumer.
"${NODE:-node}" --input-type=module - "$script_dir/../../.github/workflows/cache-warm.yml" "$script_dir/../../.github/workflows/premerge.yml" "$script_dir/../../.github/workflows/release.yml" <<'NODE'
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

function block(lines, title, sibling) {
  const start = lines.indexOf(title);
  assert.ok(start >= 0, 'Missing workflow scope: ' + title.trim());
  const end = lines.findIndex((line, index) => index > start && sibling.test(line));
  return lines.slice(start, end < 0 ? lines.length : end);
}

const namespaces = [];
for (const [path, job, step] of [
  [process.argv[2], 'macos-desktop-bundle', 'Save macOS Desktop bundle build cache'],
  [process.argv[3], 'macos-desktop-bundle', 'Restore main Desktop bundle build cache'],
  [process.argv[4], 'desktop_macos_build', 'Restore main Desktop bundle build cache'],
]) {
  const source = readFileSync(path, 'utf8').replaceAll('\r\n', '\n').split('\n');
  const jobLines = block(source, '  ' + job + ':', /^  [\w-]+:$/u);
  const cache = block(jobLines, '      - name: ' + step, /^      - /u).join('\n');
  const namespace = cache.match(/^          shared-key: (\S+)$/mu)?.[1];
  assert.equal(namespace, 'macos-15-desktop-bundle-recipe-v3',
    job + ' must version the effective shared cache namespace');
  assert.doesNotMatch(cache, /^          key:/mu,
    job + ' must not rely on a key ignored by shared-key');
  namespaces.push(namespace);
}
assert.equal(new Set(namespaces).size, 1,
  'The bundle cache producer and both consumers must share an effective namespace');
NODE

# Keep the compiler-output mitigation local to Windows Desktop and its trusted
# cache producer, and fail before Cargo if the exact compiler cannot be resolved.
"${NODE:-node}" --input-type=module - "$script_dir/../../.github/workflows/premerge.yml" "$script_dir/../../.github/workflows/sccache-warm.yml" <<'NODE'
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const workflow = readFileSync(process.argv[2], 'utf8').replaceAll('\r\n', '\n');
const start = workflow.indexOf('\n  windows-desktop:\n');
const end = workflow.indexOf('\n  fuzz:\n', start);
assert.ok(start >= 0 && end > start, 'Windows Desktop job must be independently scoped');
const windows = workflow.slice(start, end);
const outside = workflow.slice(0, start) + workflow.slice(end);
assert.doesNotMatch(outside, /\bclang-cl(?:\.exe)?\b|^\s+(?:CC|CXX):/mu);

const selection = windows.indexOf('Get-Command clang-cl.exe');
const probeStart = windows.lastIndexOf('\n      - name:', selection);
const probeEnd = windows.indexOf('\n      - name:', probeStart + 1);
const firstCargo = windows.search(/\bcargo\s/u);
assert.ok(selection >= 0 && probeStart >= 0 && probeEnd > selection && probeEnd < firstCargo,
  'Compiler prerequisite must run before the first Cargo command');
const probe = windows.slice(probeStart, probeEnd);
assert.match(probe, /shell: pwsh\n/u);
assert.match(probe, /timeout-minutes: 1\n/u);
assert.doesNotMatch(probe, /continue-on-error:|\n        if:/u);
assert.match(probe, /\$ErrorActionPreference = 'Stop'/u);
const resolved = probe.match(/\$(\w+)\s*=\s*\(Get-Command clang-cl\.exe\b[^\n]*-CommandType Application\b[^\n]*-ErrorAction Stop\)\.(?:Source|Path)/u);
assert.ok(resolved, 'Resolve an executable application path without an alias or fallback');
const compiler = '\\$' + resolved[1];
const version = probe.search(new RegExp('&\\s+' + compiler + '\\s+--version', 'u'));
const checked = probe.search(/if\s*\(\s*\$LASTEXITCODE\s*-ne\s*0\s*\)\s*\{\s*exit\s+\$LASTEXITCODE\s*\}/u);
const exported = ['CC', 'CXX'].map(name =>
  probe.search(new RegExp(`["']${name}=${compiler}["']`, 'u')));
const destination = probe.search(/Add-Content\b[^\n]*-LiteralPath\s+\$env:GITHUB_ENV\b/u);
assert.ok(version >= 0 && checked > version && exported.every(index => index > checked) &&
  destination > Math.max(...exported),
  'Both compiler paths must be exported only after a successful version probe');
assert.doesNotMatch(windows, /CMAKE_(?:C_COMPILER|CXX_COMPILER|GENERATOR_TOOLSET)|-T\s*(?:ClangCL|LLVM)/u);

const warmer = readFileSync(process.argv[3], 'utf8').replaceAll('\r\n', '\n');
const warmSelection = warmer.indexOf('Get-Command clang-cl.exe');
const warmStart = warmer.lastIndexOf('\n      - name:', warmSelection);
const warmEnd = warmer.indexOf('\n      - name:', warmStart + 1);
assert.ok(warmSelection >= 0 && warmEnd > warmSelection && warmEnd < warmer.search(/\bcargo\s/u),
  'The Windows cache producer must select the compiler before Cargo');
const warmProbe = warmer.slice(warmStart, warmEnd);
assert.match(warmProbe, /\n        if: runner\.os == 'Windows'\n/u);
assert.match(warmProbe, /shell: pwsh\n/u);
assert.match(warmProbe, /timeout-minutes: 1\n/u);
assert.doesNotMatch(warmProbe, /continue-on-error:/u);
const commandBody = value => value.slice(value.indexOf('\n        run: |\n'));
assert.equal(commandBody(warmProbe), commandBody(probe),
  'The Windows cache producer and Desktop consumer must use the same verified compiler');
NODE

# Cover the deployed Control Plane on Linux and keep native client boundaries
# in their own platform jobs.
"${NODE:-node}" --input-type=module - "$script_dir/../../.github/workflows/premerge.yml" "$script_dir/../test-desktop-linux-native" "$script_dir/code-mode-package-scope.mjs" <<'NODE'
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const workflow = readFileSync(process.argv[2], 'utf8').replaceAll('\r\n', '\n');
function job(id) {
  const heading = `\n  ${id}:\n`;
  const start = workflow.indexOf(heading);
  assert.ok(start >= 0, 'Missing pre-merge job ' + id);
  return workflow.slice(start + heading.length).split(/\n  [\w-]+:\n/u, 1)[0];
}

const macos = job('macos-native');
const windowsRuntime = job('windows-runtime');
const windowsDesktop = job('windows-desktop');
const packages = job('code-mode-packages');
const eligibility = job('eligibility');
const checkout = eligibility.split('Check out the trusted package classifier')[1].split('      - name:')[0];
assert.match(checkout, /ref: \$\{\{ github\.event\.pull_request\.base\.sha \}\}/u);
assert.match(checkout, /path: \.ci-trusted/u);
assert.match(checkout, /persist-credentials: false/u);
const scope = eligibility.split('Select native code-mode package acceptance')[1].split('        run: |\n')[1];
const tmp = mkdtempSync(join(tmpdir(), 'colossus-package-scope-'));
const classifier = 'scripts/ci/code-mode-package-scope.mjs';
const file = filename => ({filename, status: 'modified'});
const docs = file('docs/develop/ci-cd.md');
const gh = `gh() {
  if [[ "$*" == *"--paginate --slurp"* ]]; then
    printf '%s' "$PAGES"
  elif test -f pr-read; then
    printf '%s\\t%s\\t%s\\n' "$AFTER_HEAD" "$AFTER_BASE" "$COUNT"
  else
    : > pr-read
    printf 'head\\tbase\\t%s\\n' "$COUNT"
  fi
}`;
function classify(pages, count = pages.flat().length, afterHead = 'head', afterBase = 'base') {
  const output = join(tmp, 'scope-output');
  writeFileSync(output, '');
  rmSync(join(tmp, 'pr-read'), {force: true});
  execFileSync('bash', ['-c', gh + '\n' + scope], {
    cwd: tmp, encoding: 'utf8',
    env: {...process.env, PAGES: JSON.stringify(pages), COUNT: String(count),
          AFTER_HEAD: afterHead, AFTER_BASE: afterBase, EXPECTED_HEAD_SHA: 'head', EXPECTED_BASE_SHA: 'base',
          GITHUB_REPOSITORY: 'owner/project', PR_NUMBER: '1', RUNNER_TEMP: '.', GITHUB_OUTPUT: 'scope-output'},
  });
  return readFileSync(output, 'utf8').trim();
}
try {
  assert.equal(classify([[docs]]), 'code_mode_packages=true', 'base predates the classifier');
  mkdirSync(join(tmp, '.ci-trusted/scripts/ci'), {recursive: true});
  copyFileSync(process.argv[4], join(tmp, '.ci-trusted', classifier));
  assert.equal(classify([[docs], [file('README.md')]]), 'code_mode_packages=false');
  for (const path of [classifier, 'scripts/stage-ripgrep.mjs', 'release/ripgrep.json', 'scripts/ci/installed-code-mode.py',
    'scripts/install-workspace-runtime.py', 'scripts/tests/test_workspace_runtime.py',
    'crates/colossus-cli/src/cli.rs', 'crates/colossus-cli/src/commands.rs', 'crates/colossus-cli/src/configuration.rs',
    'crates/colossus-sandbox/src/managed_runtime.rs',
    'crates/colossus-policy/src/code_workspace.rs', 'crates/colossus-sandbox/src/code_workspace.rs',
    'crates/colossus-sandbox/src/filesystem/publication.rs', 'crates/colossus-sandbox/src/filesystem/project_transfer.rs',
    'crates/colossus-sandbox/src/process.rs', 'crates/colossus-policy/src/kernel.rs',
    'crates/colossus-runtime/src/composition.rs', 'crates/colossus-sandbox/src/common.rs', 'crates/colossus-sandbox/src/helper.rs',
    'crates/colossus-runtime/src/process_sessions/code_workspace.rs',
    'crates/colossus-runtime/src/gateway_tool_dispatch/workspace.rs',
    'crates/colossus-home/src/confined.rs']) {
    assert.equal(classify([[file(path)]]), 'code_mode_packages=true', path);
  }
  const renamed = {filename: 'docs/moved.md', previous_filename: 'release/install.sh', status: 'renamed'};
  assert.equal(classify([[renamed]]), 'code_mode_packages=true');
  assert.equal(classify([[docs]], 2), 'code_mode_packages=true', 'missing page');
  assert.equal(classify([[docs], [docs]]), 'code_mode_packages=true', 'duplicate replaces a missing file');
  assert.equal(classify([[docs]], 3000), 'code_mode_packages=true', 'GitHub file cap');
  assert.equal(classify([[docs]], 1, 'head', 'new-base'), 'code_mode_packages=true', 'base changed during pagination');
  assert.throws(() => classify([[docs]], 1, 'new-head'), 'head changed during pagination');
} finally {
  rmSync(tmp, {recursive: true, force: true});
}
assert.match(packages, /needs: eligibility/u);
assert.match(packages, /permissions:\n      contents: read/u);
assert.match(packages, /ref: \$\{\{ github\.event\.pull_request\.head\.sha \}\}/u);
assert.match(packages, /persist-credentials: false/u);
assert.doesNotMatch(packages, /secrets\.|id-token:|contents: write|upload-artifact|release-signing/u);
for (const [runner, target] of [
  ['macos-15-intel', 'x86_64-apple-darwin'], ['macos-15', 'aarch64-apple-darwin'],
  ['ubuntu-24.04', 'x86_64-unknown-linux-musl'], ['ubuntu-24.04-arm', 'aarch64-unknown-linux-musl'],
  ['windows-2025', 'x86_64-pc-windows-msvc'], ['windows-11-arm', 'aarch64-pc-windows-msvc'],
]) assert.ok(packages.includes(`runner: ${runner}, target: ${target}`));
assert.match(packages, /scripts\/ci\/release-unix\.sh/u);
assert.match(packages, /scripts\/ci\/release-windows\.ps1/u);
assert.match(packages, /codesign --verify --strict/u);
assert.match(job('gate'), /true:success\|false:skipped/u);
for (const native of [macos, windowsRuntime, windowsDesktop]) {
  assert.doesNotMatch(native, /\bcolossus-cloud-server\b/u);
}
assert.match(macos, /--test native_lifecycle -- --ignored/u);
for (const terminal of [macos, windowsRuntime]) {
  assert.match(terminal, /cargo test --locked -p colossus-terminal --lib/u);
}
assert.match(windowsDesktop, /--test windows_lifecycle -- --ignored/u);
assert.match(windowsDesktop, /scripts\/ci\/windows-desktop-test-runner\.ps1/u);
assert.match(windowsDesktop, /cargo test --locked --manifest-path apps\/desktop\/src-tauri\/Cargo\.toml --lib --config "target\.x86_64-pc-windows-msvc\.runner=\$command"\n/u);
assert.match(job('linux-rust-integration'), /run: cargo xtask check rust/u);
assert.match(readFileSync(process.argv[3], 'utf8'),
  /managed_sidecar_cloud_run_isolated_and_application_exit_disconnects -- --ignored/u);
NODE

# The browser image publisher must verify embedded signatures before sealing
# and after install. Other installer and CLI checks keep their existing policy.
"${NODE:-node}" --input-type=module - "$script_dir/../../.github/workflows/release.yml" "$script_dir/../stage-browser-windows-preview.ps1" <<'NODE'
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';

const [releasePath, stagePath] = process.argv.slice(2);
const release = readFileSync(releasePath, 'utf8').replaceAll('\r\n', '\n');
const stage = readFileSync(stagePath, 'utf8').replaceAll('\r\n', '\n');
const stageCheck = /verify-authenticode\.ps1'\) -Path \$Image\.FullName -RequireEmbeddedSignature/u;
const installedCheck = /verify-authenticode\.ps1 -Path \$image\.FullName -RequireEmbeddedSignature/u;
assert.match(stage, stageCheck);
assert.ok(stage.search(stageCheck) < stage.indexOf("'inventory'"),
  'Seal only after checking every signed browser image');
assert.match(release, /stage-browser-windows-preview\.ps1 -Phase seal[^\n]*-RequireSignatures/u);
assert.match(release, installedCheck);
assert.equal((release.match(/-RequireEmbeddedSignature\b/gu) ?? []).length, 1,
  'Only the installed browser image loop opts into the embedded verifier');
const installedInventoryGuard = release.indexOf('installed signed browser inventory failed');
assert.ok(installedInventoryGuard >= 0 && installedInventoryGuard < release.search(installedCheck),
  'Verify the installed browser inventory before checking its signatures');
NODE

# The optional R2 backend must not replace the GitHub read-only fallback when
# fork PRs have no secrets, and must never write with a read credential.
r2_env_file=$(mktemp)
trap 'rm -f "$r2_env_file"' EXIT HUP INT TERM
GITHUB_ENV=$r2_env_file "$script_dir/configure-sccache-r2.sh" read >/dev/null
test ! -s "$r2_env_file"
R2_BUCKET=colossus-sccache \
R2_ENDPOINT=https://0123456789abcdef0123456789abcdef.r2.cloudflarestorage.com \
R2_REGION=auto R2_ACCESS_KEY_ID=test-read R2_SECRET_ACCESS_KEY=test-secret \
GITHUB_ENV=$r2_env_file "$script_dir/configure-sccache-r2.sh" read >/dev/null
grep -Fx 'SCCACHE_GHA_ENABLED=false' "$r2_env_file" >/dev/null
grep -Fx 'SCCACHE_S3_RW_MODE=READ_ONLY' "$r2_env_file" >/dev/null
grep -Fx 'AWS_ACCESS_KEY_ID=test-read' "$r2_env_file" >/dev/null
if grep -Fx 'SCCACHE_S3_RW_MODE=READ_WRITE' "$r2_env_file" >/dev/null; then
    printf 'read-only R2 configuration unexpectedly allowed writes\n' >&2
    exit 1
fi
if R2_BUCKET=colossus-sccache \
    R2_ENDPOINT=https://0123456789abcdef0123456789abcdef.r2.cloudflarestorage.com/colossus-sccache \
    R2_REGION=auto R2_ACCESS_KEY_ID=test-write R2_SECRET_ACCESS_KEY=test-secret \
    GITHUB_ENV=$r2_env_file "$script_dir/configure-sccache-r2.sh" write >/dev/null 2>&1; then
    printf 'R2 endpoint with a bucket path unexpectedly succeeded\n' >&2
    exit 1
fi
R2_BUCKET=colossus-sccache \
R2_ENDPOINT=https://0123456789abcdef0123456789abcdef.r2.cloudflarestorage.com \
R2_REGION=auto R2_ACCESS_KEY_ID=test-write R2_SECRET_ACCESS_KEY=test-secret \
GITHUB_ENV=$r2_env_file "$script_dir/configure-sccache-r2.sh" write >/dev/null
grep -Fx 'SCCACHE_S3_RW_MODE=READ_WRITE' "$r2_env_file" >/dev/null
rm -f "$r2_env_file"
trap - EXIT HUP INT TERM

"${NODE:-node}" --test "$script_dir/cargo-sccache.test.mjs"
"${NODE:-node}" --test "$script_dir/sdk-release.test.mjs"
"${NODE:-node}" --test "$script_dir/homebrew-formula.test.mjs"
"${NODE:-node}" --test "$script_dir/ripgrep-pin.test.mjs"
"${NODE:-node}" --test "$script_dir/release-oci.test.mjs"
"${NODE:-node}" --test "$script_dir/control-plane-assets.test.mjs"
"${NODE:-node}" --test "$script_dir/control-plane-chart.test.mjs"
"${NODE:-node}" --test "$script_dir/documentation-redirects.test.mjs"
"${NODE:-node}" --test "$script_dir/documentation-candidate.test.mjs"
"${NODE:-node}" --test "$script_dir/release-source-version.test.mjs"
"${NODE:-node}" --test "$script_dir/release-readiness.test.mjs"
"${NODE:-node}" --test "$script_dir/browser-pki-evidence.test.mjs"
"${NODE:-node}" --test "$script_dir/release-notes.test.mjs"
"${NODE:-node}" --test "$script_dir/../development-launch.test.mjs"

# Verify the complete checked-in style guide without contacting upstream.
"${PYTHON:-python3}" -B -X warn_default_encoding -W error::EncodingWarning -m unittest discover \
    -s "$script_dir/../tests" -p 'test_google_style_guide.py'

# Exercise offline install integrity and match the sandbox package fingerprint.
"${PYTHON:-python3}" -B -m unittest discover \
    -s "$script_dir/../tests" -p 'test_workspace_runtime.py'

# These offline integrity and harness tests use synthetic archives and executable
# fixtures. The selected Python needs cryptography for PKI input contracts; see
# docs/develop/testing.md. Ordinary CI never downloads CEF or launches Chromium.
"${PYTHON:-python3}" -B -m unittest discover \
    -s "$script_dir/../../native/browser/scripts" -p 'test_*.py'
"${PYTHON:-python3}" -B -m unittest discover \
    -s "$script_dir/../../native/browser/tls-broker/scripts" -p 'test_*.py'
