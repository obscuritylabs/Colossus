import { UserError } from "./errors.js";

function integer(label: string, initial: number, min: number, max: number) {
  return { label, initial, min, max };
}
function toggle(label: string) {
  return { label, initial: true };
}

// Only ordinary Managed Local fields may cross this boundary. Match the sidecar's
// RuntimeConfig defaults and bounds, including when a workspace omits a value.
export const runtimeFields = {
  "agent.maxTurns": integer("Maximum turns", 500, 1, 500),
  "memory.indexEnabled": toggle("Memory index"),
  "memory.retrievalLimit": integer("Retrieval limit", 6, 1, 100),
  "context.autoCompaction": toggle("Automatic compaction"),
  "context.compactAtPercent": integer("Compact at (%)", 85, 2, 99),
  "context.targetPercent": integer("Compaction target (%)", 45, 1, 98),
  "context.preserveRecentMessages": integer(
    "Preserve recent messages",
    8,
    0,
    1024,
  ),
  "context.modelAssisted": toggle("Model-assisted compaction"),
  "research.maxSources": integer("Maximum sources", 20, 1, 100),
  "research.maxWorkers": integer("Research workers", 4, 1, 16),
  "browser.enabled": toggle("Browser access"),
  "browser.publicWeb": toggle("Load public websites normally"),
  "browser.maxSessions": integer("Maximum browser sessions", 4, 1, 4),
  "browser.maxTabs": integer("Maximum browser tabs", 8, 1, 8),
  "browser.maxSnapshotNodes": integer("Maximum snapshot nodes", 1024, 1, 1024),
  "plugins.enabled": toggle("Agent plugins"),
  "plugins.workspaceDiscovery": toggle("Workspace plugin discovery"),
  "plugins.documentation.autoActivate": toggle(
    "Automatic documentation guidance",
  ),
  "plugins.documentation.skill": {
    label: "Documentation skill",
    initial: "colossus/documentation",
  },
};

export type RuntimeFields = {
  [K in keyof typeof runtimeFields]?: (typeof runtimeFields)[K]["initial"];
};

export function validateRuntimeFields(value: unknown): string | undefined {
  if (!value || typeof value !== "object" || Array.isArray(value))
    return "Invalid runtime settings.";
  const prototype = Object.getPrototypeOf(value);
  if (prototype && Object.getPrototypeOf(prototype) !== null)
    return "Invalid runtime settings.";
  for (const [key, field] of Object.entries(value)) {
    if (!Object.hasOwn(runtimeFields, key)) return "Unknown runtime setting.";
    const rule = runtimeFields[key as keyof RuntimeFields];
    if ("min" in rule) {
      if (!Number.isInteger(field) || field < rule.min || field > rule.max)
        return `${rule.label} must be a whole number from ${rule.min} to ${rule.max}.`;
    } else if (typeof rule.initial === "boolean") {
      if (typeof field !== "boolean") return `${rule.label} must be on or off.`;
    } else if (
      typeof field !== "string" ||
      !/^[a-zA-Z0-9._-]{1,128}\/[a-zA-Z0-9._-]{1,128}$/u.test(field)
    )
      return "Enter a skill as plugin/skill, for example colossus/documentation.";
  }

  const fields = value as RuntimeFields;
  const threshold =
    fields["context.compactAtPercent"] ??
    runtimeFields["context.compactAtPercent"].initial;
  const target =
    fields["context.targetPercent"] ??
    runtimeFields["context.targetPercent"].initial;
  if (target >= threshold)
    return "Compaction target must be lower than Compact at.";
}

export function isRuntimeFields(value: unknown): value is RuntimeFields {
  return validateRuntimeFields(value) === undefined;
}

export function runtimeOverrides(fields: RuntimeFields) {
  const error = validateRuntimeFields(fields);
  if (error) throw new UserError(error);
  return Object.entries(fields).map(([field_id, value]) => ({
    field_id,
    value,
  }));
}
