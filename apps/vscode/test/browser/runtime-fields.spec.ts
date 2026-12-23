import { expect, test, type Page } from "@playwright/test";
import { AxeBuilder } from "@axe-core/playwright";
import { DEFAULT_PREFERENCES, type SettingsView } from "../../src/settings.js";
import type { RuntimeFields } from "../../src/runtime-fields.js";

const revision = "de7c04ed-7285-49a3-bdd4-a3850bb54a00";
const baseline: RuntimeFields = {
  "browser.maxTabs": 2,
  "research.maxSources": 32,
};

async function open(page: Page, section: string) {
  await page.addInitScript((section) => {
    const host = window as unknown as {
      acquireVsCodeApi: () => unknown;
      actions: unknown[];
    };
    host.actions = [];
    host.acquireVsCodeApi = () => ({
      postMessage: (message: unknown) => host.actions.push(message),
      getState: () => ({ scope: "workspace", section: section.toLowerCase() }),
      setState() {},
    });
  }, section);
  await page.goto("/settings");
  const view: SettingsView = {
    preferences: {
      ...DEFAULT_PREFERENCES,
      textSize: "large",
      palette: "hacker",
    },
    preferenceError: "",
    workspace: "Managed project",
    connected: true,
    connecting: false,
    busy: false,
    hasSavedConnection: true,
    version: "fixture",
    role: "primary",
    runtimeKind: "managed",
    error: "",
    managed: {
      revision,
      services: [],
      access: "minimal",
      boundary: "workspace_isolated",
      fields: baseline,
      browserDefaults: { "browser.maxSessions": 3, "browser.maxTabs": 5 },
      catalog: {
        providers: [
          {
            label: "Offline",
            resourceId: "echo",
            profile: "echo",
            kind: "echo",
            baseUrl: "",
            timeoutMs: 5000,
            hasKey: false,
          },
        ],
        models: [
          {
            label: "Echo",
            resourceId: "echo",
            model: "echo",
            profile: "echo",
            providerProfile: "echo",
            contextWindowTokens: 32768,
            maxOutputTokens: 4096,
            toolCalls: "auto",
            streaming: "auto",
            imageInputs: "auto",
            serverCompaction: "auto",
            reasoningEffort: null,
          },
        ],
        roles: { primary: "echo" },
      },
    },
  };
  const publish = async (busy: boolean) =>
    page.evaluate(
      (view) => window.postMessage({ type: "settings", view }, "*"),
      { ...view, busy },
    );
  await publish(false);
  await page.getByRole("button", { name: section, exact: true }).click();
  return publish;
}

async function expectSaved(page: Page, fields: RuntimeFields) {
  await expect
    .poll(() =>
      page.evaluate(() =>
        (window as unknown as { actions: unknown[] }).actions.at(-1),
      ),
    )
    .toEqual({
      type: "editManaged",
      revision,
      edit: { action: "fields", fields },
    });
}

test("guided runtime edits enforce native limits and preserve sparse settings during refresh", async ({
  page,
}) => {
  const publish = await open(page, "Research");
  const workers = page.getByRole("spinbutton", { name: "Research workers" });
  const save = page.getByRole("button", { name: "Apply research settings" });
  await expect(workers).toHaveValue("4");
  await expect(page.getByLabel("Maximum sources")).toHaveValue("32");
  await workers.fill("17");
  await expect(save).toBeDisabled();
  await expect(page.getByText(/whole number from 1 to 16/)).toBeVisible();
  await workers.fill("9");
  await publish(true);
  await expect(save).toBeDisabled();
  await expect(workers).toBeDisabled();
  await publish(false);
  await expect(save).toBeEnabled();
  await expect(workers).toHaveValue("9");
  await page.screenshot({
    path: "artifacts/runtime-research.png",
    fullPage: true,
  });
  await workers.press("Enter");
  await expectSaved(page, { ...baseline, "research.maxWorkers": 9 });
});

test("browser settings revert to the VS Code values for this workspace", async ({
  page,
}) => {
  await open(page, "Browser");
  await expect(page.getByLabel("Maximum browser sessions")).toHaveValue("3");
  const tabs = page.getByLabel("Maximum browser tabs");
  await expect(tabs).toHaveValue("2");
  await page.getByRole("button", { name: "Follow VS Code" }).click();
  await expect(tabs).toHaveValue("5");
  await page.screenshot({
    path: "artifacts/runtime-browser.png",
    fullPage: true,
  });
  await page.getByRole("button", { name: "Apply browser settings" }).click();
  await expectSaved(page, { "research.maxSources": 32 });
});

test("context targets must fit even when automatic compaction is off", async ({
  page,
}) => {
  await open(page, "Advanced");
  await page.getByRole("switch", { name: "Automatic compaction" }).uncheck();
  await page.getByLabel("Compact at (%)").fill("40");
  const save = page.getByRole("button", { name: "Apply advanced settings" });
  await expect(save).toBeDisabled();
  await page.getByLabel("Compaction target (%)").fill("25");
  await page.screenshot({
    path: "artifacts/runtime-advanced.png",
    fullPage: true,
  });
  await save.click();
  await expectSaved(page, {
    ...baseline,
    "context.autoCompaction": false,
    "context.compactAtPercent": 40,
    "context.targetPercent": 25,
  });
});

test("workspace fields support compact keyboard navigation, resets and qualified documentation skills", async ({
  page,
}) => {
  await page.setViewportSize({ width: 290, height: 850 });
  await open(page, "Runtime");
  const turns = page.getByLabel("Maximum turns");
  await expect(turns).toHaveValue("500");
  await expect(turns).toHaveAttribute("max", "500");
  await page.screenshot({
    path: "artifacts/runtime-compact.png",
    fullPage: true,
  });
  await turns.fill("15");
  await page.getByRole("button", { name: "Discard", exact: true }).click();
  await expect(turns).toHaveValue("500");
  await page.getByRole("button", { name: "Plugins", exact: true }).click();
  const discovery = page.getByRole("switch", {
    name: "Workspace plugin discovery",
  });
  await expect(discovery).toBeChecked();
  await discovery.uncheck();
  const skill = page.getByRole("textbox", { name: "Documentation skill" });
  const save = page.getByRole("button", { name: "Apply plugin settings" });
  await expect(skill).toHaveValue("colossus/documentation");
  await skill.fill("team");
  await expect(save).toBeDisabled();
  await skill.fill("team/docs");
  await save.focus();
  await page.screenshot({
    path: "artifacts/runtime-plugin.png",
    fullPage: true,
  });
  await save.press("Enter");
  await expectSaved(page, {
    ...baseline,
    "plugins.workspaceDiscovery": false,
    "plugins.documentation.skill": "team/docs",
  });
  expect((await new AxeBuilder({ page }).analyze()).violations).toEqual([]);
  expect(
    await page.evaluate(
      () => document.documentElement.scrollWidth <= innerWidth,
    ),
  ).toBe(true);
});
