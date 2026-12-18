import assert from "node:assert/strict";
import { test, type TestContext } from "node:test";
import { build } from "esbuild";
import { createRequire } from "node:module";
import { runInNewContext } from "node:vm";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import {
  parseSettingsAction,
  type CertificateAction,
} from "../src/settings.js";
import { workspaceIdentity } from "../src/connection.js";
import type { ManagedSetup } from "../src/managed.js";
import type { ManagedEditor } from "../src/managed-setup.js";
import type { ManagedEdit } from "../src/settings.js";

const initial = {
  action: "setup",
  model: "claude-fixture",
  access: "minimal",
  source: {
    preset: "anthropic",
    baseUrl: "https://api.anthropic.com/v1",
    useKey: true,
  },
} as const;

async function fixture(t: TestContext) {
  const bundle = await build({
    entryPoints: ["src/managed-setup.ts"],
    bundle: true,
    platform: "node",
    format: "cjs",
    external: ["vscode"],
    write: false,
  });
  const path = await mkdtemp(join(tmpdir(), "colossus-managed-setup-"));
  t.after(() => rm(path, { recursive: true, force: true }));
  const canonical = await workspaceIdentity(path);
  const folder = {
    uri: { scheme: "file", fsPath: path, toString: () => path },
  };
  const settings = new Map<string, unknown>();
  const state = {
    files: [] as string[],
    saved: undefined as ManagedSetup | undefined,
    library: undefined as ManagedSetup | undefined,
    saveFails: false,
    deleteFails: false,
    committed: 0,
    prompt: () => {},
    confirm: true,
    scope: "",
    reviewing: () => {},
    writing: () => {},
  };
  const stored = new Map<string, string>();
  const vscode = {
    workspace: {
      isTrusted: true,
      workspaceFolders: [folder],
      getConfiguration: () => ({
        get: (_key: string, value: unknown) => value,
      }),
    },
    window: {
      async showOpenDialog() {
        const fsPath = state.files.shift();
        return fsPath ? [{ scheme: "file", fsPath }] : undefined;
      },
      async showInputBox(options: {
        password: boolean;
        title: string;
        prompt: string;
      }) {
        state.scope = options.title;
        assert.equal(options.password, true);
        assert.match(options.title, /Anthropic Messages/u);
        assert.match(options.prompt, /https:\/\/api\.anthropic\.com\/v1/u);
        state.prompt();
        return "private-anthropic-fixture-key";
      },
      showWarningMessage: async () => {
        state.reviewing();
        return state.confirm ? "Continue" : undefined;
      },
    },
  };
  const module = {
    exports: {} as {
      ManagedEditor: new (
        context: unknown,
        folder: unknown,
        root: unknown,
      ) => ManagedEditor;
    },
  };
  const require = createRequire(import.meta.url);
  runInNewContext(bundle.outputFiles[0]!.text, {
    module,
    exports: module.exports,
    require: (name: string) => (name === "vscode" ? vscode : require(name)),
    process,
    Buffer,
    URL,
    AbortController,
    structuredClone,
    setTimeout,
    clearTimeout,
  });
  const editor = new module.exports.ManagedEditor(
    {
      globalStorageUri: { fsPath: path },
      globalState: {
        get: (key: string) =>
          key === "colossus.defaults.v1" ? state.library : settings.get(key),
        async update(key: string, value: ManagedSetup) {
          if (key === "colossus.defaults.v1")
            state.library = structuredClone(value);
          else {
            if (state.saveFails) throw new Error("private storage failure");
            settings.set(key, structuredClone(value));
          }
        },
      },
      workspaceState: {
        get: () => state.saved,
        async update(_key: string, value: ManagedSetup) {
          state.writing();
          if (state.saveFails) throw new Error("private storage failure");
          state.saved = structuredClone(value);
        },
      },
      secrets: {
        get: async (key: string) => stored.get(key),
        async store(key: string, value: string) {
          stored.set(key, value);
        },
        async delete(key: string) {
          assert.ok(
            !state.saved?.providers.some(
              (p) => p.credential_id && key.endsWith(p.credential_id),
            ),
            "never delete a referenced key",
          );
          if (state.deleteFails) throw new Error("private custody failure");
          stored.delete(key);
        },
      },
    },
    folder,
    canonical,
  );
  t.after(() => editor.dispose());
  const save = (edit: ManagedEdit, revision = editor.view.revision) =>
    editor.edit(revision, edit, async () => {
      state.committed++;
    });
  return { save, stored, state, editor, vscode, settings };
}

test("global defaults require consent, duplicate keys under fresh IDs and never transfer workspace authority", async (t) => {
  const { editor, save, state, stored } = await fixture(t);
  const library = editor.library!;
  await assert.rejects(
    library.edit(
      library.view.revision,
      { ...initial, access: "development" },
      async () => {},
    ),
    /separately/u,
  );
  const defaults = await library.edit(
    library.view.revision,
    initial,
    async () => {},
  );
  assert.match(state.scope, /Reusable global settings/u);
  assert.equal(defaults.workspaceIdentity, "");
  assert.equal(state.saved, undefined);
  const apply = {
    action: "useDefaults",
    libraryRevision: library.view.revision,
  } as const;
  state.confirm = false;
  await assert.rejects(save(apply));
  assert.equal(stored.size, 1);
  state.confirm = true;
  const local = await save(apply);
  assert.equal(local.access, "minimal");
  assert.equal(local.executionBoundary, "workspace_isolated");
  assert.ok(local.workspaceIdentity);
  assert.notEqual(
    local.providers[0]!.credential_id,
    defaults.providers[0]!.credential_id,
  );
  assert.equal(stored.size, 2);
  await assert.rejects(save(apply), /new workspace/u);
  await save({ action: "clearCredential", profile: "anthropic" });
  assert.equal(stored.size, 1);
  assert.ok(library.view.catalog.providers[0]!.hasKey);
});
test("a concurrent Global edit invalidates the native prompt before copying credentials", async (t) => {
  const { editor, state, stored, save } = await fixture(t);
  const library = editor.library!;
  await library.edit(library.view.revision, initial, async () => {});
  const revision = library.view.revision;
  state.reviewing = () => {
    state.library!.providers[0]!.credential_id = "changed-by-another-window";
  };
  await assert.rejects(
    save({ action: "useDefaults", libraryRevision: revision }),
    /settings changed/u,
  );
  assert.notEqual(library.view.revision, revision);
  assert.equal(state.saved, undefined);
  assert.equal(stored.size, 1);
});

test("replacement keeps failed key retirements private and retries cleanup without restoring old permissions", async (t) => {
  const { editor, save, state, stored } = await fixture(t);
  await save(initial);
  await save(initial);
  const original = state.saved!;
  original.workspaceIdentity = "replaced";
  original.access = "development";
  state.deleteFails = true;
  await assert.rejects(save(initial), /unused keys/u);
  assert.equal(state.saved!.pendingDeletes?.length, 2);
  assert.equal(stored.size, 3);
  assert.equal(state.saved!.access, "minimal");
  assert.ok(
    !JSON.stringify(editor.view).includes(
      original.providers[0]!.credential_id!,
    ),
  );
  state.deleteFails = false;
  await save({
    action: "access",
    access: "minimal",
    boundary: "offline_isolated",
  });
  assert.equal(stored.size, 1);
  assert.equal(state.saved!.pendingDeletes, undefined);
});

test("native Anthropic setup keeps the Messages protocol and stores its key only in native custody", async (t) => {
  const { editor, stored, state, save } = await fixture(t);
  const revision = editor.view.revision;
  const configured = await save(initial);
  const provider = configured.providers[0]!;
  assert.match(state.scope, /Workspace/u);
  assert.equal(provider.kind, "anthropic_messages");
  assert.equal(provider.base_url, "https://api.anthropic.com/v1");
  assert.equal(configured.models[0]!.provider_profile, provider.profile);
  assert.equal(configured.models[0]!.model, "claude-fixture");
  assert.equal(
    stored.get("colossus.provider.v1:" + provider.credential_id),
    "private-anthropic-fixture-key",
  );
  assert.ok(
    !JSON.stringify(state.saved).includes("private-anthropic-fixture-key"),
  );
  const text = JSON.stringify(editor.view);
  assert.ok(
    !text.includes(provider.credential_id!) &&
      !text.includes("private-anthropic-fixture-key") &&
      !text.includes(configured.workspaceIdentity),
  );
  assert.equal(editor.view.catalog.providers[0]?.hasKey, true);
  await assert.rejects(save(initial, revision), /settings changed/u);
  assert.equal(state.committed, 1);
});

test("clearing provider authentication deletes custody only after saving and retains a retryable reference on failure", async (t) => {
  const { save, stored, state } = await fixture(t);
  const provider = (await save(initial)).providers[0]!;
  const clear = {
    action: "clearCredential",
    profile: provider.profile,
  } as const;
  state.saveFails = true;
  await assert.rejects(save(clear));
  assert.equal(stored.size, 1);
  assert.equal(
    state.saved?.providers[0]?.credential_id,
    provider.credential_id,
  );
  state.saveFails = false;
  state.deleteFails = true;
  await assert.rejects(save(clear), /provider key could not be deleted/u);
  assert.equal(
    state.saved?.providers[0]?.credential_id,
    provider.credential_id,
  );
  state.deleteFails = false;
  await save(clear);
  assert.equal(stored.size, 0);
  assert.equal(state.saved?.providers[0]?.credential_id, null);
});

test("trust loss and cancelled permission elevation cannot persist provisional credentials", async (t) => {
  const { save, state, stored, vscode } = await fixture(t);
  state.confirm = false;
  await assert.rejects(save({ ...initial, access: "development" }));
  assert.equal(stored.size, 0);
  state.prompt = () => {
    vscode.workspace.isTrusted = false;
  };
  await assert.rejects(save(initial), /workspace changed/u);
  assert.equal(stored.size, 0);
  assert.equal(state.saved, undefined);
});

test("closing Settings during a write preserves the obligation to retire the previous runtime", async (t) => {
  const { save, state, editor } = await fixture(t);
  await save(initial);
  state.writing = () => editor.dispose();
  await save({
    action: "access",
    access: "minimal",
    boundary: "offline_isolated",
  });
  assert.equal(state.saved?.executionBoundary, "offline_isolated");
  assert.equal(state.committed, 2);
});

test("certificate actions accept a revision and fixed operation only", () => {
  for (const action of [
    "importCA",
    "removeCA",
    "importClient",
    "removeClient",
  ]) {
    const request = { type: "certificates", revision: "global-1", action };
    assert.deepEqual(parseSettingsAction(request), request);
    for (const field of [
      "file",
      "path",
      "id",
      "pem",
      "key",
      "fingerprint",
      "endpoint",
      "trusted",
    ])
      assert.equal(
        parseSettingsAction({ ...request, [field]: "injected" }),
        undefined,
      );
    assert.equal(
      parseSettingsAction({ ...request, action: "installRoot" }),
      undefined,
    );
  }
});

test("invalid certificate references block connections and can be reset without opening or deleting their targets", async (t) => {
  const { editor, settings, stored } = await fixture(t);
  const library = editor.library!;
  const before = library.view.revision;
  settings.set("colossus.certificates.v1.client", { id: "../unverified" });
  const sentinel = "colossus.clientIdentity.v1.../unverified";
  stored.set(sentinel, "untouched");
  const view = library.view;
  assert.notEqual(view.revision, before);
  assert.equal(view.certificates?.unavailable?.[0], "client");
  assert.doesNotMatch(JSON.stringify(view), /unverified/u);
  await assert.rejects(
    library.discover({
      type: "discoverModels",
      revision: view.revision,
      requestId: "test",
      source: {
        preset: "ollama",
        baseUrl: "http://localhost:11434/v1",
        useKey: false,
      },
    }),
    /Cannot read the imported/u,
  );
  await library.changeCertificates(
    { type: "certificates", action: "removeClient", revision: view.revision },
    async () => {},
  );
  assert.equal(library.view.certificates?.unavailable, undefined);
  assert.equal(settings.get("colossus.certificates.v1.client"), undefined);
  assert.equal(stored.get(sentinel), "untouched");
});

test("client identity changes require native review, retain the active pair on failure, and retire replaced secrets", async (t) => {
  const { editor, state, stored, vscode } = await fixture(t);
  const library = editor.library!;
  const pair = ["connector-cert.pem", "connector-key.pem"].map((name) =>
    resolve("../../sdk/testdata", name),
  );
  const change = (
    action: CertificateAction,
    revision = library.view.revision,
  ) =>
    library.changeCertificates(
      { type: "certificates", revision, action },
      async () => {
        state.committed++;
      },
    );
  await assert.rejects(
    editor.changeCertificates(
      {
        type: "certificates",
        revision: editor.view.revision,
        action: "importCA",
      },
      async () => {},
    ),
    /Global/u,
  );
  state.files.push(pair[0]!);
  assert.equal(await change("importClient"), false);
  assert.equal(state.committed, 0);
  state.confirm = false;
  state.files.push(...pair);
  await assert.rejects(change("importClient"));
  assert.equal(stored.size, 0);
  state.confirm = true;
  const before = library.view.revision;
  state.files.push(...pair);
  await change("importClient");
  const original = [...stored.keys()][0]!;
  assert.equal(stored.size, 1);
  assert.equal(library.view.certificates?.client?.count, 1);
  assert.doesNotMatch(
    JSON.stringify(library.view),
    /BEGIN |connector-key|clientIdentity|testdata/u,
  );
  await assert.rejects(change("removeClient", before), /changed/u);
  const bad = join(editor.root.path, "broken.pem");
  const certificate = await readFile(pair[0]!, "utf8");
  for (const malformed of [
    " " + certificate,
    "\uFEFF" + certificate,
    certificate.trimEnd() + certificate,
    certificate.replace("\n-----END", "-----END"),
  ]) {
    await writeFile(bad, malformed);
    state.files.push(bad, pair[1]!);
    await assert.rejects(change("importClient"), /matching unencrypted/u);
  }
  await writeFile(bad, " " + (await readFile(pair[1]!, "utf8")));
  state.files.push(pair[0]!, bad);
  await assert.rejects(change("importClient"), /matching unencrypted/u);
  assert.deepEqual([...stored.keys()], [original]);
  state.saveFails = true;
  state.files.push(...pair);
  await assert.rejects(change("importClient"), /could not be saved/u);
  assert.deepEqual([...stored.keys()], [original]);
  state.saveFails = false;
  state.deleteFails = true;
  await assert.rejects(change("removeClient"), /could not be removed/u);
  assert.equal(library.view.certificates?.client?.count, 1);
  state.deleteFails = false;
  state.files.push(...pair);
  await change("importClient");
  assert.equal(stored.size, 1);
  assert.ok(!stored.has(original));
  state.reviewing = () => {
    vscode.workspace.isTrusted = false;
  };
  await assert.rejects(change("removeClient"), /workspace changed/u);
  assert.equal(stored.size, 1);
  state.reviewing = () => {};
  vscode.workspace.isTrusted = true;
  await change("removeClient");
  assert.equal(stored.size, 0);
  assert.equal(library.view.certificates?.client, undefined);
});
