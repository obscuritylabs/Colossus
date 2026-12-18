import assert from "node:assert/strict";
import { test } from "node:test";
import { readFile } from "node:fs/promises";
import { PRESETS } from "../src/catalog.js";
import { parseSettingsAction, type ManagedEdit } from "../src/settings.js";
import {
  applyEdit,
  projectCatalog,
  providerDestination,
} from "../src/managed-edits.js";
import { runtimeConfiguration, type ManagedSetup } from "../src/managed.js";

test("Quick setup covers the shared CLI and Desktop presets with the same protocols and destinations", async () => {
  const source = await readFile(
    "../../crates/colossus-contracts/src/provider_presets.rs",
    "utf8",
  );
  const adapters: Record<string, string> = {
    ChatCompletions: "openai_compatible",
    Responses: "openai_responses",
    AnthropicMessages: "anthropic_messages",
    Codex: "open_ai_codex",
  };
  const found = [
    ...source.matchAll(
      /id: "([^"]+)",\s+label: "([^"]+)",\s+protocol: (\w+),\s+base_url: (?:Some\("([^"]+)"\)|None),/gu,
    ),
  ];
  const shared = PRESETS.filter(
    (item) => item.id !== "echo" && item.id !== "custom-anthropic",
  );
  assert.equal(found.length, shared.length);
  for (const [, id, label, protocol, url] of found) {
    const selected = shared.find((p) => p.id === id)!;
    assert.equal(selected.label, label);
    assert.equal(selected.kind, adapters[protocol!]);
    assert.equal(selected.baseUrl, url ?? "");
  }
});

const setupEdit = {
  action: "setup",
  source: {
    preset: "openai",
    baseUrl: "https://api.openai.com/v1",
    useKey: true,
  },
  model: "large/model:one",
  access: "minimal",
} as const;
const review = { confirm: async () => {}, key: async () => "native-secret-id" };
async function fresh() {
  const setup: ManagedSetup = {
    version: 1,
    workspaceIdentity: "opaque",
    access: "minimal",
    executionBoundary: "workspace_isolated",
    primary: "",
    models: [],
    providers: [],
  };
  await applyEdit(setup, setupEdit, review, {
    id: setupEdit.model,
    context_window_tokens: 1024,
    max_output_tokens: 8000,
  });
  return setup;
}
const action = (edit: unknown) =>
  parseSettingsAction({ type: "editManaged", revision: "revision", edit });
test("managed mutations reject forged secret references, unsafe endpoints, routes and destination changes", async () => {
  assert.ok(action(setupEdit));
  for (const source of [
    { ...setupEdit.source, baseUrl: "https://other.example" },
    { ...setupEdit.source, secret: "secret" },
    ...[
      "https://a@evil.test",
      "http://remote.test",
      "https://localhost/v1?key=abc",
      "https://a.test/#abc",
      "https://a.test/\u202e",
    ].map((baseUrl) => ({ preset: "custom-chat", baseUrl, useKey: true })),
  ])
    assert.equal(action({ ...setupEdit, source }), undefined);
  assert.equal(
    action({ action: "routes", roles: { primary: "x", admin: "x" } }),
    undefined,
  );
  const setup = await fresh();
  const { hasKey, ...provider } = projectCatalog(setup).providers[0]!;
  assert.equal(hasKey, true);
  assert.equal(setup.models[0]!.max_output_tokens, 511);
  const edit = {
    action: "provider",
    provider,
    authentication: "keep",
  } as const;
  assert.equal(
    action({ ...edit, provider: { ...provider, credential_id: "untrusted" } }),
    undefined,
  );
  for (const changed of [
    { baseUrl: "https://other.example" },
    { kind: "openai_compatible" },
  ])
    await assert.rejects(
      applyEdit(
        setup,
        { ...edit, provider: { ...provider, ...changed } },
        review,
      ),
      /new key/u,
    );
  assert.match(
    providerDestination({
      ...setup.providers[0]!,
      base_url: "https://büncher.example/%20",
    }),
    /^OpenAI Responses\nhttps:\/\/xn--/u,
  );
  await assert.rejects(
    applyEdit(setup, { action: "removeModel", profile: setup.primary }, review),
    /Routing/u,
  );
  const { resourceId, ...model } = projectCatalog(setup).models[0]!;
  await applyEdit(
    setup,
    {
      action: "routes",
      roles: { research_worker: setup.primary, primary: setup.primary },
    },
    review,
  );
  await applyEdit(
    setup,
    { action: "model", model: { ...model, resourceId, profile: "renamed" } },
    review,
  );
  assert.deepEqual(runtimeConfiguration(setup).roles, {
    primary: "renamed",
    research_worker: "renamed",
  });
});
test("service adds cannot replace a key and only named tools and adapter-specific endpoints reach startup", async () => {
  const setup = await fresh();
  const add = {
    action: "service",
    resourceId: null,
    authentication: "prompt",
    service: {
      kind: "mcp",
      profile: "team",
      endpoint: "https://example.com/mcp",
      tools: ["docs.find"],
      stateless: false,
    },
  } satisfies ManagedEdit;
  assert.ok(action(add));
  await applyEdit(setup, add, review);
  assert.equal(
    action({ ...add, service: { ...add.service, tools: ["*"] } }),
    undefined,
  );
  await assert.rejects(
    applyEdit(setup, { ...add, authentication: "none" }, review),
    /unique service/u,
  );
  await assert.rejects(
    applyEdit(
      setup,
      {
        ...add,
        resourceId: "team",
        authentication: "keep",
        service: { ...add.service, endpoint: "https://evil.example/mcp" },
      },
      review,
    ),
    /new key/u,
  );
  const search = {
    kind: "serp_api",
    profile: "search",
    endpoint: "https://serpapi.com/search.json",
    agent: true,
    research: false,
  } as const;
  assert.ok(action({ ...add, service: search }));
  assert.equal(
    action({
      ...add,
      service: { ...search, endpoint: "https://example.com/query" },
    }),
    undefined,
  );
  assert.equal(
    action({ ...add, service: search, authentication: "none" }),
    undefined,
  );
  assert.equal(setup.services![0]!.credential_id, "native-secret-id");
  assert.deepEqual(runtimeConfiguration(setup).mcp_servers[0]?.allowed_tools, [
    "docs.find",
  ]);
});
