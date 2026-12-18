import { expect, test, type Page } from "@playwright/test";
import { AxeBuilder } from "@axe-core/playwright";
import type {
  CatalogEdit,
  CatalogView,
  ModelDraft,
} from "../../src/catalog.js";
import {
  DEFAULT_PREFERENCES,
  type SettingsAction,
  type SettingsView,
} from "../../src/settings.js";

const model: ModelDraft = {
  resourceId: "everyday",
  profile: "everyday",
  label: "Everyday",
  model: "general-model",
  providerProfile: "team",
  contextWindowTokens: 32_768,
  maxOutputTokens: 4_096,
  toolCalls: "auto",
  streaming: "auto",
  imageInputs: "auto",
  serverCompaction: "auto",
  reasoningEffort: null,
};
const catalog: CatalogView = {
  providers: [
    {
      resourceId: "team",
      profile: "team",
      label: "Team",
      kind: "openai_responses",
      baseUrl: "https://team.example/v1",
      hasKey: true,
      timeoutMs: 300_000,
    },
    {
      resourceId: "test",
      profile: "test",
      label: "Local",
      kind: "openai_compatible",
      baseUrl: "http://localhost:11434/v1",
      hasKey: false,
      timeoutMs: 60_000,
    },
  ],
  models: [
    model,
    {
      ...model,
      profile: "small",
      resourceId: "small",
      label: "Fast",
      model: "small-model",
      providerProfile: "test",
    },
  ],
  roles: { primary: "everyday" },
};

type Host = { actions: SettingsAction[]; acquireVsCodeApi: () => unknown };
function view(catalog: CatalogView) {
  return {
    preferences: { ...DEFAULT_PREFERENCES, textSize: "large" },
    preferenceError: "",
    workspace: "Colossus",
    connected: true,
    connecting: false,
    busy: false,
    hasSavedConnection: true,
    version: "fixture",
    role: "primary",
    error: "",
    runtimeKind: "managed",
    managed: {
      catalog,
      revision: "fixture-revision",
      access: "minimal",
      boundary: "workspace_isolated",
      fields: {},
      browserDefaults: {},
      services: [],
    },
  } satisfies SettingsView;
}

async function publish(page: Page, settings: SettingsView) {
  await page.evaluate(
    (view) => window.postMessage({ type: "settings", view }, "*"),
    settings,
  );
}

async function open(
  page: Page,
  section: string,
  initial = catalog,
  editor = true,
) {
  await page.addInitScript((section) => {
    const host = window as unknown as Host;
    host.actions = [];
    host.acquireVsCodeApi = () => ({
      getState: () => ({ scope: "workspace", section }),
      setState() {},
      postMessage: (action: SettingsAction) => host.actions.push(action),
    });
  }, section);
  await page.goto("/settings");
  await publish(page, view(initial));
  await page
    .getByRole("navigation", { name: "Settings sections" })
    .getByRole("button", {
      name: new RegExp(
        "^" + (section === "setup" ? "Quick setup" : section) + "$",
        "i",
      ),
    })
    .click();
  if (editor)
    await expect(page.locator(".vscode-catalog:visible")).toHaveCount(1);
  await expect(page.locator("html")).toHaveAttribute("data-text-size", "large");
}

async function edits(page: Page) {
  return page.evaluate(() =>
    (window as unknown as Host).actions.filter(
      (action) => action.type === "editManaged",
    ),
  );
}
function edit(edit: CatalogEdit) {
  return { type: "editManaged", revision: "fixture-revision", edit };
}
async function choose(page: Page, field: string | RegExp, option: string) {
  await page.getByRole("combobox", { name: field, exact: true }).click();
  await page.getByRole("option", { name: option, exact: true }).click();
  // The shared menu restores its trigger on the next animation frame.
  await expect(
    page.getByRole("combobox", { name: field, exact: true }),
  ).toBeFocused();
}

async function fits(page: Page) {
  const overflow = await page
    .locator(
      ".settings-main:visible, .vscode-catalog:visible, .vscode-catalog form:visible",
    )
    .evaluateAll((elements) =>
      elements
        .filter((element) => element.scrollWidth > element.clientWidth + 1)
        .map((element) => element.className),
    );
  expect(overflow).toEqual([]);
  // Opening long editors must only scroll the content below the settings header.
  await expect(page.locator(".managed-settings-header")).toBeInViewport({
    ratio: 1,
  });
}

test("global catalog changes stay global and workspace adoption is a distinct action", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1120, height: 840 });
  const empty = { models: [], providers: [], roles: {} };
  await open(page, "setup", empty, false);
  const settings = {
    ...view(empty),
    library: { ...view(empty).managed, revision: "library-1" },
  };
  await publish(page, settings);
  await page.getByRole("button", { name: "Set up a reusable model" }).click();
  await expect(page.getByLabel("Enable development tools")).toHaveCount(0);
  await page.getByLabel("Model ID", { exact: true }).fill("example");
  await page.getByRole("button", { name: "Save global setup" }).click();
  expect((await edits(page))[0]?.revision).toBe("library-1");
  await publish(page, {
    ...settings,
    library: { ...view(catalog).managed, revision: "library-2" },
  });
  await page
    .getByRole("navigation", { name: "Settings sections" })
    .getByRole("button", { name: "Providers", exact: true })
    .click();
  await expect(page.getByRole("button", { name: "Edit Team" })).toBeVisible();
  await page.screenshot({ path: "artifacts/global-providers.png" });
  await expect(
    page.getByRole("button", { name: "Sandbox", exact: true }),
  ).toHaveCount(0);
  const search = page.getByRole("searchbox", { name: "Search settings" });
  await search.fill("access");
  await expect(page.locator('[data-section="access"]')).toBeHidden();
  await expect(page.locator('[data-section="sandbox"]')).toHaveCount(0);
  await search.fill("reselect");
  await expect(page.locator('[data-section="connections"]')).toBeHidden();
  await search.clear();
  await page
    .getByRole("button", { name: "Use global settings and start" })
    .click();
  expect((await edits(page)).at(-1)).toEqual({
    type: "editManaged",
    revision: "fixture-revision",
    edit: { action: "useDefaults", libraryRevision: "library-2" },
  });
});

test("first-run setup uses the native model catalog, supports manual entry and never asks the webview for a key", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1140, height: 910 });
  await open(page, "setup", { models: [], providers: [], roles: {} }, false);
  await expect(
    page.getByRole("button", { name: "Save and start" }),
  ).toBeDisabled();
  await page.screenshot({ path: "artifacts/quick-setup.png" });
  await choose(page, "Provider", "Anthropic");
  await page.getByRole("button", { name: "Load models" }).press("Enter");
  const request = await page.evaluate(() =>
    (window as unknown as Host).actions.find(
      (a) => a.type === "discoverModels",
    ),
  );
  expect(request?.source).toEqual({
    preset: "anthropic",
    baseUrl: "https://api.anthropic.com/v1",
    useKey: true,
  });
  await page.evaluate(
    (requestId) =>
      window.postMessage(
        {
          type: "catalogModels",
          requestId,
          models: [
            {
              id: "fast-fixture",
              display_name: "Fast",
              context_window_tokens: 32768,
            },
          ],
        },
        "*",
      ),
    request?.requestId,
  );
  await page.getByRole("button", { name: /Fast fast-fixture/ }).press("Enter");
  await expect(page.getByLabel("Model ID", { exact: true })).toHaveValue(
    "fast-fixture",
  );
  await page.setViewportSize({ width: 320, height: 740 });
  await page.screenshot({ path: "artifacts/quick-compact.png" });
  const overflow = await page
    .locator(
      ".settings-main:visible,.managed-form:visible,.managed-form form:visible",
    )
    .evaluateAll((nodes) =>
      nodes
        .filter((n) => n.scrollWidth > n.clientWidth + 1)
        .map((n) => n.className),
    );
  expect(overflow).toEqual([]);
  await expect(page.locator('input[type="password"]')).toHaveCount(0);
  await page.getByLabel("Model ID", { exact: true }).fill("manual-model");
  await page.getByRole("button", { name: "Save and start" }).press("Enter");
  expect(await edits(page)).toEqual([
    {
      type: "editManaged",
      revision: "fixture-revision",
      edit: {
        action: "setup",
        source: request?.source,
        model: "manual-model",
        access: "minimal",
      },
    },
  ]);
  await choose(page, "Provider", "Offline self-test");
  await page
    .getByRole("button", { name: "Start offline self-test" })
    .press("Enter");
  expect((await edits(page)).at(-1)?.edit).toEqual({
    action: "setup",
    source: { preset: "echo", baseUrl: "", useKey: false },
    model: "echo",
    access: "minimal",
  });
});

test("service setup scopes MCP tools and sends only a password prompt request", async ({
  page,
}) => {
  await page.setViewportSize({ width: 410, height: 780 });
  await open(page, "mcp", catalog, false);
  await page.getByRole("button", { name: "Add server" }).click();
  await page.getByLabel("Profile ID").fill("docs");
  await page.getByLabel("Endpoint URL").fill("https://docs.example/mcp");
  await page.getByLabel(/Allowed tools/).fill("*");
  const submit = page.getByRole("button", { name: "Review and save" });
  await expect(submit).toBeDisabled();
  await page.getByLabel(/Allowed tools/).fill("find, read");
  await page.getByLabel("Use a bearer token").check();
  await page.screenshot({ path: "artifacts/mcp-compact.png" });
  await submit.click();
  expect((await edits(page)).at(-1)?.edit).toEqual({
    action: "service",
    resourceId: null,
    authentication: "prompt",
    service: {
      kind: "mcp",
      profile: "docs",
      endpoint: "https://docs.example/mcp",
      stateless: false,
      tools: ["find", "read"],
    },
  });
});

test("provider presets fill the connection and an endpoint change never offers the stored key", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1120, height: 850 });
  await open(page, "providers");
  const existing = page.getByRole("button", { name: "Edit Team" });
  await existing.press("Enter");
  const form = page.getByRole("form");
  await expect(form.getByLabel(/Display label/)).toBeFocused();
  await expect(form.getByLabel(/Profile ID/)).toBeDisabled();
  const key = form.getByRole("combobox", { name: "Provider API key" });
  await expect(key).toHaveText("Keep saved key");
  await form.getByLabel(/Endpoint URL/).fill("http://public.example/v1");
  await key.press("Enter");
  await expect(
    page.getByRole("option", { name: "Keep saved key" }),
  ).toHaveCount(0);
  await key.press("Escape");
  await form.getByRole("button", { name: "Save changes" }).click();
  await expect(page.getByRole("alert")).toContainText("loopback");
  expect(await edits(page)).toEqual([]);
  await form.getByLabel(/Endpoint URL/).fill("https://other.example/v1");
  await form.getByRole("button", { name: "Save changes" }).click();
  expect(await edits(page)).toEqual([
    edit({
      action: "provider",
      authentication: "prompt",
      provider: {
        resourceId: "team",
        profile: "team",
        label: "Team",
        kind: "openai_responses",
        baseUrl: "https://other.example/v1",
        timeoutMs: 300_000,
      },
    }),
  ]);
  await form.getByRole("button", { name: "Cancel" }).click();
  await expect(existing).toBeFocused();
  await page.getByRole("button", { name: "Add provider" }).click();
  await choose(page, "Provider", "Anthropic");
  await expect(form.getByLabel(/Endpoint URL/)).toHaveValue(
    "https://api.anthropic.com/v1",
  );
  await expect(key).toHaveText("Enter a new key on save");
  await choose(page, "Provider", "Codex / ChatGPT");
  await expect(form.getByLabel(/Endpoint URL/)).toBeDisabled();
  await expect(key).toHaveCount(0);
  await form.getByRole("button", { name: "Add provider" }).click();
  expect(await edits(page)).toContainEqual(
    edit({
      action: "provider",
      authentication: "none",
      provider: {
        resourceId: null,
        label: "Codex / ChatGPT",
        profile: "codex",
        kind: "open_ai_codex",
        baseUrl: "https://chatgpt.com/backend-api/codex",
        timeoutMs: 300_000,
      },
    }),
  );
  await expect(page.locator("input[type=password]")).toHaveCount(0);
  await page.screenshot({ path: "artifacts/catalog-provider.png" });
  await page.setViewportSize({ width: 260, height: 850 });
  await fits(page);
});

test("model setup derives a profile, protects assigned rows and validates token limits", async ({
  page,
}) => {
  await open(page, "models");
  await expect(
    page.getByRole("button", { name: "More actions for Everyday" }),
  ).toHaveCount(0);
  await page
    .getByRole("button", { name: "More actions for Fast" })
    .press("ArrowDown");
  await page.getByRole("menuitem", { name: "Delete Fast" }).press("Enter");
  expect(await edits(page)).toEqual([
    edit({ action: "removeModel", profile: "small" }),
  ]);
  await page.getByRole("button", { name: "Add model" }).click();
  const form = page.getByRole("form");
  await form.getByLabel(/Model identifier/).fill("vendor/new-model");
  await expect(form.getByLabel(/Profile ID/)).toHaveValue("vendor-new-model");
  const max = form.getByLabel(/Maximum output/);
  await max.fill("30000");
  await form.getByRole("button", { name: "Add model" }).press("Enter");
  await expect(page.getByRole("alert")).toContainText("safety margin");
  expect(await edits(page)).toHaveLength(1);
  await max.fill("2048");
  await form.getByRole("slider", { name: "Tool calls" }).press("End");
  await choose(page, /Reasoning effort/, "high");
  await form.getByRole("button", { name: "Add model" }).press("Enter");
  expect(await edits(page)).toContainEqual(
    edit({
      action: "model",
      model: {
        ...model,
        resourceId: null,
        label: "vendor/new-model",
        profile: "vendor-new-model",
        model: "vendor/new-model",
        maxOutputTokens: 2048,
        reasoningEffort: "high",
        toolCalls: "on",
      },
    }),
  );
  await page.setViewportSize({ width: 260, height: 900 });
  await fits(page);
  await page.screenshot({ path: "artifacts/catalog-model-compact.png" });
  await publish(page, { ...view(catalog), busy: true });
  await expect(form.getByRole("button", { name: "Add model" })).toBeDisabled();
  await expect(form.getByLabel(/Model identifier/)).toHaveValue(
    "vendor/new-model",
  );
  await publish(page, {
    ...view(catalog),
    managed: { ...view(catalog).managed, revision: "new-revision" },
  });
  await expect(form).toHaveCount(0);
});

test("an alternate model can become primary and unused providers can be removed", async ({
  page,
}) => {
  await open(page, "models");
  await page.getByRole("button", { name: "Details for Fast" }).press("Enter");
  await page.getByRole("button", { name: "Make primary" }).press("Enter");
  expect(await edits(page)).toEqual([
    edit({ action: "routes", roles: { primary: "small" } }),
  ]);
  await publish(page, view({ ...catalog, models: [model] }));
  await page
    .getByRole("navigation", { name: "Settings sections" })
    .getByRole("button", { name: "Providers", exact: true })
    .click();
  await expect(
    page.getByRole("button", { name: "More actions for Team" }),
  ).toHaveCount(0);
  await page
    .getByRole("button", { name: "More actions for Local" })
    .press("ArrowDown");
  await page.getByRole("menuitem", { name: "Delete Local" }).press("Enter");
  expect(await edits(page)).toContainEqual(
    edit({ action: "removeProvider", profile: "test" }),
  );
});

test("provider credential actions request native entry and deletion using only the profile", async ({
  page,
}) => {
  await open(page, "credentials");
  await page
    .getByRole("button", { name: "Replace Team API key" })
    .press("Enter");
  await page
    .getByRole("button", { name: "More actions for Team API key" })
    .click();
  await page.getByRole("menuitem", { name: "Delete Team API key" }).click();
  await page.getByRole("button", { name: "Set API key" }).click();
  await expect(
    page.getByRole("combobox", { name: "Provider for API key" }),
  ).toHaveText("Local · test");
  await expect(page.locator("input[type=password]")).toHaveCount(0);
  await page.getByRole("button", { name: "Enter API key" }).click();
  expect(await edits(page)).toEqual([
    edit({ action: "credential", profile: "team" }),
    edit({ action: "clearCredential", profile: "team" }),
    edit({ action: "credential", profile: "test" }),
  ]);
  await fits(page);
});

test("role routing and its inspector share a draft until Save, including keyboard changes", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1190, height: 890 });
  await open(page, "routing");
  const save = page.getByRole("button", { name: "Save routing" });
  await expect(save).toBeDisabled();
  const primary = page.getByRole("combobox", { name: "Primary model" });
  await primary.press("ArrowDown");
  await primary.press("Enter");
  await expect(primary).toHaveText("Fast · small-model");
  await page.getByRole("button", { name: "Reset", exact: true }).click();
  await expect(primary).toHaveText("Everyday · general-model");
  await choose(page, "Research worker model", "Fast · small-model");
  await page.getByText("Routing map", { exact: true }).click();
  await choose(page, "Inspect role", "Research worker");
  await expect(
    page.getByRole("combobox", { name: "Research worker assignment" }),
  ).toHaveText("Fast · small-model");
  expect(await edits(page)).toEqual([]);
  await save.press("Enter");
  expect(await edits(page)).toEqual([
    edit({
      action: "routes",
      roles: { primary: "everyday", research_worker: "small" },
    }),
  ]);
  await page.screenshot({ path: "artifacts/catalog-routing.png" });
  await page.setViewportSize({ width: 320, height: 860 });
  await fits(page);
});

test("offline self-test points to real setup and the catalog stays usable at large text", async ({
  page,
}) => {
  const offline = {
    ...catalog,
    providers: [
      {
        ...catalog.providers[0]!,
        kind: "echo",
        hasKey: false,
        baseUrl: "",
        label: "Offline",
      },
    ],
    models: [model],
  };
  await open(page, "providers", offline);
  await expect(
    page.getByRole("button", { name: "Set up a provider" }),
  ).toBeVisible();
  await expect(
    page.getByRole("button", { name: "Offline is read-only" }),
  ).toBeDisabled();
  await page
    .getByRole("button", { name: "Details for Offline" })
    .press("Enter");
  await expect(
    page.getByText("Offline self-test", { exact: true }).last(),
  ).toBeVisible();
  for (const palette of [
    "editor",
    "hacker",
    "black",
    "colossus",
    "limewire",
  ] as const) {
    const settings = view(offline);
    await publish(page, {
      ...settings,
      preferences: { ...settings.preferences, palette },
    });
    await expect(page.locator("html")).toHaveAttribute(
      "data-palette",
      palette === "editor" ? "neutral" : palette,
    );
    await page.setViewportSize({ width: 260, height: 910 });
    await fits(page);
  }
  await page.evaluate(() => {
    document.body.className = "vscode-light";
  });
  await expect(page.locator("html")).toHaveAttribute("data-theme", "light");
  expect((await new AxeBuilder({ page }).analyze()).violations).toEqual([]);
  await page.screenshot({ path: "artifacts/catalog-offline-light.png" });
  await page.getByRole("button", { name: "Set up a provider" }).press("Enter");
  await expect(
    page.getByRole("heading", { name: "Quick setup" }),
  ).toBeVisible();
  expect(await edits(page)).toEqual([]);
});

test("only the currently selected provider can populate model identity and limits", async ({
  page,
}) => {
  await open(page, "models");
  await page.getByRole("button", { name: "Add model" }).click();
  const form = page.getByRole("form");
  const load = async () => {
    await form.getByRole("button", { name: "Load models" }).click();
    const request = await page.evaluate(() =>
      (window as unknown as Host).actions.at(-1),
    );
    if (request?.type !== "discoverModels")
      throw new Error("Expected an authenticated catalog request");
    return request;
  };
  const first = await load();
  expect(first.source).toEqual({ profile: "team" });
  await choose(page, /Provider profile/, "Local");
  const next = await load();
  expect(next.source).toEqual({ profile: "test" });
  expect(first.requestId).not.toEqual(next.requestId);
  const send = (requestId: string, id: string) =>
    page.evaluate(
      ({ requestId, id }) =>
        window.postMessage(
          {
            type: "catalogModels",
            requestId,
            models: [
              { id: "alternate", display_name: "Friendly title" },
              { id, context_window_tokens: 16384, max_output_tokens: 12288 },
            ],
          },
          "*",
        ),
      { requestId, id },
    );
  await send(first.requestId, "stale");
  const id = "new-".padEnd(180, "y");
  await send(next.requestId, id);
  const cards = form.locator(".provider-model-card");
  await cards.filter({ hasText: "Friendly title" }).click();
  await expect(form.getByLabel(/Display label/)).toHaveValue("Friendly title");
  await cards.filter({ hasText: id }).click();
  await expect(form.getByLabel(/Model identifier/)).toHaveValue(id);
  await expect(form.getByLabel(/Display label/)).toHaveValue(id.slice(0, 128));
  await expect(form.getByLabel(/Context window/)).toHaveValue("16384");
  await expect(form.getByLabel(/Maximum output/)).toHaveValue("8192");
  await expect(form.getByText("stale", { exact: true })).toHaveCount(0);
  await form.getByRole("button", { name: "Add model" }).click();
  expect(await edits(page)).toContainEqual(
    edit({
      action: "model",
      model: {
        ...model,
        resourceId: null,
        label: id.slice(0, 128),
        model: id,
        profile: id.slice(0, 60),
        providerProfile: "test",
        contextWindowTokens: 16384,
        maxOutputTokens: 8192,
      },
    }),
  );
});

test("Quick setup and Global Certificates request native imports and removal without passing keys or paths", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1100, height: 800 });
  const empty = { models: [], providers: [], roles: {} };
  await open(page, "setup", empty, false);
  const settings = {
    ...view(empty),
    library: { ...view(empty).managed, revision: "global-cert-1" },
  };
  await publish(page, settings);
  const button = (name: string) =>
    page.getByRole("button", { name, exact: true });
  await page
    .getByText("Manage global certificates for private services")
    .click();
  await button("Import PEM").focus();
  await page.keyboard.press("Enter");
  const actions = () =>
    page.evaluate(() =>
      (window as unknown as Host).actions.filter(
        (a) => a.type === "certificates",
      ),
    );
  expect(await actions()).toEqual([
    { type: "certificates", action: "importCA", revision: "global-cert-1" },
  ]);
  await page.getByRole("button", { name: /^Global/u }).click();
  await button("Certificates").click();
  await expect(
    page.getByRole("heading", { name: "Certificates" }),
  ).toBeVisible();
  await button("Import PEM pair").click();
  await expect(
    page.locator('input[type="file"], input[type="password"]'),
  ).toHaveCount(0);
  const active = {
    ...settings,
    library: {
      ...settings.library,
      revision: "global-cert-2",
      certificates: {
        ca: {
          fingerprint: "a48b760e".repeat(8),
          count: 3,
          expires: "2029-12-31",
        },
        client: {
          fingerprint: "9a45a032".repeat(8),
          count: 1,
          expires: "2028-02-02",
        },
      },
    },
  };
  await publish(page, active);
  await expect(page.getByText(/3 imported/u)).toBeVisible();
  await expect(page.getByText(/2028-02-02/u)).toBeVisible();
  await expect(
    page.getByText(active.library.certificates.ca.fingerprint),
  ).toBeVisible();
  await fits(page);
  await page.screenshot({ path: "artifacts/certificates.png" });
  await button("Replace PEM").click();
  await button("Replace PEM pair").click();
  await button("Remove identity").click();
  await button("Remove bundle").click();
  expect(await actions()).toEqual([
    { type: "certificates", revision: "global-cert-1", action: "importCA" },
    { type: "certificates", revision: "global-cert-1", action: "importClient" },
    ...["importCA", "importClient", "removeClient", "removeCA"].map(
      (action) => ({ type: "certificates", revision: "global-cert-2", action }),
    ),
  ]);
  await publish(page, { ...active, busy: true });
  await expect(button("Remove identity")).toBeDisabled();
  await publish(page, active);
  await page.setViewportSize({ width: 360, height: 860 });
  await page.evaluate(() => {
    document.body.className = "vscode-light";
  });
  await fits(page);
  await page.screenshot({ path: "artifacts/certificates-compact.png" });
  const search = page.getByRole("searchbox", { name: "Search settings" });
  await search.fill("mTLS");
  await expect(button("Remove identity")).toBeVisible();
  await expect(button("Remove bundle")).toBeHidden();
  await publish(page, {
    ...active,
    library: {
      ...active.library,
      revision: "global-cert-3",
      certificates: { unavailable: ["client"] },
    },
  });
  await expect(
    page.getByRole("alert").filter({ hasText: "saved reference" }),
  ).toBeVisible();
  await button("Reset identity").click();
  expect((await actions()).at(-1)).toEqual({
    type: "certificates",
    revision: "global-cert-3",
    action: "removeClient",
  });
  await fits(page);
});
