import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import {
  copyFileSync,
  mkdirSync,
  mkdtempSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { delimiter, dirname, join } from "node:path";
import test from "node:test";

function verifySources(t, files, { policyExit = 0 } = {}) {
  const root = mkdtempSync(join(tmpdir(), "colossus-release-readiness."));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const bin = join(root, "bin");
  mkdirSync(bin);
  mkdirSync(join(root, "release"));
  copyFileSync(
    new URL("../../release/verify-release-readiness.sh", import.meta.url),
    join(root, "release/verify-release-readiness.sh"),
  );
  // The source inventory guard uses real Git. Only unrelated compiler/scanner
  // prerequisites are stubbed so these cases cannot invoke full release builds.
  for (const [tool, version] of [
    ["rustc", "rustc 1.96.0 (fixture)"],
    ["cargo-deny", "cargo-deny 0.20.2"],
    ["cargo-audit", "cargo-audit 0.22.2"],
    ["cargo", ""],
  ]) {
    writeFileSync(
      join(bin, tool),
      `#!/bin/sh\nif [ "$1" = --version ]; then printf '%s\\n' '${version}'; fi\nexit 0\n`,
      { mode: 0o755 },
    );
  }
  // The source guard uses real Git. This controlled policy boundary proves the
  // exact root-only invocation and failure propagation without running scanners.
  writeFileSync(
    join(bin, "python3"),
    [
      "#!/bin/sh",
      'if [ "$#" -ne 3 ] || [ "$1" != -B ] || [ "$2" != scripts/ci/dependency-policy.py ] || [ "$3" != --root-only ]; then',
      "  printf 'unexpected dependency policy invocation\\n' >&2",
      "  exit 91",
      "fi",
      'exit "$COLOSSUS_RELEASE_POLICY_FIXTURE_EXIT"',
      "",
    ].join("\n"),
    { mode: 0o755 },
  );
  for (const file of files) {
    const path = join(root, file);
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, "# source inventory fixture\n");
  }
  const git = (...args) => {
    const result = spawnSync("git", args, { cwd: root, encoding: "utf8" });
    assert.equal(result.status, 0, result.stderr);
  };
  git("-c", "init.templateDir=", "init", "--quiet");
  if (files.length) git("add", "--", ...files);
  return spawnSync("sh", ["release/verify-release-readiness.sh"], {
    cwd: root,
    encoding: "utf8",
    env: {
      ...process.env,
      PATH: bin + delimiter + process.env.PATH,
      PYTHON: "python3",
      COLOSSUS_RELEASE_POLICY_FIXTURE_EXIT: String(policyExit),
    },
    timeout: 10_000,
  });
}

test("release readiness permits maintained SDK, build, and plugin Python sources", (t) => {
  const result = verifySources(t, [
    "sdk/python/src/colossus_sdk/client.py",
    "deploy/documentation/build-config.py",
    "crates/colossus-code-mode/guest/build.py",
    "scripts/ci/installed-code-mode.py",
    "scripts/install-workspace-runtime.py",
    "scripts/tests/test_workspace_runtime.py",
    "scripts/ci/normalize_python_sdist.py",
    "scripts/ci/dependency-policy.py",
    "scripts/ci/test-dependency-policy.py",
    "native/browser/scripts/component.py",
    "native/browser/scripts/test_component.py",
    "native/browser/scripts/run_probe.py",
    "native/browser/scripts/test_probe.py",
    "native/browser/scripts/run_host_probe.py",
    "native/browser/scripts/test_host_probe.py",
    "native/browser/scripts/host_capture_probe.py",
    "native/browser/scripts/test_host_capture_probe.py",
    "native/browser/scripts/host_transfer_probe.py",
    "native/browser/scripts/test_host_transfer_probe.py",
    "native/browser/scripts/elf_order.py",
    "native/browser/scripts/test_elf_order.py",
    "native/browser/scripts/run_host_pki_probe.py",
    "native/browser/scripts/run_renderer_custody_probe.py",
    "native/browser/scripts/test_renderer_custody_probe.py",
    "native/browser/scripts/pki_fixture_proxy.py",
    "native/browser/scripts/stage_macos.py",
    "scripts/desktop-browser-macos.py",
    "native/browser/scripts/stage_host_macos.py",
    "native/browser/scripts/test_stage_macos.py",
    "native/browser/scripts/test_launcher_macos.py",
    "native/browser/scripts/stage_windows.py",
    "native/browser/scripts/test_stage_windows.py",
    "native/browser/scripts/windows_development.py",
    "native/browser/scripts/windows_preview.py",
    "native/browser/scripts/windows_pki_store.py",
    "native/browser/scripts/run_windows_pki_probe.py",
    "native/browser/scripts/test_system_trust_win.py",
    "native/browser/scripts/pki_fixture.py",
    "native/browser/scripts/pki_fixture_material.py",
    "native/browser/scripts/pki_fixture_private.py",
    "native/browser/scripts/pki_fixture_retirement.py",
    "native/browser/scripts/test_pki_fixture_retirement.py",
    "native/browser/scripts/test_pki_fixture.py",
    "native/browser/scripts/stage_nss_tools.py",
    "native/browser/scripts/test_stage_nss_tools.py",
    "native/browser/scripts/stage_cli_browser_bundle.py",
    "native/browser/scripts/test_stage_cli_browser_bundle.py",
    "native/browser/scripts/run_core_macos_diagnostic.py",
    "native/browser/scripts/test_run_core_macos_diagnostic.py",
    "native/browser/scripts/mac_network_policies.py",
    "native/browser/scripts/test_mac_network_policies.py",
    "native/browser/scripts/macos_profile_crypto_fixture.py",
    "native/browser/scripts/test_macos_profile_crypto_fixture.py",
    "native/browser/scripts/owned_process_component.py",
    "native/browser/scripts/test_owned_process_component.py",
    "native/browser/scripts/test_owned_lock_metrics_seed.py",
    "native/browser/scripts/prepare_custody_front_probe.py",
    "native/browser/scripts/test_prepare_custody_front_probe.py",
    "native/browser/scripts/prepare_native_custody_acceptance.py",
    "native/browser/scripts/prepare_core_macos_owned.py",
    "native/browser/scripts/test_prepare_core_macos_owned.py",
    "native/browser/scripts/prepare_owned_custody_proof.py",
    "native/browser/scripts/test_prepare_owned_custody_proof.py",
    "native/browser/scripts/owned_pki_inputs.py",
    "native/browser/scripts/test_owned_pki_inputs.py",
    "native/browser/scripts/prepare_supervisor_sentinel.py",
    "native/browser/scripts/test_prepare_supervisor_sentinel.py",
    "native/browser/component/patches/macos-owned-process/verify.py",
    "native/browser/tls-broker/scripts/run_native_acceptance.py",
    "native/browser/tls-broker/scripts/test_run_native_acceptance.py",
    "crates/colossus-darwin-process/tests/audit_events/run.py",
    "examples/sdk/integration/server.py",
    "examples/sdk/provider-failure/server.py",
    "bundled-plugins/colossus/skills/security-review/scripts/init_review.py",
    "scripts/tests/test_security_review_workspace.py",
    "scripts/google_style_guide.py",
    "scripts/tests/test_google_style_guide.py",
  ]);
  assert.equal(result.status, 0, result.stderr);
  assert.match(result.stdout, /local release-readiness verification passed/u);
  assert.match(
    result.stdout,
    /\+ python3 -B scripts\/ci\/dependency-policy\.py --root-only/u,
  );
});

test("release readiness stops when the shared root-only policy fails", (t) => {
  const result = verifySources(t, [], { policyExit: 17 });
  assert.equal(result.status, 17, result.stderr);
  assert.match(
    result.stdout,
    /cargo deny --locked check -A license-not-encountered licenses sources bans/u,
  );
  assert.doesNotMatch(result.stdout, /cargo deny --manifest-path fuzz\/Cargo\.toml/u);
  assert.doesNotMatch(result.stdout, /local release-readiness verification passed/u);
});

for (const file of [
  "pyproject.toml",
  "colossus/runtime.py",
  "bundled-plugins/colossus/skills/security-review/scripts/unapproved.py",
  "scripts/tests/unapproved.py",
  "scripts/ci/unapproved.py",
  "native/browser/scripts/unapproved.py",
]) {
  test("release readiness rejects unapproved source " + file, (t) => {
    const result = verifySources(t, [file]);
    assert.equal(result.status, 1, result.stderr);
    assert.match(result.stderr, /retired root Python package/u);
    assert.doesNotMatch(
      result.stdout,
      /local release-readiness verification passed/u,
    );
  });
}
