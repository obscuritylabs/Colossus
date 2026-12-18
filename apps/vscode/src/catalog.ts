// The managed bridge uses snake_case enum spellings distinct from the shared editors.
export interface ProviderDraft {
  resourceId: string | null;
  profile: string;
  label: string;
  kind: string;
  baseUrl: string;
  timeoutMs: number;
}
type Feature = "off" | "auto" | "on";
export interface ModelDraft {
  resourceId: string | null;
  label: string;
  profile: string;
  providerProfile: string;
  model: string;
  contextWindowTokens: number;
  maxOutputTokens: number;
  toolCalls: Feature;
  streaming: Feature;
  imageInputs: Feature;
  serverCompaction: Feature;
  reasoningEffort:
    | "none"
    | "minimal"
    | "low"
    | "medium"
    | "high"
    | "xhigh"
    | "max"
    | "ultra"
    | null;
}
export interface CatalogView {
  providers: (ProviderDraft & { hasKey: boolean })[];
  models: ModelDraft[];
  roles: Record<string, string>;
}

export type CatalogEdit =
  | {
      action: "provider";
      provider: ProviderDraft;
      authentication: "keep" | "prompt" | "none";
    }
  | { action: "model"; model: ModelDraft }
  | { action: "routes"; roles: Record<string, string> }
  | {
      action:
        "removeProvider" | "removeModel" | "credential" | "clearCredential";
      profile: string;
    };

// Credential-free mirrors of colossus_contracts::provider_presets, checked by catalog.test.
// Never assume a provider has a particular model on the operator's account.
function preset(
  id: string,
  label: string,
  baseUrl: string,
  kind = "openai_compatible",
  requiresKey = true,
) {
  return { id, label, baseUrl, kind, requiresKey };
}
export const CODEX_URL = "https://chatgpt.com/backend-api/codex";
export const PRESETS = [
  preset("openai", "OpenAI", "https://api.openai.com/v1", "openai_responses"),
  preset("codex", "Codex / ChatGPT", CODEX_URL, "open_ai_codex", false),
  preset(
    "anthropic",
    "Anthropic",
    "https://api.anthropic.com/v1",
    "anthropic_messages",
  ),
  preset("openrouter", "OpenRouter", "https://openrouter.ai/api/v1"),
  preset("groq", "Groq", "https://api.groq.com/openai/v1"),
  preset("together", "Together AI", "https://api.together.xyz/v1"),
  preset("deepseek", "DeepSeek", "https://api.deepseek.com/v1"),
  preset("mistral", "Mistral", "https://api.mistral.ai/v1"),
  preset(
    "ollama",
    "Ollama",
    "http://localhost:11434/v1",
    "openai_compatible",
    false,
  ),
  preset(
    "lmstudio",
    "LM Studio",
    "http://localhost:1234/v1",
    "openai_compatible",
    false,
  ),
  preset("custom-chat", "Custom Chat Completions", ""),
  preset("custom-responses", "Custom Responses", "", "openai_responses"),
  preset(
    "custom-anthropic",
    "Custom Anthropic Messages",
    "",
    "anthropic_messages",
  ),
  preset("echo", "Offline self-test", "", "echo", false),
] as const;

export const validProfile = (name: unknown): name is string =>
  typeof name === "string" && /^[a-zA-Z0-9._-]{1,64}$/u.test(name);
export const validModel = (name: unknown): name is string =>
  typeof name === "string" && /^[a-zA-Z0-9._:/-]{1,256}$/u.test(name);
export const validLabel = (name: unknown): name is string =>
  typeof name === "string" &&
  name.trim().length > 0 &&
  name.length <= 128 &&
  !/[\p{Cc}\p{Cf}]/u.test(name);
export const record = (value: unknown): value is Record<string, unknown> =>
  !!value && typeof value === "object" && !Array.isArray(value);
export function exact(value: Record<string, unknown>, ...keys: string[]) {
  return (
    Object.keys(value).length === keys.length &&
    keys.every((key) => Object.hasOwn(value, key))
  );
}
export function validEndpoint(endpoint: unknown): endpoint is string {
  if (
    typeof endpoint !== "string" ||
    endpoint.length > 2048 ||
    new TextEncoder().encode(endpoint).length > 2048 ||
    !/^https?:\/\/[^/?#\s@]+(?:\/[^?#\s]*)?$/iu.test(endpoint) ||
    /[\\\p{Cc}\p{Cf}]/u.test(endpoint)
  )
    return false;
  try {
    const url = new URL(endpoint);
    return (
      !url.username &&
      !url.password &&
      (url.protocol === "https:" ||
        (url.protocol === "http:" &&
          (["localhost", "[::1]"].includes(url.hostname) ||
            /^127(?:\.\d+){3}$/u.test(url.hostname))))
    );
  } catch {
    return false;
  }
}

function identity(input: Record<string, unknown>) {
  return (
    validProfile(input.profile) &&
    validLabel(input.label) &&
    (input.resourceId === null || validProfile(input.resourceId))
  );
}
export function isProvider(value: unknown): value is ProviderDraft {
  return (
    record(value) &&
    exact(
      value,
      "resourceId",
      "profile",
      "label",
      "kind",
      "baseUrl",
      "timeoutMs",
    ) &&
    identity(value) &&
    typeof value.timeoutMs === "number" &&
    Number.isSafeInteger(value.timeoutMs) &&
    value.timeoutMs > 0 &&
    value.timeoutMs <= 3600000 &&
    (value.kind === "open_ai_codex"
      ? value.baseUrl === CODEX_URL
      : value.kind === "echo"
        ? value.baseUrl === ""
        : ["openai_responses", "openai_compatible", "anthropic_messages"].some(
            (kind) => kind === value.kind,
          ) && validEndpoint(value.baseUrl))
  );
}
export function isModel(value: unknown): value is ModelDraft {
  return (
    record(value) &&
    exact(
      value,
      "resourceId",
      "label",
      "profile",
      "providerProfile",
      "model",
      "contextWindowTokens",
      "maxOutputTokens",
      "toolCalls",
      "streaming",
      "imageInputs",
      "serverCompaction",
      "reasoningEffort",
    ) &&
    identity(value) &&
    validProfile(value.providerProfile) &&
    validModel(value.model) &&
    [value.contextWindowTokens, value.maxOutputTokens].every(
      (count) =>
        typeof count === "number" &&
        Number.isSafeInteger(count) &&
        count >= 1 &&
        count <= 10000000,
    ) &&
    [
      value.toolCalls,
      value.streaming,
      value.imageInputs,
      value.serverCompaction,
    ].every((mode) => mode === "off" || mode === "auto" || mode === "on") &&
    [
      null,
      "none",
      "minimal",
      "low",
      "medium",
      "high",
      "xhigh",
      "max",
      "ultra",
    ].some((level) => level === value.reasoningEffort)
  );
}
const roles = [
  "primary",
  "risk_evaluator",
  "context_summarizer",
  "subagent_default",
  "research_planner",
  "research_worker",
  "research_synthesizer",
];
export function isCatalogEdit(
  edit: Record<string, unknown>,
): edit is CatalogEdit {
  switch (edit.action) {
    case "provider":
      return (
        exact(edit, "action", "provider", "authentication") &&
        isProvider(edit.provider) &&
        ["keep", "prompt", "none"].some((auth) => auth === edit.authentication)
      );
    case "model":
      return exact(edit, "action", "model") && isModel(edit.model);
    case "routes":
      return (
        exact(edit, "action", "roles") &&
        record(edit.roles) &&
        Object.hasOwn(edit.roles, "primary") &&
        Object.entries(edit.roles).every(
          ([key, profile]) => roles.includes(key) && validProfile(profile),
        )
      );
    case "credential":
    case "clearCredential":
    case "removeProvider":
    case "removeModel":
      return exact(edit, "action", "profile") && validProfile(edit.profile);
    default:
      return false;
  }
}
