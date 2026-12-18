import {
  isCatalogEdit,
  exact,
  record,
  validProfile,
  validModel,
  validEndpoint,
  PRESETS,
  type CatalogEdit,
  type CatalogView,
} from "./catalog.js";
import { isRuntimeFields, type RuntimeFields } from "./runtime-fields.js";
import { isService, type ServiceEdit, type ServiceView } from "./services.js";
import { isWorkMode, type WorkMode } from "./model.js";

export interface Preferences {
  sendShortcut: "enter" | "modEnter";
  defaultMode: WorkMode;
  showToolActivity: boolean;
  palette: "editor" | "colossus" | "black" | "hacker" | "limewire";
  textSize: "compact" | "comfortable" | "large";
  autoStart: boolean;
}

export const DEFAULT_PREFERENCES: Preferences = {
  sendShortcut: "modEnter",
  defaultMode: "plan",
  showToolActivity: true,
  palette: "editor",
  textSize: "comfortable",
  autoStart: true,
};

export const PREFERENCE_KEYS = {
  sendShortcut: "composer.sendShortcut",
  defaultMode: "composer.defaultMode",
  showToolActivity: "appearance.showToolActivity",
  palette: "appearance.palette",
  textSize: "appearance.textSize",
  autoStart: "runtime.autoStart",
} as const;

export type Access = "minimal" | "development";
export type Boundary =
  "workspace_isolated" | "offline_isolated" | "full_access";
export interface CertificateSummary {
  count: number;
  fingerprint: string;
  expires: string;
}
export type CertificateAction =
  "importCA" | "removeCA" | "importClient" | "removeClient";
export interface CertificateStatus {
  unavailable?: ("ca" | "client")[];
  ca?: CertificateSummary;
  client?: CertificateSummary;
}

export interface ManagedView {
  certificates?: CertificateStatus;
  revision: string;
  catalog: CatalogView;
  access: Access;
  boundary: Boundary;
  fields: RuntimeFields;
  browserDefaults: RuntimeFields;
  services: ServiceView[];
}
export interface SetupSource {
  preset: string;
  baseUrl: string;
  useKey: boolean;
}
export type ManagedEdit =
  | CatalogEdit
  | ServiceEdit
  | { action: "setup"; source: SetupSource; model: string; access: Access }
  | { action: "access"; access: Access; boundary: Boundary }
  | { action: "fields"; fields: RuntimeFields }
  | { action: "useDefaults"; libraryRevision: string }
  | { action: "rebind" };
function isSource(input: unknown): input is SetupSource {
  if (
    !record(input) ||
    !exact(input, "preset", "baseUrl", "useKey") ||
    typeof input.useKey !== "boolean"
  )
    return false;
  const preset = PRESETS.find((choice) => choice.id === input.preset);
  return (
    !!preset &&
    (preset.baseUrl || preset.kind === "echo"
      ? input.baseUrl === preset.baseUrl
      : validEndpoint(input.baseUrl)) &&
    (!(preset.kind === "open_ai_codex" || preset.kind === "echo") ||
      !input.useKey)
  );
}
function isManagedEdit(input: unknown): input is ManagedEdit {
  if (!record(input)) return false;
  const access = input.access === "minimal" || input.access === "development";
  switch (input.action) {
    case "setup":
      return (
        exact(input, "action", "source", "model", "access") &&
        isSource(input.source) &&
        validModel(input.model) &&
        access &&
        (input.source.preset !== "echo" || input.model === "echo")
      );
    case "access":
      return (
        exact(input, "action", "access", "boundary") &&
        access &&
        ["full_access", "workspace_isolated", "offline_isolated"].some(
          (value) => value === input.boundary,
        )
      );
    case "fields":
      return exact(input, "action", "fields") && isRuntimeFields(input.fields);
    case "useDefaults":
      return (
        exact(input, "action", "libraryRevision") &&
        validProfile(input.libraryRevision)
      );
    case "rebind":
      return exact(input, "action");
    default:
      return isCatalogEdit(input) || isService(input);
  }
}

export const editorSettingNames = [
  "gitRefresh",
  "gitHistory",
  "worktrees",
  "worktreeLimit",
  "terminalProfile",
  "terminalHistory",
  "speechLanguage",
  "speechTimeout",
  "updates",
  "diagnostics",
] as const;
export interface EditorPreferences {
  autoRefresh: boolean | undefined;
  detectWorktrees: boolean | undefined;
  version: string;
}
export interface SettingsView {
  editor?: EditorPreferences;
  managed?: ManagedView;
  library?: ManagedView;
  managedNotice?: string;
  managedError?: string;
  destination?: {
    section: "setup" | "providers";
    id: string;
    scope?: "global" | "workspace";
  };
  preferences: Preferences;
  preferenceError: string;
  workspace: string;
  connected: boolean;
  connecting: boolean;
  busy: boolean;
  reconnectable?: boolean;
  hasSavedConnection: boolean;
  version: string;
  role: string;
  error: string;
  runtimeKind?: "managed" | "external";
  runtimePreview?: boolean;
}

export type SettingsAction =
  | { type: "certificates"; revision: string; action: CertificateAction }
  | { type: "openEditorSetting"; name: (typeof editorSettingNames)[number] }
  | { type: "editManaged"; revision: string; edit: ManagedEdit }
  | {
      type: "discoverModels";
      revision: string;
      requestId: string;
      source: SetupSource | { profile: string };
    }
  | { type: "setPreference"; name: "textSize"; value: Preferences["textSize"] }
  | { type: "setPreference"; name: "autoStart"; value: boolean }
  | {
      type:
        | "ready"
        | "connect"
        | "configureManaged"
        | "startManaged"
        | "connectExternal"
        | "disconnect"
        | "forgetConnection"
        | "configureCredential"
        | "showConnectionLog"
        | "openWork"
        | "openThemeSettings"
        | "openUserSettings"
        | "openBrowserSettings";
    }
  | { type: "setPreference"; name: "sendShortcut"; value: "enter" | "modEnter" }
  | { type: "setPreference"; name: "defaultMode"; value: WorkMode }
  | { type: "setPreference"; name: "showToolActivity"; value: boolean }
  | { type: "setPreference"; name: "palette"; value: Preferences["palette"] };

export function parseSettingsAction(
  value: unknown,
): SettingsAction | undefined {
  if (!value || typeof value !== "object") return;
  const input = value as Record<string, unknown>;
  if (
    Object.keys(input).length === 1 &&
    typeof input.type === "string" &&
    [
      "ready",
      "connect",
      "configureManaged",
      "startManaged",
      "connectExternal",
      "disconnect",
      "forgetConnection",
      "configureCredential",
      "showConnectionLog",
      "openWork",
      "openThemeSettings",
      "openUserSettings",
      "openBrowserSettings",
    ].includes(input.type)
  )
    return input as SettingsAction;
  if (
    input.type === "openEditorSetting" &&
    exact(input, "type", "name") &&
    editorSettingNames.some((name) => name === input.name)
  )
    return input as SettingsAction;
  if (typeof input.revision === "string" && validProfile(input.revision)) {
    if (
      input.type === "certificates" &&
      exact(input, "type", "revision", "action") &&
      ["importCA", "removeCA", "importClient", "removeClient"].some(
        (name) => name === input.action,
      )
    )
      return input as SettingsAction;
    if (
      input.type === "editManaged" &&
      exact(input, "type", "revision", "edit") &&
      isManagedEdit(input.edit)
    )
      return input as SettingsAction;
    if (
      input.type === "discoverModels" &&
      exact(input, "type", "revision", "requestId", "source") &&
      validProfile(input.requestId) &&
      (isSource(input.source) ||
        (record(input.source) &&
          exact(input.source, "profile") &&
          validProfile(input.source.profile)))
    )
      return input as SettingsAction;
  }
  if (input.type !== "setPreference" || Object.keys(input).length !== 3) return;
  if (
    (input.name === "sendShortcut" &&
      (input.value === "enter" || input.value === "modEnter")) ||
    (input.name === "defaultMode" && isWorkMode(input.value)) ||
    (input.name === "textSize" &&
      ["compact", "comfortable", "large"].some(
        (value) => value === input.value,
      )) ||
    ((input.name === "showToolActivity" || input.name === "autoStart") &&
      typeof input.value === "boolean") ||
    (input.name === "palette" &&
      (input.value === "editor" ||
        input.value === "colossus" ||
        input.value === "black" ||
        input.value === "hacker" ||
        input.value === "limewire"))
  )
    return input as SettingsAction;
  return;
}

// Native configuration errors can contain user paths or setting contents. Only
// translate recognized failure categories into fixed, public instructions.
export function preferenceSaveError(
  name: Extract<SettingsAction, { type: "setPreference" }>["name"],
  error: unknown,
): string {
  const labels = {
    palette: "Surface palette",
    textSize: "Text size",
    autoStart: "Start automatically",
    sendShortcut: "Send shortcut",
    defaultMode: "Default run mode",
    showToolActivity: "Show tool activity",
  };
  const message =
    error &&
    typeof error === "object" &&
    "message" in error &&
    typeof error.message === "string"
      ? error.message.toLowerCase()
      : "";
  const reason = message.includes("not a registered configuration")
    ? "VS Code has not registered this setting. Reload Window after installing Colossus, then try again."
    : message.includes("configured in system policy")
      ? "This setting is managed by system policy."
      : message.includes("file has unsaved changes")
        ? "The VS Code user settings file has unsaved changes. Save it, then try again."
        : message.includes("content of the file is newer")
          ? "The VS Code user settings file changed on disk. Reload that file, then try again."
          : message.includes(
                "open the user settings to correct errors/warnings",
              )
            ? "The VS Code user settings file contains errors. Correct them, then try again."
            : /eacces|eperm|permission denied|read.only|nopermissions/u.test(
                  message,
                )
              ? "VS Code cannot write its user settings file. Check that the file is writable, then try again."
              : "VS Code could not update its user settings. Check the user settings file for errors and write access, then try again.";
  return `Could not save ${labels[name]}. ${reason}`;
}

// Invalid externally edited settings fall back to the same defaults as the manifest.
export function readPreferences(get: (key: string) => unknown): Preferences {
  const shortcut = get(PREFERENCE_KEYS.sendShortcut);
  const mode = get(PREFERENCE_KEYS.defaultMode);
  const activity = get(PREFERENCE_KEYS.showToolActivity);
  const palette = get(PREFERENCE_KEYS.palette);
  const size = get(PREFERENCE_KEYS.textSize);
  return {
    sendShortcut: shortcut === "enter" ? "enter" : "modEnter",
    defaultMode: isWorkMode(mode) ? mode : "plan",
    textSize: size === "compact" || size === "large" ? size : "comfortable",
    autoStart: get(PREFERENCE_KEYS.autoStart) !== false,
    showToolActivity: typeof activity === "boolean" ? activity : true,
    palette:
      palette === "colossus" ||
      palette === "black" ||
      palette === "hacker" ||
      palette === "limewire"
        ? palette
        : "editor",
  };
}
