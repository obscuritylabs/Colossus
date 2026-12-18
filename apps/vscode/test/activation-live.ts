/** Exercise the real extension entrypoint and native runtime with an in-memory VS Code API. */
import assert from "node:assert/strict";
import { mkdir } from "node:fs/promises";
import { createRequire } from "node:module";
import { resolve, join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { compileFunction } from "node:vm";
import { build } from "esbuild";
import type { SettingsAction, SettingsView } from "../src/settings.js";
import type { ManagedSetup } from "../src/managed.js";

export async function checkActivation(root: string) {
  const bundle = await build({
    entryPoints: ["src/extension.ts"],
    bundle: true,
    write: false,
    platform: "node",
    format: "cjs",
    external: ["vscode", "@napi-rs/keyring"],
  });
  const load = compileFunction(bundle.outputFiles[0]!.text, [
    "module",
    "exports",
    "require",
    "__dirname",
    "__filename",
  ]);
  const require = createRequire(import.meta.url);
  const path = join(root, "activation");
  await mkdir(path);
  const folder = {
    name: "activation",
    uri: { scheme: "file", fsPath: path, toString: () => path },
  };
  const saved = new Map<string, unknown>();
  const global = new Map<string, unknown>();
  const inert = () => ({ dispose() {} });
  async function until(predicate: () => boolean, detail: string) {
    const limit = performance.now() + 60000;
    while (!predicate()) {
      if (performance.now() > limit) throw new Error("Timed out: " + detail);
      await delay(40);
    }
  }
  async function start(autoStart: boolean, trusted = true) {
    const commands = new Map<string, () => Promise<void>>();
    const subscriptions: { dispose(): void }[] = [];
    let settings: SettingsView | undefined;
    let send: (action: SettingsAction) => void = () =>
      assert.fail("Settings is closed");
    let close = () => {};
    let pending: (() => void) | undefined;
    let resolveWork: ((view: unknown) => void) | undefined;
    let starts = 0;
    let reads = 0;
    const vscode = {
      StatusBarAlignment: { Left: 1 },
      ViewColumn: { Active: -1 },
      ConfigurationTarget: { Global: 1 },
      Uri: {
        joinPath: ({ fsPath }: { fsPath: string }, ...pieces: string[]) => ({
          fsPath: join(fsPath, ...pieces),
        }),
      },
      commands: {
        registerCommand: (name: string, fn: () => Promise<void>) => {
          commands.set(name, fn);
          return inert();
        },
        executeCommand: async () => {},
      },
      workspace: {
        isTrusted: trusted,
        workspaceFolders: [folder],
        textDocuments: [],
        registerTextDocumentContentProvider: inert,
        onDidCloseTextDocument: inert,
        onDidChangeWorkspaceFolders: inert,
        onDidChangeConfiguration: inert,
        getConfiguration: () => ({
          get: (key: string, fallback: unknown) =>
            key === "runtime.autoStart" ? autoStart : fallback,
        }),
      },
      window: {
        createOutputChannel: () => ({ ...inert(), appendLine() {} }),
        createStatusBarItem: () => ({ ...inert(), show() {} }),
        registerWebviewViewProvider: (
          id: string,
          provider: { resolveWebviewView: (view: unknown) => void },
        ) => {
          if (id === "colossus.work") resolveWork = provider.resolveWebviewView;
          return inert();
        },
        showWarningMessage: async () => "Continue",
        showErrorMessage: (message: string) => assert.fail(message),
        createWebviewPanel: () => ({
          webview: {
            cspSource: "fixture",
            asWebviewUri: ({ fsPath }: { fsPath: string }) => fsPath,
            onDidReceiveMessage: (callback: typeof send) => {
              send = callback;
              return inert();
            },
            postMessage: (message: { type: string; view: SettingsView }) => {
              if (message.type === "settings") settings = message.view;
              return Promise.resolve(true);
            },
          },
          onDidDispose: (fn: () => void) => {
            close = fn;
            return inert();
          },
          reveal() {},
          dispose() {
            close();
          },
        }),
      },
    };
    const module = {
      exports: {} as {
        activate(context: unknown): void;
        deactivate(): Promise<void>;
      },
    };
    load(
      module,
      module.exports,
      (name: string) => (name === "vscode" ? vscode : require(name)),
      resolve("dist"),
      resolve("dist/extension.cjs"),
    );
    module.exports.activate({
      extensionUri: { fsPath: resolve(".") },
      globalStorageUri: { fsPath: root },
      subscriptions,
      globalState: {
        get: (key: string, fallback: unknown) => global.get(key) ?? fallback,
        update: async (key: string, value: unknown) => {
          global.set(key, value);
        },
      },
      workspaceState: {
        get(key: string, fallback: unknown) {
          if (key.startsWith("colossus.managed.v1:")) reads++;
          return saved.get(key) ?? fallback;
        },
        async update(key: string, value: unknown) {
          if (key.startsWith("colossus.managed.v1:") && pending) {
            const close = pending;
            pending = undefined;
            await delay(10);
            close();
          }
          saved.set(key, structuredClone(value));
          if (key.startsWith("colossus.external:") && value === false) starts++;
        },
      },
      secrets: {
        get: async () =>
          assert.fail("Offline self-test cannot need a credential"),
      },
    });
    return {
      starts: () => starts,
      reads: () => reads,
      async open(command = "colossus.openSettings") {
        settings = undefined;
        await commands.get(command)!();
        send({ type: "ready" });
        await until(() => !!settings?.managed, "managed settings");
      },
      view: () => settings!,
      async useGlobal() {
        let reusable = false;
        let click: (value: unknown) => void = () =>
          assert.fail("Missing work view");
        resolveWork!({
          webview: {
            asWebviewUri: ({ fsPath }: { fsPath: string }) => fsPath,
            cspSource: "fixture",
            onDidReceiveMessage: (fn: typeof click) => {
              click = fn;
              return inert();
            },
            postMessage: (message: {
              type: string;
              view: { reusableSetup?: boolean };
            }) => {
              if (message.type === "state")
                reusable = !!message.view.reusableSetup;
              return Promise.resolve(true);
            },
          },
          onDidDispose: inert,
        });
        click({ type: "ready" });
        await until(() => reusable, "new folder shortcut");
        click({ type: "useGlobalSetup" });
        await until(() => starts === 1, "native setup from chat");
        assert.equal(settings, undefined);
      },
      edit(
        edit: Extract<SettingsAction, { type: "editManaged" }>["edit"],
        closeDuringSave = false,
        shared = false,
      ) {
        if (closeDuringSave) pending = close;
        send({
          type: "editManaged",
          revision: (shared ? settings!.library! : settings!.managed!).revision,
          edit,
        });
      },
      async stop() {
        await commands.get("colossus.disconnect")!();
      },
      async end() {
        await module.exports.deactivate();
        for (const item of subscriptions) item.dispose();
      },
    };
  }
  let app = await start(true);
  try {
    await app.open("colossus.connect");
    assert.equal(app.view().destination?.section, "setup");
    assert.equal(app.starts(), 0);
    const before = app.view().library!.revision;
    app.edit(
      {
        action: "setup",
        source: { preset: "echo", baseUrl: "", useKey: false },
        access: "minimal",
        model: "echo",
      },
      false,
      true,
    );
    await until(
      () => app.view().library!.revision !== before && !app.view().connecting,
      "global setup",
    );
    assert.equal(app.view().destination?.scope, "global");
    assert.equal(app.starts(), 0);
    app.edit({
      action: "setup",
      source: { preset: "echo", baseUrl: "", useKey: false },
      access: "minimal",
      model: "echo",
    });
    await until(
      () => app.starts() === 1 || !!app.view().managedError,
      "first connection",
    );
    assert.equal(app.view().managedError, "");
    const entry = [...saved.entries()].find(([key]) =>
      key.startsWith("colossus.managed.v1:"),
    )!;
    const setup = entry[1] as ManagedSetup;
    assert.ok(setup.nativeWorkspaceIdentity);
    assert.equal(setup.executionBoundary, "workspace_isolated");
    await until(
      () => app.view().connected && !app.view().connecting,
      "saved setup",
    );
    app.edit(
      { action: "access", access: "minimal", boundary: "offline_isolated" },
      true,
    );
    await until(
      () => app.starts() === 2,
      "restart after closing settings while saving",
    );
    assert.equal(
      (saved.get(entry[0]) as ManagedSetup).executionBoundary,
      "offline_isolated",
    );
    await app.end();
    const began = performance.now();
    app = await start(true);
    await until(() => app.starts() === 1, "automatic startup without any view");
    console.log(
      "Managed local warm activation took " +
        Math.round(performance.now() - began) +
        " ms.",
    );
    await app.stop();
    await app.open();
    await delay(200);
    assert.equal(app.view().connected, false);
    assert.equal(app.starts(), 1);
    for (const [automatic, trusted, external] of [
      [false, true, false],
      [true, false, false],
      [true, true, true],
    ] as const) {
      await app.end();
      saved.set("colossus.external:" + path, external);
      app = await start(automatic, trusted);
      await delay(150);
      assert.equal(app.reads(), 0);
      assert.equal(app.starts(), 0);
    }
    await app.end();
    saved.clear();
    const next = join(root, "reusable");
    await mkdir(next);
    folder.uri.fsPath = next;
    folder.uri.toString = () => next;
    app = await start(true);
    await app.useGlobal();
    const adopted = [...saved.values()].find(
      (v) => typeof v === "object",
    ) as ManagedSetup;
    assert.equal(adopted.access, "minimal");
    assert.notEqual(adopted.workspaceIdentity, setup.workspaceIdentity);
    assert.ok(adopted.nativeWorkspaceIdentity);
  } finally {
    await app.end();
  }
}
