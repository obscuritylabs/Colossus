import assert from "node:assert/strict";
import { test } from "node:test";
import { parseSettingsAction } from "../src/settings.js";
import {
  DEFAULT_BROWSER_SETTINGS,
  runtimeConfiguration,
  type ManagedSetup,
} from "../src/managed.js";
import {
  isRuntimeFields,
  runtimeOverrides,
  validateRuntimeFields,
  type RuntimeFields,
} from "../src/runtime-fields.js";

test("runtime settings enforce the native limits and reject changes to host-owned fields", () => {
  for (const forged of [
    null,
    [],
    new Date(),
    Object.create({ "agent.maxTurns": 1 }),
    JSON.parse('{"__proto__":{"agent.maxTurns":1}}'),
    { constructor: true },
    { "agent.maxTurns": 0 },
    { "agent.maxTurns": 501 },
    { "memory.indexPath": "private-path" },
    { "memory.indexEnabled": 0 },
    { "memory.retrievalLimit": -1 },
    { "context.modelAssisted": "false" },
    { "context.preserveRecentMessages": 1025 },
    { "research.maxSources": 101 },
    { "research.maxWorkers": 17 },
    { "research.maxWorkers": NaN },
    { "research.maxWorkers": 0 },
    { "browser.enabled": "yes" },
    { "browser.publicWeb": null },
    { "browser.maxSessions": 5 },
    { "browser.maxTabs": 1.5 },
    { "browser.maxSnapshotNodes": Infinity },
    { "sandbox.helperPath": "private-path" },
    { "access.tools.include": ["*"] },
    { "plugins.trustProfiles": {} },
    { "plugins.enabled": 1 },
    { "plugins.workspaceDiscovery": "true" },
    { "plugins.documentation.autoActivate": "yes" },
    { "plugins.documentation.skill": "private-path" },
    { "plugins.documentation.skill": "org/documentation/extra" },
    { "plugins.documentation.skill": "org/" + "a".repeat(129) },
  ]) {
    assert.equal(isRuntimeFields(forged), false);
    assert.equal(
      parseSettingsAction({
        type: "editManaged",
        revision: "current",
        edit: { action: "fields", fields: forged },
      }),
      undefined,
    );
    assert.throws(
      () => runtimeOverrides(forged as RuntimeFields),
      (error: Error) => !error.message.includes("private-path"),
    );
  }
});

test("compaction validates the effective pair, including omitted defaults and manual mode", () => {
  assert.deepEqual(runtimeOverrides({}), []);
  for (const invalid of [
    { "context.targetPercent": 85 },
    { "context.compactAtPercent": 45 },
    {
      "context.autoCompaction": false,
      "context.targetPercent": 50,
      "context.compactAtPercent": 25,
    },
  ]) {
    assert.match(validateRuntimeFields(invalid) ?? "", /lower/);
    assert.equal(isRuntimeFields(invalid), false);
  }
  assert.ok(
    isRuntimeFields({
      "context.compactAtPercent": 2,
      "context.targetPercent": 1,
      "context.preserveRecentMessages": 0,
      "agent.maxTurns": 500,
      "research.maxWorkers": 16,
      "research.maxSources": 100,
    }),
  );
});

test("workspace overrides reach managed startup once while other browser limits follow VS Code", () => {
  const setup: ManagedSetup = {
    version: 1,
    workspaceIdentity: "fixture",
    access: "minimal",
    primary: "echo",
    providers: [
      {
        profile: "echo",
        kind: "echo",
        base_url: null,
        credential_id: null,
        timeout_ms: 5000,
      },
    ],
    models: [
      {
        profile: "echo",
        provider_profile: "echo",
        model: "echo",
        context_window_tokens: 32768,
        max_output_tokens: 4096,
        capabilities: {
          tool_calls: "auto",
          streaming: "auto",
          image_inputs: "auto",
          server_compaction: "auto",
          declared: {},
        },
      },
    ],
    fields: {
      "browser.maxTabs": 2,
      "browser.publicWeb": false,
      "research.maxWorkers": 5,
      "memory.indexEnabled": false,
      "context.preserveRecentMessages": 0,
      "plugins.enabled": false,
      "plugins.workspaceDiscovery": false,
      "plugins.documentation.autoActivate": false,
      "plugins.documentation.skill": "team-writing/documentation",
    },
  };
  const action = {
    type: "editManaged",
    revision: "current",
    edit: { action: "fields", fields: setup.fields },
  };
  assert.deepEqual(parseSettingsAction(action), action);
  const { field_overrides } = runtimeConfiguration(setup, {
    ...DEFAULT_BROWSER_SETTINGS,
    maxSessions: 3,
  });
  const values = Object.fromEntries(
    field_overrides.map(({ field_id, value }) => [field_id, value]),
  );
  assert.equal(field_overrides.length, Object.keys(values).length);
  assert.deepEqual(values, {
    "browser.enabled": true,
    "browser.maxSessions": 3,
    "browser.maxSnapshotNodes": 1024,
    ...setup.fields,
  });
});
