import { useId, useState } from "react";
import { Button, TextInput } from "@colossus/ui";
import {
  runtimeFields,
  validateRuntimeFields,
  type RuntimeFields,
} from "../src/runtime-fields.js";
import "./runtime-fields.css";

type FieldId = keyof RuntimeFields;
const pages = {
  runtime: [
    ["agent.maxTurns", "Limit model turns in a single run."],
    [
      "memory.indexEnabled",
      "Build a local search index for saved memories. Turning this off keeps the original records.",
    ],
    [
      "memory.retrievalLimit",
      "Limit the number of relevant memories included in each turn.",
    ],
  ],
  research: [
    [
      "research.maxSources",
      "Limit the sources collected across all queries in one Research run.",
    ],
    [
      "research.maxWorkers",
      "Limit the number of collection jobs for the entire run. Each query counts once per selected source type.",
    ],
  ],
  advanced: [
    [
      "context.autoCompaction",
      "Shorten older history as the model’s input budget fills. The original conversation stays available.",
    ],
    [
      "context.compactAtPercent",
      "Start compaction when the conversation reaches this percentage of the input budget.",
    ],
    ["context.targetPercent", "Aim for this percentage after compaction."],
    [
      "context.preserveRecentMessages",
      "Try to keep this many recent messages unchanged.",
    ],
    [
      "context.modelAssisted",
      "Send older messages to the context summarizer model when available. Turn off to summarize without a model.",
    ],
  ],
  browser: [
    [
      "browser.enabled",
      "Allow browser tools when the runtime has permission to use a verified browser.",
    ],
    [
      "browser.publicWeb",
      "Allow public HTTPS requests within workspace policy. Turn off to restrict requests to the session’s listed origins.",
    ],
    ["browser.maxSessions", "Limit simultaneous browser sessions."],
    ["browser.maxTabs", "Limit the total tabs across all sessions."],
    [
      "browser.maxSnapshotNodes",
      "Limit the number of page elements in a browser snapshot.",
    ],
  ],
  plugins: [
    [
      "plugins.enabled",
      "Use globally active plugins and accepted workspace plugins. Tool permissions still apply.",
    ],
    [
      "plugins.workspaceDiscovery",
      "Look for plugins in .agents/plugins and accepted workspace directories. New sources still require approval.",
    ],
    [
      "plugins.documentation.autoActivate",
      "Ask the agent to read the selected skill before writing developer documentation.",
    ],
    [
      "plugins.documentation.skill",
      "Enter an available skill as plugin/skill. This setting does not install a plugin or grant access.",
    ],
  ],
} satisfies Record<string, [FieldId, string][]>;

export function RuntimeSettings({
  section,
  fields,
  browserDefaults,
  busy,
  onSave,
}: {
  section: keyof typeof pages;
  fields: RuntimeFields;
  browserDefaults?: RuntimeFields | undefined;
  busy: boolean;
  onSave: (fields: RuntimeFields) => void;
}) {
  const formId = useId();
  const [draft, setDraft] = useState(fields);
  const rows = pages[section];
  const changed = rows.some(([id]) => draft[id] !== fields[id]);
  const error = validateRuntimeFields(draft);
  const inherited = (id: FieldId) =>
    (section === "browser" ? browserDefaults?.[id] : undefined) ??
    runtimeFields[id].initial;

  function change(id: FieldId, value: number | boolean | string) {
    const next = { ...draft, [id]: value };
    if (value === inherited(id)) delete next[id];
    setDraft(next);
  }
  function resetPage() {
    const next = { ...draft };
    for (const [id] of rows) delete next[id];
    setDraft(next);
  }

  return (
    <form
      className="runtime-fields"
      aria-label={`${section} settings`}
      noValidate
      onSubmit={(event) => {
        event.preventDefault();
        if (changed && !busy && !error) onSave(draft);
      }}
    >
      {section === "browser" && (
        <p className="section-description">
          Browser limits follow VS Code’s browser settings unless you override
          them here. The bundled agent cannot currently use browser tools.
        </p>
      )}
      {section === "plugins" && (
        <p className="section-description">
          Choose which plugins the runtime can use here. You can save
          documentation preferences, but the bundled agent lacks permission to
          read plugin skills.
        </p>
      )}
      <div className="settings-card">
        {rows.map(([id, help]) => {
          const inputId = `${formId}-${id}`;
          const rule = runtimeFields[id];
          const value = draft[id] ?? inherited(id);
          const control = {
            id: inputId,
            disabled: busy,
            "aria-describedby": `${inputId}-help`,
          };
          return (
            <div key={id} className="setting-row" data-search={id}>
              <div>
                <label htmlFor={inputId}>{rule.label}</label>
                <p id={control["aria-describedby"]}>
                  {help}
                  {"min" in rule && ` (${rule.min}–${rule.max})`}
                </p>
              </div>
              {"min" in rule ? (
                <TextInput
                  {...control}
                  type="number"
                  min={rule.min}
                  max={rule.max}
                  required
                  value={Number.isNaN(value) ? "" : Number(value)}
                  onChange={(event) => change(id, event.target.valueAsNumber)}
                />
              ) : typeof value === "boolean" ? (
                <input
                  {...control}
                  type="checkbox"
                  role="switch"
                  checked={value}
                  onChange={(event) => change(id, event.target.checked)}
                />
              ) : (
                <TextInput
                  {...control}
                  type="text"
                  required
                  maxLength={257}
                  value={value}
                  onChange={(event) => change(id, event.target.value)}
                />
              )}
            </div>
          );
        })}
      </div>
      {error && (
        <p role="alert" className="error">
          {error}
        </p>
      )}
      <div className="runtime-field-actions">
        <Button
          type="submit"
          variant="primary"
          disabled={busy || !changed || !!error}
          aria-label={`Apply ${section === "plugins" ? "plugin" : section} settings`}
        >
          Apply
        </Button>
        <Button disabled={busy || !changed} onClick={() => setDraft(fields)}>
          Discard
        </Button>
        <Button
          variant="tertiary"
          onClick={resetPage}
          disabled={busy || !rows.some(([id]) => draft[id] !== undefined)}
        >
          {section === "browser" ? "Follow VS Code" : "Use defaults"}
        </Button>
      </div>
    </form>
  );
}
