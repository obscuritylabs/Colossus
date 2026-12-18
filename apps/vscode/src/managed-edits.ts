import { UserError } from "./errors.js";
import {
  CODEX_URL,
  PRESETS,
  type ProviderDraft,
  type ModelDraft,
} from "./catalog.js";
import type { ManagedModel, ManagedProvider, ManagedSetup } from "./managed.js";
import type { ManagedView, ManagedEdit, SetupSource } from "./settings.js";
import type { SavedService } from "./services.js";
import type { ProviderCatalogModel } from "@colossus/ui/lib/provider-catalog";

const kinds: Record<ManagedProvider["kind"], string> = {
  open_ai_responses: "openai_responses",
  open_ai_compatible: "openai_compatible",
  anthropic_messages: "anthropic_messages",
  open_ai_codex: "open_ai_codex",
  echo: "echo",
};
export function providerDestination(provider: ManagedProvider) {
  const adapter = {
    open_ai_responses: "OpenAI Responses",
    open_ai_compatible: "Chat Completions",
    anthropic_messages: "Anthropic Messages",
    open_ai_codex: "Codex / ChatGPT",
    echo: "Offline self-test",
  }[provider.kind];
  return (
    adapter +
    "\n" +
    (provider.base_url
      ? new URL(provider.base_url).href
      : provider.kind === "open_ai_codex"
        ? CODEX_URL
        : "")
  );
}
export function providerConfig(draft: ProviderDraft): ManagedProvider {
  const kind = (Object.keys(kinds) as ManagedProvider["kind"][]).find(
    (key) => kinds[key] === draft.kind,
  );
  if (!kind) throw new UserError("Choose a supported provider.");
  return {
    profile: draft.profile,
    kind,
    base_url:
      kind === "echo" || kind === "open_ai_codex" ? null : draft.baseUrl,
    timeout_ms: draft.timeoutMs,
    credential_id: null,
  };
}
export function setupProvider(
  source: SetupSource,
  providers: ManagedProvider[],
) {
  const preset = PRESETS.find((entry) => entry.id === source.preset);
  if (!preset) throw new UserError("Choose a provider.");
  const profile = unique(preset.id, providers);
  return providerConfig({
    profile,
    kind: preset.kind,
    baseUrl: preset.baseUrl || source.baseUrl,
    timeoutMs: 300000,
    resourceId: null,
    label: preset.label,
  });
}
function unique(base: string, items: { profile: string }[]) {
  const id = base.replace(/[^a-zA-Z0-9._-]/gu, "-").slice(0, 56);
  let candidate = id;
  for (let n = 2; items.some((entry) => entry.profile === candidate); n++)
    candidate = id + "-" + n;
  return candidate;
}

export function projectCatalog(setup: ManagedSetup): ManagedView["catalog"] {
  const label = (
    type: "models" | "providers",
    id: string,
    fallback: string,
  ) => {
    const labels = setup.labels?.[type];
    return labels && Object.hasOwn(labels, id)
      ? labels[id]!
      : fallback.slice(0, 128);
  };
  return {
    providers: setup.providers.map((p) => ({
      profile: p.profile,
      resourceId: p.profile,
      label: label("providers", p.profile, p.profile),
      baseUrl: p.kind === "open_ai_codex" ? CODEX_URL : (p.base_url ?? ""),
      kind: kinds[p.kind],
      timeoutMs: p.timeout_ms,
      hasKey: !!p.credential_id,
    })),
    models: setup.models.map((m) => ({
      resourceId: m.profile,
      profile: m.profile,
      label: label("models", m.profile, m.model),
      providerProfile: m.provider_profile,
      model: m.model,
      contextWindowTokens: m.context_window_tokens,
      maxOutputTokens: m.max_output_tokens,
      toolCalls: m.capabilities.tool_calls,
      streaming: m.capabilities.streaming,
      imageInputs: m.capabilities.image_inputs,
      serverCompaction: m.capabilities.server_compaction,
      reasoningEffort: (m.reasoning_effort ??
        null) as ModelDraft["reasoningEffort"],
    })),
    roles: setup.primary ? { ...setup.roles, primary: setup.primary } : {},
  };
}

function requireEntry<T extends { profile: string }>(
  entries: T[],
  profile: string,
): T {
  const entry = entries.find((item) => item.profile === profile);
  if (!entry)
    throw new UserError(
      "The selected profile is no longer available. Reopen Settings.",
    );
  return entry;
}
function update<T extends { profile: string }>(
  items: T[],
  original: string | null,
  item: T,
) {
  if (
    items.some(
      (other) => other.profile === item.profile && other.profile !== original,
    )
  )
    throw new UserError("Choose a unique profile ID.");
  if (original === null) items.push(item);
  else items[items.indexOf(requireEntry(items, original))] = item;
}
function route(setup: ManagedSetup, roles: Record<string, string>) {
  for (const model of Object.values(roles)) requireEntry(setup.models, model);
  const { primary, ...other } = roles;
  if (!primary) throw new UserError("Choose a primary model.");
  setup.primary = primary;
  setup.roles = other;
}
function validateService(existing: SavedService[], service: SavedService) {
  for (const other of existing) {
    if (other.profile === service.profile) {
      if (
        other.kind !== service.kind &&
        !("agent" in other && "agent" in service)
      )
        throw new UserError(
          "That ID is already in use by a different service.",
        );
    } else if (service.kind === "telemetry" && other.kind === "telemetry")
      throw new UserError("Edit the current telemetry collector.");
    else if (
      "agent" in service &&
      "agent" in other &&
      ((service.agent && other.agent) || (service.research && other.research))
    )
      throw new UserError(
        "Remove the existing search route before reassigning it.",
      );
  }
}
type NativeReview = {
  confirm: (title: string, detail: string) => Promise<void>;
  key: (destination: string) => Promise<string>;
};

export async function applyEdit(
  setup: ManagedSetup,
  edit: Exclude<ManagedEdit, { action: "useDefaults" }>,
  review: NativeReview,
  card?: ProviderCatalogModel,
) {
  const labels = (setup.labels ??= { models: {}, providers: {} });
  const previousAccess = setup.access;
  const previousBoundary = setup.executionBoundary ?? "full_access";
  switch (edit.action) {
    case "setup": {
      const provider = setupProvider(edit.source, setup.providers);
      const preset = PRESETS.find(
        (choice) => choice.id === edit.source.preset,
      )!;
      if (edit.source.useKey)
        provider.credential_id = await review.key(
          providerDestination(provider),
        );
      else if (provider.kind !== "echo")
        await review.confirm(
          "Use this model provider?",
          provider.kind === "open_ai_codex"
            ? "Use the current Codex sign-in with ChatGPT on this extension host."
            : providerDestination(provider) + "\nConnect without a key.",
        );
      const profile = unique(edit.model, setup.models);
      const limit = (
        value: number | undefined,
        min: number,
        fallback: number,
      ) =>
        value !== undefined &&
        Number.isSafeInteger(value) &&
        value >= min &&
        value <= 10000000
          ? value
          : fallback;
      const context = limit(card?.context_window_tokens, 1024, 32768);
      const output = Math.min(
        limit(card?.max_output_tokens, 1, 4096),
        Math.floor(context / 2),
        context - Math.max(512, Math.ceil(context / 10)) - 1,
      );
      setup.providers.push(provider);
      setup.models.push({
        profile,
        provider_profile: provider.profile,
        model: edit.model,
        context_window_tokens: context,
        max_output_tokens: output,
        capabilities: {
          tool_calls: "auto",
          streaming: "auto",
          image_inputs: "auto",
          server_compaction: "auto",
          declared: {},
        },
      });
      labels.providers = {
        ...labels.providers,
        [provider.profile]: preset.label,
      };
      labels.models = { ...labels.models, [profile]: edit.model.slice(0, 128) };
      setup.primary = profile;
      setup.access = edit.access;
      break;
    }
    case "provider": {
      const draft = edit.provider;
      const previous =
        draft.resourceId === null
          ? undefined
          : requireEntry(setup.providers, draft.resourceId);
      const candidate = providerConfig(draft);
      if (
        candidate.kind === "echo" ||
        previous?.kind === "echo" ||
        (previous && previous.profile !== candidate.profile)
      )
        throw new UserError("Add a separate provider for this connection.");
      const changed =
        previous?.kind !== candidate.kind ||
        previous?.base_url !== candidate.base_url;
      if (edit.authentication === "keep") {
        if (changed || !previous?.credential_id)
          throw new UserError("Enter a new key for the changed destination.");
        candidate.credential_id = previous.credential_id;
      } else if (edit.authentication === "prompt") {
        if (!candidate.base_url)
          throw new UserError("This provider does not accept an API key.");
        candidate.credential_id = await review.key(
          providerDestination(candidate),
        );
      } else if (changed || previous?.credential_id) {
        await review.confirm(
          "Save this provider connection?",
          providerDestination(candidate) +
            (previous?.credential_id
              ? "\nThis removes the existing API key."
              : ""),
        );
      }
      update(setup.providers, draft.resourceId, candidate);
      labels.providers = {
        ...labels.providers,
        [candidate.profile]: draft.label,
      };
      break;
    }
    case "model": {
      const draft = edit.model;
      const provider = requireEntry(setup.providers, draft.providerProfile);
      const previous =
        draft.resourceId === null
          ? undefined
          : requireEntry(setup.models, draft.resourceId);
      if (
        provider.kind === "echo" ||
        (previous &&
          requireEntry(setup.providers, previous.provider_profile).kind ===
            "echo")
      )
        throw new UserError("Use a model provider for this profile.");
      const n = draft.contextWindowTokens;
      if (
        n < 1024 ||
        n - draft.maxOutputTokens <= Math.max(512, Math.ceil(n / 10))
      )
        throw new UserError(
          "Leave room in the context window for input and the safety margin.",
        );
      const model: ManagedModel = {
        profile: draft.profile,
        provider_profile: provider.profile,
        model: draft.model,
        context_window_tokens: n,
        max_output_tokens: draft.maxOutputTokens,
        capabilities: {
          tool_calls: draft.toolCalls,
          streaming: draft.streaming,
          image_inputs: draft.imageInputs,
          server_compaction: draft.serverCompaction,
          declared: {},
        },
        ...(draft.reasoningEffort
          ? { reasoning_effort: draft.reasoningEffort }
          : {}),
      };
      update(setup.models, draft.resourceId, model);
      if (previous && previous.profile !== model.profile) {
        delete labels.models[previous.profile];
        route(
          setup,
          Object.fromEntries(
            Object.entries({ ...setup.roles, primary: setup.primary }).map(
              ([role, id]) => [
                role,
                id === previous.profile ? model.profile : id,
              ],
            ),
          ),
        );
      }
      labels.models = { ...labels.models, [model.profile]: draft.label };
      break;
    }
    case "routes":
      route(setup, edit.roles);
      break;
    case "removeModel": {
      requireEntry(setup.models, edit.profile);
      if (
        setup.primary === edit.profile ||
        Object.values(setup.roles ?? {}).includes(edit.profile)
      )
        throw new UserError("Reassign this model in Routing first.");
      await review.confirm("Remove this model?", edit.profile);
      setup.models = setup.models.filter((m) => m.profile !== edit.profile);
      delete labels.models[edit.profile];
      break;
    }
    case "removeProvider": {
      const p = requireEntry(setup.providers, edit.profile);
      if (setup.models.some((m) => m.provider_profile === edit.profile))
        throw new UserError("Reassign or remove this provider’s models first.");
      await review.confirm(
        "Remove this provider and its saved key?",
        p.profile + "\n" + (p.base_url ?? ""),
      );
      setup.providers = setup.providers.filter((item) => item !== p);
      delete labels.providers[edit.profile];
      break;
    }
    case "credential":
    case "clearCredential": {
      const p = requireEntry(setup.providers, edit.profile);
      if (!p.base_url)
        throw new UserError("This provider does not accept an API key.");
      if (edit.action === "credential")
        p.credential_id = await review.key(providerDestination(p));
      else {
        await review.confirm(
          "Clear the saved provider key?",
          p.profile + "\n" + p.base_url,
        );
        p.credential_id = null;
      }
      break;
    }
    case "fields": {
      if (
        ["plugins.enabled", "plugins.workspaceDiscovery"].some(
          (key) =>
            setup.fields?.[key as keyof typeof setup.fields] === false &&
            edit.fields[key as keyof typeof edit.fields] !== false,
        )
      )
        await review.confirm(
          "Re-enable plugins or workspace discovery?",
          "Workspace plugin sources may become available under existing runtime policy.",
        );
      setup.fields = edit.fields;
      break;
    }
    case "service": {
      const services = (setup.services ??= []);
      const s = edit.service;
      const previous = services.find((item) => item.profile === s.profile);
      if (edit.resourceId !== (previous?.profile ?? null))
        throw new UserError(
          "Choose a unique service ID, or edit the existing connection.",
        );
      const destination =
        {
          searxng: "SearXNG",
          serp_api: "SerpAPI",
          mcp: "MCP",
          telemetry: "OTLP",
        }[s.kind] +
        "\n" +
        new URL(s.endpoint).href;
      const item: SavedService = { ...s, credential_id: null };
      validateService(services, item);
      const effect =
        s.kind === "telemetry"
          ? "Export " +
            [s.traces ? "traces" : "", s.metrics ? "metrics" : ""]
              .filter(Boolean)
              .join(" and ") +
            ". These signals may include sensitive metadata."
          : s.kind === "mcp"
            ? "Allow the agent to call these tools with Development access: " +
              s.tools.join(", ")
            : "Allow web search queries from " +
              [s.agent ? "the agent" : "", s.research ? "Research" : ""]
                .filter(Boolean)
                .join(" and ") +
              " with Development access.";
      await review.confirm(
        "Save this " + s.kind + " connection?",
        s.profile +
          "\n" +
          destination +
          "\n" +
          effect +
          (previous?.credential_id && edit.authentication === "none"
            ? "\nThis removes the existing key."
            : ""),
      );
      if (edit.authentication === "keep") {
        if (
          previous?.kind !== s.kind ||
          previous.endpoint !== s.endpoint ||
          !previous.credential_id
        )
          throw new UserError("Enter a new key for this service.");
        item.credential_id = previous.credential_id;
      } else if (edit.authentication === "prompt")
        item.credential_id = await review.key(destination);
      update(services, previous?.profile ?? null, item);
      break;
    }
    case "removeService": {
      const current = requireEntry(setup.services ?? [], edit.profile);
      await review.confirm(
        "Remove this service and its saved key?",
        current.profile + "\n" + current.endpoint,
      );
      setup.services = setup.services!.filter((item) => item !== current);
      break;
    }
    case "access":
      setup.access = edit.access;
      setup.executionBoundary = edit.boundary;
      break;
    case "rebind": {
      await review.confirm(
        "Reselect this workspace folder?",
        "Reset to Minimal access and Workspace isolated. Previous state stays in its original partition.",
      );
      delete setup.nativeWorkspaceIdentity;
      setup.access = "minimal";
      setup.executionBoundary = "workspace_isolated";
      break;
    }
  }
  if (setup.access === "development" && previousAccess !== "development") {
    await review.confirm(
      "Allow development tools?",
      "Allow reads, edits, Git, plans, shell commands and configured search and MCP tools. " +
        (previousBoundary === "full_access"
          ? "Full access includes resources outside this folder. "
          : "") +
        "Policy and native approvals still apply.",
    );
  }
  if (
    edit.action === "access" &&
    edit.boundary !== previousBoundary &&
    edit.boundary !== "offline_isolated"
  ) {
    await review.confirm(
      edit.boundary === "full_access"
        ? "Allow authorized tools to run on the host?"
        : "Allow configured network access?",
      edit.boundary === "full_access"
        ? "Commands can access files and network resources available to your OS account."
        : "Workspace isolation with configured network access replaces offline isolation.",
    );
  }
  if (
    setup.providers.length > 16 ||
    setup.models.length > 64 ||
    (setup.services?.length ?? 0) > 48
  )
    throw new UserError("Remove an unused profile before adding another.");
}
