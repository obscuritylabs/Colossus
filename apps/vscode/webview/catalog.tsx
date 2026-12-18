import { useLayoutEffect, useRef, useState } from "react";
import { Button, CatalogInventory, DropdownSelect } from "@colossus/ui";
import { ProviderPresetPicker } from "@colossus/ui/components/ProviderPresetPicker";
import {
  ProviderSettingsEditor,
  type ProviderSettingsDraft,
} from "@colossus/ui/components/ProviderSettingsEditor";
import { ModelSettingsEditor } from "@colossus/ui/components/ModelSettingsEditor";
import {
  MODEL_ROLES,
  ModelRoleRouting,
} from "@colossus/ui/components/ModelRoleRouting";
import { ModelRoutingOverview } from "@colossus/ui/components/ModelRoutingOverview";
import type { ProviderCatalogModel } from "@colossus/ui/lib/provider-catalog";
import {
  PRESETS,
  CODEX_URL,
  isModel,
  isProvider,
  validLabel,
  validProfile,
  validModel,
  type CatalogEdit,
  type CatalogView,
  type ModelDraft,
  type ProviderDraft,
} from "../src/catalog.js";
import "./catalog.css";

type CatalogProps = {
  section: "providers" | "models" | "routing" | "credentials";
  catalog: CatalogView;
  busy: boolean;
  onEdit: (edit: CatalogEdit) => void;
  onSetup: () => void;
  onLoadModels?: (profile: string) => Promise<ProviderCatalogModel[]>;
};
type PageProps = Omit<CatalogProps, "section">;
type Provider = CatalogView["providers"][number];
const presets = PRESETS.filter((preset) => preset.kind !== "echo");
const searchTerms = {
  providers: "Providers endpoint API adapter timeout",
  models:
    "Models reasoning effort context window output streaming image input tool calls",
  routing: "Routing roles default model",
  credentials: "Credentials API key authentication",
};

function actions(
  echo: boolean,
  used: boolean,
  editing: boolean,
  label: string,
  edit: () => void,
  remove: () => void,
) {
  if (echo)
    return {
      actionLabel: used ? "Fixed" : "Delete",
      actionAriaLabel: used ? `${label} is read-only` : `Delete ${label}`,
      mutationDisabled: used || editing,
      onEdit: remove,
    };
  return {
    mutationDisabled: editing,
    onEdit: edit,
    ...(used ? {} : { onDelete: remove }),
  };
}

function identityError(
  draft: ProviderSettingsDraft | ModelDraft,
  entries: { profile: string }[],
) {
  if (!validLabel(draft.label))
    return "Enter a display label of up to 128 characters.";
  if (!validProfile(draft.profile))
    return "Use 1–64 letters, digits, dots, underscores or hyphens for the profile ID.";
  if (
    entries.some(
      (item) =>
        item.profile === draft.profile && item.profile !== draft.resourceId,
    )
  )
    return "Choose a profile ID that is not already in use.";
  return "";
}

const supportsKey = (provider: ProviderDraft) =>
  provider.kind !== "echo" && provider.kind !== "open_ai_codex";

function count(n: number, name: string) {
  return `${n} ${name}${n === 1 ? "" : "s"}`;
}

function availableProfile(source: string, entries: { profile: string }[]) {
  const base = source.replace(/[^A-Za-z0-9._-]/gu, "-").slice(0, 60);
  let name = base;
  for (let i = 2; entries.some((entry) => entry.profile === name); i++)
    name = `${base}-${i}`;
  return name;
}

// The inventory is below its editor. Move focus to the new form and return it
// to the same row (or the Add button) if the user cancels.
function useEditor<T>() {
  const [draft, setDraft] = useState<T | null>(null);
  const editor = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLElement | null>(null);
  const editing = draft !== null;
  useLayoutEffect(() => {
    if (editing) {
      editor.current
        ?.querySelector<HTMLElement>(
          "input:not(:disabled),button[role=combobox]",
        )
        ?.focus();
      editor.current?.scrollIntoView({ block: "start" });
    } else {
      trigger.current?.focus();
      trigger.current = null;
    }
  }, [editing]);
  return {
    draft,
    setDraft,
    editor,
    editing,
    open(value: T) {
      trigger.current =
        document.activeElement instanceof HTMLElement
          ? document.activeElement
          : null;
      setDraft(value);
    },
    cancel: () => setDraft(null),
  };
}

export function Catalog({ section, ...props }: CatalogProps) {
  const { catalog, busy, onSetup } = props;
  const testOnly = catalog.models.every((model) =>
    catalog.providers.some(
      (provider) =>
        provider.profile === model.providerProfile && provider.kind === "echo",
    ),
  );
  return (
    <div className="vscode-catalog" data-search={searchTerms[section]}>
      <h2 className="sr-only">Managed Local</h2>
      {testOnly && (
        <div className="settings-inheritance-note">
          <p>
            The offline self-test only repeats text. Connect a provider to use
            an AI model.
          </p>
          <Button disabled={busy} variant="primary" onClick={onSetup}>
            Set up a provider
          </Button>
        </div>
      )}
      {section === "providers" && <Providers {...props} />}
      {section === "models" && <Models {...props} />}
      {section === "credentials" && <Credentials {...props} />}
      {section === "routing" && <Routing {...props} />}
    </div>
  );
}

function Providers({ catalog, busy, onEdit }: PageProps) {
  const { providers, models } = catalog;
  const { draft, editor, editing, open, cancel } =
    useEditor<ProviderSettingsDraft>();
  return (
    <CatalogInventory
      kind="provider"
      busy={busy}
      editing={editing}
      description="Manage model connections and authentication."
      summary={`${count(providers.length, "provider")} · ${count(models.length, "model")}`}
      onAdd={() =>
        open({
          resourceId: null,
          label: PRESETS[0].label,
          profile: availableProfile(PRESETS[0].id, providers),
          kind: PRESETS[0].kind,
          baseUrl: PRESETS[0].baseUrl,
          timeoutMs: null,
        })
      }
      rows={providers.map(({ hasKey, ...provider }) => {
        const { profile, label, baseUrl, kind } = provider;
        const usedBy = models.filter(
          (model) => model.providerProfile === profile,
        );
        const adapter =
          {
            openai_responses: "OpenAI Responses",
            openai_compatible: "Chat Completions",
            anthropic_messages: "Anthropic Messages",
            open_ai_codex: "Codex subscription",
            echo: "Offline self-test",
          }[kind] ?? kind;
        return {
          id: profile,
          label,
          name: label,
          description: baseUrl || adapter,
          connection:
            kind === "open_ai_codex"
              ? "Codex account"
              : hasKey
                ? "API key saved"
                : "No API key",
          usage: count(usedBy.length, "model"),
          searchText: [profile, label, baseUrl, adapter].join(" "),
          ...actions(
            kind === "echo",
            usedBy.length > 0,
            editing,
            label,
            () => open(provider),
            () => onEdit({ action: "removeProvider", profile }),
          ),
          details: (
            <>
              <div>
                <h4>Connection details</h4>
                <dl>
                  <dt>Profile ID</dt>
                  <dd>{profile}</dd>
                  <dt>API format</dt>
                  <dd>{adapter}</dd>
                  <dt>Timeout</dt>
                  <dd>{provider.timeoutMs / 1000}s</dd>
                </dl>
              </div>
              <div>
                <h4>Configured models</h4>
                {usedBy.length ? (
                  <>
                    <p>{usedBy.map((model) => model.label).join(", ")}</p>
                    <small>
                      Move or remove these models before deleting this provider.
                    </small>
                  </>
                ) : (
                  <p>No models use this provider.</p>
                )}
              </div>
            </>
          ),
        };
      })}
    >
      {draft && (
        <div ref={editor}>
          <ProviderEditor
            initial={draft}
            providers={providers}
            busy={busy}
            onCancel={cancel}
            onEdit={onEdit}
          />
        </div>
      )}
    </CatalogInventory>
  );
}

function ProviderEditor({
  initial,
  providers,
  busy,
  onCancel,
  onEdit,
}: {
  initial: ProviderSettingsDraft;
  providers: Provider[];
  busy: boolean;
  onCancel: () => void;
  onEdit: PageProps["onEdit"];
}) {
  const [draft, setDraft] = useState(initial);
  const [submitted, setSubmitted] = useState(false);
  const provider = { ...draft, timeoutMs: draft.timeoutMs ?? 300_000 };
  const error =
    identityError(draft, providers) ||
    (!isProvider(provider)
      ? "Enter an HTTPS or loopback HTTP endpoint with no credentials, query or fragment."
      : "");
  const hasKey = providers.some(
    (provider) => provider.profile === initial.resourceId && provider.hasKey,
  );
  const canKeep =
    hasKey && draft.kind === initial.kind && draft.baseUrl === initial.baseUrl;
  type Authentication = Extract<
    CatalogEdit,
    { action: "provider" }
  >["authentication"];
  const [authentication, setAuthentication] = useState<Authentication>(
    hasKey ? "keep" : initial.resourceId ? "none" : "prompt",
  );
  const selected = presets.find(
    (preset) => preset.kind === draft.kind && preset.baseUrl === draft.baseUrl,
  );
  const codex = draft.kind === "open_ai_codex";
  const change = (next: ProviderSettingsDraft) => {
    if (next.kind !== draft.kind || next.baseUrl !== draft.baseUrl) {
      // A saved key belongs to the original endpoint AND adapter.
      if (next.kind === "open_ai_codex") {
        next = { ...next, baseUrl: CODEX_URL };
        setAuthentication("none");
      } else {
        if (codex) next = { ...next, baseUrl: "" };
        if (hasKey) setAuthentication("prompt");
      }
    }
    setDraft(next);
  };
  return (
    <>
      <ProviderSettingsEditor
        draft={draft}
        busy={busy}
        profileReadOnly={initial.resourceId !== null}
        onChange={change}
        onCancel={onCancel}
        onSave={() => {
          setSubmitted(true);
          if (!error)
            onEdit({
              action: "provider",
              provider,
              authentication: codex ? "none" : authentication,
            });
        }}
        preset={
          <ProviderPresetPicker
            presets={presets}
            selected={selected?.id ?? ""}
            disabled={busy}
            onSelect={(id) => {
              const preset = presets.find((item) => item.id === id);
              if (!preset || preset === selected) return;
              const newProvider = !initial.resourceId;
              setDraft({
                ...draft,
                kind: preset.kind,
                baseUrl: preset.baseUrl,
                label:
                  newProvider &&
                  (!draft.label || draft.label === selected?.label)
                    ? preset.label
                    : draft.label,
                profile:
                  newProvider &&
                  (!draft.profile ||
                    (selected &&
                      draft.profile ===
                        availableProfile(selected.id, providers)))
                    ? availableProfile(id, providers)
                    : draft.profile,
              });
              setAuthentication(preset.requiresKey ? "prompt" : "none");
            }}
          />
        }
        authentication={
          codex ? (
            <p>Uses your existing Codex sign-in on the extension host.</p>
          ) : (
            <label>
              <span>Provider API key</span>
              <DropdownSelect
                aria-label="Provider API key"
                value={authentication}
                disabled={busy}
                onChange={(event) =>
                  setAuthentication(event.target.value as Authentication)
                }
              >
                {canKeep && <option value="keep">Keep saved key</option>}
                <option value="prompt">Enter a new key on save</option>
                <option value="none">No API key</option>
              </DropdownSelect>
              <small>
                {hasKey && !canKeep
                  ? "A different connection needs a new key. The saved key cannot be reused."
                  : "VS Code requests the key in a password prompt and stores it in SecretStorage."}
              </small>
            </label>
          )
        }
      />
      {submitted && error && (
        <p className="error" role="alert">
          {error}
        </p>
      )}
    </>
  );
}

const modelLabel = (model: string) => model.slice(0, 128);

const modelDefaults: Pick<
  ModelDraft,
  "contextWindowTokens" | "maxOutputTokens" | "reasoningEffort"
> = {
  contextWindowTokens: 32_768,
  maxOutputTokens: 4_096,
  reasoningEffort: null,
};

function Models({ catalog, busy, onEdit, onSetup, onLoadModels }: PageProps) {
  const { models, providers, roles } = catalog;
  const editableProviders = providers.filter(
    (provider) => provider.kind !== "echo",
  );
  const { draft, setDraft, editor, editing, open, cancel } =
    useEditor<ModelDraft>();
  const [submitted, setSubmitted] = useState(false);

  // A new selection can replace a generated name, never a user-edited label.
  const suggestedLabel = useRef("");
  function identify(
    draft: ModelDraft,
    model: string,
    entry?: ProviderCatalogModel,
  ) {
    const context =
      entry?.context_window_tokens ?? modelDefaults.contextWindowTokens;
    const suggest = draft.resourceId === null;
    const useSuggestion =
      suggest && (!draft.label || draft.label === suggestedLabel.current);
    suggestedLabel.current = validLabel(entry?.display_name)
      ? entry.display_name
      : modelLabel(model);
    setDraft({
      ...draft,
      model,
      label: useSuggestion ? suggestedLabel.current : draft.label,
      profile:
        suggest &&
        (!draft.profile ||
          draft.profile === availableProfile(draft.model, models))
          ? availableProfile(model, models)
          : draft.profile,
      contextWindowTokens: context,
      maxOutputTokens: Math.min(
        entry?.max_output_tokens ?? modelDefaults.maxOutputTokens,
        Math.floor(context / 2),
      ),
      reasoningEffort: null,
    });
  }

  const error =
    draft &&
    (identityError(draft, models) ||
      (!validModel(draft.model)
        ? "Enter a model ID of up to 256 letters, digits, dots, underscores, colons, slashes or hyphens."
        : !isModel(draft)
          ? "Enter token limits of up to 10,000,000."
          : draft.contextWindowTokens <=
              draft.maxOutputTokens +
                Math.max(512, Math.ceil(draft.contextWindowTokens / 10))
            ? "Reduce the output limit to leave room for input and the runtime safety margin."
            : ""));
  return (
    <CatalogInventory
      kind="model"
      busy={busy}
      editing={editing}
      description="Choose available models and their capabilities."
      summary={`${count(models.length, "model")} · ${count(providers.length, "provider")}`}
      usageLabel="Assigned roles"
      onAdd={() => {
        const primary = models.find((model) => model.profile === roles.primary);
        const provider =
          editableProviders.find(
            (item) => item.profile === primary?.providerProfile,
          ) ?? editableProviders[0];
        if (!provider) return onSetup();
        suggestedLabel.current = "";
        setSubmitted(false);
        open({
          resourceId: null,
          profile: "",
          label: "",
          providerProfile: provider.profile,
          model: "",
          ...modelDefaults,
          toolCalls: "auto",
          streaming: "auto",
          imageInputs: "auto",
          serverCompaction: "auto",
        });
      }}
      rows={models.map((model) => {
        const { profile } = model;
        const label = modelLabel(model.label || model.model);
        const provider = providers.find(
          (item) => item.profile === model.providerProfile,
        );
        const assigned = MODEL_ROLES.filter(
          (role) => roles[role.id] === profile,
        );
        const primary = roles.primary === profile;
        return {
          id: profile,
          label,
          name: label,
          description: label === model.model ? profile : model.model,
          searchText: [
            profile,
            label,
            model.model,
            provider?.label,
            model.providerProfile,
            ...assigned.map((role) => role.label),
          ].join(" "),
          connection: provider?.label ?? model.providerProfile,
          usage: primary ? "Primary" : count(assigned.length, "role"),
          ...actions(
            provider?.kind === "echo",
            assigned.length > 0,
            editing,
            label,
            () => {
              setSubmitted(false);
              open({ ...model, label });
            },
            () => onEdit({ action: "removeModel", profile }),
          ),
          details: (
            <>
              <div>
                <h4>Model settings</h4>
                <dl>
                  <dt>Profile ID</dt>
                  <dd>{profile}</dd>
                  <dt>Model ID</dt>
                  <dd>{model.model}</dd>
                  <dt>Token limits</dt>
                  <dd>
                    {model.contextWindowTokens.toLocaleString()} context ·{" "}
                    {model.maxOutputTokens.toLocaleString()} output
                  </dd>
                  <dt>Reasoning</dt>
                  <dd>{model.reasoningEffort ?? "Provider default"}</dd>
                </dl>
              </div>
              <div>
                <h4>Assigned roles</h4>
                {assigned.length ? (
                  <>
                    <p>{assigned.map((role) => role.label).join(", ")}</p>
                    <small>
                      Reassign these roles in Routing before deleting this
                      model.
                    </small>
                  </>
                ) : (
                  <p>No assigned roles.</p>
                )}
                {!primary && (
                  <Button
                    disabled={busy || editing}
                    onClick={() =>
                      onEdit({
                        action: "routes",
                        roles: { ...roles, primary: profile },
                      })
                    }
                  >
                    Make primary
                  </Button>
                )}
              </div>
            </>
          ),
        };
      })}
    >
      {draft && (
        <div ref={editor} data-manual-model={!onLoadModels}>
          <ModelSettingsEditor
            draft={draft}
            providers={editableProviders}
            busy={busy}
            onChange={setDraft}
            onCancel={cancel}
            onSave={() => {
              setSubmitted(true);
              if (!error) onEdit({ action: "model", model: draft });
            }}
            connectionKey={draft.providerProfile}
            catalogDisabled={!onLoadModels}
            onLoadModels={() =>
              onLoadModels
                ? onLoadModels(draft.providerProfile)
                : Promise.resolve([])
            }
            onSelectCatalogModel={(entry) => identify(draft, entry.id, entry)}
            onProviderChange={(providerProfile) => {
              if (providerProfile !== draft.providerProfile)
                identify({ ...draft, providerProfile }, "");
            }}
            onModelIdentifierChange={(model) => identify(draft, model)}
          />
          {submitted && error && (
            <p className="error" role="alert">
              {error}
            </p>
          )}
        </div>
      )}
    </CatalogInventory>
  );
}

function Credentials({ catalog, busy, onEdit }: PageProps) {
  const providers = catalog.providers.filter(supportsKey);
  const saved = providers.filter((provider) => provider.hasKey);
  const { draft, editor, editing, open, cancel, setDraft } =
    useEditor<string>();
  if (!providers.length) {
    return (
      <>
        <h3>Credentials</h3>
        <p>
          Codex uses its own sign-in. The offline self-test needs no key. Add a
          provider that uses an API key in Providers.
        </p>
      </>
    );
  }
  return (
    <CatalogInventory
      kind="credential"
      description="Enter API keys in VS Code’s password prompt. Only the selected provider can use its saved key."
      summary={`${count(saved.length, "saved key")} in VS Code SecretStorage`}
      busy={busy}
      editing={editing}
      addLabel="Set API key"
      onAdd={() =>
        open(
          (providers.find((provider) => !provider.hasKey) ?? providers[0]!)
            .profile,
        )
      }
      emptyDescription="Choose Set API key to authenticate a provider."
      rows={saved.map(({ profile, label, baseUrl }) => ({
        id: profile,
        label: `${label} API key`,
        name: label,
        description: baseUrl,
        searchText: [label, baseUrl, profile].join(" "),
        connection: "Key configured",
        usage: profile,
        mutationDisabled: editing,
        actionLabel: "Replace",
        actionAriaLabel: `Replace ${label} API key`,
        onEdit: () => onEdit({ action: "credential", profile }),
        onDelete: () => onEdit({ action: "clearCredential", profile }),
        details: (
          <div>
            <h4>Provider connection</h4>
            <p>{baseUrl}</p>
            <small>
              Deleting the key removes it from VS Code. Revoke it separately
              with the provider.
            </small>
          </div>
        ),
      }))}
    >
      {draft && (
        <div ref={editor} className="catalog-credential-target">
          <label>
            <span>Provider</span>
            <DropdownSelect
              aria-label="Provider for API key"
              value={draft}
              disabled={busy}
              onChange={(event) => setDraft(event.target.value)}
            >
              {providers.map((provider) => (
                <option key={provider.profile} value={provider.profile}>
                  {provider.label} · {provider.profile}
                </option>
              ))}
            </DropdownSelect>
            <small>
              {
                providers.find((provider) => provider.profile === draft)
                  ?.baseUrl
              }
            </small>
          </label>
          <div className="catalog-form-actions">
            <Button disabled={busy} onClick={cancel}>
              Cancel
            </Button>
            <Button
              disabled={busy}
              variant="primary"
              onClick={() => onEdit({ action: "credential", profile: draft })}
            >
              {saved.some((provider) => provider.profile === draft)
                ? "Replace API key"
                : "Enter API key"}
            </Button>
          </div>
        </div>
      )}
    </CatalogInventory>
  );
}

function Routing({ catalog, busy, onEdit }: PageProps) {
  const [roles, setRoles] = useState(catalog.roles);
  const changed = MODEL_ROLES.some(({ id }) => roles[id] !== catalog.roles[id]);
  const routing = {
    roles,
    models: catalog.models,
    onChange: setRoles,
    disabled: busy,
  };
  return (
    <>
      <ModelRoleRouting {...routing} />
      <div className="catalog-form-actions">
        <Button
          disabled={busy || !changed}
          onClick={() => setRoles(catalog.roles)}
        >
          Reset
        </Button>
        <Button
          disabled={busy || !changed}
          variant="primary"
          onClick={() => onEdit({ action: "routes", roles })}
        >
          Save routing
        </Button>
      </div>
      <ModelRoutingOverview {...routing} />
    </>
  );
}
