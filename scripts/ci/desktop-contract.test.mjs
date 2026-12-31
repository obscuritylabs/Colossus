import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import {
  appendFileSync,
  chmodSync,
  copyFileSync,
  lstatSync,
  mkdtempSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  realpathSync,
  rmSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { execFileSync, spawnSync } from "node:child_process";
import test from "node:test";

const repository = resolve(dirname(fileURLToPath(import.meta.url)), "../..");

function read(relative) {
  return readFileSync(join(repository, relative), "utf8");
}

test("companion authority excludes generic event observation and listener control", () => {
  const companion = JSON.parse(
    read("apps/desktop/src-tauri/capabilities/developer-pet.json"),
  );
  const enabled = json("apps/desktop/src-tauri/tauri.conf.json").app.security.capabilities;
  assert.ok(
    enabled.includes(companion.identifier),
    "the companion capability must be enabled so its native commands survive pruning",
  );
  assert.equal(companion.local, true);
  assert.equal(companion.remote, undefined);
  assert.equal(companion.windows, undefined);
  assert.deepEqual(companion.webviews, ["developer-pet"]);
  assert.deepEqual(companion.permissions, [
    "allow-pet-context",
    "allow-pet-action",
  ]);
  for (const permission of [
    "core:event:allow-listen",
    "core:event:allow-unlisten",
    "core:window:allow-start-dragging",
    "allow-appshot-preview",
    "allow-attach-appshot",
    "allow-sync-pet-status",
  ]) {
    assert.ok(!companion.permissions.includes(permission), permission);
  }
});

test("certificate review authority belongs only to its exact trusted child", () => {
  const child = JSON.parse(
    read("apps/desktop/src-tauri/capabilities/client-identity-review.json"),
  );
  const main = JSON.parse(
    read("apps/desktop/src-tauri/capabilities/main-chat.json"),
  );
  const terminal = JSON.parse(
    read("apps/desktop/src-tauri/capabilities/terminal-pty.json"),
  );
  const permissions = [
    "allow-client-identity-review-context",
    "allow-finish-client-identity-review",
  ];
  assert.deepEqual(child.webviews, ["client-identity-review"]);
  assert.equal(child.windows, undefined);
  assert.equal(child.remote, undefined);
  assert.equal(child.local, true);
  assert.deepEqual(child.permissions, permissions);
  assert.ok(main.permissions.includes("allow-sync-client-identity-appearance"));
  for (const permission of permissions) {
    assert.ok(!main.permissions.includes(permission));
    assert.ok(!terminal.permissions.includes(permission));
  }
  assert.ok(
    !child.permissions.includes("allow-sync-client-identity-appearance"),
  );
  for (const path of [
    "apps/desktop/src-tauri/src/lib.rs",
    "apps/desktop/src-tauri/src/browser/acceptance.rs",
    "apps/desktop/src-tauri/src/browser/acceptance/client_identity.rs",
  ]) {
    const composition = read(path);
    assert.match(composition, /ClientIdentityReviewState::default\(\)/u, path);
    assert.match(composition, /TerminalPaneState::default\(\)/u, path);
    assert.match(composition, /client_identity_review::protocol::SCHEME/u, path);
    assert.match(composition, /client_identity_review::protocol::respond/u, path);
    assert.match(
      composition,
      /client_identity_review::client_identity_review_context/u,
      path,
    );
    assert.match(
      composition,
      /client_identity_review::finish_client_identity_review/u,
      path,
    );
    assert.match(
      composition,
      /client_identity_review::sync_client_identity_appearance/u,
      path,
    );
    assert.match(composition, /client_identity_review::handle_window_event/u, path);
  }
  const acceptance = read("apps/desktop/src-tauri/src/browser/acceptance.rs");
  assert.match(acceptance, /client_identity_review::controller_loading/u);
  assert.match(acceptance, /super::handle_window_event\(window, event\)/u);
  assert.match(acceptance, /run_lifecycle\(application, &completed\)/u);
});

test(
  "native computer diagnostics retain bounded stdout and stderr failure tails",
  { skip: process.platform !== "win32" },
  () => {
    const result = spawnSync(
      "pwsh",
      [
        "-NoProfile",
        "-NonInteractive",
        "-File",
        join(repository, "scripts/ci/computer-child-output.test.ps1"),
      ],
      { encoding: "utf8", timeout: 15000, maxBuffer: 32768, windowsHide: true },
    );
    assert.equal(result.status, 0, result.stderr || result.error?.message);
    assert.match(
      result.stdout,
      /PASS bounded stdout\/stderr retain UTF-8 failure tails/u,
    );
  },
);

test(
  "Windows stable and preview browser publication preserve signed admission",
  { skip: process.platform !== "win32" },
  () => {
    const result = spawnSync(
      "pwsh",
      ["-NoProfile", "-NonInteractive", "-File", join(repository, "scripts/ci/browser-release-policy.test.ps1")],
      { encoding: "utf8", timeout: 15000, maxBuffer: 32768, windowsHide: true },
    );
    assert.equal(result.status, 0, result.stderr || result.error?.message);
    assert.match(result.stdout, /PASS stable and preview browser admission preserves signing and sealed inputs/u);
  },
);

function filesUnder(directory) {
  return readdirSync(directory, { withFileTypes: true }).flatMap((entry) => {
    const path = join(directory, entry.name);
    return entry.isDirectory() ? filesUnder(path) : [path];
  });
}

function json(relative) {
  return JSON.parse(read(relative));
}

function directives(policy) {
  return new Map(
    policy.split(";").flatMap((raw) => {
      const tokens = raw.trim().split(/\s+/u).filter(Boolean);
      return tokens.length === 0 ? [] : [[tokens[0], tokens.slice(1)]];
    }),
  );
}

function digest(path) {
  return createHash("sha256").update(readFileSync(path)).digest("hex");
}

test("Desktop dropdowns use the app-owned accessible select control", () => {
  const sourceRoot = join(repository, "apps/desktop/src");
  const nativeSelects = filesUnder(sourceRoot)
    .filter((path) => path.endsWith(".tsx") && !path.endsWith(".test.tsx"))
    .filter((path) => /<select\b/u.test(readFileSync(path, "utf8")))
    .map((path) => path.slice(repository.length + 1));

  assert.deepEqual(nativeSelects, []);
  const dropdown = read("apps/ui/src/components/DropdownSelect.tsx");
  assert.match(dropdown, /role="combobox"/u);
  assert.match(dropdown, /role="listbox"/u);
  assert.match(dropdown, /role="option"/u);
  assert.match(dropdown, /createPortal/u);
});

test("Desktop surfaces use the shared theme and readable typography contracts", () => {
  const styles = read("apps/desktop/src/styles.css");
  const theme = read("apps/ui/styles/theme.css");
  const defaultDark = theme.match(/:root\s*\{([^}]+)\}/u)?.[1];
  const defaultLight = theme.match(/:root\[data-theme="light"\]\s*\{([^}]+)\}/u)?.[1];

  for (const token of [
    "--surface-selected",
    "--surface-overlay",
    "--focus-ring",
    "--scroll-thumb",
    "--code-surface",
    "--code-text",
    "--code-add-surface",
    "--code-delete-surface",
    "--purple-soft",
  ]) {
    for (const family of [defaultDark, defaultLight])
      assert.match(family ?? "", new RegExp(`${token}:`, "u"),
        `${token} must define dark and light values`);
  }

  assert.doesNotMatch(
    styles,
    /background(?:-color)?:\s*#[\da-f]{3,8}\b/iu,
    "component backgrounds must use semantic theme tokens",
  );
  assert.doesNotMatch(
    styles,
    /font-size:\s*0\.[0-6]\d*rem/iu,
    "visible Desktop copy must not be smaller than the caption token",
  );
  assert.match(
    styles,
    /\.artifact-workspace\s*\{[^}]*background:\s*var\(--main\);/su,
  );
  assert.match(
    styles,
    /\.artifact-preview\s*\{[^}]*background:\s*var\(--code-surface\);/su,
  );
  assert.match(
    styles,
    /\.file-code-scroll\s*\{[^}]*background:\s*var\(--code-surface\);/su,
  );
});

test("development Tauri configuration uses prepared native executables", () => {
  const config = json("apps/desktop/src-tauri/tauri.conf.json");
  assert.equal(config.build.removeUnusedCommands, true);
  assert.equal(config.bundle.active, true);
  assert.deepEqual(config.bundle.targets, ["app"]);
  assert.deepEqual(config.bundle.externalBin, [
    "binaries/colossus-sidecar",
    "binaries/colossus",
  ]);
  assert.equal(config.bundle.macOS.hardenedRuntime, true);
  assert.deepEqual(config.app.security.capabilities, [
    "main-chat",
    "terminal-pty",
    "command-approval",
    "client-identity-review",
    "developer-pet",
  ]);
  assert.deepEqual(config.plugins.updater, {
    endpoints: [],
    pubkey: "",
  });
});

test("Windows uninstall data deletion is opt-in, confirmed before mutation, and never used for updates", () => {
  const config = json("apps/desktop/src-tauri/tauri.windows.conf.json");
  assert.equal(config.bundle.windows.nsis.installerHooks, "installer-hooks.nsh");
  const hooks = read("apps/desktop/src-tauri/installer-hooks.nsh");
  assert.match(hooks, /\$DeleteAppDataCheckboxState = 1/u);
  assert.match(hooks, /\$UpdateMode <> 1/u);
  assert.match(hooks, /MB_DEFBUTTON2/u);
  assert.match(hooks, /\/SD IDNO/u);
  assert.match(hooks, /local conversations, provider and model configurations, saved Desktop credentials/u);
  assert.ok(hooks.indexOf("MessageBox MB_YESNO") < hooks.indexOf("ExecWait"));
  assert.ok(hooks.indexOf("CheckIfAppIsRunning") < hooks.indexOf("ExecWait"));
  assert.match(hooks, /IfErrors colossus_cleanup_failed/u);
  assert.match(hooks, /\$0 != 0/u);
  assert.match(hooks, /MB_RETRYCANCEL/u);
  assert.match(hooks, /\$0 = 2[\s\S]*Desktop data is still in use/u);
  assert.match(hooks, /\$0 = 3[\s\S]*could not verify that all Desktop data is safe/u);
  assert.match(hooks, /\$0 = 4[\s\S]*could not remove its saved credentials/u);
  assert.match(hooks, /\$0 = 5[\s\S]*Windows could not remove the Desktop data files/u);
  assert.match(hooks, /without selecting Delete application data/u);
  assert.doesNotMatch(hooks, /RMDir|DeleteRegKey|cmdkey|PowerShell/iu);
  const bridge = read("apps/desktop/src-tauri/src/lib.rs");
  assert.ok(bridge.indexOf("uninstall::run_if_requested()") < bridge.indexOf("SettingsStore::open_application()"));
  assert.ok(!bridge.slice(bridge.indexOf("tauri::generate_handler!")).includes("uninstall::"));
});

test("Windows Desktop seals signed releases in the required order", () => {
  const config = json("apps/desktop/src-tauri/tauri.windows.conf.json");
  assert.deepEqual(config.bundle.targets, ["nsis"]);
  assert.deepEqual(config.bundle.resources, {
    "binaries/colossus-bundle-manifest.json": "colossus-bundle-manifest.json",
  });
  assert.equal(config.bundle.windows.allowDowngrades, false);
  assert.deepEqual(config.bundle.windows.webviewInstallMode, {
    type: "offlineInstaller",
    silent: true,
  });
  assert.equal(config.bundle.windows.nsis.installMode, "currentUser");

  const packaging = read("scripts/package-desktop-windows.ps1");
  assert.match(packaging, /x86_64-pc-windows-msvc/u);
  assert.match(packaging, /"stable", "developer_preview"/u);
  assert.match(packaging, /COLOSSUS_DESKTOP_TEAM_ID -ne "OBSCURITY_LABS_LLC"/u);
  assert.match(packaging, /COLOSSUS_DESKTOP_TEAM_ID -ne "UNSIGNED"/u);
  assert.match(packaging, /"all", "build", "bind", "bundle", "finalize"/u);
  assert.match(
    packaging,
    /cargo metadata --locked --no-deps --format-version 1/u,
  );
  assert.match(packaging, /\$ReleaseVersion = \$BundledVersion/u);
  assert.match(
    packaging,
    /desktop release version \$ReleaseVersion must match bundled CLI version \$BundledVersion/u,
  );
  assert.equal((packaging.match(/cargo xtask desktop prepare/gu) ?? []).length, 1);
  assert.match(
    packaging,
    /\$PrepareOptions = @\(\)\s*if \(\$BrowserPreview\) \{\s*\$PrepareOptions \+= ["']--cli-only["']\s*\}\s*cargo xtask desktop prepare --profile release --target \$Target @PrepareOptions/u,
  );
  assert.match(
    packaging,
    /if \(\$BrowserPreview\) \{\s*(?:#[^\r\n]*\r?\n\s*)*cargo build --locked --release --package colossus-sidecar --bin colossus-sidecar `\s*--target \$Target --target-dir \$TargetRoot --features windows-browser-functional-preview/u,
  );
  assert.match(
    packaging,
    /Copy-Item -LiteralPath \(Join-Path \$TargetRoot "\$Target\/release\/colossus-sidecar\.exe"\) -Destination \$StagedSidecar -Force/u,
  );
  assert.match(packaging, /--no-sign/u);
  assert.match(packaging, /\[IO\.Path\]::GetTempPath\(\)/u);
  assert.match(packaging, /ConvertTo-Json -Compress -Depth 4/u);
  assert.match(packaging, /\[IO\.File\]::WriteAllText\(/u);
  assert.equal(packaging.match(/"--config", \$TauriOverridePath/gu)?.length, 2);
  assert.doesNotMatch(packaging, /\$VersionOverride/u);
  assert.match(packaging, /write-desktop-bundle-manifest\.mjs/u);
  assert.match(packaging, /stage-ripgrep\.mjs/u);
  assert.match(packaging, /--ripgrep \$StagedRipgrep/u);
  assert.match(packaging, /patch-desktop-manifest-binding\.mjs/u);
  const detach = packaging.indexOf("[IO.File]::Move");
  const binding = packaging.indexOf("patch-desktop-manifest-binding.mjs");
  assert.ok(detach >= 0 && detach < binding);
  assert.match(packaging, /\[IO\.File\]::Move\(\$Detached, \$Path, \$true\)/u);
  assert.doesNotMatch(packaging, /\[IO\.File\]::Replace/u);
  assert.match(packaging, /Get-FileHash[\s\S]*detached executable/u);
  assert.match(packaging, /"--bundles", "nsis"/u);
  assert.match(packaging, /sign-tauri-windows\.ps1/u);
  assert.match(packaging, /signCommand = \[ordered\]@\{/u);
  assert.match(packaging, /if \(\$Phase -eq "all"\) \{\s*\$BundleArguments \+= "--no-sign"/u);
  assert.match(packaging, /Tauri must patch the unsigned desktop executable before signing it/u);
  assert.match(packaging, /LastWriteTimeUtc -ge \$BundleStartedAtUtc/u);
  assert.match(packaging, /Get-FileHash/u);
  assert.match(packaging, /verify-authenticode\.ps1/u);
  const nestedVerification = packaging.indexOf('if ($Phase -eq "bind")');
  const mainBinding = packaging.indexOf('patch-desktop-manifest-binding.mjs', nestedVerification);
  const mainVerification = packaging.indexOf('if ($Phase -in @("bundle", "finalize"))', mainBinding);
  const installerVerification = packaging.indexOf('if ($Phase -eq "finalize")', mainVerification);
  assert.ok(nestedVerification < mainBinding && mainBinding < mainVerification);
  assert.ok(mainVerification < installerVerification);
  assert.equal(
    (packaging.match(/@\(\$StagedSidecar, \$StagedCli, \$StagedRipgrep\)/gu) ?? []).length,
    2,
  );

  const signer = read("scripts/ci/sign-tauri-windows.ps1");
  assert.match(signer, /Import-Module ArtifactSigning/u);
  assert.match(signer, /Invoke-ArtifactSigning/u);
  assert.match(signer, /verify-authenticode\.ps1/u);
  assert.match(signer, /"\.exe", "\.dll", "\.tmp"/u);
  assert.match(signer, /NSIS !uninstfinalize passes its PE uninstaller/u);
  assert.match(signer, /ReadUInt32\(\) -ne 0x00004550/u);
  assert.match(signer, /Tauri signing input has an invalid existing signature/u);
});

test("repository import keeps its action footer inside compact windows", () => {
  const styles = read("apps/desktop/src/styles.css");
  assert.match(
    styles,
    /\.repository-import-dialog\s*\{[^}]*grid-template-rows:\s*auto auto minmax\(0, 1fr\) auto;/su,
  );
  assert.match(
    styles,
    /\.repository-import-content\s*\{[^}]*min-height:\s*0;[^}]*height:\s*min\(420px, 44vh\);[^}]*overflow:\s*auto;/su,
  );
});

test("managed settings render compact switches instead of stretched native checkboxes", () => {
  const settings = read("apps/desktop/src/components/ManagedSettingsPane.tsx");
  const styles = read("apps/desktop/src/styles.css");
  assert.match(
    settings,
    /function SwitchInput[\s\S]*className="switch-input"[\s\S]*role="switch"/u,
  );
  assert.match(
    styles,
    /\.switch-input\s*\{[^}]*width:\s*34px;[^}]*height:\s*18px;[^}]*min-height:\s*18px;[^}]*padding:\s*0;[^}]*appearance:\s*none;[^}]*border-radius:\s*999px;/su,
  );
  assert.match(
    styles,
    /\.switch-input::after\s*\{[^}]*width:\s*12px;[^}]*height:\s*12px;[^}]*border-radius:\s*50%;/su,
  );
  assert.match(
    styles,
    /\.switch-input:checked::after\s*\{[^}]*transform:\s*translateX\(16px\);/su,
  );
});

test("session map renders compact switches instead of stretched native checkboxes", () => {
  const workspace = read("apps/ui/src/session/SessionWorkspace.tsx");
  const styles = read("apps/ui/styles/session.css");
  assert.equal(workspace.match(/role="switch"/gu)?.length, 2);
  assert.match(
    styles,
    /\.session-map-layers input,\s*\.session-map-lineage-toggle input\s*\{[^}]*width:\s*28px;[^}]*height:\s*15px;[^}]*min-height:\s*15px;[^}]*padding:\s*0;[^}]*appearance:\s*none;[^}]*border-radius:\s*999px;/su,
  );
  assert.match(
    styles,
    /\.session-map-layers input::after,\s*\.session-map-lineage-toggle input::after\s*\{[^}]*width:\s*11px;[^}]*height:\s*11px;[^}]*border-radius:\s*50%;/su,
  );
});

test("conversation activity markers stay centered on their timeline rail", () => {
  const styles = read("apps/desktop/src/styles.css");
  assert.match(
    styles,
    /\.run-activity-thread \.compact-tool-activity::before,\s*\.run-activity-thread \.feed-entry::before\s*\{[^}]*left:\s*-39px;[^}]*box-sizing:\s*border-box;[^}]*width:\s*8px;[^}]*height:\s*8px;/su,
  );
});

test("session topology uses a lazy-loaded read-only React Flow surface", () => {
  const workspace = read("apps/ui/src/session/SessionWorkspace.tsx");
  const graph = read("apps/ui/src/session/SessionTopologyGraph.tsx");
  const packageManifest = json("apps/ui/package.json");
  assert.equal(packageManifest.dependencies["@xyflow/react"], "12.11.3");
  assert.match(
    workspace,
    /lazy\(\(\)\s*=>\s*import\("\.\/SessionTopologyGraph"\)/u,
  );
  assert.match(graph, /<ReactFlow<SessionFlowNode, Edge>/u);
  assert.match(graph, /type:\s*"step"/u);
  assert.match(graph, /nodesDraggable=\{false\}/u);
  assert.match(graph, /nodesConnectable=\{false\}/u);
  assert.match(graph, /elementsSelectable=\{false\}/u);
  assert.doesNotMatch(workspace, /session-map-network/u);
});

test("release and development CSPs preserve the local-only boundary", () => {
  const { security } = json("apps/desktop/src-tauri/tauri.conf.json").app;
  const release = directives(security.csp);
  const development = directives(security.devCsp);
  assert.deepEqual(release.get("connect-src"), [
    "ipc:",
    "http://ipc.localhost",
  ]);
  assert.deepEqual(development.get("connect-src"), [
    "'self'",
    "ipc:",
    "http://ipc.localhost",
    "ws://127.0.0.1:1420",
  ]);
  assert.deepEqual(release.get("script-src"), ["'self'"]);
  assert.deepEqual(release.get("style-src"), ["'self'"]);
  for (const directive of [
    "object-src",
    "base-uri",
    "frame-src",
    "child-src",
    "worker-src",
    "media-src",
    "form-action",
  ]) {
    assert.deepEqual(release.get(directive), ["'none'"]);
  }
  assert.equal(security.freezePrototype, true);
  const vite = read("apps/desktop/vite.config.ts");
  const xtermCompatibility = read(
    "apps/desktop/build/xterm-frozen-prototype.ts",
  );
  const d3ColorCompatibility = read(
    "apps/desktop/build/d3-color-frozen-prototype.ts",
  );
  assert.match(vite, /xtermFrozenPrototypeCompatibility\(\)/u);
  assert.match(vite, /d3ColorFrozenPrototypeCompatibility\(\)/u);
  assert.match(
    vite,
    /exclude:\s*\[[\s\S]*"@xterm\/xterm"[\s\S]*"@xyflow\/system"[\s\S]*"d3-color"[\s\S]*\]/u,
  );
  assert.match(xtermCompatibility, /Qn\|\|=Object\.create\(null\)/u);
  assert.match(
    d3ColorCompatibility,
    /Object\.defineProperty\(prototype, "constructor"/u,
  );

  const terminalProtocol = read(
    "apps/desktop/src-tauri/src/terminal_protocol.rs",
  );
  const terminalCspSource = terminalProtocol.match(
    /const TERMINAL_CSP: &str = "([^"]+)"/u,
  );
  assert.notEqual(terminalCspSource, null);
  const terminal = directives(terminalCspSource[1]);
  assert.deepEqual(terminal.get("script-src"), ["'self'"]);
  assert.deepEqual(terminal.get("connect-src"), [
    "ipc:",
    "http://ipc.localhost",
  ]);
  assert.deepEqual(terminal.get("style-src"), ["'self'", "'unsafe-inline'"]);
  for (const directive of [
    "object-src",
    "base-uri",
    "frame-src",
    "child-src",
    "worker-src",
    "media-src",
    "form-action",
  ]) {
    assert.deepEqual(terminal.get(directive), ["'none'"]);
  }
  assert.match(terminalProtocol, /webview_label\(\) != TERMINAL_WEBVIEW/u);
  assert.match(terminalProtocol, /request\.method\(\) != http::Method::GET/u);
  assert.match(
    read("apps/desktop/src-tauri/src/lib.rs"),
    /register_uri_scheme_protocol\(terminal_protocol::SCHEME/u,
  );
});

test("command review has isolated IPC and cannot authorize an effect without the native broker", () => {
  const capability = json(
    "apps/desktop/src-tauri/capabilities/command-approval.json",
  );
  const configuration = json("apps/desktop/src-tauri/tauri.conf.json");
  assert.ok(
    configuration.app.security.capabilities.includes(capability.identifier),
  );
  assert.deepEqual(capability.windows, ["command-approval"]);
  assert.equal(capability.local, true);
  assert.deepEqual(capability.permissions, [
    "allow-command-review-context",
    "allow-finish-command-review",
  ]);
  const protocol = read(
    "apps/desktop/src-tauri/src/command_review_protocol.rs",
  );
  const policy = directives(
    protocol.match(/const REVIEW_CSP: &str = "([^"]+)"/u)[1],
  );
  assert.deepEqual(policy.get("script-src"), ["'self'"]);
  assert.deepEqual(policy.get("connect-src"), ["ipc:", "http://ipc.localhost"]);
  for (const directive of [
    "object-src",
    "base-uri",
    "frame-src",
    "child-src",
    "worker-src",
    "media-src",
    "form-action",
  ])
    assert.deepEqual(policy.get(directive), ["'none'"]);
  const review = read("apps/desktop/src-tauri/src/command_review.rs");
  assert.match(review, /caller\.label\(\) != WINDOW/u);
  assert.match(
    review,
    /\.on_navigation\(crate::command_review_protocol::navigation_allowed\)/u,
  );
  assert.doesNotMatch(review, /\.respond_interaction\(/u);
  const commands = read("apps/desktop/src-tauri/src/commands.rs");
  const confirmation = commands.slice(commands.indexOf("async fn confirm_effect_approval("), commands.indexOf("fn native_dialog_field("));
  assert.doesNotMatch(confirmation, /blocking_show/u);
  assert.match(confirmation, /revalidate_after_lookup/u);
  assert.match(confirmation, /window\.is_current\(\)/u);
  assert.match(
    review,
    /let observed = lookup\.await\?;\s*if observed != \*expected \|\| !still_current\(\)/u,
  );
  const manifest = read("apps/desktop/src-tauri/Cargo.toml");
  assert.match(manifest, /required-features = \["approval-test-bridge"\]/u);
});

test("terminal PTY authority is isolated from the main WebView", () => {
  const main = json("apps/desktop/src-tauri/capabilities/main-chat.json");
  const terminal = json(
    "apps/desktop/src-tauri/capabilities/terminal-pty.json",
  );
  assert.deepEqual(main.webviews, ["main"]);
  assert.equal(main.windows, undefined);
  assert.equal(main.remote, undefined);
  assert.deepEqual(terminal.webviews, ["terminal"]);
  assert.equal(terminal.windows, undefined);
  assert.equal(terminal.remote, undefined);
  assert.equal(terminal.local, true);
  assert.deepEqual(terminal.permissions, [
    "allow-terminal-context",
    "allow-open-terminal",
    "allow-write-terminal",
    "allow-resize-terminal",
    "allow-signal-terminal",
    "allow-close-terminal",
  ]);
  const permissions = [...main.permissions, ...terminal.permissions];
  assert.equal(
    permissions.some((permission) => permission.includes("shell:")),
    false,
  );
  assert.equal(
    permissions.some((permission) => permission.includes("http:")),
    false,
  );
  assert.equal(
    permissions.some((permission) => permission.includes("fs:")),
    false,
  );
  const bridge = read("apps/desktop/src-tauri/src/terminal_commands.rs");
  assert.match(bridge, /\.on_navigation\(terminal_navigation_allowed\)/u);
  assert.match(bridge, /url\.scheme\(\) == "tauri"/u);
  assert.match(bridge, /url\.query\(\) == Some\("surface=terminal"\)/u);
  const terminalManager = read("apps/desktop/src-tauri/src/terminal.rs");
  assert.match(
    terminalManager,
    /const MACOS_SYSTEM_SHELL: &str = "\/bin\/zsh"/u,
  );
  assert.match(terminalManager, /TerminalKind::Shell/u);
  assert.match(terminalManager, /command\.env_clear\(\)/u);
  assert.match(terminalManager, /ColossusHome::ensure_at/u);
  const terminalProcess = read(
    "apps/desktop/src-tauri/src/terminal_process.rs",
  );
  assert.match(terminalProcess, /COLOSSUS_HOME/u);
  assert.match(
    terminalProcess,
    /minimal_windows_environment\(colossus_home\)/u,
  );
  assert.match(terminalProcess, /minimal_environment\(colossus_home\)/u);
  const managedRuntime = read("apps/desktop/src-tauri/src/managed_runtime.rs");
  assert.match(
    managedRuntime,
    /without_automatic_agent_instructions_for_diagnostics\(\)/u,
  );
  const dto = read("apps/desktop/src-tauri/src/dto.rs");
  assert.match(dto, /deny_unknown_fields/u);
});

test("main WebView exposes every advanced configuration, Space, Aside, thread lifecycle, and updater command it calls", () => {
  const main = json("apps/desktop/src-tauri/capabilities/main-chat.json");
  for (const permission of [
    "allow-delete-global-mcp-server",
    "allow-apply-managed-model-configuration",
    "allow-set-approval-mode",
    "allow-get-thread-delegate",
    "allow-get-session-map",
    "allow-create-space",
    "allow-list-spaces",
    "allow-select-space",
    "allow-rename-space",
    "allow-archive-space",
    "allow-restore-space",
    "allow-search-space-threads",
    "allow-list-asides",
    "allow-archive-thread",
    "allow-restore-thread",
    "allow-check-desktop-update",
    "allow-install-desktop-update",
  ]) {
    assert.ok(main.permissions.includes(permission), permission);
  }

  const bridge = read("apps/desktop/src-tauri/src/lib.rs");
  const api = read("apps/desktop/src/api.ts");
  const build = read("apps/desktop/src-tauri/build.rs");
  for (const command of [
    "delete_global_mcp_server",
    "apply_managed_model_configuration",
    "set_approval_mode",
    "get_thread_delegate",
    "get_session_map",
    "create_space",
    "list_spaces",
    "select_space",
    "rename_space",
    "archive_space",
    "restore_space",
    "search_space_threads",
    "list_asides",
    "archive_thread",
    "restore_thread",
    "check_desktop_update",
    "install_desktop_update",
  ]) {
    assert.match(bridge, new RegExp(`\\b${command}\\b`, "u"));
    assert.match(api, new RegExp(`"${command}"`, "u"));
    assert.match(build, new RegExp(`"${command}"`, "u"));
  }
  assert.doesNotMatch(bridge, /\bopen_workspace_terminal\b/u);
  assert.doesNotMatch(api, /"open_workspace_terminal"/u);
});

test("delegated-agent inspection is selected-Space scoped and releases only bounded child activity", () => {
  const command = read("apps/desktop/src-tauri/src/desktop_commands.rs");
  assert.match(command, /pub\(crate\) async fn get_thread_delegate/u);
  assert.match(command, /settings\.selected_space_id/u);
  assert.match(
    command,
    /state\.selected_target_id\(\)\.await\.as_deref\(\) != Some\(space_id\)/u,
  );
  assert.match(command, /managed_lifecycle_ready_for\(space_id\)/u);
  assert.match(command, /inspect_thread_delegate\(&parent_run_id, &job_id\)/u);

  const projection = read("crates/colossus-worker/src/delegate_inspection.rs");
  const productionProjection = projection.slice(
    0,
    projection.indexOf("#[cfg(test)]"),
  );
  assert.match(projection, /job\.parent_run_id != parent_run_id/u);
  assert.match(
    projection,
    /event\.context\.subagent_id\.as_deref\(\) != Some\(job_id\)/u,
  );
  assert.match(projection, /MAX_DELEGATE_ACTIVITIES: usize = 24/u);
  assert.match(projection, /MAX_ACTIVITY_TEXT_BYTES: usize = 64 \* 1024/u);
  assert.match(projection, /"tool\.call\.started\.v1"/u);
  assert.match(projection, /"tool\.call\.completed\.v1"/u);
  assert.doesNotMatch(
    productionProjection,
    /reasoning\.summary|model\.delta|system_message|provider_response/iu,
  );

  const renderer = read("apps/desktop/src/App.tsx");
  assert.match(
    renderer,
    /const parentRunId = participant\.parentRunId \?\? activeRun\.runId/u,
  );
  assert.match(
    renderer,
    /parentView\.run\.sessionId !== activeRun\.sessionId/u,
  );
  assert.match(renderer, /getThreadDelegate\(parentRunId, participant\.id\)/u);
  assert.match(renderer, /inspection\.parentRunId !== parentRunId/u);
  assert.doesNotMatch(renderer, /getRun\([^\n]*childRunId/u);
});

test("session map inspection is selected-Space scoped and releases bounded canonical records", () => {
  const command = read("apps/desktop/src-tauri/src/desktop_commands.rs").match(
    /pub\(crate\) async fn get_session_map\([\s\S]*?\n\}/u,
  )?.[0];
  assert.ok(command, "session map command must remain explicit");
  assert.match(
    command,
    /source_run_id\.is_empty\(\) \|\| source_run_id\.len\(\) > 128/u,
  );
  assert.match(command, /settings\.selected_space_id/u);
  assert.match(command, /managed_lifecycle_ready_for\(space_id\)/u);
  assert.match(command, /state\.selected_target\(space_id\)\.await/u);
  assert.match(
    command,
    /ensure_run_target\(&state, &target, &source_run_id\)\.await\?[\s\S]*?let verified = target[\s\S]*?\.get_conversation_with_proofs\([\s\S]*?run_id: source_run_id,[\s\S]*?discovery: discovery_proof,[\s\S]*?continuation: None,/u,
  );
  assert.equal(command.match(/\.get_conversation_with_proofs\(/gu)?.length, 1);
  assert.doesNotMatch(command, /\.get_run\(/u);
  assert.match(
    command,
    /if !verified\.source\.can_control\(\) \{\s*return Err\([\s\S]*?\.bind_runs\(&target, vec!\[verified\.response\.run\.run_id\.clone\(\)\]\)[\s\S]*?state\.managed_worker_for\(space_id\)[\s\S]*?\.inspect_session_map\(&verified\.response\.run\.session_id\)/u,
  );

  const projection = read(
    "crates/colossus-worker/src/session_map_inspection.rs",
  );
  assert.match(projection, /MAX_RECORDS_PER_FAMILY: usize = 32/u);
  assert.match(projection, /MAX_DOCUMENT_BYTES: usize = 16 \* 1024/u);
  assert.match(
    projection,
    /MemoryScope::Repository\(id\) => id == repository_id/u,
  );
  assert.match(projection, /MemoryScope::Session\(id\) => id == session_id/u);
  assert.match(projection, /list_subagents\(Some\(session_id\)/u);
  assert.match(projection, /list_tasks\(Some\(session_id\)/u);
  assert.match(projection, /list_research_runs\(Some\(session_id\)/u);
  assert.match(projection, /context_snapshots\(session_id\)/u);
  assert.match(projection, /bounded_snapshot_items/u);

  const renderer = read("apps/desktop/src/App.tsx");
  const request = renderer.match(
    /const requestSessionMap = useCallback\([\s\S]*?\n  \);/u,
  )?.[0];
  assert.ok(request, "session map request must remain explicit");
  assert.match(
    request,
    /route === null \|\| targetRoutes\.current\?\.isCurrent\(route\) !== true\)\s*return;[\s\S]*?getSessionMap\(\s*runId,\s*operationDiscoveryProof\(route\.targetId, runId\)\.discoveryProof,/u,
  );
  assert.match(
    request,
    /targetRoutes\.current\?\.isCurrent\(route\) === true &&\s*sessionMapRequest\.current === request &&\s*next\.sessionId === sessionId\s*\) \{\s*setSessionMap\(next\)/u,
  );
  for (const branch of ["catch", "finally"]) {
    assert.match(
      request,
      new RegExp(
        `${branch}[^\\{]*\\{\\s*if \\(\\s*targetRoutes\\.current\\?\\.isCurrent\\(route\\) === true &&\\s*sessionMapRequest\\.current === request`,
        "u",
      ),
    );
  }
  const api = read("apps/desktop/src/api.ts").match(
    /export function getSessionMap\([\s\S]*?\n\}/u,
  )?.[0];
  assert.ok(api, "session map transport must remain explicit");
  assert.match(
    api,
    /call\("get_session_map", \{\s*sourceRunId,\s*\.\.\.\(discoveryProof \? \{ discoveryProof \} : \{\}\),\s*\}\)/u,
  );
  assert.doesNotMatch(api, /sessionId|canControl|can_control/u);
  assert.match(
    renderer,
    /\["topology", "snapshots", "resources"\]\.includes\(\s*activeSessionWorkspaceView/u,
  );
  assert.match(
    renderer,
    /requestSessionMap\(run\.runId, run\.sessionId, false\)/u,
  );

  const workSurface = read("apps/desktop/src/components/WorkSurface.tsx");
  const detailsNavigation = workSurface.match(
    /function openSessionViewFromDetails[\s\S]*?\n  \}/u,
  )?.[0];
  assert.ok(
    detailsNavigation,
    "thread-details navigation helper must remain explicit",
  );
  assert.match(detailsNavigation, /changeSessionWorkspaceView\(view\)/u);
  assert.doesNotMatch(detailsNavigation, /setSessionWorkspaceView\(view\)/u);
});

test("Aside context stays canonical, selected-Space scoped, and out of metadata search", () => {
  const api = read("crates/colossus-api/src/runs.rs");
  assert.match(api, /pub struct RunBranch \{/u);
  assert.match(api, /pub source_run_id: String/u);
  assert.match(api, /pub source_message_count: u64/u);
  assert.match(api, /pub context_mode: RunBranchContextMode/u);
  assert.doesNotMatch(api, /struct RunBranch[\s\S]{0,300}prompt/u);

  const dto = read("apps/desktop/src-tauri/src/dto.rs");
  assert.match(
    dto,
    /context_mode: RunBranchContextMode::SourceRunConversation/u,
  );
  assert.match(dto, /source_message_count: 0/u);
  const rendererTypes = read("apps/desktop/src/types.ts");
  assert.doesNotMatch(rendererTypes, /sourceMessageCount/u);
  const runtime = read("crates/colossus-runtime/src/sessions_context.rs");
  assert.match(runtime, /RunBranchContextMode::Conversation/u);
  assert.match(runtime, /RunBranchContextMode::SourceRunConversation/u);
  assert.match(
    runtime,
    /ModelMessageRole::Tool\s*\| ModelMessageRole::ToolObservation => None/u,
  );

  const service = read("crates/colossus-api-runtime/src/service.rs");
  assert.match(service, /let \(source_message_count, context_mode\)/u);
  assert.match(service, /message\.run_id == source\.id/u);

  const commands = read("apps/desktop/src-tauri/src/commands.rs");
  assert.match(commands, /require_selected_space\(&settings, &target_id\)/u);
  assert.match(commands, /filter\(\|run: &RunDto\| !aside_sessions\.contains/u);

  const settings = read("apps/desktop/src-tauri/src/desktop_settings.rs");
  const asideRecord = settings.match(
    /pub\(crate\) struct AsideSetting \{(?<record>[\s\S]*?)\n\}/u,
  );
  assert.notEqual(asideRecord, null);
  assert.doesNotMatch(
    asideRecord.groups.record,
    /prompt|quote|message|tool_output/iu,
  );

  const search = read("apps/desktop/src-tauri/src/space_search.rs");
  assert.match(search, /settings\s*\.asides\s*\.iter\(\)\s*\.any/u);
  assert.doesNotMatch(search, /prompt|tool_output|selected_text/iu);
});

test("native capabilities use generated commands and exact main-controller event grants", () => {
  const build = read("apps/desktop/src-tauri/build.rs");
  const commandBlock = build.match(
    /const COMMANDS: &\[&str\] = &\[(?<commands>[\s\S]*?)\n\];/u,
  );
  assert.notEqual(commandBlock, null);
  const commands = new Set(
    [...commandBlock.groups.commands.matchAll(/"(?<command>[^"]+)"/gu)].map(
      (match) => match.groups.command,
    ),
  );
  const capabilityDirectory = "apps/desktop/src-tauri/capabilities";
  const capabilities = readdirSync(join(repository, capabilityDirectory))
    .filter((name) => name.endsWith(".json"))
    .sort()
    .map((name) => json(`${capabilityDirectory}/${name}`));
  const enabledCapabilities = new Set(
    json("apps/desktop/src-tauri/tauri.conf.json").app.security.capabilities,
  );
  for (const identifier of enabledCapabilities) {
    assert.ok(
      capabilities.some((capability) => capability.identifier === identifier),
      `enabled capability ${identifier} must have a native definition`,
    );
  }
  const coreEventPermissions = [
    "core:event:allow-listen",
    "core:event:allow-unlisten",
  ];
  const mainControllers = capabilities.filter(
    (capability) => capability.identifier === "main-chat",
  );
  assert.equal(mainControllers.length, 1);
  const mainController = mainControllers[0];
  assert.equal(mainController.local, true);
  assert.equal(mainController.remote, undefined);
  assert.equal(mainController.windows, undefined);
  assert.deepEqual(mainController.webviews, ["main"]);
  const allowedCommands = new Set();
  for (const capability of capabilities) {
    assert.deepEqual(
      capability.permissions
        .filter((permission) => permission.startsWith("core:"))
        .sort(),
      capability === mainController ? coreEventPermissions : [],
      `${capability.identifier} must retain its exact reviewed core event scope`,
    );
    for (const permission of capability.permissions) {
      if (coreEventPermissions.includes(permission)) {
        assert.equal(capability, mainController);
        continue;
      }
      assert.match(permission, /^allow-[a-z0-9-]+$/u);
      const command = permission.slice("allow-".length).replaceAll("-", "_");
      if (enabledCapabilities.has(capability.identifier)) {
        allowedCommands.add(command);
      }
      assert.ok(
        commands.has(command),
        `${capability.identifier} permission ${permission} is missing ${command} from build.rs COMMANDS`,
      );
    }
  }

  const rendererCommands = new Set(
    ["apps/desktop/src/api.ts", "apps/desktop/src/desktop-extras.ts"].flatMap(
      (path) =>
        [...read(path).matchAll(/\b(?:call|invoke)(?:<[^>]+>)?\(\s*"(?<command>[^"]+)"/gu)]
          .map((match) => match.groups.command),
    ),
  );
  for (const command of rendererCommands) {
    assert.ok(
      allowedCommands.has(command),
      `renderer command ${command} must be allowed by an enabled native capability`,
    );
  }
});

test("offline dictation authority is restricted to the main native controller", () => {
  const permissions = [
    "allow-dictation-status",
    "allow-get-dictation-settings",
    "allow-save-dictation-settings",
    "allow-download-dictation-model",
    "allow-cancel-dictation-download",
    "allow-choose-dictation-model",
    "allow-start-dictation",
    "allow-poll-dictation",
    "allow-control-dictation",
  ];
  const main = json("apps/desktop/src-tauri/capabilities/main-chat.json");
  for (const permission of permissions)
    assert.ok(main.permissions.includes(permission));
  for (const name of ["terminal-pty", "command-approval"]) {
    const other = json(`apps/desktop/src-tauri/capabilities/${name}.json`);
    for (const permission of permissions)
      assert.ok(!other.permissions.includes(permission));
  }
  const renderer = read("apps/desktop/src/dictation.ts");
  assert.doesNotMatch(
    renderer,
    /getUserMedia|MediaRecorder|AudioContext|FileReader|\bfetch\(/u,
  );
  const native = read("apps/desktop/src-tauri/src/dictation.rs");
  assert.equal(native.match(/require_controller\(&caller\)\?/gu)?.length, 9);
  const manifest = read("apps/desktop/src-tauri/Cargo.toml");
  assert.match(manifest, /colossus-native-dictation[^\n]*optional = true/u);
  const policy = directives(
    json("apps/desktop/src-tauri/tauri.conf.json").app.security.csp,
  );
  assert.deepEqual(policy.get("media-src"), ["'none'"]);
});

test("workspace file preview is read-only, bounded, and workspace-bound", () => {
  const main = json("apps/desktop/src-tauri/capabilities/main-chat.json");
  assert.ok(main.permissions.includes("allow-list-workspace-directory"));
  assert.ok(main.permissions.includes("allow-read-workspace-file"));

  const source = read("apps/desktop/src-tauri/src/workspace_files.rs");
  const implementation = source.slice(0, source.indexOf("#[cfg(test)]"));
  assert.match(implementation, /MAX_FILE_BYTES: u64 = 256 \* 1_024/u);
  assert.match(
    implementation,
    /settings\.selected_target_id != settings\.selected_space_id/u,
  );
  assert.match(
    implementation,
    /settings\.access_profile == AccessProfileSetting::Minimal/u,
  );
  assert.match(implementation, /revalidate_workspace\(workspace\)/u);
  assert.match(implementation, /OFlags::NOFOLLOW/u);
  assert.match(
    implementation,
    /colossus_windows_native::BoundPath::open_file/u,
  );
  assert.match(implementation, /binding\.revalidate\(\)/u);
  assert.doesNotMatch(
    implementation,
    /std::os::windows::fs::MetadataExt|file_index\(\)|volume_serial_number\(\)/u,
  );
  assert.match(implementation, /\.file_type\(\)\.is_symlink\(\)/u);
  assert.match(implementation, /"\.colossus"/u);
  assert.match(implementation, /"\.env"/u);
  assert.match(implementation, /"pem" \| "key"/u);
  assert.doesNotMatch(implementation, /write_all|create_dir|remove_file/u);
});

test("Space search indexes only bounded released thread metadata", () => {
  const source = read("apps/desktop/src-tauri/src/space_search.rs");
  const record = source.match(
    /struct ThreadSummaryRecord \{(?<fields>[\s\S]*?)\n\}/u,
  );
  assert.notEqual(record, null);
  assert.match(record.groups.fields, /space_id: String/u);
  assert.match(record.groups.fields, /run_id: String/u);
  assert.match(record.groups.fields, /session_id: String/u);
  assert.match(record.groups.fields, /title: String/u);
  assert.match(record.groups.fields, /mode: String/u);
  assert.match(record.groups.fields, /status: String/u);
  assert.match(record.groups.fields, /updated_at: String/u);
  assert.match(record.groups.fields, /archived: bool/u);
  assert.doesNotMatch(
    record.groups.fields,
    /prompt|message|tool|output|credential|secret|path/iu,
  );
  assert.match(source, /const MAX_TITLE_BYTES: usize = 512/u);
  assert.match(source, /const MAX_SEARCH_RESULTS: usize = 100/u);
  assert.match(
    source,
    /\(space\.archived \|\| record\.archived\) && !include_archived/u,
  );
  assert.match(source, /thread_archived: record\.archived/u);

  const dto = read("apps/desktop/src-tauri/src/desktop_dto.rs");
  const event = dto.match(
    /struct SpaceStatusEventDto \{(?<fields>[\s\S]*?)\n\}/u,
  );
  assert.notEqual(event, null);
  assert.doesNotMatch(
    event.groups.fields,
    /path|prompt|message|tool|output|credential|secret/iu,
  );
  const commands = read("apps/desktop/src-tauri/src/desktop_commands.rs");
  assert.match(commands, /app\.emit_to\(\s*tauri::EventTarget::webview\("main"\),\s*"space-status-changed"/u);
  assert.match(commands, /"space-attention"/u);
});

test("Managed Local trusted tool ceiling exactly matches declared built-ins", () => {
  const builtinSource = read("crates/colossus-tools/src/builtin.rs");
  const builtinSpecs = builtinSource.match(
    /pub fn builtin_specs\(\)[^{]*\{(?<body>[\s\S]*?)\n\}/u,
  );
  assert.notEqual(builtinSpecs, null);
  const extensionCalls = [
    ...builtinSpecs.groups.body.matchAll(
      /specs\s*\.\s*extend\s*\((?<expression>[\s\S]*?)\)\s*;/gu,
    ),
  ].map((match) => match.groups.expression.replace(/\s+/gu, ""));
  assert.deepEqual(extensionCalls.sort(), [
    "super::browser::browser_specs()",
    "super::computer::computer_specs()",
    "super::process_sessions::session_specs()",
    "super::workflows::workflow_specs()",
  ]);
  const builtinNames = [
    ...builtinSource.matchAll(/name: "([a-z][a-z0-9_.-]+)"\.into\(\)/gu),
  ].map((match) => match[1]);
  assert.ok(builtinNames.length > 0);
  assert.match(
    builtinSource,
    /specs\.extend\(super::process_sessions::session_specs\(\)\)/u,
  );
  const sessionDeclarations = read(
    "crates/colossus-tools/src/process_sessions.rs",
  ).match(/fn session_specs\(\)[^{]*\{\s*\[(?<names>[^\]]+)\]\s*\.into_iter\(\)/u);
  assert.notEqual(sessionDeclarations, null);
  builtinNames.push(
    ...[...sessionDeclarations.groups.names.matchAll(/"([a-z][a-z0-9_.-]+)"/gu)]
      .map((match) => match[1]),
  );
  assert.match(builtinSource, /specs\.extend\(super::workflows::workflow_specs\(\)\)/u);
  builtinNames.push(
    ...[...read("crates/colossus-tools/src/workflows.rs").matchAll(/(?:\(|name:\s*)"(workflow\.[a-z_.]+)"/gu)]
      .map((match) => match[1]),
  );
  assert.match(builtinSource, /specs\.extend\(super::browser::browser_specs\(\)\)/u);
  const browserSource = read("crates/colossus-tools/src/browser.rs");
  assert.match(
    browserSource,
    /#\[path = "browser_interactions\.rs"\]\s*mod interactions;/u,
  );
  const browserSpecs = browserSource.match(
    /fn browser_specs\(\)[^{]*\{(?<body>[\s\S]*?)\n\}/u,
  );
  assert.notEqual(browserSpecs, null);
  assert.match(browserSpecs.groups.body, /specs\.extend\(interactions::specs\(\)\)/u);
  for (const source of [
    browserSource,
    read("crates/colossus-tools/src/browser_interactions.rs"),
  ]) {
    builtinNames.push(
      ...[...source.matchAll(/(?:tool)?\(\s*"(browser\.[a-z_.]+)"/gu)]
        .map((match) => match[1]),
    );
  }
  assert.match(
    builtinSource,
    /specs\.extend\(super::computer::computer_specs\(\)\)/u,
  );
  const computerSpecs = read("crates/colossus-tools/src/computer.rs").match(
    /fn computer_specs\(\)[^{]*\{(?<body>[\s\S]*?)\n\}/u,
  );
  assert.notEqual(computerSpecs, null);
  builtinNames.push(
    ...[
      ...computerSpecs.groups.body.matchAll(
        /(?:tool)?\(\s*"(computer\.[a-z_.]+)"/gu,
      ),
    ].map((match) => match[1]),
  );

  const runtimeSource = read("apps/desktop/src-tauri/src/managed_tool_grant.rs");
  const grantStart = runtimeSource.indexOf("const TRUSTED_BUILTIN_TOOL_GRANT");
  const grantEnd = runtimeSource.indexOf("];", grantStart);
  assert.ok(grantStart >= 0 && grantEnd > grantStart);
  const grantSource = runtimeSource.slice(grantStart, grantEnd);
  assert.doesNotMatch(grantSource, /"[^"]*\*[^"]*"/u);
  const grantNames = [...grantSource.matchAll(/"([a-z][a-z0-9_.-]+)"/gu)].map(
    (match) => match[1],
  );

  // The evaluator is added after ordinary runtime tool discovery.
  assert.deepEqual(new Set(grantNames), new Set([...builtinNames, "code.exec"]));
  assert.equal(grantNames.length, new Set(grantNames).size);
});

test("Windows private storage is created with a protected native DACL", () => {
  const settingsSource = read("apps/desktop/src-tauri/src/desktop_settings.rs");
  const testModule = settingsSource.search(/^#\[cfg\(test\)\]\r?\nmod tests/mu);
  assert.notEqual(testModule, -1);
  const settings = settingsSource.slice(0, testModule);
  assert.match(
    settings,
    /colossus_windows_native::create_private_directory\(path\)/u,
  );
  assert.match(settings, /validate_private_owner_dacl\(\)/u);

  const native = read("crates/colossus-windows-native/src/windows.rs");
  assert.match(native, /CreateDirectoryW/u);
  assert.match(native, /SE_DACL_PROTECTED/u);
  assert.match(native, /SetSecurityDescriptorOwner/u);
  assert.match(native, /WinLocalSystemSid/u);
  assert.match(native, /WinBuiltinAdministratorsSid/u);
  assert.match(native, /parent\.revalidate\(\)/u);
});

test("CA bundle management stays native and exposes only sanitized trust metadata", () => {
  const main = json("apps/desktop/src-tauri/capabilities/main-chat.json");
  assert.ok(main.permissions.includes("allow-import-ca-bundle"));
  assert.ok(main.permissions.includes("allow-remove-ca-bundle"));

  const commands = read("apps/desktop/src-tauri/build.rs");
  const bridge = read("apps/desktop/src-tauri/src/lib.rs");
  for (const command of ["import_ca_bundle", "remove_ca_bundle"]) {
    assert.match(commands, new RegExp(`"${command}"`, "u"));
    assert.match(bridge, new RegExp(`\\b${command}\\b`, "u"));
  }

  const dto = read("apps/desktop/src-tauri/src/desktop_dto.rs");
  const caStatus = dto.slice(
    dto.indexOf("pub(crate) struct CaBundleStatusDto"),
    dto.indexOf("impl CaBundleStatusDto"),
  );
  assert.match(caStatus, /configured/u);
  assert.match(caStatus, /certificate_count/u);
  assert.match(caStatus, /fingerprints_sha256/u);
  assert.doesNotMatch(caStatus, /path|pem|source/u);

  const types = read("apps/desktop/src/types.ts");
  const rendererStatus = types.slice(
    types.indexOf("export interface CaBundleStatus"),
    types.indexOf("export interface DesktopCapabilities"),
  );
  assert.match(rendererStatus, /configured/u);
  assert.match(rendererStatus, /certificateCount/u);
  assert.match(rendererStatus, /fingerprintsSha256/u);
  assert.doesNotMatch(rendererStatus, /path|pem|source/u);
});

test("provider enrollment and external trust stay behind native UI", () => {
  const types = read("apps/desktop/src/types.ts");
  const configureRequest = types.slice(
    types.indexOf("export interface ConfigureManagedRuntimeRequest"),
    types.indexOf("export type CredentialAction"),
  );
  assert.match(configureRequest, /baseUrl/u);
  assert.match(configureRequest, /credentialId/u);
  assert.doesNotMatch(configureRequest, /apiKey|credentialValue|secretValue/u);
  const managedConfigurationRequest = types.slice(
    types.indexOf("export type CredentialAction"),
    types.indexOf("export interface ManagedFieldOverride"),
  );
  assert.match(managedConfigurationRequest, /baseUrl/u);
  assert.match(managedConfigurationRequest, /credentialAction/u);
  assert.doesNotMatch(
    managedConfigurationRequest,
    /apiKey|credentialValue|secret/u,
  );
  const managedSettingsContracts = types.slice(
    types.indexOf("export interface ManagedFieldOverride"),
    types.indexOf("export type TerminalKind"),
  );
  assert.doesNotMatch(
    managedSettingsContracts,
    /apiKey|credentialValue|secretValue/u,
  );

  const onboarding = read("apps/desktop/src/components/OnboardingSurface.tsx");
  assert.doesNotMatch(onboarding, /type=["']password["']/u);
  assert.match(onboarding, /API base URL/u);
  assert.match(onboarding, /enter your API key in a separate secure window/u);
  assert.match(onboarding, /saves the key encrypted on this computer/u);
  const modelEditor = read(
    "apps/desktop/src/components/ModelConfigurationEditor.tsx",
  );
  assert.match(modelEditor, /contextWindowTokens/u);
  assert.match(modelEditor, /maxOutputTokens/u);
  assert.match(modelEditor, /credentialAction/u);
  assert.doesNotMatch(
    modelEditor,
    /type=["']password["']|apiKey|credentialValue/u,
  );

  const enrollment = read("apps/desktop/src-tauri/src/provider_enrollment.rs");
  const enrollmentImplementation = enrollment.slice(
    0,
    enrollment.indexOf("#[cfg(test)]"),
  );
  assert.match(
    enrollmentImplementation,
    /colossus_native_credential_ui::prompt/u,
  );
  assert.match(enrollmentImplementation, /HostSecret/u);
  assert.doesNotMatch(
    enrollmentImplementation,
    /osascript|CredUI|Command::new/u,
  );
  assert.doesNotMatch(
    enrollmentImplementation,
    /api\.openai\.com|openrouter\.ai/u,
  );
  assert.doesNotMatch(enrollmentImplementation, /starts_with|sk-or-v1/u);

  const commands = read("apps/desktop/src-tauri/src/desktop_commands.rs");
  assert.match(commands, /fn reusable_provider_credential/u);
  assert.match(commands, /!request\.replace_credential/u);
  assert.match(commands, /provider\.kind == request\.provider_kind/u);
  assert.match(commands, /verify_reused_provider_credential/u);
  assert.match(commands, /fn confirm_provider_origins/u);
  assert.match(commands, /fn rollback_staged_provider_credentials/u);
  assert.match(commands, /fn reject_active_managed_runs/u);
  assert.match(commands, /request_provider_secret\(\s*credential_parent/u);
  assert.match(commands, /DesktopCredentials::for_settings/u);
  for (const action of ["Import", "Connect", "Select", "Remove"]) {
    assert.match(commands, new RegExp(`ExternalConsentAction::${action}`, "u"));
  }
  assert.match(commands, /Certificate SHA-256:/u);
  assert.match(commands, /\.blocking_show\(\)/u);
  assert.doesNotMatch(read("apps/desktop/src/App.tsx"), /window\.confirm/u);
});

test("release packaging records hashes only after nested signing", () => {
  const source = read("scripts/package-desktop-macos");
  const notaryGuard = source.indexOf('|| fail "stable Mac Desktop requires notarization"');
  const browser = source.indexOf('python3 -I -B "$script_dir/desktop-browser-macos.py" sign --app "$app"');
  const sidecar = source.indexOf('sign_one "$sidecar"');
  const cli = source.indexOf('sign_one "$cli"');
  const ripgrep = source.indexOf('sign_one "$rg"');
  const manifest = source.indexOf("write-desktop-bundle-manifest.mjs");
  const binding = source.indexOf("patch-desktop-manifest-binding.mjs");
  const main = source.indexOf('sign_one "$main"');
  const app = source.indexOf('sign_one "$app"');
  const browserCheck = source.indexOf('python3 -I -B "$script_dir/desktop-browser-macos.py" verify --app "$app"');
  const strip = source.indexOf('codesign --remove-signature "$executable"');
  assert.ok(notaryGuard >= 0 && notaryGuard < browser && browser < strip && strip < sidecar);
  assert.ok(source.slice(browser, strip).includes('for executable in "$sidecar" "$cli"'));
  assert.ok(sidecar >= 0 && sidecar < cli && cli < ripgrep && ripgrep < manifest);
  assert.match(source, /stage-ripgrep\.mjs/u);
  assert.match(source, /--ripgrep "\$rg"/u);
  assert.ok(manifest < binding && binding < main && main < app);
  assert.equal(/codesign\s+--force[^\n]*--deep/u.test(source), false);
  assert.match(source, /COLOSSUS_DESKTOP_NOTARY_KEYCHAIN/u);
  assert.match(source, /--keychain "\$notary_keychain" --wait/u);
  assert.match(source, /COLOSSUS_DESKTOP_RELEASE_VERSION/u);
  assert.match(source, /build --config "\$tauri_override" --no-sign/u);
  assert.match(source, /\n    build\)/u);
  assert.match(source, /\n    sign\)/u);
  assert.match(source, /Colossus Desktop\.unsigned\.zip/u);
  assert.match(source, /\/usr\/bin\/ditto -c -k --keepParent/u);
  assert.match(source, /Built credential-free unsigned/u);
  assert.match(source, /build mode rejects signing identity state/u);
  assert.match(source, /sign ABSOLUTE_APP_PATH/u);
  assert.match(source, /prepare_resources_directory/u);
  assert.match(
    source,
    /resources must remain inside the canonical application bundle/u,
  );
  assert.match(source, /COLOSSUS_DESKTOP_TEAM_ID/u);
  assert.match(source, /COLOSSUS_DESKTOP_RELEASE_CHANNEL/u);
  assert.match(source, /developer_preview \| validation_only/u);
  assert.match(source, /release_channel" = developer_preview/u);
  assert.match(source, /not notarized/u);
  assert.match(source, /--release-channel "\$release_channel"/u);
  assert.match(source, /--identifier "\$code_identifier"/u);
  assert.match(source, /TeamIdentifier=/u);
  assert.match(source, /com\.obscuritylabs\.colossus\.desktop\.sidecar/u);
  assert.match(source, /com\.obscuritylabs\.colossus\.desktop\.cli/u);
  assert.match(source, /Managed Local runtime intentionally rejects it/u);
  assert.match(source, /--executable "\$main"/u);
  assert.match(source, /--manifest "\$manifest"/u);
  const staple = source.indexOf('xcrun stapler staple "$app"');
  const validate = source.indexOf('xcrun stapler validate "$app"');
  assert.ok(app < browserCheck && browserCheck < staple && staple < validate);
  const postStapleSignature = source.indexOf(
    'codesign --verify --deep --strict --verbose=2 "$app"',
    staple,
  );
  const postStapleManifest = source.indexOf(
    'verify-desktop-bundle.mjs"',
    staple,
  );
  const archive = source.lastIndexOf("/usr/bin/ditto -c -k --keepParent");
  assert.ok(
    staple >= 0 &&
      validate < postStapleSignature &&
      postStapleSignature < postStapleManifest &&
      postStapleManifest < archive,
  );

  const build = read("apps/desktop/src-tauri/build.rs");
  assert.match(build, /"unsealed_release"/u);
  assert.match(build, /"0"\.repeat\(64\)/u);
  assert.match(build, /COLOSSUS_DESKTOP_TARGET_TRIPLE/u);
  assert.match(build, /COLOSSUS_DESKTOP_RELEASE_CHANNEL/u);
  assert.match(build, /cargo:rustc-env=\{TEAM_VARIABLE\}=\{team_id\}/u);
  assert.match(build, /"developer_preview" \| "validation_only"/u);
  assert.match(build, /team_id == "ADHOC"/u);
  assert.match(build, /schema_version: 2/u);
  assert.match(
    build,
    /env::var\("PROFILE"\)\.as_deref\(\) == Ok\("debug"\) && local\.is_file\(\)/u,
  );

  const runtime = read("apps/desktop/src-tauri/src/bundle.rs");
  assert.match(runtime, /env!\("COLOSSUS_DESKTOP_TEAM_ID"\)/u);
  assert.match(runtime, /env!\("COLOSSUS_DESKTOP_RELEASE_CHANNEL"\)/u);
  assert.match(runtime, /ReleaseChannel::DeveloperPreview/u);
  assert.match(runtime, /configured_team == "ADHOC"/u);
  assert.match(runtime, /Some\("not set"\)/u);
  assert.match(runtime, /ReleaseChannel::ValidationOnly/u);
  assert.match(runtime, /identifier != expected_identifier/u);
  assert.match(runtime, /team != expected_team/u);
  assert.match(runtime, /std::hint::black_box\(&RELEASE_MANIFEST_BINDING\)/u);
  assert.match(runtime, /rustix::fs::OFlags::NOFOLLOW/u);
  assert.match(runtime, /verify_release_manifest_binding/u);
  assert.match(runtime, /com\.obscuritylabs\.colossus\.desktop\.sidecar/u);
  assert.match(runtime, /com\.obscuritylabs\.colossus\.desktop\.cli/u);
});

test("Mac Chromium signing restores only the pinned framework links and seals inner code first", () => {
  const packaging = read("scripts/package-desktop-macos");
  assert.match(packaging, /1:aarch64-apple-darwin\)/u);
  assert.match(packaging, /0:\*\)\s+\[ "\$release_channel" != stable \] \|\| fail[^\n]*\n\s+unset COLOSSUS_DESKTOP_BROWSER_FUNCTIONAL_PREVIEW/u);
  assert.match(packaging, /-DUSE_SANDBOX=ON[\s\S]+-DCOLOSSUS_CEF_MAC_FUNCTIONAL_PREVIEW=ON/u);
  assert.match(packaging, /--bin colossus-native-browser-host --features macos-browser-functional-preview/u);
  assert.match(packaging, /set -- --features macos-browser-functional-preview/u);
  assert.match(packaging, /python3 -I -B "\$script_dir\/desktop-browser-macos\.py" stage --app "\$default_app"[\s\S]+ditto -c -k --keepParent --norsrc --noextattr/u);
  const browser = read("scripts/desktop-browser-macos.py");
  const seal = browser.slice(browser.indexOf("def seal("), browser.indexOf("def main("));
  assert.match(browser, /sys\.path\.insert\(0, str\(NATIVE \/ "scripts"\)\)/u);
  assert.match(browser, /SIGN = "\/usr\/bin\/codesign"/u);
  assert.match(browser, /LINKS = \{name: "Versions\/A\/" \+ name for name in \("Chromium Embedded Framework", "Libraries", "Resources"\)\}/u);
  assert.match(browser, /LINKS\["Versions\/Current"\] = "A"/u);
  assert.match(browser, /os\.readlink\(link\) == target[\s\S]+link\.unlink\(\)[\s\S]+inventory\.rename\(manifest\)/u);
  // An unsigned ZIP transports no links. The caller verifies extraction before
  // the signer restores the known links and rechecks the pinned inventory.
  let previous = -1;
  for (const step of [
    "require(not path.is_symlink()",
    "for name, target in LINKS.items():",
    "(framework / name).symlink_to(target)",
    "os.readlink(framework / name) == target",
    "initial = component.verify_installed(host, manifest)",
    'initial["executable"] == ENTRY and initial["platform"] == "macosarm64"',
    'entry["kind"] == "symlink" for entry in initial["files"]) == len(LINKS)',
    'require((team == "ADHOC") == (identity == "-")',
    "for target in [*libraries, framework, *bodies, *helpers, host]:",
    'args = [SIGN, "--force", "--sign", identity, "--options", "runtime"',
    "if target in bodies:",
    'NATIVE / "mac/development.entitlements.plist" if identity == "-"',
    'else SCRIPTS / "desktop-browser-macos.entitlements.plist"',
    'args.extend(["--entitlements", str(entitlements)])',
    "subprocess.run([*args, str(target)], check=True)",
    'component.installed_inventory(host, "macosarm64", ENTRY, manifest)',
    "component.verify_installed(host, manifest)",
    'subprocess.run([SIGN, "--verify", "--deep", "--strict", str(host)], check=True)',
    "inspect(path, team)",
    "binding(sidecar, (component.digest_file(manifest) + hashes[host] + hashes[body])",
  ]) {
    const position = seal.indexOf(step, previous + 1);
    assert.ok(position > previous, `missing or out-of-order Mac browser step: ${step}`);
    previous = position;
  }
  assert.match(browser, /"TeamIdentifier=" \+ expected in info/u);
  assert.match(browser, /"Authority=Developer ID Application: "[\s\S]+line\.startswith\("Timestamp="\)/u);
  assert.match(browser, /"--timestamp=none" if identity == "-" else "--timestamp"/u);
  assert.match(browser, /data\.count\(expected\) == 1/u);
  const permissions = read("scripts/desktop-browser-macos.entitlements.plist");
  assert.match(permissions, /<dict>\s*<key>com\.apple\.security\.cs\.allow-jit<\/key>\s*<true\/>\s*<\/dict>/u);
  assert.equal(permissions.match(/<key>/gu)?.length, 1);
  assert.doesNotMatch(browser, /shell\s*=|os\.(?:system|exec\w*|popen|spawn\w*)\(|subprocess\.(?!run\()\w+\(/u);
  for (const invocation of browser.matchAll(/subprocess\.run\(([^\n]+)/gu)) {
    assert.match(invocation[1], /^\[(?:SIGN, "(?:--verify|-d)"|\*args, str\(target\))/u);
  }
});

test("portable Desktop validation owns formatting and canonical line endings", () => {
  const attributes = read(".gitattributes");
  assert.match(attributes, /^\* text=auto eol=lf$/mu);

  const checks = read("xtask/src/checks/surfaces.rs");
  const desktopStart = checks.indexOf("pub(super) fn desktop");
  const docsStart = checks.indexOf("pub(super) fn docs", desktopStart);
  assert.ok(desktopStart >= 0 && docsStart > desktopStart);
  const desktop = checks.slice(desktopStart, docsStart);
  assert.match(
    desktop,
    /\.args\(\[\s*"fmt",\s*"--manifest-path",\s*"apps\/desktop\/src-tauri\/Cargo\.toml",\s*"--",\s*"--check",\s*\]\)/u,
  );
});

test("Mac Chromium jobs provision an available Apple silicon Python before packaging", () => {
  // The Ubuntu release-contract pin lacks a darwin-arm64 build. Check the
  // actions/python-versions manifest for this target when updating the pin.
  for (const [workflow, name, consumer] of [
    ["cache-warm", "macos-desktop-bundle", "./scripts/package-desktop-macos build"],
    ["premerge", "macos-desktop-bundle", "npm run tauri:bundle:macos -- build"],
    ["release", "desktop_macos_build", "./scripts/package-desktop-macos build"],
    ["release", "desktop_macos_smoke", "bash scripts/ci/verify-macos-desktop.sh"],
  ]) {
    const source = read(".github/workflows/" + workflow + ".yml");
    const job = source.split("\n  " + name + ":\n")[1]?.split(/^  [\w-]+:$/mu)[0];
    assert.ok(job, workflow + " needs " + name);
    assert.match(job, /^    runs-on: macos-15$/mu);
    const setup = job.split(/(?=^      - )/mu).filter(step => step.includes("uses: actions/setup-python@"));
    assert.equal(setup.length, 1);
    assert.match(setup[0], /^          python-version: 3\.13\.17$/mu);
    assert.doesNotMatch(setup[0], /continue-on-error:|^        if:/mu);
    assert.ok(job.indexOf(consumer) > job.indexOf(setup[0]));
  }
});

test("pre-merge desktop packaging declares its non-runnable trust channel", () => {
  const workflow = read(".github/workflows/premerge.yml");
  const acceptanceStart = workflow.indexOf("  macos-desktop-acceptance:");
  const bundleStart = workflow.indexOf("  macos-desktop-bundle:", acceptanceStart);
  const runtimeStart = workflow.indexOf("  windows-runtime:", bundleStart);
  const windowsDesktopStart = workflow.indexOf("  windows-desktop:", runtimeStart);
  const windowsEnd = workflow.indexOf("  fuzz:", windowsDesktopStart);
  assert.ok(
    acceptanceStart >= 0 &&
      bundleStart > acceptanceStart &&
      runtimeStart > bundleStart &&
      windowsDesktopStart > runtimeStart &&
      windowsEnd > windowsDesktopStart,
  );
  const acceptance = workflow.slice(acceptanceStart, bundleStart);
  const bundle = workflow.slice(bundleStart, runtimeStart);
  assert.match(acceptance, /npm run test:browser-native/u);
  assert.doesNotMatch(acceptance, /npm run tauri:build/u);
  assert.match(bundle, /COLOSSUS_DESKTOP_TEAM_ID: "ADHOC"/u);
  assert.match(bundle, /COLOSSUS_DESKTOP_RELEASE_CHANNEL: "validation_only"/u);
  assert.match(bundle, /Build validation-only ADHOC macOS bundle structure/u);
  assert.match(bundle, /COLOSSUS_DESKTOP_BROWSER_FUNCTIONAL_PREVIEW: "1"/u);
  assert.match(bundle, /npm run tauri:bundle:macos -- build/u);
  assert.match(bundle, /prepare-macos-signing\.sh[\s\S]+package-desktop-macos sign[\s\S]+verify-macos-desktop\.sh/u);
  assert.doesNotMatch(bundle, /release-signing|secrets\.|continue-on-error:/u);
  assert.doesNotMatch(bundle, /npm run test:browser-native/u);

  const windows = workflow.slice(runtimeStart, windowsDesktopStart);
  const windowsDesktop = workflow.slice(windowsDesktopStart, windowsEnd);
  assert.match(windows, /runs-on: windows-2025/u);
  assert.match(windowsDesktop, /runs-on: windows-2025/u);
  assert.match(windowsDesktop, /COLOSSUS_DESKTOP_TEAM_ID: "UNSIGNED"/u);
  assert.match(windowsDesktop, /cargo xtask desktop prepare --profile debug/u);
  assert.match(
    windowsDesktop,
    /cargo test --locked --manifest-path apps\/desktop\/src-tauri\/Cargo\.toml --lib/u,
  );
  assert.match(windows, /npm run typecheck/u);
  assert.match(windows, /npm run test/u);
  assert.match(windows, /npm run check:security/u);
  assert.doesNotMatch(windows, /npm run format:check/u);
  assert.doesNotMatch(windows, /run: npm run check\s*$/mu);
  assert.match(windows, /continue-on-error: true/u);
  assert.match(windows, /steps\.renderer_typecheck\.outcome/u);
  assert.match(windows, /steps\.renderer_tests\.outcome/u);
  assert.match(windows, /steps\.renderer_contracts\.outcome/u);
  assert.match(windows, /steps\.windows_native\.outcome/u);
  assert.match(
    windows,
    /cargo test --locked -p colossus-sdk --lib --features sidecar\s+native_sidecar::tests::ordinary_windows_instance_path_matches_its_bound_canonical_identity/u,
  );
  assert.match(
    windows,
    /if \(\$LASTEXITCODE -ne 0\) \{ exit \$LASTEXITCODE \}\s+cargo test --locked -p colossus-sdk --lib --features sidecar sidecar_agent_runs::tests/u,
  );
  assert.match(windows, /steps\.windows_sdk_path\.outcome/u);
  assert.match(windows, /steps\.worker_acceptance\.outcome/u);
  assert.match(windows, /steps\.computer_portable\.outcome/u);
  assert.match(windows, /"windows-computer-protocol-and-build=\$COMPUTER_OUTCOME"/u);
  assert.match(windows, /cargo test --locked --manifest-path native\/computer\/Cargo\.toml --all-targets/u);
  assert.match(windows, /cargo clippy --locked --manifest-path native\/computer\/Cargo\.toml --all-targets --all-features -- -D warnings/u);
  assert.match(windows, /cargo build --locked --manifest-path native\/computer\/Cargo\.toml --features native-test-driver --examples/u);
  assert.doesNotMatch(windows, /run: \.\/scripts\/ci\/computer-windows-native\.ps1/u);
  assert.match(windowsDesktop, /steps\.desktop_prepare\.outcome/u);
  assert.match(windowsDesktop, /steps\.native_clippy\.outcome/u);
  assert.match(windowsDesktop, /steps\.native_tests\.outcome/u);
  assert.match(windowsDesktop, /if: steps\.desktop_prepare\.outcome == 'success'/u);
  assert.match(windows, /Require every Windows runtime acceptance check/u);
  assert.match(windowsDesktop, /Require every Windows Desktop acceptance check/u);
  assert.ok(
    windows.indexOf("npm run typecheck") < windows.indexOf("Install Rust 1.96"),
  );
});

for (const jobName of ["desktop_windows_preview", "desktop_windows_signed"]) {
  test(`${jobName} verifies both native compilers before building Desktop`, () => {
    const job = read(".github/workflows/release.yml")
      .split(/\n(?=  [\w-]+:\n)/u)
      .find((section) => section.startsWith(`  ${jobName}:\n`));
    assert.ok(job, `${jobName} release job must exist`);
    const steps = job.split(/\n(?=      - name:)/u);
    const compiler = steps.findIndex((step) => step.includes("Get-Command clang-cl.exe"));
    const nativeBuild = steps.findIndex((step) =>
      /^\s*(?:run:\s*)?(?:cargo\s|tauri\s|\.\/scripts\/(?:stage-browser-windows-preview|package-desktop-windows)\.ps1)/mu.test(step),
    );
    assert.ok(compiler >= 0 && nativeBuild > compiler,
      "verify the native compiler before the first Cargo, browser or packaging build");
    const probe = steps[compiler];
    assert.match(probe, /shell: pwsh\n/u);
    assert.match(probe, /timeout-minutes: 1\n/u);
    assert.doesNotMatch(probe, /continue-on-error:|\n        if:/u);
    assert.match(probe, /\$ErrorActionPreference = 'Stop'/u);
    assert.match(probe, /\$Compiler = \(Get-Command clang-cl\.exe -CommandType Application -ErrorAction Stop\)\.Source/u);
    assert.match(probe, /& \$Compiler --version\s+if \(\$LASTEXITCODE -ne 0\) \{ exit \$LASTEXITCODE \}/u);
    assert.match(probe, /@\("CC=\$Compiler", "CXX=\$Compiler"\) \| Add-Content -LiteralPath \$env:GITHUB_ENV/u);
  });
}

test("macOS Desktop separates compilation, signing and installed acceptance", () => {
  const workflow = read(".github/workflows/release.yml");
  const buildStart = workflow.indexOf("  desktop_macos_build:");
  const signStart = workflow.indexOf("  desktop_macos:", buildStart);
  const stableStart = workflow.indexOf("  desktop_macos_signed:", signStart);
  const smokeStart = workflow.indexOf("  desktop_macos_smoke:", stableStart);
  const windowsStart = workflow.indexOf(
    "  desktop_windows_preview:",
    signStart,
  );
  const signedWindowsStart = workflow.indexOf("  desktop_windows_signed:", windowsStart);
  const gateStart = workflow.indexOf("  gate:", signedWindowsStart);
  assert.ok(
    buildStart >= 0 &&
      buildStart < signStart &&
      signStart < stableStart &&
      stableStart < smokeStart &&
      smokeStart < windowsStart &&
      windowsStart < signedWindowsStart &&
      windowsStart < gateStart,
  );

  const buildJob = workflow.slice(buildStart, signStart);
  const signJob = workflow.slice(signStart, stableStart);
  const stableJob = workflow.slice(stableStart, smokeStart);
  const smokeJob = workflow.slice(smokeStart, windowsStart);
  const handoff = read("scripts/ci/prepare-macos-signing.sh");
  const signing = read("scripts/ci/sign-macos-desktop.sh");
  const smoke = read("scripts/ci/verify-macos-desktop.sh");
  assert.match(buildJob, /npm ci --ignore-scripts/u);
  assert.match(buildJob, /package-desktop-macos build/u);
  assert.match(buildJob, /Colossus Desktop\.unsigned\.zip/u);
  assert.match(buildJob, /CARGO_TARGET_DIR/u);
  assert.match(buildJob, /CARGO_INCREMENTAL: "0"/u);
  assert.match(
    buildJob,
    /COLOSSUS_DESKTOP_RELEASE_CHANNEL: \$\{\{ needs\.validate\.outputs\.release_channel \}\}/u,
  );
  assert.doesNotMatch(buildJob, /MACOS_DEVELOPER_ID_P12/u);
  assert.doesNotMatch(buildJob, /MACOS_NOTARY/u);
  assert.doesNotMatch(buildJob, /security import/u);
  assert.doesNotMatch(buildJob, /\$\{\{ secrets\./u);
  assert.doesNotMatch(buildJob, /\$\{\{ vars\./u);
  assert.doesNotMatch(buildJob, /^    if:/mu);
  assert.match(buildJob, /sha256: \$\{\{ steps\.archive\.outputs\.sha256 \}\}/u);
  assert.match(buildJob, /COLOSSUS_DESKTOP_UPDATE_ENDPOINT: ""/u);
  assert.match(buildJob, /COLOSSUS_DESKTOP_UPDATE_PUBLIC_KEY: ""/u);
  for (const job of [buildJob, signJob, stableJob, smokeJob]) {
    assert.match(job, /COLOSSUS_DESKTOP_TEAM_ID: \$\{\{ needs\.validate\.outputs\.macos_team \}\}/u);
    assert.match(job, /persist-credentials: false/u);
    assert.doesNotMatch(job, /continue-on-error:|id-token: write|contents: write/u);
  }
  for (const job of [buildJob, signJob, stableJob]) {
    assert.match(job, /COLOSSUS_DESKTOP_BROWSER_FUNCTIONAL_PREVIEW: "1"/u);
  }

  for (const job of [signJob, stableJob]) {
    assert.match(job, /actions\/download-artifact@[0-9a-f]{40}/u);
    assert.match(job, /UNSIGNED_SHA256: \$\{\{ needs\.desktop_macos_build\.outputs\.sha256 \}\}/u);
    assert.match(job, /sha256: \$\{\{ steps\.checksum\.outputs\.sha256 \}\}/u);
    assert.match(job, /run: bash scripts\/ci\/prepare-macos-signing\.sh/u);
    assert.match(job, /actions\/setup-node@[0-9a-f]{40}/u);
    assert.doesNotMatch(job, /rust-toolchain@|\bcargo\s|\btauri\s|npm ci|cache:|verify-macos-desktop\.sh/u);
  }
  assert.match(handoff, /git merge-base --is-ancestor "\$SOURCE_COMMIT" HEAD/u);
  assert.match(handoff, /git diff --exit-code --no-ext-diff "\$SOURCE_COMMIT" HEAD -- "\$\{protected_paths\[@\]\}"/u);
  assert.match(handoff, /test "\$\{digest%% \*\}" = "\$UNSIGNED_SHA256"/u);
  assert.match(handoff, /test ! -e "\$destination"/u);
  assert.match(handoff, /protected_paths=\(/u);
  assert.match(handoff, /protected_hashes=\(\)/u);
  assert.match(handoff, /realpathSync\(process\.execPath\)/u);
  for (const protectedScript of [
    ".github/workflows/release.yml",
    "scripts/ci/prepare-macos-signing.sh",
    "scripts/ci/sign-macos-desktop.sh",
    "scripts/ci/verify-macos-desktop.sh",
    "scripts/ci/verify-macos-launch.swift",
    "scripts/desktop-browser-macos.py",
    "scripts/desktop-browser-macos.entitlements.plist",
    "apps/desktop/src-tauri/dictation.entitlements.plist",
    "native/browser/mac/development.entitlements.plist",
    "native/browser/scripts/component.py",
    "native/browser/component/cef.lock.json",
    "package-desktop-macos",
    "write-desktop-bundle-manifest.mjs",
    "patch-desktop-manifest-binding.mjs",
    "verify-desktop-bundle.mjs",
    "verify-desktop-unsigned-archive.mjs",
  ]) {
    assert.match(
      handoff.slice(handoff.indexOf("protected_paths=("), handoff.indexOf("\n)")),
      new RegExp(protectedScript.replaceAll(".", "\\."), "u"),
    );
  }
  assert.match(signJob, /package-desktop-macos sign/u);
  assert.match(
    signJob,
    /COLOSSUS_DESKTOP_RELEASE_CHANNEL: \$\{\{ needs\.validate\.outputs\.release_channel \}\}/u,
  );
  assert.match(
    signJob,
    /if: needs\.validate\.outputs\.release_channel != 'stable'/u,
  );
  assert.doesNotMatch(signJob, /security import/u);
  assert.doesNotMatch(signJob, /\$\{\{ secrets\./u);
  assert.doesNotMatch(signJob, /\$\{\{ vars\./u);
  assert.doesNotMatch(signJob, /DESKTOP_UPDATE_PRIVATE_KEY/u);
  assert.match(signJob, /COLOSSUS_DESKTOP_UPDATE_PUBLIC_KEY: ""/u);
  assert.match(signJob, /COLOSSUS_DESKTOP_SIGNING_IDENTITY: "-"/u);
  assert.match(stableJob, /environment: release-signing/u);
  assert.match(stableJob, /ref: \$\{\{ github\.event\.repository\.default_branch \}\}/u);
  assert.match(stableJob, /github\.event_name == 'push' && startsWith\(github\.ref, 'refs\/tags\/v'\).*publish_draft == 'true'.*release_channel == 'stable'/u);
  const credentials = stableJob.indexOf("secrets.MACOS_");
  assert.ok(credentials > stableJob.indexOf("run: bash scripts/ci/prepare-macos-signing.sh"));
  assert.match(stableJob, /run: bash scripts\/ci\/sign-macos-desktop\.sh/u);
  assert.match(signing, /trap cleanup EXIT/u);
  assert.match(signing, /security delete-keychain "\$keychain"/u);
  assert.match(signing, /security find-identity -v -p codesigning "\$keychain"/u);
  assert.match(signing, /notarytool store-credentials[\s\S]+--keychain "\$keychain"/u);
  assert.match(signing, /package-desktop-macos sign "\$COLOSSUS_DESKTOP_UNSIGNED_APP"/u);
  assert.doesNotMatch(signing, /GITHUB_ENV|GITHUB_OUTPUT|--deep|\bopen -a|\bcargo\s/u);

  const hashCapture = handoff.indexOf("protected_hashes=()");
  const archiveCheck = handoff.indexOf("node ./scripts/verify-desktop-unsigned-archive.mjs");
  const extraction = handoff.indexOf("/usr/bin/ditto -x -k");
  const hashComparison = handoff.indexOf('for index in "${!protected_paths[@]}"');
  const extractedCheck = handoff.indexOf("--extracted-root");
  const exportApp = handoff.indexOf("COLOSSUS_DESKTOP_UNSIGNED_APP=");
  assert.ok(
    hashCapture >= 0 && hashCapture < archiveCheck && archiveCheck < extraction &&
      extraction < hashComparison && hashComparison < extractedCheck && extractedCheck < exportApp,
  );
  assert.ok(signJob.indexOf("prepare-macos-signing.sh") < signJob.indexOf("package-desktop-macos sign"));

  assert.doesNotMatch(smokeJob, /secrets\.|release-signing|upload-artifact/u);
  assert.match(smokeJob, /actions\/download-artifact@[0-9a-f]{40}/u);
  const signedDigest = "${{ needs.desktop_macos_signed.outputs.sha256 || needs.desktop_macos.outputs.sha256 }}";
  assert.ok(smokeJob.includes("MACOS_SHA256: " + signedDigest));
  assert.ok(workflow.slice(gateStart).includes("macos_sha256: " + signedDigest));
  assert.match(smokeJob, /cmp - "\$archive\.sha256"[\s\S]+shasum -a 256 --check[\s\S]+verify-macos-desktop\.sh/u);
  assert.ok(smoke.includes('user_home=$(cd "${HOME:?}" && pwd -P)'));
  assert.ok(smoke.includes('installed=$(mktemp -d "$user_home/.colossus-verify.XXXXXXXX")'));
  assert.match(smoke, /codesign --verify --deep --strict/u);
  assert.match(smoke, /stapler validate "\$app"/u);
  assert.match(smoke, /spctl --assess --type execute/u);
  assert.match(smoke, /if \[ "\$COLOSSUS_DESKTOP_RELEASE_CHANNEL" != validation_only \]; then[\s\S]+xcrun swift scripts\/ci\/verify-macos-launch\.swift "\$app"/u);
  const launch = read("scripts/ci/verify-macos-launch.swift");
  assert.match(launch, /child\.environment = \[[\s\S]+"COLOSSUS_HOME":/u);
  assert.match(launch, /candidate\.isFinishedLaunching[\s\S]+hasMainWindow\(pid\)/u);
  assert.match(launch, /while child\.isRunning[\s\S]+child\.waitUntilExit\(\)[\s\S]+timed out/u);
  assert.match(launch, /guard child\.isRunning else \{ fail\("startup ended with .*exitDescription\(\)/u);
  assert.match(launch, /desktop\.terminate\(\)[\s\S]+child\.terminationStatus == 0/u);
  assert.match(smoke, /desktop-browser-macos\.py verify --app "\$app"[\s\S]+COLOSSUS_MAC_BROWSER_TEST_APP="\$app" cargo test --locked -p colossus-sandbox/u);
  assert.match(smoke, /--features macos-browser-functional-preview --lib installed_mac_browser/u);
  assert.match(smoke, /COLOSSUS_MAC_BROWSER_TEST_APP="\$app" cargo test --locked -p colossus-sidecar[\s\S]+--test native_lifecycle[\s\S]+packaged_mac_sidecar_opens_browser -- --ignored --exact/u);
  assert.match(smoke, /-- --ignored --nocapture/u);
  assert.match(smoke, /1 passed; 0 failed; 0 ignored;/u);
});

test("Windows Desktop protects browser signing and installed acceptance", () => {
  const workflow = read(".github/workflows/release.yml");
  const windowsStart = workflow.indexOf("  desktop_windows_preview:");
  const signedWindowsStart = workflow.indexOf("  desktop_windows_signed:");
  const gateStart = workflow.indexOf("  gate:");
  const windowsJob = workflow.slice(windowsStart, signedWindowsStart);
  const signedWindowsJob = workflow.slice(signedWindowsStart, gateStart);

  assert.match(
    windowsJob,
    /if: needs\.validate\.outputs\.publish_draft != 'true' && needs\.validate\.outputs\.target_channel != 'stable'/u,
  );
  assert.match(windowsJob, /runs-on: windows-latest-l/u);
  assert.match(windowsJob, /COLOSSUS_DESKTOP_TEAM_ID: UNSIGNED/u);
  assert.match(windowsJob, /package-desktop-windows\.ps1/u);
  assert.match(windowsJob, /Get-FileHash/u);
  assert.match(windowsJob, /codeSigning = "unsigned_validation_only"/u);
  assert.match(windowsJob, /smartScreenWarningExpected = \$true/u);
  assert.match(windowsJob, /Start-Process -FilePath \$installer/u);
  assert.match(windowsJob, /Start-Process -FilePath \$uninstallers/u);
  assert.match(windowsJob, /Colossus processes remained after uninstall/u);

  assert.match(signedWindowsJob, /runs-on: windows-2025/u);
  assert.match(signedWindowsJob, /environment: release-signing/u);
  assert.match(signedWindowsJob, /id-token: write/u);
  assert.match(signedWindowsJob, /COLOSSUS_DESKTOP_TEAM_ID: OBSCURITY_LABS_LLC/u);
  assert.match(signedWindowsJob, /COLOSSUS_DESKTOP_BROWSER_FUNCTIONAL_PREVIEW: "1"/u);
  assert.doesNotMatch(signedWindowsJob, /release_channel == 'developer_preview' && '1' \|\| '0'/u);
  const signedSteps = signedWindowsJob
    .replaceAll("\r\n", "\n")
    .split(/^      - /mu)
    .slice(1);
  const signingStepIndex = (name) => {
    const matches = signedSteps.flatMap((step, index) =>
      step.startsWith(`name: ${name}\n`) ? [index] : [],
    );
    assert.equal(matches.length, 1, `Expected one signed Windows step: ${name}`);
    return matches[0];
  };
  const previewGuard = "env.COLOSSUS_DESKTOP_BROWSER_FUNCTIONAL_PREVIEW == '1'";
  for (const [buildName, authName, signingName, guard] of [
    [
      "Build pinned functional-preview browser without launching it",
      "Authenticate browser signing with fresh GitHub OIDC",
      "Sign functional-preview browser binaries before inventory",
      previewGuard,
    ],
    [
      "Build unsigned desktop inputs",
      "Authenticate nested binary signing with fresh GitHub OIDC",
      "Sign bundled sidecar, CLI, and ripgrep",
      null,
    ],
    [
      "Bind signed nested binaries into the desktop executable",
      "Authenticate installer signing with fresh GitHub OIDC",
      "Bundle NSIS and sign patched app, uninstaller, and installer",
      null,
    ],
  ]) {
    const authIndex = signingStepIndex(authName);
    assert.equal(
      authIndex,
      signingStepIndex(buildName) + 1,
      `${authName} must follow its build/bind boundary`,
    );
    assert.equal(
      signingStepIndex(signingName),
      authIndex + 1,
      `${authName} must immediately precede signing`,
    );
    const auth = signedSteps[authIndex];
    assert.match(
      auth,
      /^        uses: azure\/login@a641126d1b8aa4d1fa005f4f92df94a3a4c4c906(?: # v3)?$/mu,
    );
    for (const [input, secret] of [
      ["client-id", "AZURE_CLIENT_ID"],
      ["tenant-id", "AZURE_TENANT_ID"],
      ["subscription-id", "AZURE_SUBSCRIPTION_ID"],
    ]) {
      assert.ok(
        auth.split("\n").includes("          " + input + ": ${{ secrets." + secret + " }}"),
        `${authName} must retain its ${input} binding`,
      );
    }
    const authGuard = auth.match(/^        if: (.+)$/mu)?.[1] ?? null;
    const signingGuard = signedSteps[authIndex + 1].match(/^        if: (.+)$/mu)?.[1] ?? null;
    assert.equal(authGuard, guard, `${authName} must run exactly when signing runs`);
    assert.equal(signingGuard, guard, `${signingName} guard changed`);
  }
  assert.equal((signedWindowsJob.match(/azure\/login@/gu) ?? []).length, 3);
  assert.equal((signedWindowsJob.match(/azure\/artifact-signing-action@[0-9a-f]{40}/gu) ?? []).length, 2);
  const browserSign = signedWindowsJob.indexOf("Sign functional-preview browser binaries before inventory");
  const browserSeal = signedWindowsJob.indexOf("Seal exact signed browser bytes for independent sidecar compilation");
  assert.ok(browserSign > 0 && browserSign < browserSeal);
  assert.ok(browserSeal < signedWindowsJob.indexOf("-Phase build", browserSeal));
  assert.match(signedWindowsJob, /COLOSSUS_DESKTOP_BROWSER_FUNCTIONAL_PREVIEW == '1'/u);
  const signedBuild = signedWindowsJob.indexOf("-Phase build");
  const nestedSign = signedWindowsJob.indexOf("Sign bundled sidecar, CLI, and ripgrep");
  const bind = signedWindowsJob.indexOf("-Phase bind");
  const bundle = signedWindowsJob.indexOf("-Phase bundle");
  const finalize = signedWindowsJob.indexOf("-Phase finalize");
  assert.ok(signedBuild < nestedSign && nestedSign < bind && bind < bundle);
  assert.ok(bundle < finalize);
  assert.match(
    signedWindowsJob.slice(nestedSign, bind),
    /binaries\\rg-x86_64-pc-windows-msvc\.exe/u,
  );
  assert.match(signedWindowsJob, /Bundle NSIS and sign patched app, uninstaller, and installer/u);
  assert.match(signedWindowsJob, /codeSigning = 'azure_artifact_signing'/u);
  assert.match(signedWindowsJob, /Start-Process -FilePath \$installed\[0\]\.FullName/u);

  assert.match(workflow, /desktop_windows_signed="\$WINDOWS_SIGNED_DESKTOP_RESULT"/u);
});

test("the release gate requires the correct Mac signer and installed smoke", {
  skip: process.platform === "win32",
}, () => {
  const workflow = read(".github/workflows/release.yml");
  const gate = workflow.split("  gate:\n")[1].split("  draft-release:\n")[0];
  for (const [variable, job] of [
    ["MACOS_DESKTOP_BUILD_RESULT", "desktop_macos_build"],
    ["MACOS_DESKTOP_RESULT", "desktop_macos"],
    ["MACOS_SIGNED_RESULT", "desktop_macos_signed"],
    ["MACOS_SMOKE_RESULT", "desktop_macos_smoke"],
    ["SDK_RELEASE_RESULT", "sdk_release"],
  ]) {
    assert.ok(gate.includes(`${variable}: \${{ needs.${job}.result }}`));
  }
  const commands = gate.split("        run: |\n")[1];
  for (const target of ["stable", "developer_preview"]) {
    for (const publish of [true, false]) {
      const stable = target === "stable";
      const protectedMac = publish && stable;
      const env = {
        PATH: process.env.PATH,
        TEST_RELEASE: "false",
        RELEASE_CHANNEL: publish ? target : "validation_only",
        TARGET_CHANNEL: target,
        MACOS_DESKTOP_BUILD_RESULT: "success",
        MACOS_DESKTOP_RESULT: protectedMac ? "skipped" : "success",
        MACOS_SIGNED_RESULT: protectedMac ? "success" : "skipped",
        MACOS_SMOKE_RESULT: "success",
        BOOTSTRAP_RESULT: "success",
        SDK_RELEASE_RESULT: stable ? "success" : "skipped",
        WINDOWS_DESKTOP_RESULT: !publish && !stable ? "success" : "skipped",
        WINDOWS_SIGNED_DESKTOP_RESULT: publish ? "success" : "skipped",
        WINDOWS_CLI_SIGN_RESULT: publish ? "success" : "skipped",
      };
      const script = commands
        .replaceAll("${{ needs.validate.outputs.publish_draft }}", String(publish))
        .replaceAll(/\$\{\{ needs\.\w+\.result \}\}/gu, "success");
      const runGate = (override = {}) => spawnSync("bash", ["-c", script], {
        cwd: repository, encoding: "utf8", env: { ...env, ...override },
      });
      const valid = runGate();
      assert.equal(valid.status, 0, `${target} publish=${publish}: ${valid.stderr}`);
      assert.notEqual(runGate({ RELEASE_CHANNEL: publish ? "validation_only" : target }).status, 0);
      for (const variable of [
        "MACOS_DESKTOP_BUILD_RESULT", "MACOS_DESKTOP_RESULT",
        "MACOS_SIGNED_RESULT", "MACOS_SMOKE_RESULT",
      ]) {
        const wrong = env[variable] === "success" ? "skipped" : "success";
        assert.notEqual(runGate({ [variable]: wrong }).status, 0, variable);
      }
      assert.notEqual(runGate({ MACOS_SMOKE_RESULT: "failure" }).status, 0);
    }
  }
});

test("stable Mac signing rejects missing credentials before keychain access", {
  skip: process.platform === "win32",
}, () => {
  const workflow = read(".github/workflows/release.yml");
  const start = workflow.indexOf("          macos_team=ADHOC");
  const end = workflow.indexOf("          version=", start);
  assert.ok(start > 0 && end > start);
  const selectTeam = (channel, team = "") => spawnSync("bash", [
    "-euc", workflow.slice(start, end) + 'printf %s "$macos_team"',
  ], {
    cwd: repository, env: { release_channel: channel, MACOS_TEAM_ID: team }, encoding: "utf8",
  });
  for (const team of ["", "ADHOC", "A12345678!", "A123456789\nB123456789"]) {
    assert.notEqual(selectTeam("stable", team).status, 0);
  }
  assert.equal(selectTeam("stable", "A123456789").stdout, "A123456789");
  for (const channel of ["developer_preview", "validation_only"]) {
    assert.equal(selectTeam(channel).stdout, "ADHOC");
    assert.equal(selectTeam(channel, "A123456789").stdout, "ADHOC");
  }
  const signing = read("scripts/ci/sign-macos-desktop.sh");
  const prefix = signing.split("# Keep secrets out")[0];
  assert.ok(prefix.length < signing.length && !prefix.includes("/usr/bin/security"));
  const env = {
    GITHUB_EVENT_NAME: "push", GITHUB_REF: "refs/tags/v1.2.3",
    COLOSSUS_DESKTOP_TEAM_ID: "A123456789", COLOSSUS_DESKTOP_RELEASE_CHANNEL: "stable",
    DEVELOPER_ID_P12_BASE64: "fixture", DEVELOPER_ID_P12_PASSWORD: "fixture",
    NOTARY_API_KEY_BASE64: "fixture", NOTARY_ISSUER_ID: "fixture", NOTARY_KEY_ID: "fixture",
  };
  const check = (override = {}) => spawnSync("bash", ["-c", prefix], {
    cwd: repository, env: { ...env, ...override }, encoding: "utf8",
  });
  assert.equal(check().status, 0);
  for (const key of Object.keys(env)) {
    assert.notEqual(check({ [key]: "" }).status, 0, key);
    if (key.startsWith("DEVELOPER_ID_") || key.startsWith("NOTARY_")) {
      assert.ok(workflow.includes(`${key}: \${{ secrets.MACOS_${key} }}`), key);
    }
  }
  assert.notEqual(check({ GITHUB_REF: "refs/tags/v1.2.3-preview.1" }).status, 0);
  assert.notEqual(check({ COLOSSUS_DESKTOP_TEAM_ID: "ADHOC" }).status, 0);
  assert.notEqual(check({ GITHUB_EVENT_NAME: "workflow_dispatch" }).status, 0);

  // Inspect exactly what the final command receives, without consulting a
  // keychain, calling Apple, or invoking the package script.
  const packageStart = signing.indexOf("/usr/bin/env -i");
  const packageEnd = signing.indexOf("./scripts/package-desktop-macos sign", packageStart);
  assert.ok(packageStart > 0 && packageEnd > packageStart);
  const command = signing.slice(packageStart, packageEnd) + "/usr/bin/env";
  const allowed = spawnSync("bash", ["-euc", command], {
    cwd: repository, encoding: "utf8",
    env: {
      ...env,
      node_path: "/node/bin/node", python_path: "/python/bin/python3",
      HOME: "/home/runner", private: "/private/sign", keychain: "/private/sign/desktop.keychain-db",
      COLOSSUS_DESKTOP_TARGET: "aarch64-apple-darwin", identity: "fingerprint",
      TAURI_SIGNING_PRIVATE_KEY: "fixture", GITHUB_TOKEN: "fixture",
    },
  });
  assert.equal(allowed.status, 0, allowed.stderr);
  assert.deepEqual(allowed.stdout.trim().split("\n").sort(), [
    "PATH=/node/bin:/python/bin:/usr/bin:/bin:/usr/sbin:/sbin",
    "HOME=/home/runner", "TMPDIR=/private/sign/",
    "COLOSSUS_DESKTOP_TARGET=aarch64-apple-darwin",
    "COLOSSUS_DESKTOP_RELEASE_CHANNEL=stable",
    "COLOSSUS_DESKTOP_TEAM_ID=A123456789",
    "COLOSSUS_DESKTOP_BROWSER_FUNCTIONAL_PREVIEW=1",
    "COLOSSUS_DESKTOP_SIGNING_IDENTITY=fingerprint",
    "COLOSSUS_DESKTOP_NOTARY_PROFILE=colossus-release",
    "COLOSSUS_DESKTOP_NOTARY_KEYCHAIN=/private/sign/desktop.keychain-db",
  ].sort());
});

test("stable drafts reject substitutions for the Mac ZIP or checksum at the same asset count", {
  skip: process.platform === "win32",
}, (t) => {
  const draft = read(".github/workflows/release.yml").split("  draft-release:\n")[1];
  const checks = draft.split("Verify complete release asset set")[1]
    .split("            stable)\n")[1].split("              sdk_dir=")[0];
  assert.match(draft, /MACOS_SHA256: \$\{\{ needs\.gate\.outputs\.macos_sha256 \}\}/u);
  const digestCheck = draft.split("\n").find((line) => line.includes('cmp - "dist/$desktop.sha256"'));
  assert.ok(digestCheck);
  assert.match(draft, /sha256sum --check --strict/u);
  const root = mkdtempSync(join(tmpdir(), "macos-release-assets-"));
  t.after(() => rmSync(root, { recursive: true, force: true }));
  const dist = join(root, "dist");
  mkdirSync(dist);
  const tag = "v1.2.3";
  const mac = `Colossus-Desktop-STABLE-${tag}-aarch64-apple-darwin.zip`;
  const windows = `Colossus-Desktop-STABLE-${tag}-x86_64-pc-windows-msvc-setup.exe`;
  for (const name of [
    windows, windows + ".sha256", mac, mac + ".sha256",
    `Colossus-Desktop-${tag}-windows-bundle-manifest.json`,
    `Colossus-Desktop-${tag}-windows-provenance.json`,
    ...Array.from({ length: 41 }, (_, i) => `other-${i}`),
  ]) {
    writeFileSync(join(dist, name), "fixture");
  }
  const digest = createHash("sha256").update("fixture").digest("hex");
  const checksum = join(dist, mac + ".sha256");
  writeFileSync(checksum, `${digest}  ${mac}\n`);
  const check = () => spawnSync("bash", ["-euc", checks + "\n" + digestCheck], {
    cwd: root,
    env: { PATH: process.env.PATH, RELEASE_TAG: tag, MACOS_SHA256: digest },
    encoding: "utf8",
  });
  assert.equal(check().status, 0);
  writeFileSync(checksum, `${"a".repeat(64)}  ${mac}\n`);
  assert.notEqual(check().status, 0, "replacement checksum");
  writeFileSync(checksum, `${digest}  ${mac}\n`);
  const preview = join(dist, mac.replace("STABLE", "DEVELOPER-PREVIEW"));
  writeFileSync(preview, "fixture");
  assert.notEqual(check().status, 0, "unexpected extra asset");
  for (const name of [mac, mac + ".sha256"]) {
    rmSync(join(dist, name));
    assert.notEqual(check().status, 0, name);
    writeFileSync(join(dist, name), "fixture");
  }
});

test("standalone Desktop release builds stay bounded before sealed packaging", () => {
  const manifest = read("apps/desktop/src-tauri/Cargo.toml");
  const profileStart = manifest.indexOf("[profile.release]");
  const profileEnd = manifest.indexOf("\n[", profileStart + 1);
  assert.ok(profileStart >= 0 && profileEnd > profileStart);
  const profile = manifest.slice(profileStart, profileEnd);
  assert.match(profile, /lto = "thin"/u);
  assert.match(profile, /codegen-units = 1/u);
  assert.match(profile, /strip = "symbols"/u);

  const patcher = read("scripts/patch-desktop-manifest-binding.mjs");
  assert.match(patcher, /MAX_EXECUTABLE_BYTES = 1024 \* 1024 \* 1024/u);
});

test("macOS and Windows releases use manual updates until a separate updater key is configured", () => {
  const manifest = read("apps/desktop/src-tauri/Cargo.toml");
  const build = read("apps/desktop/src-tauri/build.rs");
  const updater = read("apps/desktop/src-tauri/src/updates.rs");
  const macos = read("scripts/package-desktop-macos");
  const windows = read("scripts/package-desktop-windows.ps1");
  const release = read(".github/workflows/release.yml");
  const channels = read(".github/workflows/desktop-update-channels.yml");

  assert.match(manifest, /tauri-plugin-updater = \{ version = "=2\.9\.0"/u);
  assert.match(build, /COLOSSUS_DESKTOP_UPDATE_ENDPOINT/u);
  assert.match(build, /COLOSSUS_DESKTOP_UPDATE_PUBLIC_KEY/u);
  assert.match(build, /let updates_enabled = release_channel == "stable"/u);
  assert.match(
    build,
    /!\(matches!\(target_os\.as_str\(\), "windows" \| "macos"\)\s*&& update_endpoint\.is_empty\(\)\s*&& update_public_key\.is_empty\(\)\)/u,
  );
  assert.match(
    build,
    /Desktop builds without a configured update channel must not advertise/u,
  );
  assert.match(updater, /AdditionalRootCertificates/u);
  assert.match(updater, /MAX_UPDATE_BYTES/u);
  assert.match(updater, /verify_update_signature/u);
  assert.match(updater, /download_url\.scheme\(\)/u);
  assert.match(updater, /schemaVersion/u);
  assert.match(updater, /attempt\.url\(\)\.scheme\(\) == "https"/u);
  assert.match(macos, /Colossus Desktop\.app\.tar\.gz/u);
  assert.match(macos, /if \[ "\$release_channel" = stable \] && \[ -n "\$\{TAURI_SIGNING_PRIVATE_KEY:-\}" \]; then/u);
  assert.doesNotMatch(macos, /packaging requires TAURI_SIGNING_PRIVATE_KEY/u);
  assert.match(macos, /signer sign "\$updater_archive"/u);
  assert.match(windows, /createUpdaterArtifacts = \$false/u);
  assert.match(
    windows,
    /Windows packaging unexpectedly created an updater signature/u,
  );
  assert.match(release, /COLOSSUS_DESKTOP_UPDATE_PUBLIC_KEY: ""/u);
  assert.match(release, /COLOSSUS_DESKTOP_UPDATE_ENDPOINT: ""/u);
  assert.doesNotMatch(release, /DESKTOP_UPDATE_PRIVATE_KEY/u);
  assert.doesNotMatch(release, /write-desktop-update-manifest\.mjs/u);
  assert.doesNotMatch(release, /verify-tauri-updater-signature\.mjs/u);
  assert.match(channels, /types: \[published\]/u);
  assert.match(channels, /github\.event\.release\.prerelease == false/u);
  assert.match(
    channels,
    /contains\(github\.event\.release\.assets\.\*\.name, 'stable\.json'\)/u,
  );
  assert.doesNotMatch(channels, /developer_preview/u);
  assert.match(channels, /desktop-update-channels/u);
  assert.match(channels, /gh release upload "\$channel_tag"/u);
});

test("Windows CLI archives are signed before final release hashing", () => {
  const workflow = read(".github/workflows/release.yml");
  const buildStart = workflow.indexOf("  artifacts:");
  const signStart = workflow.indexOf("  windows_cli_sign:", buildStart);
  const bootstrapStart = workflow.indexOf("  bootstrap_installers:", signStart);
  const gateStart = workflow.indexOf("  gate:", bootstrapStart);
  assert.ok(buildStart >= 0 && buildStart < signStart && signStart < bootstrapStart);

  const build = workflow.slice(buildStart, signStart);
  const sign = workflow.slice(signStart, bootstrapStart);
  const gate = workflow.slice(gateStart);
  assert.match(build, /unsigned-colossus-\{0\}/u);
  assert.match(sign, /if: needs\.validate\.outputs\.publish_draft == 'true'/u);
  assert.match(sign, /environment: release-signing/u);
  assert.match(sign, /runs-on: windows-2025/u);
  assert.match(sign, /id-token: write/u);
  assert.match(sign, /target: \[x86_64-pc-windows-msvc, aarch64-pc-windows-msvc\]/u);
  assert.match(sign, /azure\/login@[0-9a-f]{40}/u);
  assert.match(sign, /azure\/artifact-signing-action@[0-9a-f]{40}/u);
  const unsignedCheck = sign.indexOf("unsigned CLI checksum mismatch");
  const azureSign = sign.indexOf("Sign CLI executable");
  const signedCheck = sign.indexOf("Verify signed CLI and seal release archive");
  const upload = sign.indexOf("Upload signed CLI archive and checksum");
  assert.ok(unsignedCheck < azureSign && azureSign < signedCheck && signedCheck < upload);
  assert.match(gate, /windows_cli_sign="\$WINDOWS_CLI_SIGN_RESULT"/u);
  assert.match(gate, /test "\$WINDOWS_CLI_SIGN_RESULT" = skipped/u);
  assert.match(
    gate,
    /if \[ "\$TARGET_CHANNEL" = stable \]; then[\s\S]*if \[ "\$\{\{ needs\.validate\.outputs\.publish_draft \}\}" = true \]; then[\s\S]*desktop_windows_signed="\$WINDOWS_SIGNED_DESKTOP_RESULT"[\s\S]*test "\$WINDOWS_SIGNED_DESKTOP_RESULT" = skipped/u,
  );
});

test("desktop browser acceptance covers the supported minimum layout", () => {
  const packageManifest = JSON.parse(read("apps/desktop/package.json"));
  const config = read("apps/desktop/playwright.config.ts");
  const acceptance = read(
    "apps/desktop/tests/browser/operations-studio.spec.ts",
  );
  const premerge = read(".github/workflows/premerge.yml");

  assert.equal(packageManifest.devDependencies["@playwright/test"], "1.62.0");
  assert.equal(
    packageManifest.devDependencies["@axe-core/playwright"],
    "4.12.1",
  );
  assert.equal(packageManifest.scripts["test:browser"], "playwright test");
  assert.equal(
    packageManifest.scripts["test:browser:install"],
    "playwright install chromium",
  );
  assert.match(config, /viewport: \{ width: 880, height: 640 \}/u);
  assert.match(config, /fixture=operations-studio/u);
  assert.match(acceptance, /new AxeBuilder/u);
  assert.match(acceptance, /forcedColors: "active"/u);
  assert.match(acceptance, /Shift\+Tab/u);
  assert.match(acceptance, /page\.keyboard\.press\("Escape"\)/u);
  assert.match(acceptance, /Review approval…/u);
  assert.match(premerge, /npm run test:browser:install/u);
  assert.match(premerge, /npm run test:browser/u);
});

test("draft release checks out the exact verifier and binds GitHub CLI", () => {
  const workflow = read(".github/workflows/release.yml");
  const draftStart = workflow.indexOf("  draft-release:");
  assert.ok(draftStart >= 0);

  const draftJob = workflow.slice(draftStart);
  // `!cancelled()` keeps a status function so intentionally skipped Desktop preview
  // jobs cannot skip this job before its gate check runs, while still refusing to
  // publish or mutate a draft release once the workflow is cancelled.
  assert.match(
    draftJob,
    /if: \$\{\{ !cancelled\(\) && needs\.validate\.outputs\.publish_draft == 'true' && needs\.gate\.result == 'success' \}\}/u,
  );
  assert.match(draftJob, /GH_REPO: \$\{\{ github\.repository \}\}/u);
  assert.match(draftJob, /gh release upload "\$RELEASE_TAG" dist\/\*/u);
  assert.match(draftJob, /gh release create "\$RELEASE_TAG" dist\/\*/u);
  assert.match(draftJob, /actions\/checkout@/u);
  assert.match(draftJob, /ref: \$\{\{ needs\.validate\.outputs\.tag \}\}/u);
  assert.match(draftJob, /persist-credentials: false/u);
});

test("release manifest writer emits exact final binary digests", () => {
  const root = realpathSync(
    mkdtempSync(join(tmpdir(), "colossus-desktop-contract-")),
  );
  try {
    const macos = join(root, "Colossus Desktop.app", "Contents", "MacOS");
    const resources = join(
      root,
      "Colossus Desktop.app",
      "Contents",
      "Resources",
    );
    mkdirSync(macos, { recursive: true, mode: 0o755 });
    mkdirSync(resources, { recursive: true, mode: 0o755 });
    const notices = join(resources, "ripgrep");
    mkdirSync(notices, { mode: 0o755 });
    for (const name of ["COPYING", "LICENSE-MIT", "UNLICENSE"]) {
      writeFileSync(join(notices, name), "test license\n", { mode: 0o644 });
      // Match staging's public notice permissions even with a private umask.
      chmodSync(join(notices, name), 0o644);
    }
    const sidecar = join(macos, "colossus-sidecar");
    const cli = join(macos, "colossus");
    const ripgrep = join(macos, "rg");
    copyFileSync(process.execPath, sidecar);
    copyFileSync(process.execPath, cli);
    copyFileSync(process.execPath, ripgrep);
    chmodSync(sidecar, 0o755);
    chmodSync(cli, 0o755);
    chmodSync(ripgrep, 0o755);
    const output = join(resources, "colossus-bundle-manifest.json");
    execFileSync(process.execPath, [
      join(repository, "scripts/write-desktop-bundle-manifest.mjs"),
      "--target",
      "aarch64-apple-darwin",
      "--release-channel",
      "developer_preview",
      "--sidecar",
      sidecar,
      "--cli",
      cli,
      "--ripgrep",
      ripgrep,
      "--output",
      output,
    ]);
    const manifest = JSON.parse(readFileSync(output, "utf8"));
    assert.deepEqual(manifest, {
      schemaVersion: 3,
      targetTriple: "aarch64-apple-darwin",
      profile: "release",
      releaseChannel: "developer_preview",
      sidecar: { fileName: "colossus-sidecar", sha256: digest(sidecar) },
      cli: { fileName: "colossus", sha256: digest(cli) },
      ripgrep: { fileName: "rg", sha256: digest(ripgrep) },
    });
    if (process.platform !== "win32") {
      assert.equal(lstatSync(output).mode & 0o777, 0o644);
    }
    if (process.platform !== "win32") {
      execFileSync(process.execPath, [
        join(repository, "scripts/verify-desktop-bundle.mjs"),
        "--app",
        join(root, "Colossus Desktop.app"),
        "--target",
        "aarch64-apple-darwin",
        "--release-channel",
        "developer_preview",
      ]);
      const wrongChannel = spawnSync(process.execPath, [
        join(repository, "scripts/verify-desktop-bundle.mjs"),
        "--app",
        join(root, "Colossus Desktop.app"),
        "--target",
        "aarch64-apple-darwin",
        "--release-channel",
        "stable",
      ]);
      assert.notEqual(wrongChannel.status, 0);
      appendFileSync(ripgrep, "tampered");
      const tamperedRipgrep = spawnSync(process.execPath, [
        join(repository, "scripts/verify-desktop-bundle.mjs"),
        "--app",
        join(root, "Colossus Desktop.app"),
        "--target",
        "aarch64-apple-darwin",
        "--release-channel",
        "developer_preview",
      ]);
      assert.notEqual(tamperedRipgrep.status, 0);
      copyFileSync(process.execPath, ripgrep);
      appendFileSync(cli, "tampered");
      const tampered = spawnSync(process.execPath, [
        join(repository, "scripts/verify-desktop-bundle.mjs"),
        "--app",
        join(root, "Colossus Desktop.app"),
        "--target",
        "aarch64-apple-darwin",
        "--release-channel",
        "developer_preview",
      ]);
      assert.notEqual(tampered.status, 0);
    }

    if (process.platform !== "win32") {
      rmSync(sidecar);
      symlinkSync(cli, sidecar);
      const rejected = spawnSync(process.execPath, [
        join(repository, "scripts/write-desktop-bundle-manifest.mjs"),
        "--target",
        "aarch64-apple-darwin",
        "--release-channel",
        "developer_preview",
        "--sidecar",
        sidecar,
        "--cli",
        cli,
        "--ripgrep",
        ripgrep,
        "--output",
        output,
      ]);
      assert.notEqual(rejected.status, 0);
    }
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("release manifest writer uses final Windows executable names", () => {
  const root = realpathSync(
    mkdtempSync(join(tmpdir(), "colossus-windows-desktop-contract-")),
  );
  try {
    const sidecar = join(root, "colossus-sidecar-x86_64-pc-windows-msvc.exe");
    const cli = join(root, "colossus-x86_64-pc-windows-msvc.exe");
    const ripgrep = join(root, "rg-x86_64-pc-windows-msvc.exe");
    copyFileSync(process.execPath, sidecar);
    copyFileSync(process.execPath, cli);
    copyFileSync(process.execPath, ripgrep);
    chmodSync(sidecar, 0o755);
    chmodSync(cli, 0o755);
    chmodSync(ripgrep, 0o755);
    const output = join(root, "colossus-bundle-manifest.json");
    execFileSync(process.execPath, [
      join(repository, "scripts/write-desktop-bundle-manifest.mjs"),
      "--target",
      "x86_64-pc-windows-msvc",
      "--release-channel",
      "developer_preview",
      "--sidecar",
      sidecar,
      "--cli",
      cli,
      "--ripgrep",
      ripgrep,
      "--output",
      output,
    ]);
    assert.deepEqual(JSON.parse(readFileSync(output, "utf8")), {
      schemaVersion: 3,
      targetTriple: "x86_64-pc-windows-msvc",
      profile: "release",
      releaseChannel: "developer_preview",
      sidecar: {
        fileName: "colossus-sidecar.exe",
        sha256: digest(sidecar),
      },
      cli: { fileName: "colossus.exe", sha256: digest(cli) },
      ripgrep: { fileName: "rg.exe", sha256: digest(ripgrep) },
    });
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("instruction Markdown cannot authorize a native browser launch without OS consent", () => {
  const commands = read("apps/desktop/src-tauri/src/setup_package/commands.rs");
  const start = commands.indexOf("pub(crate) async fn open_setup_link(");
  const end = commands.indexOf(
    "pub(super) fn validated_instruction_url(",
    start,
  );
  assert.ok(start >= 0 && end > start);
  const command = commands.slice(start, end);
  assert.match(
    command,
    /let url = validated_instruction_url\(&request\.url, belongs_to_instructions\)\?;/u,
  );
  assert.match(command, /let destination = url\.as_str\(\)\.to_owned\(\);/u);
  assert.match(
    command,
    /let approved = tauri::async_runtime::spawn_blocking\(move \|\| \{\s*app\.dialog\(\)/u,
  );
  assert.match(command, /\{destination\}/u);
  assert.match(command, /\.buttons\(MessageDialogButtons::OkCancelCustom\(/u);
  assert.match(
    command,
    /\.blocking_show\(\)[\s\S]*?\.await[\s\S]*?\.map_err\([^;]*\)\?;\s*if !approved \{\s*return Ok\(\(\)\);\s*\}\s*colossus_native_browser::open_external\(&view, url\.as_str\(\)\)/u,
  );
  assert.equal(
    command.match(/colossus_native_browser::open_external/g)?.length,
    1,
  );
});
