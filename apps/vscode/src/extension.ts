import { nativeCertificates } from "./certificates.js";
import { parseInboxInspectionRequest } from "./model.js";
import { createHash, randomBytes, randomUUID } from "node:crypto";
import { realpath } from "node:fs/promises";
import { isAbsolute, relative, sep } from "node:path";
import * as vscode from "vscode";
import {
  connectWorker,
  connectManaged,
  connectionStep,
  parseProfile,
  safeError,
  workspaceIdentity,
  type ConnectionProfile,
} from "./connection.js";
import { WorkController } from "./controller.js";
import {
  ConnectionError,
  UserError,
  type ConnectionDiagnostic,
} from "./errors.js";
import { parseAction, type ViewAction, type WorkView } from "./model.js";
import {
  parseSettingsAction,
  preferenceSaveError,
  PREFERENCE_KEYS,
  readPreferences,
  type SettingsView,
  type SettingsAction,
} from "./settings.js";
import {
  ManagedRuntime,
  type ManagedProfile,
  type ManagedSetup,
} from "./managed.js";
import {
  ManagedEditor,
  Cancelled,
  browserSettings,
  checkWorkspace,
  managedPaths,
  managedCredentials,
  managedKey,
  hasGlobalSetup,
} from "./managed-setup.js";
import type {
  Interaction,
  RespondInteractionRequest,
} from "@obscuritylabs/colossus-sdk/gen/colossus/api/v1alpha1/agent_run";

const KEYRING_SERVICE = "dev.obscuritylabs.colossus.vscode";
const KEYRING_ACCOUNT = "local";
const SELECTED_WORKSPACE = "colossus.selectedWorkspace.v1";

function storageKey(path: string) {
  return `colossus.connection.v1.${createHash("sha256").update(path).digest("hex")}`;
}

export function activate(context: vscode.ExtensionContext) {
  const diagnostics = vscode.window.createOutputChannel("Colossus Connection");
  context.subscriptions.push(diagnostics);
  const report = (event: ConnectionDiagnostic) => {
    diagnostics.appendLine(
      `${event.stage}: ${event.state}${event.reason ? ` (${event.reason})` : ""}`,
    );
  };
  const reviews = new Map<string, string>();
  context.subscriptions.push(
    vscode.workspace.registerTextDocumentContentProvider("colossus-review", {
      provideTextDocumentContent: (uri) => reviews.get(uri.toString()) ?? "",
    }),
  );
  context.subscriptions.push(
    vscode.workspace.onDidCloseTextDocument((document) => {
      if (document.uri.scheme === "colossus-review")
        reviews.delete(document.uri.toString());
    }),
  );
  const availableFolders =
    vscode.workspace.workspaceFolders?.filter(
      (entry) => entry.uri.scheme === "file",
    ) ?? [];
  const savedWorkspace = context.workspaceState.get<string>(SELECTED_WORKSPACE);
  let folder =
    availableFolders.find((entry) => entry.uri.toString() === savedWorkspace) ??
    (availableFolders.length === 1 ? availableFolders[0] : undefined);
  let profile: ConnectionProfile | ManagedProfile | undefined;
  const managed = new ManagedRuntime();
  let disposed = false;
  let webview: vscode.WebviewView | undefined;
  let explorerView: vscode.WebviewView | undefined;
  let inspectionPanel: vscode.WebviewPanel | undefined;
  let selectedInspection:
    | {
        id: string;
        kind: "run" | "plan";
        owner: WorkController;
        generation: number;
      }
    | undefined;
  let settingsPanel: vscode.WebviewPanel | undefined;
  let preferenceError = "";
  let managedEditor: ManagedEditor | undefined;
  let destination: SettingsView["destination"];
  let managedNotice = "";
  let managedError = "";
  let editing = false;
  let discovering = false;
  let needsSetup = false;
  function clearEditor() {
    managedEditor?.dispose();
    managedEditor = undefined;
    managedError = "";
    managedNotice = "";
    destination = undefined;
  }
  function externalSelected() {
    return profile
      ? !("kind" in profile)
      : !!folder &&
          context.workspaceState.get(
            "colossus.external:" + folder.uri.fsPath,
            false,
          );
  }
  let activation: Promise<void> | undefined;
  let connecting = false;
  let configuringCredential = false;
  let controller = makeController(folder?.name ?? "Select a workspace");
  let publishTimer: ReturnType<typeof setTimeout> | undefined;
  let lastView: WorkView = controller.view;
  const status = vscode.window.createStatusBarItem(
    vscode.StatusBarAlignment.Left,
    20,
  );
  status.command = "colossus.work.focus";
  status.text = "Colossus";
  status.tooltip = "Open Colossus Work";
  status.show();
  context.subscriptions.push(status);

  function preferences() {
    const config = vscode.workspace.getConfiguration("colossus");
    return readPreferences((key) => config.get(key));
  }

  function publishViews() {
    const work = {
      ...lastView,
      connecting: connecting || editing,
      connected: lastView.connected && !connecting && !editing,
      needsSetup,
      reusableSetup:
        needsSetup &&
        !!folder &&
        vscode.workspace.isTrusted &&
        !externalSelected() &&
        hasGlobalSetup(context),
      external: externalSelected(),
    };
    void webview?.webview.postMessage({
      type: "state",
      view: work,
      preferences: preferences(),
    });
    void explorerView?.webview.postMessage({
      type: "state",
      view: work,
      preferences: preferences(),
    });
    if (
      selectedInspection &&
      (selectedInspection.owner !== controller ||
        selectedInspection.generation !== controller.connectionGeneration)
    )
      selectedInspection = undefined;
    void inspectionPanel?.webview.postMessage({
      type: "inspection",
      preferences: preferences(),
      view: lastView.inspection,
      loading: lastView.inspectionLoading,
      connected: lastView.connected,
      error: lastView.error,
    });
    if (!settingsPanel) return;
    const git = vscode.workspace.getConfiguration("git", folder?.uri);
    const settings: SettingsView = {
      editor: {
        autoRefresh: git.get<boolean>("autorefresh"),
        detectWorktrees: git.get<boolean>("detectWorktrees"),
        version: context.extension?.packageJSON.version ?? "",
      },
      ...(managedEditor ? { managed: managedEditor.view } : {}),
      ...(managedEditor?.library
        ? { library: managedEditor.library.view }
        : {}),
      ...(destination ? { destination } : {}),
      managedNotice,
      managedError,
      preferences: preferences(),
      preferenceError,
      workspace: lastView.workspace,
      connected: lastView.connected,
      connecting: connecting || editing,
      busy: lastView.busy,
      reconnectable: controller.canReconnect,
      hasSavedConnection: !!profile,
      version: lastView.version,
      role: profile?.role ?? "",
      runtimePreview: process.platform === "darwin",
      runtimeKind: externalSelected() ? "external" : "managed",
      error: lastView.error,
    };
    void settingsPanel?.webview.postMessage({
      type: "settings",
      view: settings,
    });
  }

  function configureWebview(
    view: vscode.Webview,
    page: "work" | "settings" | "explorer" | "inspector",
  ) {
    const assets = vscode.Uri.joinPath(context.extensionUri, "dist");
    view.options = { enableScripts: true, localResourceRoots: [assets] };
    const nonce = randomBytes(24).toString("base64");
    const asset = (name: string) =>
      view.asWebviewUri(vscode.Uri.joinPath(assets, name));
    const script = page === "work" ? "webview" : page;
    const extraCss =
      page === "settings"
        ? "settings.css"
        : page === "work"
          ? ""
          : "workspace.css";
    view.html = `<!doctype html><html lang="en"><head><meta charset="UTF-8"><meta name="viewport" content="width=device-width, initial-scale=1"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src ${view.cspSource}; script-src 'nonce-${nonce}'; img-src ${view.cspSource}; connect-src 'none'; base-uri 'none'; form-action 'none'"><link rel="stylesheet" href="${asset("theme.css")}"><link rel="stylesheet" href="${asset("shadcn.css")}"><link rel="stylesheet" href="${asset("style.css")}"><link rel="stylesheet" href="${asset("composer.css")}"><link rel="stylesheet" href="${asset("model-picker.css")}"><link rel="stylesheet" href="${asset("select.css")}">${page === "settings" ? `<link rel="stylesheet" href="${asset("settings-frame.css")}">` : ""}${extraCss ? `<link rel="stylesheet" href="${asset(extraCss)}">` : ""}${page === "inspector" ? `<link rel="stylesheet" href="${asset("inspector.css")}">` : ""}<title>Colossus ${page}</title></head><body data-colossus-mark="${asset("colossus-mark.svg")}"><div id="app"></div><script type="module" nonce="${nonce}" src="${asset(`${script}.js`)}"></script></body></html>`;
  }

  async function openInspector(id: string, kind: "run" | "plan") {
    await guard();
    if (
      !(kind === "run" ? controller.view.runs : controller.view.plans).some(
        (item) => item.id === id,
      )
    )
      throw new UserError("Refresh and select a listed run or plan.");
    selectedInspection = {
      id,
      kind,
      owner: controller,
      generation: controller.connectionGeneration,
    };
    if (!inspectionPanel) {
      const panel = vscode.window.createWebviewPanel(
        "colossus.inspector",
        "Colossus Inspector",
        vscode.ViewColumn.Active,
        {},
      );
      inspectionPanel = panel;
      panel.iconPath = vscode.Uri.joinPath(
        context.extensionUri,
        "media",
        "colossus.svg",
      );
      configureWebview(panel.webview, "inspector");
      const listener = panel.webview.onDidReceiveMessage((value) => {
        const inbox = parseInboxInspectionRequest(value);
        if (inbox) {
          const generation = controller.connectionGeneration;
          void run(async () => {
            try {
              await guard();
              if (
                !selectedInspection ||
                selectedInspection.owner !== controller ||
                selectedInspection.generation !== generation
              )
                throw new UserError("Select a listed run again.");
              const payload = await controller.inspectAgentInbox(
                inbox.participantId,
                inbox.afterSequence,
              );
              if (
                controller.connectionGeneration === generation &&
                inspectionPanel === panel
              )
                await panel.webview.postMessage({
                  type: "agentInbox",
                  requestId: inbox.requestId,
                  payload,
                });
            } catch {
              if (inspectionPanel === panel)
                await panel.webview.postMessage({
                  type: "agentInbox",
                  requestId: inbox.requestId,
                  error:
                    "Could not read this inbox under the current enrollment.",
                });
            }
          });
          return;
        }
        if (
          !value ||
          typeof value !== "object" ||
          Object.keys(value).length !== 1
        )
          return;
        if (value.type === "ready") {
          publishViews();
          return;
        }
        if (value.type !== "refreshInspection") return;
        void run(async () => {
          await guard();
          const selected = selectedInspection;
          if (
            !selected ||
            selected.owner !== controller ||
            selected.generation !== controller.connectionGeneration
          )
            throw new UserError("Select a listed run or plan again.");
          await controller.inspect(selected.id, selected.kind);
        });
      });
      panel.onDidDispose(
        () => {
          listener.dispose();
          if (inspectionPanel === panel) {
            inspectionPanel = undefined;
            selectedInspection = undefined;
          }
        },
        undefined,
        context.subscriptions,
      );
      context.subscriptions.push(panel);
    } else inspectionPanel.reveal(vscode.ViewColumn.Active);
    await controller.inspect(id, kind);
  }

  async function bindEditor(selected: vscode.WorkspaceFolder) {
    const canonical = await workspaceIdentity(selected.uri.fsPath);
    await checkWorkspace(selected, canonical);
    if (disposed || folder !== selected) return;
    if (
      !managedEditor ||
      managedEditor.folder !== selected ||
      managedEditor.root.path !== canonical.path ||
      managedEditor.root.identity !== canonical.identity
    ) {
      clearEditor();
      managedEditor = new ManagedEditor(context, selected, canonical);
    }
    return managedEditor;
  }

  async function configureLocal() {
    await activation;
    if (connecting || editing || configuringCredential || disposed) return;
    const selected = await chooseFolder();
    if (!selected) return;
    folder = selected;
    const editor = await bindEditor(selected);
    if (!editor) return;
    controller.view.workspace = selected.name;
    controller.publish();
    showLocal(editor);
  }
  function showLocal(editor: ManagedEditor) {
    destination = {
      section: editor.view.catalog.models.length ? "providers" : "setup",
      id: randomUUID(),
    };
    openSettings();
    publishViews();
  }
  async function useGlobalSetup() {
    await activation;
    const selected = folder;
    if (
      !selected ||
      !needsSetup ||
      externalSelected() ||
      disposed ||
      connecting ||
      editing ||
      discovering ||
      configuringCredential ||
      controller.view.busy
    )
      return;
    const owner = await bindEditor(selected);
    const library = owner?.library?.view;
    if (!owner || !library?.catalog.models.length) return;
    await handleManagedAction({
      type: "editManaged",
      revision: owner.view.revision,
      edit: { action: "useDefaults", libraryRevision: library.revision },
    });
  }

  async function handleManagedAction(
    action: Extract<
      SettingsAction,
      { type: "editManaged" | "discoverModels" | "certificates" }
    >,
    panel?: vscode.WebviewPanel,
  ) {
    const workspaceEditor = managedEditor;
    const owner = workspaceEditor?.library?.owns(action.revision)
      ? workspaceEditor.library
      : workspaceEditor;
    const blocked =
      disposed ||
      !owner ||
      owner.folder !== folder ||
      editing ||
      discovering ||
      connecting ||
      configuringCredential ||
      !controller.canReconnect ||
      controller.view.busy;
    const wait =
      "Wait for the current action to finish before changing Managed Local.";
    if (action.type === "discoverModels") {
      if (!panel) return;
      const reply = { type: "catalogModels", requestId: action.requestId };
      if (blocked) {
        void panel.webview.postMessage({ ...reply, error: wait });
        return;
      }
      discovering = true;
      try {
        const models = await owner.discover(action);
        if (settingsPanel === panel && managedEditor === workspaceEditor)
          void panel.webview.postMessage({ ...reply, models });
      } catch (error) {
        if (settingsPanel === panel)
          void panel.webview.postMessage({
            ...reply,
            error:
              error instanceof Cancelled
                ? "Loading cancelled."
                : safeError(error),
          });
      } finally {
        discovering = false;
      }
      return;
    }
    if (blocked) {
      managedError = wait;
      publishViews();
      return;
    }
    editing = true;
    managedError = "";
    managedNotice = "";
    publishViews();
    try {
      if (action.type === "certificates") {
        const restart = managed.alive && !!profile && "kind" in profile;
        const changed = await owner.changeCertificates(action, async () => {
          if (disposed || folder !== owner.folder || !restart) return;
          controller.detach();
          await managed.stop();
        });
        if (!changed || disposed || folder !== owner.folder) return;
        await checkWorkspace(owner.folder, owner.root);
        managedNotice =
          "Global certificates updated. Restart agents in other windows to apply the change.";
        if (restart) {
          editing = false;
          await startManaged("apply");
        }
        return;
      }
      // A committed change belongs to the workspace even if the settings
      // panel closed while VS Code was saving it. Retire the previous grant
      // before touching old secrets or starting with the new configuration.
      const reset = owner.replaced || action.edit.action === "rebind";
      await owner.edit(action.revision, action.edit, async () => {
        if (owner.global || disposed || folder !== owner.folder) return;
        controller.detach();
        if (reset) {
          profile = undefined;
          controller = makeController(owner.folder.name);
        }
        await managed.stop();
      });
      if (disposed || folder !== owner.folder) return;
      if (managedEditor && managedEditor !== workspaceEditor) {
        clearEditor();
        if (settingsPanel) await bindEditor(owner.folder);
      }
      await checkWorkspace(owner.folder, owner.root);
      if (owner.global) {
        if (action.edit.action === "setup")
          destination = {
            scope: "global",
            section: "providers",
            id: randomUUID(),
          };
        managedNotice =
          "Saved globally. Existing workspaces keep their own settings.";
        return;
      }
      needsSetup = false;
      managedNotice = "Saved. Starting Managed Local…";
      const firstRun =
        action.edit.action === "setup" || action.edit.action === "useDefaults";
      if (firstRun) destination = { section: "providers", id: randomUUID() };
      editing = false;
      await startManaged("apply");
      if (controller.view.connected) {
        managedNotice = "Saved. Managed Local is ready.";
        if (firstRun)
          await vscode.commands.executeCommand("colossus.work.focus");
      }
    } catch (error) {
      managedNotice = "";
      if (!(error instanceof Cancelled)) {
        managedError = safeError(error);
        if (!settingsPanel) controller.error(error);
      }
    } finally {
      editing = false;
      publishViews();
    }
  }

  function openSettings() {
    if (settingsPanel) {
      settingsPanel.reveal(vscode.ViewColumn.Active);
      return;
    }
    const panel = vscode.window.createWebviewPanel(
      "colossus.settings",
      "Colossus Settings",
      vscode.ViewColumn.Active,
      {},
    );
    settingsPanel = panel;
    panel.iconPath = vscode.Uri.joinPath(
      context.extensionUri,
      "media",
      "colossus.svg",
    );
    configureWebview(panel.webview, "settings");
    const listener = panel.webview.onDidReceiveMessage((value) => {
      const action = parseSettingsAction(value);
      if (!action) return;
      if (
        action.type === "editManaged" ||
        action.type === "discoverModels" ||
        action.type === "certificates"
      ) {
        void handleManagedAction(action, panel);
        return;
      }
      if (action.type === "setPreference") {
        void savePreference(action);
        return;
      }
      void run(async () => {
        switch (action.type) {
          case "ready":
            if (
              !managedEditor &&
              folder &&
              vscode.workspace.isTrusted &&
              !externalSelected()
            ) {
              const selected = folder;
              const editor = await bindEditor(selected);
              if (settingsPanel !== panel) return;
              if (editor && !editor.view.catalog.models.length && !destination)
                destination = { section: "setup", id: randomUUID() };
            }
            publishViews();
            break;
          case "openWork":
            await vscode.commands.executeCommand("colossus.work.focus");
            break;
          case "openThemeSettings":
            try {
              await vscode.commands.executeCommand(
                "workbench.action.selectTheme",
              );
            } catch {
              // A workbench command failure is not a worker failure. Keep it out
              // of run state and never expose raw command/extension errors.
              await vscode.window.showErrorMessage(
                "VS Code’s theme picker could not be opened. Use Preferences: Color Theme from the Command Palette.",
              );
            }
            break;
          case "openEditorSetting": {
            if (action.name === "diagnostics") {
              diagnostics.show(true);
              break;
            }
            // The webview can select a fixed settings page, never a command,
            // setting value, path, URL or terminal invocation.
            const setting = {
              gitRefresh: "git.autorefresh",
              gitHistory: "scm.graph",
              worktrees: "git.detectWorktrees",
              worktreeLimit: "git.detectWorktreesLimit",
              terminalProfile: "terminal.integrated.defaultProfile",
              terminalHistory: "terminal.integrated.scrollback",
              speechLanguage: "accessibility.voice.speechLanguage",
              speechTimeout: "accessibility.voice.speechTimeout",
              updates: "extensions.autoUpdate",
            }[action.name];
            await vscode.commands.executeCommand(
              "workbench.action.openSettings",
              setting,
            );
            break;
          }
          case "openUserSettings":
            await openUserSettings();
            break;
          case "openBrowserSettings":
            await vscode.commands.executeCommand(
              "workbench.action.openSettings",
              "colossus.browser",
            );
            break;
          default:
            await commands[`colossus.${action.type}`]?.();
            publishViews();
            break;
        }
      });
    });
    panel.onDidDispose(
      () => {
        listener.dispose();
        if (settingsPanel === panel) {
          settingsPanel = undefined;
          clearEditor();
        }
      },
      undefined,
      context.subscriptions,
    );
    context.subscriptions.push(panel);
  }

  async function savePreference(
    action: Extract<
      ReturnType<typeof parseSettingsAction>,
      { type: "setPreference" }
    >,
  ) {
    try {
      const config = vscode.workspace.getConfiguration("colossus");
      const key = PREFERENCE_KEYS[action.name];
      if (config.inspect(key)?.defaultValue === undefined)
        throw new UserError("This is not a registered configuration.");
      await config.update(key, action.value, vscode.ConfigurationTarget.Global);
      preferenceError = "";
    } catch (error) {
      preferenceError = preferenceSaveError(action.name, error);
    }
    // Publish the values actually saved by VS Code, including rollback after a
    // rejected write. A presentation preference never mutates worker/run state.
    publishViews();
  }

  async function openUserSettings() {
    try {
      await vscode.commands.executeCommand("workbench.action.openSettingsJson");
    } catch {
      await vscode.window.showErrorMessage(
        "VS Code’s user settings could not be opened. Use Preferences: Open User Settings (JSON) from the Command Palette.",
      );
    }
  }

  context.subscriptions.push(
    vscode.workspace.onDidChangeConfiguration((event) => {
      if (
        event.affectsConfiguration("colossus") ||
        event.affectsConfiguration("git")
      )
        publishViews();
    }),
  );

  function makeController(label: string) {
    return new WorkController(label, {
      publish: (view) => {
        lastView = view;
        status &&
          (status.text = view.busy ? "$(sync~spin) Colossus" : "Colossus");
        // Bound token-stream rendering without changing the ordered runtime feed.
        if (publishTimer === undefined)
          publishTimer = setTimeout(() => {
            publishTimer = undefined;
            publishViews();
          }, 50);
      },
      remember: async (sessionId) => {
        if (profile)
          await context.workspaceState.update(
            `session:${profile.instanceId}:${profile.workspacePath}`,
            sessionId,
          );
      },
      interaction: (interaction) =>
        presentInteraction(interaction, async (text) => {
          const uri = vscode.Uri.parse(
            `colossus-review:/approvals/${randomUUID()}.txt`,
          );
          reviews.set(uri.toString(), text);
          await vscode.window.showTextDocument(
            await vscode.workspace.openTextDocument(uri),
            { preview: true },
          );
        }),
    });
  }

  async function chooseFolder() {
    if (!vscode.workspace.isTrusted)
      throw new UserError("Trust this workspace before using Colossus.");
    const folders =
      vscode.workspace.workspaceFolders?.filter(
        (f) => f.uri.scheme === "file",
      ) ?? [];
    if (!folders.length)
      throw new UserError("Open a local workspace folder first.");
    if (
      folder &&
      folders.some((f) => f.uri.toString() === folder?.uri.toString())
    )
      return folder;
    if (folders.length === 1) return folders[0];
    return (
      await vscode.window.showQuickPick(
        folders.map((f) => ({
          label: f.name,
          description: f.uri.fsPath,
          folder: f,
        })),
        { title: "Choose the Colossus workspace", ignoreFocusOut: true },
      )
    )?.folder;
  }

  async function configure(
    selected: vscode.WorkspaceFolder,
  ): Promise<ConnectionProfile | undefined> {
    const workspace = await workspaceIdentity(selected.uri.fsPath);
    const directories = await vscode.window.showOpenDialog({
      title: "Select the enrolled worker's public API directory",
      canSelectFiles: false,
      canSelectFolders: true,
      canSelectMany: false,
      openLabel: "Use discovery directory",
    });
    if (!directories?.[0] || directories[0].scheme !== "file") return;
    const discoveryDirectory = await realpath(directories[0].fsPath);
    const instanceId = await vscode.window.showInputBox({
      title: "Colossus enrollment: instance ID",
      prompt:
        "Paste instance_id from the trusted enrollment output, separately from endpoint.json.",
      ignoreFocusOut: true,
      validateInput: (value) =>
        /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/u.test(
          value,
        )
          ? undefined
          : "Enter the enrollment's lowercase UUID.",
    });
    if (!instanceId) return;
    const certificateSha256 = await vscode.window.showInputBox({
      title: "Colossus enrollment: certificate fingerprint",
      prompt:
        "Paste certificate_sha256 from the enrollment output. Do not obtain it from the discovery files.",
      ignoreFocusOut: true,
      validateInput: (value) =>
        /^[0-9a-f]{64}$/u.test(value)
          ? undefined
          : "Enter 64 lowercase hexadecimal characters.",
    });
    if (!certificateSha256) return;
    const identifier = (title: string, value: string) =>
      vscode.window.showInputBox({
        title,
        value,
        ignoreFocusOut: true,
        validateInput: (text) =>
          /^[A-Za-z0-9._:-]{1,128}$/u.test(text)
            ? undefined
            : "Use 1–128 letters, numbers, dots, colons, underscores, or hyphens.",
      });
    const keyringService = await identifier(
      "Enrolled OS-keyring service",
      KEYRING_SERVICE,
    );
    if (!keyringService) return;
    const keyringAccount = await identifier(
      "Enrolled OS-keyring account",
      KEYRING_ACCOUNT,
    );
    if (!keyringAccount) return;
    const role = await vscode.window.showInputBox({
      title: "Colossus model role",
      value: "primary",
      prompt:
        "This role must be included in the application's enrollment grant.",
      ignoreFocusOut: true,
      validateInput: (value) =>
        /^[A-Za-z0-9._-]{1,64}$/u.test(value)
          ? undefined
          : "Enter a configured role name.",
    });
    if (!role) return;
    const confirmation = await vscode.window.showWarningMessage(
      "Trust this enrolled Colossus worker for this workspace?",
      {
        modal: true,
        detail: `Workspace: ${workspace.path}\nInstance: ${instanceId}\nCertificate SHA-256: ${certificateSha256}\n\nThe worker must have been enrolled for this workspace. Its runtime policy and application grant govern execution.`,
      },
      "Trust enrolled worker",
    );
    if (confirmation !== "Trust enrolled worker") return;
    return parseProfile({
      schemaVersion: 1,
      workspacePath: workspace.path,
      workspaceIdentity: workspace.identity,
      discoveryDirectory,
      instanceId,
      certificateSha256,
      keyringService,
      keyringAccount,
      role,
    });
  }

  async function guard() {
    if (
      !vscode.workspace.isTrusted ||
      !folder ||
      !profile ||
      !vscode.workspace.workspaceFolders?.some(
        (f) => f.uri.toString() === folder?.uri.toString(),
      )
    )
      throw new UserError("Select and connect a trusted workspace.");
    const target = profile;
    const selected = folder;
    const current = await workspaceIdentity(selected.uri.fsPath);
    if (
      disposed ||
      folder !== selected ||
      profile !== target ||
      !vscode.workspace.isTrusted
    )
      throw new UserError(
        "The connection changed. Select the trusted workspace again.",
      );
    if (
      current.path !== profile.workspacePath ||
      current.identity !== profile.workspaceIdentity
    ) {
      controller.detach();
      await managed.stop();
      throw new UserError(
        "The workspace was replaced. Select this folder again in the runtime connection settings.",
      );
    }
  }

  async function configureCredentialLocation() {
    if (
      connecting ||
      editing ||
      discovering ||
      configuringCredential ||
      controller.view.busy
    )
      throw new UserError(
        "Wait for the current connection or run before changing the credential location.",
      );
    configuringCredential = true;
    try {
      const selected = await chooseFolder();
      if (!selected) return;
      const canonical = await workspaceIdentity(selected.uri.fsPath);
      const stored = await connectionStep(
        "saved-profile",
        () => context.secrets.get(storageKey(canonical.path)),
        report,
      );
      if (!stored)
        throw new UserError(
          "Connect and configure this workspace's worker before changing its credential location.",
        );
      const enrolled = await connectionStep(
        "saved-profile",
        async () => parseProfile(JSON.parse(stored)),
        report,
      );
      if (
        enrolled.workspacePath !== canonical.path ||
        enrolled.workspaceIdentity !== canonical.identity
      )
        throw new UserError(
          "The workspace has changed. Reconnect and enroll the original folder.",
        );
      const identifier = (title: string, value: string, prompt: string) =>
        vscode.window.showInputBox({
          title,
          value,
          prompt,
          ignoreFocusOut: true,
          validateInput: (text) =>
            /^[A-Za-z0-9._:-]{1,128}$/u.test(text)
              ? undefined
              : "Use 1–128 letters, numbers, dots, colons, underscores, or hyphens.",
        });
      const service = await identifier(
        "Colossus credential: OS-keyring service",
        enrolled.keyringService,
        "The saved service name is shown above. Match --credential-keyring-service from enrollment; enter the name, not the credential.",
      );
      if (!service) return;
      const account = await identifier(
        "Colossus credential: OS-keyring account",
        enrolled.keyringAccount,
        "Match credential_keyring_account from enrollment, or --credential-keyring-account. This changes only the lookup location for the already trusted worker.",
      );
      if (!account) return;
      // Native inputs can nominate identifiers only. Existing independent worker trust
      // anchors and the enrolled role are retained; the renderer supplies no selectors.
      const updated = parseProfile({
        ...enrolled,
        keyringService: service,
        keyringAccount: account,
      });
      const current = await workspaceIdentity(selected.uri.fsPath);
      if (
        !vscode.workspace.isTrusted ||
        !vscode.workspace.workspaceFolders?.some(
          (f) => f.uri.toString() === selected.uri.toString(),
        ) ||
        current.identity !== enrolled.workspaceIdentity ||
        current.path !== enrolled.workspacePath
      )
        throw new UserError(
          "The workspace changed while configuring the credential. Reopen the original workspace and try again.",
        );
      await connectionStep(
        "saved-profile",
        () =>
          context.secrets.store(
            storageKey(canonical.path),
            JSON.stringify(updated),
          ),
        report,
      );
      controller.detach();
      folder = selected;
      profile = updated;
      controller.view.error = "";
      controller.view.status =
        "Credential location saved. Reconnect the worker.";
      controller.publish();
    } finally {
      configuringCredential = false;
    }
  }

  async function connectExternal() {
    if (
      connecting ||
      editing ||
      discovering ||
      configuringCredential ||
      !controller.canReconnect
    )
      return;
    const recovering = controller.view.busy;
    connecting = true;
    publishViews();
    try {
      const selected = recovering ? folder : await chooseFolder();
      if (!selected) return;
      const canonical = await workspaceIdentity(selected.uri.fsPath);
      const stored = await connectionStep(
        "saved-profile",
        () => context.secrets.get(storageKey(canonical.path)),
        report,
      );
      const enrolled = recovering
        ? profile && !("kind" in profile)
          ? profile
          : undefined
        : stored
          ? await connectionStep(
              "saved-profile",
              async () => parseProfile(JSON.parse(stored)),
              report,
            )
          : await configure(selected);
      if (!enrolled) return;
      clearEditor();
      await managed.stop();
      folder = selected;
      await context.workspaceState.update(
        SELECTED_WORKSPACE,
        selected.uri.toString(),
      );
      profile = enrolled;
      controller.detach();
      controller = makeController(selected.name);
      controller.view.connecting = true;
      controller.view.status = "Connecting to worker";
      controller.publish();
      const client = await connectWorker(
        enrolled,
        async (service, account) => {
          // Native keyring access stays in the extension host. Never send credentials to the webview.
          const { AsyncEntry } = await import("@napi-rs/keyring");
          return (
            (await new AsyncEntry(service, account, {
              linux: { store: "secret-service" },
            }).getPassword()) ?? null
          );
        },
        report,
      );
      try {
        if (!vscode.workspace.isTrusted)
          throw new UserError("Workspace trust changed.");
        await guard();
        await connectionStep(
          "saved-profile",
          () =>
            context.secrets.store(
              storageKey(enrolled.workspacePath),
              JSON.stringify(enrolled),
            ),
          report,
        );
        const session = context.workspaceState.get<string>(
          `session:${enrolled.instanceId}:${enrolled.workspacePath}`,
          "",
        );
        await connectionStep(
          "history",
          () => controller.attach(client, enrolled.role, session),
          report,
        );
      } catch (error) {
        controller.detach();
        client.close();
        throw error;
      }
    } finally {
      connecting = false;
      controller.view.connecting = false;
      controller.publish();
    }
  }

  async function connect() {
    const selected = await chooseFolder();
    if (!selected) return;
    folder = selected;
    if (
      context.workspaceState.get(
        `colossus.external:${selected.uri.fsPath}`,
        false,
      )
    )
      return connectExternal();
    return startManaged("manual");
  }

  async function startManaged(reason: "manual" | "automatic" | "apply") {
    if (reason === "manual" && activation) {
      await activation;
      if (controller.view.connected && profile && "kind" in profile) return;
    }
    if (
      connecting ||
      editing ||
      discovering ||
      configuringCredential ||
      !controller.canReconnect ||
      (controller.view.busy && !(profile && "kind" in profile)) ||
      disposed
    )
      return;
    connecting = true;
    publishViews();
    let client: Awaited<ReturnType<typeof connectManaged>> | undefined;
    try {
      const selected = reason === "manual" ? await chooseFolder() : folder;
      if (!selected) return;
      folder = selected;
      const canonical = await workspaceIdentity(selected.uri.fsPath);
      await checkWorkspace(selected, canonical);
      if (disposed || folder !== selected) return;
      const setup = context.workspaceState.get<ManagedSetup>(
        managedKey(canonical.path),
      );
      needsSetup = !setup || setup.workspaceIdentity !== canonical.identity;
      if (!setup || needsSetup) {
        if (reason !== "automatic") {
          const editor = await bindEditor(selected);
          if (editor) showLocal(editor);
        } else if (setup)
          controller.error(
            new UserError(
              "The workspace was replaced. Set up this folder again.",
            ),
          );
        return;
      }
      if (
        reason === "automatic" &&
        (!preferences().autoStart || externalSelected())
      )
        return;
      const same =
        profile &&
        "kind" in profile &&
        profile.workspacePath === canonical.path &&
        profile.workspaceIdentity === canonical.identity;
      if (!same) {
        controller.detach();
        controller = makeController(selected.name);
        await managed.stop();
      }
      await checkWorkspace(selected, canonical);
      if (disposed || folder !== selected) return;
      folder = selected;
      await context.workspaceState.update(
        SELECTED_WORKSPACE,
        selected.uri.toString(),
      );
      profile = {
        kind: "managed",
        workspacePath: canonical.path,
        workspaceIdentity: canonical.identity,
        instanceId: "",
        role: "primary",
      };
      controller.view.workspace = selected.name;
      controller.view.connecting = true;
      controller.view.status = "Starting Managed Local";
      controller.publish();
      const lost = () => {
        if (!disposed && profile && "kind" in profile) {
          controller.detach();
          controller.view.status =
            "Managed Local stopped. Start it again to continue.";
          controller.publish();
        }
      };
      const reuse = managed.alive && managed.connection;
      const credentials = reuse ? [] : await managedCredentials(context, setup);
      const certificates = reuse ? {} : await nativeCertificates(context);
      await guard();
      if (disposed) throw new UserError("The extension is closing.");
      const connection =
        reuse ||
        (await managed.start({
          ...managedPaths(context),
          workspace: canonical.path,
          setup,
          browser: browserSettings(selected),
          credentials,
          certificates,
          stopped: lost,
          restarted: () => {
            lost();
            controller.view.status =
              "Managed Local restarted. Reconnect to restore the conversation; tasks are never resent.";
            controller.publish();
          },
        }));
      await guard();
      if (disposed) throw new UserError("The extension is closing.");
      client = await connectManaged(connection, managed.pid);
      await guard();
      profile.instanceId = connection.instance_id;
      if (managed.workspaceIdentity && !setup.nativeWorkspaceIdentity) {
        await context.workspaceState.update(managedKey(canonical.path), {
          ...setup,
          nativeWorkspaceIdentity: managed.workspaceIdentity,
        });
      }
      const session = context.workspaceState.get<string>(
        `session:${profile.instanceId}:${canonical.path}`,
        "",
      );
      await guard();
      if (disposed) throw new UserError("The extension is closing.");
      await controller.attach(client, "primary", session);
      await guard();
      await context.workspaceState.update(
        `colossus.external:${selected.uri.fsPath}`,
        false,
      );
    } catch (error) {
      controller.detach();
      client?.close();
      await managed.stop();
      throw error;
    } finally {
      connecting = false;
      controller.view.connecting = false;
      controller.publish();
    }
  }

  async function addContext(selection: boolean) {
    const target = controller;
    const generation = target.connectionGeneration;
    await guard();
    const editor = vscode.window.activeTextEditor;
    if (!editor || editor.document.uri.scheme !== "file" || !profile)
      throw new UserError("Open a file in this workspace.");
    const canonical = await realpath(editor.document.uri.fsPath);
    await guard();
    if (
      editing ||
      connecting ||
      target !== controller ||
      target.connectionGeneration !== generation
    )
      throw new UserError("The connection changed. Add the file again.");
    const path = relative(profile.workspacePath, canonical);
    if (isAbsolute(path) || path === ".." || path.startsWith(`..${sep}`))
      throw new UserError("Select a file inside the connected workspace.");
    if (selection && editor.selection.isEmpty)
      throw new UserError("Select some text first.");
    const text = editor.document.getText(
      selection ? editor.selection : undefined,
    );
    if (Buffer.byteLength(text, "utf8") > 64 * 1024)
      throw new UserError("Choose an excerpt of at most 64 KiB.");
    const lines = selection
      ? `:${editor.selection.start.line + 1}–${editor.selection.end.line + 1}`
      : "";
    controller.setContext({
      label: `${path}${lines} · ${editor.document.isDirty ? "unsaved" : "saved"} · version ${editor.document.version}`,
      text,
    });
    await vscode.commands.executeCommand("colossus.work.focus");
  }

  async function send(action: Extract<ViewAction, { type: "send" }>) {
    let { mode } = action;
    const target = controller;
    const generation = target.connectionGeneration;
    if (connecting || editing || configuringCredential)
      throw new UserError(
        "Wait for the current setup or connection before sending a task.",
      );
    await guard();
    if ((mode === "execute" || mode === "goal") && folder) {
      const dirty = vscode.workspace.textDocuments.filter(
        (d) =>
          d.isDirty &&
          vscode.workspace.getWorkspaceFolder(d.uri)?.uri.toString() ===
            folder?.uri.toString(),
      );
      if (dirty.length) {
        const choice = await vscode.window.showWarningMessage(
          "Save workspace files before Colossus executes?",
          {
            modal: true,
            detail:
              "The runtime reads files from disk. Saving first keeps your editor buffers and runtime edits in sync.",
          },
          "Save files and execute",
          "Plan instead",
        );
        if (choice === "Plan instead") mode = "plan";
        else if (choice === "Save files and execute") {
          for (const document of dirty)
            if (!(await document.save()))
              throw new UserError("A workspace file could not be saved.");
        } else return;
      }
    }
    await guard();
    if (
      connecting ||
      editing ||
      configuringCredential ||
      target !== controller ||
      target.connectionGeneration !== generation
    )
      throw new UserError(
        "The connection changed. Review your draft before sending.",
      );
    await controller.send(
      action.text,
      mode,
      action.mode === "research" ? action : undefined,
      action.mode === "research" ? undefined : action.modelSelection,
      action.toolInterface,
      mode === "goal" && action.mode === "goal"
        ? action.goalMaxIterations
        : undefined,
    );
  }

  const commands: Record<string, () => Promise<unknown> | unknown> = {
    "colossus.connect": connect,
    "colossus.configureManaged": configureLocal,
    "colossus.startManaged": () => startManaged("manual"),
    "colossus.connectExternal": async () => {
      await connectExternal();
      if (folder && profile && !("kind" in profile))
        await context.workspaceState.update(
          `colossus.external:${folder.uri.fsPath}`,
          true,
        );
    },
    "colossus.disconnect": async () => {
      if (
        connecting ||
        editing ||
        discovering ||
        configuringCredential ||
        !controller.canReconnect
      )
        throw new UserError(
          "Wait for the current action or pause observation before disconnecting.",
        );
      controller.detach();
      await managed.stop();
    },
    "colossus.openSettings": openSettings,
    "colossus.openWorkspace": () =>
      vscode.commands.executeCommand("colossus.workspace.focus"),
    "colossus.configureCredential": configureCredentialLocation,
    "colossus.showConnectionLog": () => diagnostics.show(true),
    "colossus.forgetConnection": async () => {
      if (
        connecting ||
        editing ||
        discovering ||
        configuringCredential ||
        controller.view.busy
      )
        return;
      const selected = profile ? undefined : await chooseFolder();
      const path =
        profile?.workspacePath ??
        (selected
          ? (await workspaceIdentity(selected.uri.fsPath)).path
          : undefined);
      if (!path) return;
      controller.detach();
      await context.secrets.delete(storageKey(path));
      profile = undefined;
      await managed.stop();
    },
    "colossus.newSession": async () => {
      await guard();
      await controller.newSession();
      await vscode.commands.executeCommand("colossus.work.focus");
      void webview?.webview.postMessage({
        type: "newConversation",
        mode: preferences().defaultMode,
      });
    },
    "colossus.addSelection": () => addContext(true),
    "colossus.addFile": () => addContext(false),
    "colossus.reviewChanges": async () => {
      await guard();
      await vscode.commands.executeCommand("workbench.view.scm");
    },
  };
  for (const [name, command] of Object.entries(commands))
    context.subscriptions.push(
      vscode.commands.registerCommand(name, () => run(command)),
    );

  async function run(action: () => Promise<unknown> | unknown) {
    try {
      await action();
    } catch (error) {
      controller.error(error);
      if (error instanceof ConnectionError) {
        const choice = await vscode.window.showErrorMessage(
          safeError(error),
          "Show diagnostics",
          ...(error.stage === "keyring" ? ["Credential location"] : []),
        );
        if (choice === "Show diagnostics") diagnostics.show(true);
        if (choice === "Credential location")
          await run(configureCredentialLocation);
      } else await vscode.window.showErrorMessage(safeError(error));
    }
  }

  for (const [viewId, page] of [
    ["colossus.work", "work"],
    ["colossus.workspace", "explorer"],
  ] as const)
    context.subscriptions.push(
      vscode.window.registerWebviewViewProvider(viewId, {
        resolveWebviewView(view) {
          if (page === "work") webview = view;
          else explorerView = view;
          configureWebview(view.webview, page);
          const listener = view.webview.onDidReceiveMessage((value) => {
            const action = parseAction(value);
            if (!action) return;
            if (
              page === "explorer" &&
              ![
                "ready",
                "connect",
                "openSettings",
                "newSession",
                "selectSession",
                "refreshSessions",
                "loadMoreSessions",
                "inspectRun",
                "inspectPlan",
                "openWork",
              ].includes(action.type)
            )
              return;
            void run(async () => {
              switch (action.type) {
                case "ready":
                  controller.publish();
                  break;
                case "useGlobalSetup":
                  await useGlobalSetup();
                  break;
                case "connect":
                  await connect();
                  break;
                case "disconnect":
                  await commands["colossus.disconnect"]?.();
                  break;
                case "openWorkspace":
                  await commands["colossus.openWorkspace"]?.();
                  break;
                case "openWork":
                  await vscode.commands.executeCommand("colossus.work.focus");
                  break;
                case "inspectRun":
                case "inspectPlan":
                  await openInspector(
                    action.id,
                    action.type === "inspectRun" ? "run" : "plan",
                  );
                  break;
                case "loadMoreSessions":
                  await guard();
                  await controller.refreshSessions(true);
                  break;
                case "openSettings":
                  openSettings();
                  break;
                case "send":
                  await send(action);
                  break;
                case "setModelSelection":
                  // Draft preferences are local state. Send retains the workspace
                  // guard and validates its captured snapshot before any RPC.
                  controller.setModelSelection(action.selection, action);
                  break;
                case "addSelection":
                  await addContext(true);
                  break;
                case "addFile":
                  await addContext(false);
                  break;
                case "clearContext":
                  controller.clearContext();
                  break;
                case "reviewChanges":
                  await guard();
                  await vscode.commands.executeCommand("workbench.view.scm");
                  break;
                case "newSession":
                  await commands["colossus.newSession"]?.();
                  break;
                case "selectSession":
                  await guard();
                  await controller.selectSession(action.id);
                  await vscode.commands.executeCommand("colossus.work.focus");
                  break;
                case "respond":
                  await guard();
                  await controller.respond(action.id);
                  break;
                case "stop":
                  await guard();
                  await controller.stop();
                  break;
                case "resume":
                  await guard();
                  await controller.resume();
                  break;
                case "refreshSessions":
                  await guard();
                  await controller.refreshSessions();
                  break;
              }
            });
          });
          view.onDidDispose(() => {
            listener.dispose();
            if (webview === view) webview = undefined;
            if (explorerView === view) explorerView = undefined;
          });
          controller.publish();
        },
      }),
    );

  context.subscriptions.push(
    vscode.workspace.onDidChangeWorkspaceFolders(() => {
      if (
        folder &&
        !vscode.workspace.workspaceFolders?.some(
          (f) => f.uri.toString() === folder?.uri.toString(),
        )
      ) {
        clearEditor();
        controller.detach();
        controller = makeController("Select a workspace");
        controller.publish();
        void managed.stop();
        folder = undefined;
        profile = undefined;
      }
    }),
  );
  context.subscriptions.push({
    dispose: () => {
      disposed = true;
      clearEditor();
      controller.detach();
      void managed.stop();
      if (publishTimer) clearTimeout(publishTimer);
    },
  });
  shutdownManaged = async () => {
    disposed = true;
    clearEditor();
    controller.detach();
    await managed.stop();
  };
  // Restore only the trusted, selected folder. A webview becoming visible must
  // never start a second process, undo Stop or replay a task.
  if (
    folder &&
    vscode.workspace.isTrusted &&
    !externalSelected() &&
    preferences().autoStart
  ) {
    activation = startManaged("automatic")
      .catch((error) => {
        if (!disposed) controller.error(error);
      })
      .finally(() => {
        activation = undefined;
      });
  }
  // First installation makes the contributed sidebar discoverable once. Later windows
  // retain VS Code's own saved placement and visibility.
  if (
    context.globalState &&
    !context.globalState.get("colossus.sidebarShown.v1", false)
  ) {
    void (async () => {
      try {
        await vscode.commands.executeCommand("colossus.work.focus");
        await context.globalState.update("colossus.sidebarShown.v1", true);
      } catch {
        /* Retain the first-open action for the next successful activation. */
      }
    })();
  }
}

let shutdownManaged: (() => Promise<void>) | undefined;
export async function deactivate() {
  await shutdownManaged?.();
  shutdownManaged = undefined;
}

async function presentInteraction(
  interaction: Interaction,
  review: (text: string) => Promise<void>,
): Promise<RespondInteractionRequest["response"]> {
  const content = interaction.content;
  if (!interaction.respondableByCaller || !content) return;
  if (content.$case === "approval") {
    const approval = content.value;
    const command = approval.commandContext;
    const detail = [
      approval.reason,
      `Action: ${approval.action}`,
      `Resource: ${approval.resource}`,
      command
        ? `Purpose: ${command.justification}\nWorking directory: ${command.workingDirectory}\nPrepared argument vector:\n${JSON.stringify([command.executable, ...command.arguments], null, 2)}${command.redacted ? "\nCredential-bearing text is redacted." : ""}`
        : "",
    ]
      .filter(Boolean)
      .join("\n\n");
    const choice = await vscode.window.showWarningMessage(
      "Colossus needs approval for this action",
      {
        modal: true,
        detail:
          detail.length <= 16000
            ? detail
            : `${detail.slice(0, 1000)}\n\nOpen Review details to see the full prepared command before approving.`,
      },
      ...(detail.length <= 16000
        ? ["Allow once", "Reject"]
        : ["Review details", "Reject"]),
    );
    let decision = choice;
    if (choice === "Review details") {
      await review(detail);
      decision = await vscode.window.showWarningMessage(
        "Approve the exact action shown in the Colossus review?",
        {
          modal: true,
          detail: `${approval.reason}\nAction: ${approval.action}\nThis approval applies once to the displayed request.`,
        },
        "Allow once",
        "Reject",
      );
    }
    if (decision !== "Allow once" && decision !== "Reject") return;
    return {
      $case: "approvalAnswer",
      value: {
        approved: decision === "Allow once",
        requestHash: approval.requestHash,
      },
    };
  }
  const prompt = content.value;
  const choices = prompt.choices.map((choice) => ({
    label: choice.label,
    choice,
  }));
  if (choices.length) {
    const picked = await vscode.window.showQuickPick(
      [
        ...choices,
        ...(prompt.allowFreeForm
          ? [{ label: "Write an answer…", choice: undefined }]
          : []),
      ],
      { title: prompt.question, ignoreFocusOut: true },
    );
    if (!picked) return;
    if (picked.choice)
      return {
        $case: "promptAnswer",
        value: { answer: { $case: "choice", value: picked.choice } },
      };
  }
  if (!prompt.allowFreeForm) return;
  const answer = await vscode.window.showInputBox({
    title: prompt.question,
    ignoreFocusOut: true,
    validateInput: (value) =>
      value.trim() && Buffer.byteLength(value, "utf8") <= 64 * 1024
        ? undefined
        : "Enter an answer of at most 64 KiB.",
  });
  return answer
    ? {
        $case: "promptAnswer",
        value: { answer: { $case: "freeFormText", value: answer } },
      }
    : undefined;
}
