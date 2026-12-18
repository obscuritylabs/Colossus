import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import { Button, SettingsFrame, DropdownSelect } from "@colossus/ui";
import {
  DEFAULT_PREFERENCES,
  type Preferences,
  type SettingsAction,
  type SettingsView,
} from "../src/settings.js";
import { element, applyPalette } from "./ui.js";

import { Certificates } from "./certificates.js";
import { ManagedPage, managedTabs } from "./managed-pages.js";
import {
  EditorSettings,
  editorPages,
  type EditorPage,
} from "./editor-settings.js";
const editorTabs = Object.keys(editorPages) as EditorPage[];
type Scope = "global" | "workspace";
type Section =
  | "certificates"
  | "appearance"
  | "defaults"
  | "connections"
  | "runtime"
  | "access"
  | EditorPage
  | keyof typeof managedTabs;
declare function acquireVsCodeApi(): {
  postMessage(message: SettingsAction): void;
  getState(): { scope?: Scope; section?: Section } | undefined;
  setState(state: { scope: Scope; section: Section }): void;
};
const api = acquireVsCodeApi();
const saved = api.getState();
const labels: Record<Section, string> = {
  ...managedTabs,
  ...editorPages,
  certificates: "Certificates",
  appearance: "Appearance",
  defaults: "Defaults",
  connections: "Connections",
  runtime: "Runtime",
  access: "Access",
};
const localTabs = Object.keys(managedTabs) as (keyof typeof managedTabs)[];
const workspaceTabs: Section[] = [
  "connections",
  "setup",
  "runtime",
  "providers",
  "models",
  "routing",
  "credentials",
  "mcp",
  "plugins",
  "browser",
  "access",
  "sandbox",
  "search",
  "telemetry",
  "research",
  "advanced",
  "effective",
];
const sharedTabs: Section[] = [
  "appearance",
  "defaults",
  ...editorTabs,
  "certificates",
  ...localTabs.filter((name) => name !== "sandbox"),
];
const initialView: SettingsView = {
  preferences: DEFAULT_PREFERENCES,
  preferenceError: "",
  workspace: "Select a workspace",
  connected: false,
  connecting: false,
  busy: false,
  hasSavedConnection: false,
  version: "",
  role: "",
  error: "",
  runtimeKind: "managed",
};
const post = (action: SettingsAction) => api.postMessage(action);
function Settings() {
  const [view, setView] = useState(initialView);
  const [scope, setScope] = useState<Scope>(
    saved?.scope === "workspace" ? "workspace" : "global",
  );
  const [section, setSection] = useState<Section>(() => {
    const tabs: Section[] =
      saved?.scope === "workspace" ? workspaceTabs : sharedTabs;
    return saved?.section && tabs.includes(saved.section)
      ? saved.section
      : tabs[0]!;
  });
  const [query, setQuery] = useState("");
  const lastDestination = useRef("");
  useLayoutEffect(() => {
    const route = view.destination;
    if (route && route.id !== lastDestination.current) {
      lastDestination.current = route.id;
      select(route.scope ?? "workspace", route.section);
    }
  }, [view.destination]);
  const contentRef = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const receive = (
      event: MessageEvent<{ type?: string; view?: SettingsView }>,
    ) => {
      if (event.data.type === "settings" && event.data.view)
        setView(event.data.view);
    };
    window.addEventListener("message", receive);
    post({ type: "ready" });
    return () => window.removeEventListener("message", receive);
  }, []);
  useEffect(
    () => applyPalette(view.preferences.palette),
    [view.preferences.palette],
  );
  useLayoutEffect(() => {
    api.setState({ scope, section });
    const search = query.trim().toLowerCase();
    let visible = 0;
    for (const page of contentRef.current!.querySelectorAll<HTMLElement>(
      "[data-section]",
    )) {
      let matchingRows = 0;
      for (const row of page.querySelectorAll<HTMLElement>("[data-search]")) {
        row.hidden =
          !!search &&
          !`${page.dataset.section} ${row.dataset.search} ${row.textContent}`
            .toLowerCase()
            .includes(search);
        if (!row.hidden) matchingRows++;
      }
      page.hidden = search
        ? !matchingRows || (!!view.library && page.dataset.scope !== scope)
        : page.dataset.section !== section;
      if (!page.hidden) visible++;
    }
    element("no-results").hidden = visible > 0 || !search;
  }, [query, section, scope, view]);
  function select(nextScope: Scope, nextSection: Section) {
    contentRef.current?.closest(".settings-main")?.scrollTo(0, 0);
    setScope(nextScope);
    setSection(nextSection);
    setQuery("");
  }
  function preference(
    action: Extract<SettingsAction, { type: "setPreference" }>,
  ) {
    setView((current) => ({
      ...current,
      preferenceError: "",
      preferences: { ...current.preferences, [action.name]: action.value },
    }));
    post(action);
  }
  const local = view.managed;
  const busy = view.busy || view.connecting;
  const library = view.library;
  const global = scope === "global" && !!library;
  const page = (name: keyof typeof managedTabs | "runtime" | "access") => {
    const shared = global && name !== "runtime" && name !== "access";
    const state = shared ? library : local;
    return (
      state && (
        <ManagedPage
          key={state.revision + name}
          global={shared}
          section={name}
          state={state}
          busy={busy}
          post={post}
          onSetup={() => select(shared ? "global" : "workspace", "setup")}
        />
      )
    );
  };
  const tabs: Section[] =
    scope === "global"
      ? library
        ? sharedTabs
        : ["appearance", "defaults", ...editorTabs]
      : local
        ? workspaceTabs
        : ["connections", "runtime", "access"];
  return (
    <SettingsFrame
      standalone
      scope={scope === "global" ? "global" : "space"}
      onScopeChange={(next) =>
        select(
          next === "global" ? "global" : "workspace",
          next === "global" ? "appearance" : "connections",
        )
      }
      query={query}
      onQueryChange={setQuery}
      tabs={tabs.map((id) => ({
        id,
        label: labels[id],
        group:
          scope === "global" &&
          (id === "appearance" ||
            id === "defaults" ||
            id === "certificates" ||
            editorTabs.some((tab) => tab === id))
            ? "VS Code"
            : global
              ? [
                  "providers",
                  "models",
                  "credentials",
                  "routing",
                  "setup",
                ].includes(id)
                ? "Model configuration"
                : "Agent settings"
              : ["connections", "setup", "runtime"].includes(id)
                ? "Workspace settings"
                : ["providers", "models", "routing", "credentials"].includes(id)
                  ? "Model configuration"
                  : "Agent settings",
      }))}
      activeTab={section}
      onTabChange={(tab) => select(scope, tab as Section)}
      workspaceContext={
        <>
          <span className="muted">Workspace</span>
          <strong>{view.workspace}</strong>
        </>
      }
      brandMarkUrl={document.body.dataset.colossusMark ?? ""}
      globalDescription={
        library
          ? "Preferences & reusable settings"
          : "Preferences for this editor"
      }
      workspaceDescription="Runtime & access"
      onReturnToWork={() => post({ type: "openWork" })}
    >
      <div ref={contentRef}>
        <p id="breadcrumb" className="surface-breadcrumb">
          {query
            ? view.library
              ? scope === "global"
                ? "Search Global settings"
                : "Search Workspace settings"
              : "Search settings"
            : `${scope === "global" ? "Global" : "Workspace"} / ${labels[section]}`}
        </p>
        {view.managedError && (
          <p className="error" role="alert">
            {view.managedError}
          </p>
        )}
        {view.managedNotice && (
          <p role="status" className="settings-note">
            {view.managedNotice}
          </p>
        )}
        {local && view.busy && (
          <p className="settings-note" role="status">
            Finish the current run to change the local runtime.
          </p>
        )}
        {library &&
          local &&
          !query &&
          (section === "setup" ||
            (global && localTabs.some((t) => t === section))) && (
            <div className="global-library">
              {global && (
                <p>
                  Global settings can be copied into new workspaces. Each
                  workspace keeps its own keys and permissions.
                </p>
              )}
              {!local.catalog.models.length &&
                (library.catalog.models.length ? (
                  <Button
                    disabled={busy}
                    onClick={() =>
                      post({
                        type: "editManaged",
                        revision: local.revision,
                        edit: {
                          action: "useDefaults",
                          libraryRevision: library.revision,
                        },
                      })
                    }
                  >
                    Use global settings and start
                  </Button>
                ) : (
                  !global && (
                    <Button
                      variant="secondary"
                      disabled={busy}
                      onClick={() => select("global", "setup")}
                    >
                      Set up a reusable model
                    </Button>
                  )
                ))}
            </div>
          )}
        {library && global && (query || section === "certificates") && (
          <section
            data-section="certificates"
            data-scope="global"
            className="settings-page"
            aria-label="Certificates settings"
          >
            <h2>Certificates</h2>
            <Certificates library={library} busy={busy} post={post} />
          </section>
        )}
        {local &&
          localTabs
            .filter((name) => tabs.includes(name))
            .map(
              (name) =>
                (query || section === name) && (
                  <section
                    key={name}
                    data-section={name}
                    data-scope={scope}
                    className="settings-page"
                    aria-label={labels[name] + " settings"}
                  >
                    {![
                      "providers",
                      "models",
                      "routing",
                      "credentials",
                      "setup",
                    ].includes(name) && <h2>{labels[name]}</h2>}
                    {page(name)}
                    {name === "setup" && library && !query && (
                      <details className="setup-certificates">
                        <summary>
                          Manage global certificates for private services
                        </summary>
                        <Certificates
                          library={library}
                          busy={busy}
                          post={post}
                        />
                      </details>
                    )}
                  </section>
                ),
            )}
        {!local && localTabs.some((id) => id === section) && !query && (
          <p className="settings-note">
            Select a trusted workspace and choose Managed Local to edit these
            settings.{" "}
            <button
              className="secondary"
              onClick={() => select("workspace", "connections")}
            >
              Open connections
            </button>
          </p>
        )}
        {view.editor &&
          editorTabs.map(
            (name) =>
              (query || section === name) && (
                <EditorSettings
                  key={name}
                  section={name}
                  preferences={view.editor!}
                  post={post}
                />
              ),
          )}
        {view.preferenceError && (
          <div className="error" role="alert">
            <p>{view.preferenceError}</p>
            <button
              className="secondary"
              onClick={() => post({ type: "openUserSettings" })}
            >
              Open user settings
            </button>
          </div>
        )}
        <section
          data-section="appearance"
          hidden={!query && section !== "appearance"}
          data-scope="global"
          className="settings-page"
          aria-labelledby="appearance-title"
        >
          <h2 id="appearance-title">Appearance</h2>
          <p className="section-description">
            Make Colossus comfortable to use in your editor.
          </p>
          <div className="settings-card">
            <div className="setting-row" data-search="theme color appearance">
              <div>
                <strong>Color theme</strong>
                <p>Match VS Code’s light, dark, or high contrast theme.</p>
              </div>
              <button
                id="theme"
                onClick={() => post({ type: "openThemeSettings" })}
                className="secondary"
              >
                Change VS Code theme
              </button>
            </div>
            <div
              className="setting-row"
              data-search="palette dark neutral black blue green hacker tui desktop appearance"
            >
              <div>
                <label htmlFor="palette">Surface palette</label>
                <p>Light and high contrast follow VS Code.</p>
              </div>
              <DropdownSelect
                id="palette"
                value={view.preferences.palette}
                onChange={(event) =>
                  preference({
                    type: "setPreference",
                    name: "palette",
                    value: event.target.value as Preferences["palette"],
                  })
                }
              >
                <option value="editor">Editor (Dark+)</option>
                <option value="colossus">Colossus blue</option>
                <option value="black">Black (shadcn)</option>
                <option value="hacker">Hacker (TUI)</option>
                <option value="limewire">LimeWire</option>
              </DropdownSelect>
            </div>
            <div
              className="setting-row"
              data-search="text size compact large appearance"
            >
              <div>
                <label htmlFor="textSize">Text size</label>
                <p>Adjust text throughout Colossus.</p>
              </div>
              <DropdownSelect
                id="textSize"
                value={view.preferences.textSize}
                onChange={(e) =>
                  preference({
                    type: "setPreference",
                    name: "textSize",
                    value: e.target.value as Preferences["textSize"],
                  })
                }
              >
                <option value="compact">Compact</option>
                <option value="comfortable">Comfortable</option>
                <option value="large">Large</option>
              </DropdownSelect>
            </div>
            <div
              className="setting-row"
              data-search="tools activity appearance"
            >
              <div>
                <label htmlFor="showToolActivity">Show tool activity</label>
                <p>Show compact tool progress in each conversation turn.</p>
              </div>
              <input
                id="showToolActivity"
                type="checkbox"
                role="switch"
                checked={view.preferences.showToolActivity}
                onChange={(event) =>
                  preference({
                    type: "setPreference",
                    name: "showToolActivity",
                    value: event.target.checked,
                  })
                }
              />
            </div>
          </div>
        </section>
        <section
          data-section="defaults"
          hidden={!query && section !== "defaults"}
          data-scope="global"
          className="settings-page"
          aria-labelledby="defaults-title"
        >
          <h2 id="defaults-title">Defaults</h2>
          <p className="section-description">
            Choose how new work starts in Colossus.
          </p>
          <div className="settings-card">
            <div
              className="setting-row"
              data-search="managed local startup background automatic"
            >
              <div>
                <label htmlFor="autoStart">Start automatically</label>
                <p>
                  Start Managed Local when VS Code opens a trusted, configured
                  workspace.
                </p>
              </div>
              <input
                id="autoStart"
                type="checkbox"
                role="switch"
                checked={view.preferences.autoStart}
                onChange={(e) =>
                  preference({
                    type: "setPreference",
                    name: "autoStart",
                    value: e.target.checked,
                  })
                }
              />
            </div>
          </div>
          <h3>Composer</h3>
          <div className="settings-card">
            <div
              className="setting-row"
              data-search="default run mode plan execute goal research composer"
            >
              <div>
                <label htmlFor="defaultMode">Default run mode</label>
                <p>
                  Choose how new conversations start. Goal and Research require
                  a supporting worker.
                </p>
              </div>
              <DropdownSelect
                id="defaultMode"
                value={view.preferences.defaultMode}
                onChange={(event) =>
                  preference({
                    type: "setPreference",
                    name: "defaultMode",
                    value: event.target.value as Preferences["defaultMode"],
                  })
                }
              >
                <option value="plan">Plan</option>
                <option value="execute">Execute</option>
                <option value="goal">Goal</option>
                <option value="research">Research</option>
              </DropdownSelect>
            </div>
            <div
              className="setting-row"
              data-search="send shortcut enter keyboard composer"
            >
              <div>
                <label htmlFor="sendShortcut">Send shortcut</label>
                <p>Shift+Enter always inserts a new line.</p>
              </div>
              <DropdownSelect
                id="sendShortcut"
                value={view.preferences.sendShortcut}
                onChange={(event) =>
                  preference({
                    type: "setPreference",
                    name: "sendShortcut",
                    value: event.target.value as "enter" | "modEnter",
                  })
                }
              >
                <option value="modEnter">Ctrl / ⌘ + Enter</option>
                <option value="enter">Enter</option>
              </DropdownSelect>
            </div>
          </div>
        </section>
        <section
          data-section="connections"
          hidden={!query && section !== "connections"}
          data-scope="workspace"
          className="settings-page"
          aria-labelledby="connections-title"
        >
          <h2 id="connections-title">Connections</h2>
          <p className="section-description">
            Start the bundled runtime or connect a worker you manage separately.
          </p>
          <div className="settings-card">
            <div
              className="setting-row"
              data-search="connect disconnect external worker"
            >
              <div>
                <strong>
                  {view.runtimeKind === "managed"
                    ? `Managed Local${view.runtimePreview ? " (Developer Preview)" : ""}`
                    : "Local worker"}
                </strong>
                <p id="worker-status" role="status">
                  {view.connecting
                    ? "Connecting…"
                    : view.connected
                      ? `Connected to ${view.workspace}`
                      : "Disconnected"}
                </p>
              </div>
              <button
                id="connect"
                disabled={view.connecting || (view.busy && !view.reconnectable)}
                onClick={() =>
                  post({
                    type:
                      view.connected && !view.busy ? "disconnect" : "connect",
                  })
                }
              >
                {view.connecting
                  ? "Connecting…"
                  : view.busy && view.reconnectable
                    ? "Reconnect worker"
                    : view.connected
                      ? "Disconnect"
                      : view.runtimeKind === "managed"
                        ? "Start Colossus"
                        : "Connect worker"}
              </button>
            </div>
            <div
              className="setting-row"
              data-search="managed local provider models setup start runtime"
            >
              <div>
                <strong>Managed Local setup</strong>
                <p>
                  Configure providers, models, and workspace access. Colossus
                  starts and stops with this extension.
                </p>
              </div>
              <button
                id="configure-managed"
                className="secondary"
                disabled={view.connecting || view.busy}
                onClick={() => post({ type: "configureManaged" })}
              >
                Configure Local Runtime
              </button>
            </div>
            <div
              className="setting-row"
              data-search="external enrolled worker advanced connection"
            >
              <div>
                <strong>External worker</strong>
                <p>Connect a worker you administer separately.</p>
              </div>
              <button
                id="connect-external"
                className="secondary"
                disabled={view.connecting || view.busy}
                onClick={() => post({ type: "connectExternal" })}
              >
                Connect external worker
              </button>
            </div>
            {view.runtimeKind !== "managed" && (
              <div
                className="setting-row"
                data-search="enrollment credential keyring service account location"
              >
                <div>
                  <strong>Enrolled credential</strong>
                  <p>
                    Check the OS-keyring service and account used by this
                    connection.
                  </p>
                </div>
                <button
                  id="credential"
                  onClick={() => post({ type: "configureCredential" })}
                  disabled={view.connecting || view.busy}
                  className="secondary"
                >
                  Credential location
                </button>
              </div>
            )}
            <div
              className="setting-row"
              data-search="connection diagnostics troubleshooting"
            >
              <div>
                <strong>Connection diagnostics</strong>
                <p>Inspect connection stages in the Colossus output channel.</p>
              </div>
              <button
                id="diagnostics"
                onClick={() => post({ type: "showConnectionLog" })}
                className="secondary"
              >
                Show diagnostics
              </button>
            </div>
            {view.runtimeKind !== "managed" && (
              <div
                className="setting-row"
                data-search="forget reset enrollment trust connection"
              >
                <div>
                  <strong>Saved connection</strong>
                  <p>
                    Forget this workspace’s saved trust settings, then connect
                    again.
                  </p>
                </div>
                <button
                  id="forget"
                  onClick={() => post({ type: "forgetConnection" })}
                  disabled={view.connecting || view.busy}
                  className="secondary"
                >
                  Forget connection
                </button>
              </div>
            )}
          </div>
          {local && local.catalog.models.length > 0 && (
            <div
              data-search="rebind reselect folder identity"
              className="setting-row"
            >
              <div>
                <strong>Workspace identity</strong>
                <p>
                  Reselect this folder if its native identity changed. Access
                  resets to Minimal and Workspace isolated.
                </p>
              </div>
              <button
                className="secondary"
                disabled={busy}
                onClick={() =>
                  post({
                    type: "editManaged",
                    revision: local.revision,
                    edit: { action: "rebind" },
                  })
                }
              >
                Reselect folder
              </button>
            </div>
          )}
          <p className="settings-note">
            {view.runtimeKind === "managed"
              ? "Provider keys are managed by VS Code SecretStorage. The runtime keeps conversation state in this extension's private workspace partition."
              : "Forgetting a connection leaves the worker’s enrollment and keychain credential in place."}
          </p>
        </section>
        <section
          data-section="runtime"
          hidden={!query && section !== "runtime"}
          data-scope="workspace"
          className="settings-page"
          aria-labelledby="runtime-title"
        >
          <h2 id="runtime-title">Runtime</h2>
          {page("runtime")}
          <div className="settings-card">
            {!local && (
              <div
                className="setting-row"
                data-search="browser enabled disable tabs sessions snapshots"
              >
                <div>
                  <strong>Browser access</strong>
                  <p>
                    {view.runtimeKind === "managed"
                      ? "Control browser access and limits in VS Code settings. Disconnect and start Managed Local again to apply changes after active work finishes. A verified browser component is required."
                      : "Set browser.enabled and browser limits in the external worker’s YAML configuration, then restart that worker."}
                  </p>
                </div>
                {view.runtimeKind === "managed" ? (
                  <button
                    type="button"
                    onClick={() => post({ type: "openBrowserSettings" })}
                  >
                    Browser settings
                  </button>
                ) : null}
              </div>
            )}
          </div>
          <p className="section-description">
            The connected worker runs your Colossus tasks.
          </p>
          <div className="settings-card">
            <div
              className="setting-row"
              data-search="runtime cli external worker startup"
            >
              <div>
                <strong>Runtime placement</strong>
                <p>
                  {view.runtimeKind === "managed"
                    ? "The bundled runtime starts inside this workspace. No CLI installation or worker enrollment is required."
                    : "Start the worker with the Colossus CLI before connecting."}
                </p>
              </div>
              <span className="setting-value">
                {view.runtimeKind === "managed"
                  ? "Managed Local"
                  : "External worker"}
              </span>
            </div>
            <div className="setting-row" data-search="worker version runtime">
              <div>
                <strong>Worker version</strong>
                <p>Version reported by the connected worker.</p>
              </div>
              <span id="version" className="setting-value">
                {view.version || "Not connected"}
              </span>
            </div>
            <div
              className="setting-row"
              data-search="model role provider runtime"
            >
              <div>
                <strong>Model role</strong>
                <p>
                  {view.runtimeKind === "managed"
                    ? "The default role for local conversations."
                    : "The role selected during enrollment setup."}
                </p>
              </div>
              <span id="role" className="setting-value">
                {view.role || "Not configured"}
              </span>
            </div>
          </div>
          {!local && (
            <>
              <h3>Models, providers &amp; MCP</h3>
              <p className="settings-note">
                {view.runtimeKind === "managed" ? (
                  "Use Configure Local Runtime under Connections to add providers and models, choose a default, or change access. The composer switches models and reasoning for each conversation."
                ) : (
                  <>
                    Manage these in the connected worker’s configuration. The
                    current worker connection supports running tasks; it does
                    not expose runtime settings editing.
                  </>
                )}
              </p>
            </>
          )}
        </section>
        <section
          data-section="access"
          hidden={!query && section !== "access"}
          data-scope="workspace"
          className="settings-page"
          aria-labelledby="access-title"
        >
          <h2 id="access-title">Access</h2>
          {page("access")}
          <p className="section-description">
            Colossus applies runtime policy and the application's tool grants to
            every task.
          </p>
          <div className="settings-card">
            <div
              className="setting-row"
              data-search="approval security review access"
            >
              <div>
                <strong>Approvals</strong>
                <p>
                  Review requested actions in VS Code’s native confirmation
                  dialogs.
                </p>
              </div>
              <span className="setting-value">Worker policy</span>
            </div>
            <div
              className="setting-row"
              data-search="tools permissions sandbox enrollment access"
            >
              <div>
                <strong>Tools &amp; sandbox</strong>
                <p>
                  {view.runtimeKind === "managed"
                    ? "Choose Minimal for chat or Development for workspace tools. Sandbox controls where tools can run."
                    : "Configured by the worker and limited by this application’s enrollment."}
                </p>
              </div>
              <span className="setting-value">
                {local
                  ? local.access === "development"
                    ? "Development"
                    : "Minimal"
                  : "Worker managed"}
              </span>
            </div>
          </div>
          <p className="settings-note">
            Changing a composer preference does not change the worker’s
            permissions.
          </p>
        </section>
        <p id="no-results" className="settings-note" hidden>
          No matching settings.
        </p>
        <div id="error" className="error" role="alert" hidden={!view.error}>
          {view.error}
        </div>
      </div>
    </SettingsFrame>
  );
}
flushSync(() => createRoot(element("app")).render(<Settings />));
