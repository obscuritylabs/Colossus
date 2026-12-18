import * as vscode from "vscode";
import {
  certificateRevision,
  certificateStatus,
  editCertificates,
  nativeCertificates,
} from "./certificates.js";
import { randomUUID } from "node:crypto";
import { join } from "node:path";
import type { ProviderCatalogModel } from "@colossus/ui/lib/provider-catalog";
import { UserError } from "./errors.js";
import { workspaceIdentity } from "./connection.js";
import {
  runtimeConfiguration,
  discoverModels,
  browserFields,
  type BrowserSettings,
  type ManagedSetup,
  type ManagedProvider,
} from "./managed.js";
import {
  applyEdit,
  projectCatalog,
  setupProvider,
  providerDestination,
} from "./managed-edits.js";
import type {
  ManagedView,
  ManagedEdit,
  SettingsAction,
  SetupSource,
} from "./settings.js";

export const managedKey = (workspace: string) =>
  "colossus.managed.v1:" + workspace;
const libraryKey = "colossus.defaults.v1";
export function hasGlobalSetup(context: vscode.ExtensionContext) {
  return !!context.globalState?.get<ManagedSetup>(libraryKey)?.models.length;
}
const credentialKey = (id: string) => "colossus.provider.v1:" + id;
export const managedPaths = (context: vscode.ExtensionContext) => ({
  bundle: join(context.extensionUri.fsPath, "native"),
  home: join(context.globalStorageUri.fsPath, "managed-home"),
});
export function browserSettings(
  folder: vscode.WorkspaceFolder,
): BrowserSettings {
  const config = vscode.workspace.getConfiguration(
    "colossus.browser",
    folder.uri,
  );
  return {
    enabled: config.get("enabled", true),
    publicWeb: config.get("publicWeb", true),
    maxSessions: config.get("maxSessions", 4),
    maxTabs: config.get("maxTabs", 8),
    maxSnapshotNodes: config.get("maxSnapshotNodes", 1024),
  };
}
const ids = (setup: ManagedSetup | undefined) =>
  new Set(
    [...(setup?.providers ?? []), ...(setup?.services ?? [])].flatMap((item) =>
      item.credential_id ? [item.credential_id] : [],
    ),
  );
async function readKey(context: vscode.ExtensionContext, id: string) {
  const secret = await context.secrets.get(credentialKey(id));
  if (!secret)
    throw new UserError(
      "A saved key is unavailable. Replace it in Credentials or its service settings.",
    );
  return { id, secret };
}
export async function managedCredentials(
  context: vscode.ExtensionContext,
  setup: ManagedSetup,
) {
  return Promise.all([...ids(setup)].map((id) => readKey(context, id)));
}

export async function checkWorkspace(
  folder: vscode.WorkspaceFolder,
  expected: { path: string; identity: string },
) {
  const current = await workspaceIdentity(folder.uri.fsPath);
  if (
    !vscode.workspace.isTrusted ||
    folder.uri.scheme !== "file" ||
    !vscode.workspace.workspaceFolders?.some(
      (f) => f.uri.toString() === folder.uri.toString(),
    ) ||
    current.identity !== expected.identity ||
    current.path !== expected.path
  )
    throw new UserError(
      "The workspace changed. Reopen the original trusted folder and retry.",
    );
}

export class Cancelled extends Error {}
async function promptKey(destination: string, scope: string) {
  const value = await vscode.window.showInputBox({
    title: scope + " · Enter API key · " + destination.split("\n")[0],
    prompt:
      "Destination " +
      destination.split("\n")[1] +
      " · Saved in VS Code SecretStorage when you apply the setup.",
    ignoreFocusOut: true,
    password: true,
    validateInput: (text) =>
      text.trim() && text.length <= 16384 && !/[\r\n\0]/u.test(text)
        ? undefined
        : "Enter a non-empty key.",
  });
  if (!value?.trim()) throw new Cancelled();
  return value.trim();
}
function sameSource(a: SetupSource, b: SetupSource) {
  return (
    a.preset === b.preset && a.baseUrl === b.baseUrl && a.useKey === b.useKey
  );
}

// One revision per settings snapshot. Never accept a workspace path, secret ID,
// native fingerprint, or authority-bearing setup object from the webview.
export class ManagedEditor {
  private readonly abort = new AbortController();
  private pending:
    | {
        source: SetupSource;
        trust: string;
        key?: string;
        cards: ProviderCatalogModel[];
        expires: number;
      }
    | undefined;
  private revision = randomUUID();
  readonly library?: ManagedEditor;
  owns(revision: string) {
    return this.revision === revision;
  }
  private observed: string | undefined;
  // GlobalState is shared by VS Code windows. Invalidate a stale editor or
  // discovery prompt when the host observes another window's update.
  private checkLibrary() {
    if (!this.global) return;
    const current = JSON.stringify([
      this.saved,
      certificateRevision(this.context),
    ]);
    if (current !== this.observed) {
      this.observed = current;
      this.revision = randomUUID();
      this.pending = undefined;
    }
  }
  private get scope() {
    return this.global
      ? "Reusable global settings"
      : "Workspace · " + this.root.path;
  }
  private get storage() {
    return this.global ? this.context.globalState : this.context.workspaceState;
  }
  private get key() {
    return this.global ? libraryKey : managedKey(this.root.path);
  }
  private get saved() {
    return this.storage.get<ManagedSetup>(this.key);
  }
  constructor(
    private readonly context: vscode.ExtensionContext,
    readonly folder: vscode.WorkspaceFolder,
    readonly root: { path: string; identity: string },
    readonly global = false,
  ) {
    if (!global && context.globalState)
      this.library = new ManagedEditor(context, folder, root, true);
  }
  dispose() {
    this.library?.dispose();
    this.abort.abort();
    this.pending = undefined;
  }
  get replaced() {
    const saved = this.saved;
    return (
      !this.global && !!saved && saved.workspaceIdentity !== this.root.identity
    );
  }
  get view(): ManagedView {
    this.checkLibrary();
    const setup = this.replaced ? undefined : this.saved;
    return {
      revision: this.revision,
      ...(this.global ? { certificates: certificateStatus(this.context) } : {}),
      catalog: setup
        ? projectCatalog(setup)
        : { providers: [], models: [], roles: {} },
      services: (setup?.services ?? []).map(
        ({ credential_id, ...service }) => ({
          ...service,
          hasKey: !!credential_id,
        }),
      ),
      fields: setup?.fields ?? {},
      browserDefaults: browserFields(browserSettings(this.folder)),
      access: setup?.access ?? "minimal",
      boundary: setup
        ? (setup.executionBoundary ?? "full_access")
        : "workspace_isolated",
    };
  }
  private async guard(revision: string) {
    await checkWorkspace(this.folder, this.root);
    this.checkLibrary();
    if (this.abort.signal.aborted || revision !== this.revision)
      throw new UserError(
        "These settings changed. Reopen Settings to review the current values.",
      );
  }
  private async confirm(title: string, detail: string) {
    if (
      (await vscode.window.showWarningMessage(
        title,
        {
          modal: true,
          detail: this.scope + "\n\n" + detail,
        },
        "Continue",
      )) !== "Continue"
    )
      throw new Cancelled();
  }
  async changeCertificates(
    request: Extract<SettingsAction, { type: "certificates" }>,
    committed: () => Promise<void>,
  ) {
    if (!this.global) throw new UserError("Open Global → Certificates.");
    const changed = await editCertificates(
      this.context,
      request.action,
      () => this.guard(request.revision),
      (title, detail) => this.confirm(title, detail),
      committed,
    );
    this.checkLibrary();
    return changed;
  }
  async discover({
    revision,
    source,
  }: Extract<SettingsAction, { type: "discoverModels" }>) {
    await this.guard(revision);
    let provider: ManagedProvider;
    const credentials: { id: string; secret: string }[] = [];
    this.pending = undefined;
    if ("profile" in source) {
      const saved = this.replaced
        ? undefined
        : this.saved?.providers.find((p) => p.profile === source.profile);
      if (!saved || saved.kind === "echo")
        throw new UserError("Select a saved provider first.");
      provider = saved;
      if (saved.credential_id)
        credentials.push(await readKey(this.context, saved.credential_id));
    } else {
      provider = setupProvider(source, []);
      if (source.useKey) {
        const secret = await promptKey(
          providerDestination(provider),
          this.scope,
        );
        provider.credential_id = randomUUID();
        credentials.push({ id: provider.credential_id, secret });
      } else
        await this.confirm(
          "Load available models?",
          providerDestination(provider) +
            (provider.kind === "open_ai_codex"
              ? "\nUse your existing Codex sign-in."
              : "\nContact this endpoint without an API key."),
        );
    }
    await this.guard(revision);
    const trust = certificateRevision(this.context);
    const certificates = await nativeCertificates(this.context);
    await this.guard(revision);
    const cards = await discoverModels(
      {
        ...managedPaths(this.context),
        workspace: this.root.path,
        credentials,
        certificates,
        identity:
          "profile" in source ? this.saved?.nativeWorkspaceIdentity : undefined,
      },
      provider,
      this.abort.signal,
    );
    await this.guard(revision);
    if (trust !== certificateRevision(this.context))
      throw new UserError("Certificates changed. Reload the model list.");
    if ("preset" in source)
      this.pending = {
        trust,
        source,
        cards,
        ...(credentials[0] ? { key: credentials[0].secret } : {}),
        expires: Date.now() + 300000,
      };
    return cards;
  }

  // Global defaults are opt-in snapshots. They never include a folder, permission
  // grant or session, and rotation in one folder cannot modify another's key.
  private async copyDefaults(
    libraryRevision: string,
    writes: Map<string, string>,
  ): Promise<ManagedSetup> {
    const source = this.library;
    const defaults = source?.saved;
    if (!source || !defaults || (this.saved && !this.replaced))
      throw new UserError("Use global settings in a new workspace.");
    await source.guard(libraryRevision);
    const setup = structuredClone(defaults);
    const destinations = [
      ...setup.providers.map(providerDestination),
      ...(setup.services ?? []).map(
        (service) => service.kind + "\n" + new URL(service.endpoint).href,
      ),
    ];
    await this.confirm(
      "Use global settings in this workspace?",
      "Copy providers, models, routes, runtime settings, service connections and their keys. Start with Minimal access and Workspace isolated. Configured telemetry can export metadata immediately.\n\n" +
        destinations.join("\n\n"),
    );
    await source.guard(libraryRevision);
    setup.workspaceIdentity = this.root.identity;
    setup.executionBoundary = "workspace_isolated";
    setup.access = "minimal";
    delete setup.nativeWorkspaceIdentity;
    delete setup.pendingDeletes;
    for (const item of [...setup.providers, ...(setup.services ?? [])]) {
      if (!item.credential_id) continue;
      const { secret } = await readKey(this.context, item.credential_id);
      item.credential_id = randomUUID();
      writes.set(item.credential_id, secret);
    }
    return setup;
  }
  private async removeRetired(setup: ManagedSetup) {
    const live = ids(setup);
    const results = await Promise.allSettled(
      (setup.pendingDeletes ?? [])
        .filter((id) => !live.has(id))
        .map((id) => this.context.secrets.delete(credentialKey(id))),
    );
    if (results.some((r) => r.status === "rejected"))
      throw new UserError(
        "Some unused keys could not be deleted. Check SecretStorage and save again to retry cleanup.",
      );
    delete setup.pendingDeletes;
  }

  async edit(
    revision: string,
    edit: ManagedEdit,
    committed: () => Promise<void>,
  ) {
    await this.guard(revision);
    const original = this.saved;
    if (
      this.global &&
      (edit.action === "rebind" ||
        edit.action === "access" ||
        (edit.action === "setup" && edit.access !== "minimal"))
    )
      throw new UserError("Choose access separately for each workspace.");
    if (original?.pendingDeletes) {
      await this.removeRetired(structuredClone(original));
      await this.guard(revision);
    }
    const replacement = this.replaced;
    if (replacement) {
      if (edit.action !== "setup" && edit.action !== "useDefaults")
        throw new UserError("Set up this replacement folder first.");
      await this.confirm(
        "Set up Colossus for this replacement folder?",
        "Discard the previous provider bindings, keys, services and development access. Conversation state stays in its original private partition.",
      );
      await this.guard(revision);
    }
    const saved = replacement ? undefined : original;
    if (!saved && edit.action !== "setup" && edit.action !== "useDefaults")
      throw new UserError("Complete quick setup first.");
    const writes = new Map<string, string>();
    const setup: ManagedSetup =
      edit.action === "useDefaults"
        ? await this.copyDefaults(edit.libraryRevision, writes)
        : saved
          ? structuredClone(saved)
          : {
              version: 1,
              workspaceIdentity: this.global ? "" : this.root.identity,
              providers: [],
              models: [],
              primary: "",
              access: "minimal",
              executionBoundary: "workspace_isolated",
            };
    const pending =
      edit.action === "setup" &&
      this.pending &&
      this.pending.expires > Date.now() &&
      this.pending.trust === certificateRevision(this.context) &&
      sameSource(this.pending.source, edit.source)
        ? this.pending
        : undefined;
    const card =
      edit.action === "setup"
        ? pending?.cards.find((item) => item.id === edit.model)
        : undefined;
    if (edit.action !== "useDefaults")
      await applyEdit(
        setup,
        edit,
        {
          confirm: (title, detail) => this.confirm(title, detail),
          key: async (destination) => {
            const secret =
              pending?.key ?? (await promptKey(destination, this.scope));
            const id = randomUUID();
            writes.set(id, secret);
            return id;
          },
        },
        card,
      );
    runtimeConfiguration(setup, browserSettings(this.folder));
    const retained = ids(setup);
    const retired = [...ids(original)].filter((id) => !retained.has(id));
    delete setup.pendingDeletes;
    if (replacement && retired.length) setup.pendingDeletes = retired;
    await this.guard(revision);
    // New values get fresh IDs. A rejected write cannot overwrite the old key.
    try {
      for (const [id, value] of writes)
        await this.context.secrets.store(credentialKey(id), value);
      if (edit.action === "useDefaults")
        await this.library!.guard(edit.libraryRevision);
      await this.guard(revision);
      await this.storage.update(this.key, setup);
    } catch (error) {
      for (const id of writes.keys())
        await this.context.secrets.delete(credentialKey(id));
      throw error;
    }
    this.revision = randomUUID();
    this.pending = undefined;
    this.checkLibrary();
    await committed();
    if (setup.pendingDeletes) {
      const cleaned = structuredClone(setup);
      await this.removeRetired(cleaned);
      await this.storage.update(this.key, cleaned);
      return cleaned;
    }
    try {
      for (const id of retired)
        await this.context.secrets.delete(credentialKey(id));
    } catch {
      // A single-key edit is reversible. Never restore a replaced folder's authority.
      if (!replacement) {
        await this.storage.update(this.key, original);
        for (const id of writes.keys())
          await this.context.secrets.delete(credentialKey(id));
      }
      throw new UserError(
        "The old provider key could not be deleted. Check SecretStorage and retry.",
      );
    }
    return setup;
  }
}
