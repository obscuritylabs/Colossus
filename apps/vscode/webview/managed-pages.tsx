import { useState } from "react";
import { Button, DropdownSelect, TextInput } from "@colossus/ui";
import { ProviderModelPicker } from "@colossus/ui/components/ProviderModelPicker";
import { ProviderPresetPicker } from "@colossus/ui/components/ProviderPresetPicker";
import type { ProviderCatalogModel } from "@colossus/ui/lib/provider-catalog";
import { PRESETS, validEndpoint, validModel } from "../src/catalog.js";
import type {
  ManagedEdit,
  ManagedView,
  SetupSource,
  Boundary,
  SettingsAction,
} from "../src/settings.js";
import { Catalog } from "./catalog.js";
import { RuntimeSettings } from "./runtime-fields.js";
import { ServiceSettings } from "./service-settings.js";
import "./managed-pages.css";

export const managedTabs = {
  setup: "Quick setup",
  providers: "Providers",
  models: "Models",
  routing: "Routing",
  credentials: "Credentials",
  mcp: "MCP",
  plugins: "Plugins",
  browser: "Browser",
  sandbox: "Sandbox",
  search: "Search",
  telemetry: "Telemetry",
  research: "Research",
  advanced: "Advanced",
  effective: "Effective settings",
};
type ManagedTab = keyof typeof managedTabs | "runtime" | "access";
type Props = {
  state: ManagedView;
  busy: boolean;
  post: (action: SettingsAction) => void;
  section: ManagedTab;
  onSetup: () => void;
  global?: boolean;
};
type Edit = (edit: ManagedEdit) => void;
type Source = SetupSource | { profile: string };

function requestModels(revision: string, source: Source, post: Props["post"]) {
  return new Promise<ProviderCatalogModel[]>((resolve, reject) => {
    const requestId = crypto.randomUUID();
    function done() {
      window.removeEventListener("message", receive);
      window.clearTimeout(timer);
    }
    function receive({ data }: MessageEvent) {
      if (data?.type !== "catalogModels" || data.requestId !== requestId)
        return;
      done();
      if (data.error) reject(new Error(data.error));
      else resolve(data.models);
    }
    const timer = window.setTimeout(() => {
      done();
      reject(
        new Error("Loading models timed out. Enter a model ID or try again."),
      );
    }, 100000);
    window.addEventListener("message", receive);
    post({ type: "discoverModels", revision, source, requestId });
  });
}

function Setup({
  global,
  state,
  busy,
  save,
  load,
}: {
  global: boolean;
  state: ManagedView;
  busy: boolean;
  save: Edit;
  load: (source: Source) => Promise<ProviderCatalogModel[]>;
}) {
  const [preset, setPreset] = useState(PRESETS[0]);
  const [endpoint, setEndpoint] = useState("");
  const [useKey, setUseKey] = useState(true);
  const [model, setModel] = useState("");
  const [development, setDevelopment] = useState(
    state.access === "development",
  );
  const [loading, setLoading] = useState(false);
  const echo = preset.kind === "echo";
  const codex = preset.kind === "open_ai_codex";
  const source = {
    preset: preset.id,
    baseUrl: preset.baseUrl || endpoint.trim(),
    useKey,
  };
  const ready = echo || validEndpoint(source.baseUrl);
  const disabled = busy || loading;
  const id = echo ? "echo" : model.trim();
  return (
    <div
      className="managed-form"
      data-search="quick setup start first run local agent openai chatgpt codex anthropic ollama api key"
    >
      <h2>Quick setup</h2>
      <p className="section-description">
        {global
          ? "Save a provider and model to reuse when setting up new workspaces."
          : state.catalog.models.length
            ? "Add a provider and make its model the default for this workspace."
            : "Choose a model to start chatting in this workspace. Colossus runs the local agent for you."}
      </p>
      <form
        onSubmit={(event) => {
          event.preventDefault();
          if (!disabled && ready && validModel(id))
            save({
              action: "setup",
              source,
              model: id,
              access: development ? "development" : "minimal",
            });
        }}
      >
        <ProviderPresetPicker
          presets={PRESETS}
          selected={preset.id}
          disabled={disabled}
          onSelect={(id) => {
            const next = PRESETS.find((item) => item.id === id);
            if (next) {
              setPreset(next);
              setEndpoint("");
              setUseKey(next.requiresKey);
              setModel("");
            }
          }}
        />
        {echo ? (
          <p>
            Check the bundled runtime without a network request. Echo repeats
            your message and does not use an AI model.
          </p>
        ) : (
          <>
            {!preset.baseUrl && (
              <label>
                API base URL
                <TextInput
                  type="url"
                  value={endpoint}
                  placeholder="https://example.com/v1"
                  disabled={disabled}
                  onChange={(e) => setEndpoint(e.target.value)}
                  required
                />
              </label>
            )}
            {codex ? (
              <p>
                Use your existing Codex sign-in on this extension host. Sign in
                with ChatGPT there first.
              </p>
            ) : (
              <>
                <label className="inline-choice">
                  <input
                    type="checkbox"
                    checked={useKey}
                    disabled={disabled}
                    onChange={(e) => setUseKey(e.target.checked)}
                  />
                  Use an API key
                </label>
                <p>
                  {useKey
                    ? "VS Code asks for the key privately when you load models or start."
                    : "Connect without authentication."}{" "}
                  {preset.baseUrl}
                </p>
              </>
            )}
            {!ready && (
              <p>
                Use an HTTPS endpoint or loopback HTTP URL without credentials
                or query parameters.
              </p>
            )}
            <ProviderModelPicker
              connectionKey={JSON.stringify(source)}
              model={id}
              disabled={!ready || busy}
              headingLevel={2}
              onLoad={async () => {
                setLoading(true);
                try {
                  return await load(source);
                } finally {
                  setLoading(false);
                }
              }}
              onSelect={(choice) => setModel(choice.id)}
            />
            <label>
              Model ID
              <TextInput
                required
                value={model}
                disabled={disabled}
                maxLength={256}
                placeholder="Choose above or enter a model ID"
                onChange={(e) => setModel(e.target.value)}
              />
            </label>
            {id && !validModel(id) && (
              <p role="alert">
                Use letters, numbers, dots, colons, slashes, underscores or
                hyphens.
              </p>
            )}
          </>
        )}
        {!global && (
          <>
            <label className="inline-choice">
              <input
                type="checkbox"
                checked={development}
                disabled={disabled}
                onChange={(e) => setDevelopment(e.target.checked)}
              />
              Enable development tools
            </label>
            <p>
              {development
                ? "Allow workspace reads, edits, Git and commands. VS Code will ask for confirmation before enabling access."
                : "Start with chat only. You can enable development tools later in Access."}
            </p>
          </>
        )}
        <Button type="submit" disabled={disabled || !ready || !validModel(id)}>
          {global
            ? "Save global setup"
            : busy
              ? "Starting…"
              : echo
                ? "Start offline self-test"
                : "Save and start"}
        </Button>
      </form>
    </div>
  );
}
function Permissions({
  state,
  busy,
  save,
  section,
}: {
  state: ManagedView;
  busy: boolean;
  save: Edit;
  section: "access" | "sandbox";
}) {
  const [boundary, setBoundary] = useState(state.boundary);
  const [tools, setTools] = useState(state.access === "development");
  return (
    <div
      className="managed-form"
      data-search="access sandbox workspace isolated offline full access permissions tools"
    >
      {section === "access" ? (
        <>
          <label className="inline-choice">
            <input
              type="checkbox"
              checked={tools}
              disabled={busy}
              onChange={(e) => setTools(e.target.checked)}
            />
            Enable development tools
          </label>
          <p>
            Development adds workspace files, edits, Git, plans and commands.
            Configured search and MCP services become available within runtime
            policy.
          </p>
          <Button
            disabled={busy || tools === (state.access === "development")}
            onClick={() =>
              save({
                action: "access",
                boundary: state.boundary,
                access: tools ? "development" : "minimal",
              })
            }
          >
            Apply access
          </Button>
        </>
      ) : (
        <>
          <label>
            Execution boundary
            <DropdownSelect
              value={boundary}
              disabled={busy}
              onChange={(e) => setBoundary(e.target.value as Boundary)}
            >
              <option value="workspace_isolated">Workspace isolated</option>
              <option value="offline_isolated">Offline isolated</option>
              <option value="full_access">Full access</option>
            </DropdownSelect>
          </label>
          <p>
            {boundary === "workspace_isolated"
              ? "Confine helpers to this workspace with configured network access."
              : boundary === "offline_isolated"
                ? "Disable general network tools. Configured providers and services retain their own connections."
                : "Commands can reach files and network resources available to your OS account."}
          </p>
          <Button
            disabled={busy || boundary === state.boundary}
            onClick={() =>
              save({ action: "access", access: state.access, boundary })
            }
          >
            Apply sandbox
          </Button>
        </>
      )}
    </div>
  );
}

export function ManagedPage({
  section,
  state,
  busy,
  onSetup,
  post,
  global = false,
}: Props) {
  const { revision, catalog } = state;
  const save: Edit = (edit) => post({ type: "editManaged", revision, edit });
  const load = (source: Source) => requestModels(revision, source, post);
  if (section === "setup")
    return <Setup {...{ state, busy, save, load, global }} />;
  if (!catalog.models.length)
    return (
      <div data-search={section}>
        <p>Set up a provider and model to configure your local agent.</p>
        <Button disabled={busy} onClick={onSetup}>
          Open quick setup
        </Button>
      </div>
    );
  switch (section) {
    case "providers":
    case "models":
    case "credentials":
    case "routing":
      return (
        <Catalog
          section={section}
          catalog={catalog}
          busy={busy}
          onEdit={save}
          onSetup={onSetup}
          onLoadModels={(profile) => load({ profile })}
        />
      );
    case "runtime":
    case "browser":
    case "research":
    case "advanced":
    case "plugins":
      return (
        <RuntimeSettings
          section={section}
          fields={state.fields}
          browserDefaults={state.browserDefaults}
          busy={busy}
          onSave={(fields) => save({ action: "fields", fields })}
        />
      );
    case "access":
    case "sandbox":
      return <Permissions {...{ state, busy, save, section }} />;
    case "effective":
      return (
        <div data-search="effective settings configuration inspect">
          <p>
            Saved settings and browser defaults. Credentials and runtime
            identities are omitted.
          </p>
          <pre tabIndex={0}>
            {JSON.stringify(
              {
                access: state.access,
                boundary: state.boundary,
                ...catalog,
                services: state.services,
                fields: { ...state.browserDefaults, ...state.fields },
              },
              null,
              2,
            )}
          </pre>
        </div>
      );
    default:
      return (
        <ServiceSettings
          section={section}
          services={state.services}
          busy={busy}
          save={save}
        />
      );
  }
}
