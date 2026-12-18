/** Exercise the real extension entrypoint and native runtime with an in-memory VS Code API. */
import assert from "node:assert/strict";
import { mkdir, readFile, readdir, writeFile } from "node:fs/promises";
import { privateProvider } from "./certificates-live.js";
import type { CertificateAction, SetupSource } from "../src/settings.js";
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
  const files: string[] = [];
  const vault = new Map<string, string>();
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
    let catalog: { error?: string; models?: { id: string }[] } | undefined;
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
        showOpenDialog: async () =>
          files.length
            ? [{ scheme: "file", fsPath: files.shift() }]
            : undefined,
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
              if (message.type === "catalogModels")
                catalog = message as typeof message &
                  NonNullable<typeof catalog>;
              assert.doesNotMatch(
                JSON.stringify(message),
                /BEGIN (?:CERTIFICATE|.*PRIVATE KEY)|tls-fixture|colossus.clientIdentity|\.pem"/u,
              );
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
        get: async (key: string) => {
          assert.ok(
            vault.has(key),
            "Offline self-test cannot need a credential",
          );
          return vault.get(key);
        },
        store: async (key: string, value: string) => {
          vault.set(key, value);
        },
        delete: async (key: string) => {
          vault.delete(key);
        },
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
      async certificate(action: CertificateAction, ...picks: string[]) {
        files.push(...picks);
        send({
          type: "certificates",
          revision: settings!.library!.revision,
          action,
        });
        await until(() => !settings!.connecting, action);
        assert.equal(files.length, 0);
        return settings!.managedError;
      },
      async discover(source: SetupSource) {
        catalog = undefined;
        send({
          type: "discoverModels",
          source,
          requestId: "private-test",
          revision: settings!.managed!.revision,
        });
        await until(() => !!catalog, "model discovery");
        return catalog as
          { error?: string; models?: { id: string }[] } | undefined;
      },
      async chat() {
        let click: (value: unknown) => void = () => assert.fail();
        let answered = false;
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
              view: { messages?: { text: string }[]; error?: string };
            }) => {
              if (message.type === "state") {
                assert.ok(!message.view.error, message.view.error);
                answered = !!message.view.messages?.some((m) =>
                  m.text.includes("Authenticated private response"),
                );
              }
              return Promise.resolve(true);
            },
          },
          onDidDispose: inert,
        });
        click({
          type: "send",
          text: "Verify my private provider",
          mode: "execute",
        });
        await until(() => answered && !settings!.busy, "private turn");
      },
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
    await app.end();
    saved.clear();
    const secure = join(root, "secure-provider");
    await mkdir(secure);
    folder.uri.fsPath = secure;
    folder.uri.toString = () => secure;
    const provider = await privateProvider(root);
    try {
      console.log(
        "Managed Local E2E: verify CA, mTLS model discovery, turn and removal",
      );
      app = await start(true);
      await app.open("colossus.connect");
      assert.ok((await app.discover(provider.source))?.error);
      assert.match(
        (await app.certificate("importCA", provider.key)) ?? "",
        /only CA certificates/,
      );
      assert.equal(await app.certificate("importCA", provider.ca), "");
      assert.equal(app.view().library!.certificates?.ca?.count, 1);
      const originalCA = app.view().library!.certificates?.ca;
      const malformed = join(root, "malformed.pem");
      await writeFile(malformed, " " + (await readFile(provider.ca, "utf8")));
      assert.match(
        (await app.certificate("importCA", malformed)) ?? "",
        /only CA certificates/,
      );
      assert.deepEqual(app.view().library!.certificates?.ca, originalCA);
      assert.ok((await app.discover(provider.source))?.error);
      assert.equal(provider.requests.length, 0);
      assert.match(
        (await app.certificate(
          "importClient",
          provider.client,
          provider.mismatch,
        )) ?? "",
        /matching unencrypted/,
      );
      assert.equal(vault.size, 0);
      assert.equal(
        await app.certificate("importClient", provider.client, provider.key),
        "",
      );
      assert.equal(vault.size, 1);
      // A valid client identity cannot substitute for server authentication.
      assert.equal(await app.certificate("removeCA"), "");
      assert.ok((await app.discover(provider.source))?.error);
      assert.equal(provider.requests.length, 0);
      assert.equal(await app.certificate("importCA", provider.ca), "");
      assert.equal(await app.certificate("importCA", provider.ca), "");
      assert.equal((await readdir(join(root, "certificates"))).length, 1);
      const publicMeta = JSON.stringify([
        ...global.values(),
        ...saved.values(),
      ]);
      assert.doesNotMatch(publicMeta, /BEGIN |tls-fixture|\.pem"/u);
      const certDir = join(root, "certificates");
      const copy = join(certDir, (await readdir(certDir))[0]!);
      const good = await readFile(copy);
      await writeFile(copy, Buffer.concat([good, Buffer.from("\n")]));
      assert.match(
        (await app.discover(provider.source))?.error ?? "",
        /imported CA bundle/,
      );
      await writeFile(copy, good);
      const lookup = await app.discover(provider.source);
      assert.equal(lookup?.error, undefined);
      assert.equal(lookup?.models?.[0]?.id, "private-model");
      app.edit({
        action: "setup",
        source: provider.source,
        access: "minimal",
        model: "private-model",
      });
      await until(
        () =>
          !!app.view().managedError ||
          (app.view().connected && !app.view().connecting),
        "private setup",
      );
      assert.equal(app.view().managedError, "");
      await app.chat();
      const home = join(root, "managed-home");
      const snapshots = async () =>
        (await readdir(home)).filter((name) =>
          /^vscode-ca-.*\.pem$/u.test(name),
        );
      const live = await snapshots();
      assert.equal(
        live.length,
        1,
        "only the agent retains a snapshot after discovery",
      );
      await writeFile(copy, "changed after startup");
      assert.deepEqual(await readFile(join(home, live[0]!)), good);
      await writeFile(copy, good);
      assert.deepEqual(provider.requests, [
        "/v1/models",
        "/v1/chat/completions",
      ]);
      assert.equal(await app.certificate("removeClient"), "");
      assert.equal(app.starts(), 2);
      assert.equal(vault.size, 0);
      assert.ok((await app.discover(provider.source))?.error);
      await app.stop();
      assert.deepEqual(await snapshots(), []);
      assert.equal(await app.certificate("removeCA"), "");
      assert.equal(app.starts(), 2, "removal must respect Stop");
      assert.deepEqual(await readdir(certDir), []);
      console.log(
        "Managed Local E2E: private CA and mTLS discovery, chat, rotation and removal passed",
      );
    } finally {
      provider.close();
    }
  } finally {
    await app.end();
  }
}
