import { expect, test, type Page } from "@playwright/test";
import { AxeBuilder } from "@axe-core/playwright";
import { DEFAULT_PREFERENCES, type SettingsView } from "../../src/settings.js";

async function choose(page: Page, label: string, option: string) {
  await page.getByRole("combobox", { name: label, exact: true }).click();
  await page.getByRole("option", { name: option, exact: true }).click();
}

test("Managed Local browser settings open host configuration and explain restart", async ({
  page,
}) => {
  await page.addInitScript(() => {
    const host = window as any;
    host.actions = [];
    host.acquireVsCodeApi = () => ({
      postMessage: (action: unknown) => host.actions.push(action),
      getState: () => undefined,
      setState: () => undefined,
    });
  });
  await page.goto("/settings");
  await page.evaluate(
    (preferences) =>
      window.postMessage(
        {
          type: "settings",
          view: {
            preferences,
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
          },
        },
        "*",
      ),
    DEFAULT_PREFERENCES,
  );
  await page.getByRole("button", { name: "Workspace", exact: true }).click();
  await page.getByRole("button", { name: "Runtime", exact: true }).click();
  await expect(
    page.getByText(/Disconnect and start Managed Local again/),
  ).toBeVisible();
  const settings = page.getByRole("button", {
    name: "Browser settings",
    exact: true,
  });
  await settings.focus();
  await page.keyboard.press("Enter");
  await expect
    .poll(() => page.evaluate(() => (window as any).actions))
    .toContainEqual({ type: "openBrowserSettings" });
  expect((await new AxeBuilder({ page }).analyze()).violations).toEqual([]);
  expect(
    await page.evaluate(
      () => document.documentElement.scrollWidth <= window.innerWidth,
    ),
  ).toBe(true);
  await page.screenshot({
    path: "artifacts/browser-settings.png",
    fullPage: true,
  });
});

test("desktop-style settings navigate, search and request validated host changes", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1100, height: 800 });
  await page.addInitScript(() => {
    const host = window as unknown as {
      acquireVsCodeApi: () => unknown;
      actions: unknown[];
    };
    host.actions = [];
    host.acquireVsCodeApi = () => ({
      postMessage: (action: unknown) => host.actions.push(action),
      getState: () => undefined,
      setState: () => undefined,
    });
  });
  await page.goto("/settings");
  const view: SettingsView = {
    editor: { autoRefresh: true, detectWorktrees: true, version: "0.2.1" },
    preferences: DEFAULT_PREFERENCES,
    preferenceError: "",
    workspace: "Colossus",
    connected: true,
    connecting: false,
    busy: false,
    hasSavedConnection: true,
    version: "0.11.7",
    role: "primary",
    error: "",
  };
  await page.evaluate(
    (view) => window.postMessage({ type: "settings", view }, "*"),
    view,
  );
  await expect(page.locator("html")).toHaveAttribute("data-palette", "neutral");
  await page
    .getByRole("button", { name: "Change VS Code theme", exact: true })
    .click();
  await expect
    .poll(() =>
      page.evaluate(
        () => (window as unknown as { actions: unknown[] }).actions,
      ),
    )
    .toContainEqual({ type: "openThemeSettings" });
  for (const [pageName, setting, action] of [
    ["Worktrees", "Detect Git worktrees", "worktrees"],
    ["Git", "Automatic refresh", "gitRefresh"],
    ["Terminal", "Default profile", "terminalProfile"],
    ["Dictation", "Speech language", "speechLanguage"],
    ["Updates & diagnostics", "Connection diagnostics", "diagnostics"],
  ] as const) {
    await page.getByRole("button", { name: pageName, exact: true }).click();
    await page
      .getByRole("button", { name: "Open " + setting, exact: true })
      .press("Enter");
    await expect
      .poll(() =>
        page.evaluate(() =>
          (window as unknown as { actions: unknown[] }).actions.at(-1),
        ),
      )
      .toEqual({ type: "openEditorSetting", name: action });
  }
  await page.getByRole("button", { name: "Appearance", exact: true }).click();
  await choose(page, "Surface palette", "Colossus blue");
  await expect(page.locator("html")).toHaveAttribute(
    "data-palette",
    "colossus",
  );
  await expect
    .poll(() =>
      page.evaluate(
        () => (window as unknown as { actions: unknown[] }).actions,
      ),
    )
    .toContainEqual({
      type: "setPreference",
      name: "palette",
      value: "colossus",
    });
  await choose(page, "Surface palette", "Hacker (TUI)");
  await expect(page.locator("html")).toHaveAttribute("data-palette", "hacker");
  await expect
    .poll(() =>
      page
        .locator("html")
        .evaluate((root) =>
          getComputedStyle(root).getPropertyValue("--blue").trim(),
        ),
    )
    .toBe("#00ff66");
  await expect
    .poll(() =>
      page.evaluate(
        () => (window as unknown as { actions: unknown[] }).actions,
      ),
    )
    .toContainEqual({
      type: "setPreference",
      name: "palette",
      value: "hacker",
    });
  expect((await new AxeBuilder({ page }).analyze()).violations).toEqual([]);
  await page.screenshot({ path: "artifacts/settings-hacker.png" });
  await choose(page, "Surface palette", "Editor (Dark+)");
  await expect(page.locator("html")).toHaveAttribute("data-palette", "neutral");
  await page.getByRole("button", { name: "Defaults", exact: true }).click();
  await choose(page, "Send shortcut", "Enter");
  await expect
    .poll(() =>
      page.evaluate(
        () => (window as unknown as { actions: unknown[] }).actions,
      ),
    )
    .toContainEqual({
      type: "setPreference",
      name: "sendShortcut",
      value: "enter",
    });
  await choose(page, "Default run mode", "Execute");
  await expect
    .poll(() =>
      page.evaluate(
        () => (window as unknown as { actions: unknown[] }).actions,
      ),
    )
    .toContainEqual({
      type: "setPreference",
      name: "defaultMode",
      value: "execute",
    });
  await choose(page, "Default run mode", "Research");
  await expect
    .poll(() =>
      page.evaluate(
        () => (window as unknown as { actions: unknown[] }).actions,
      ),
    )
    .toContainEqual({
      type: "setPreference",
      name: "defaultMode",
      value: "research",
    });
  await page.getByRole("button", { name: "Workspace", exact: true }).click();
  await page
    .getByRole("button", { name: "Credential location", exact: true })
    .click();
  await expect
    .poll(() =>
      page.evaluate(
        () => (window as unknown as { actions: unknown[] }).actions,
      ),
    )
    .toContainEqual({ type: "configureCredential" });
  await expect(
    page.getByRole("button", { name: "Disconnect", exact: true }),
  ).toBeEnabled();
  await page.getByRole("button", { name: "Show diagnostics" }).click();
  await expect
    .poll(() =>
      page.evaluate(
        () => (window as unknown as { actions: unknown[] }).actions,
      ),
    )
    .toContainEqual({ type: "showConnectionLog" });
  await page.getByRole("button", { name: "Runtime", exact: true }).click();
  await expect(page.getByText("0.11.7", { exact: true })).toBeVisible();
  await expect(page.getByText("primary", { exact: true })).toBeVisible();
  await page
    .getByRole("searchbox", { name: "Search settings" })
    .fill("send shortcut");
  await expect(page.getByLabel("Send shortcut", { exact: true })).toBeVisible();
  await page.getByRole("searchbox").fill("no match xyz");
  await expect(page.getByText("No matching settings.")).toBeVisible();
  await page.getByRole("searchbox").fill("");
  await page.getByRole("button", { name: "Global", exact: true }).click();
  await page.getByRole("switch", { name: "Show tool activity" }).uncheck();
  await expect
    .poll(() =>
      page.evaluate(
        () => (window as unknown as { actions: unknown[] }).actions,
      ),
    )
    .toContainEqual({
      type: "setPreference",
      name: "showToolActivity",
      value: false,
    });
  expect((await new AxeBuilder({ page }).analyze()).violations).toEqual([]);
  await page.screenshot({ path: "artifacts/settings-appearance.png" });
  await page.getByRole("button", { name: "Defaults", exact: true }).click();
  await page.screenshot({ path: "artifacts/settings-defaults.png" });
  await page.setViewportSize({ width: 360, height: 850 });
  expect(
    await page.evaluate(
      () => document.documentElement.scrollWidth <= window.innerWidth,
    ),
  ).toBe(true);
  expect((await new AxeBuilder({ page }).analyze()).violations).toEqual([]);
  await page.getByRole("button", { name: "Workspace", exact: true }).click();
  await page.evaluate(
    (view) =>
      window.postMessage(
        { type: "settings", view: { ...view, busy: true } },
        "*",
      ),
    view,
  );
  await expect(
    page.getByRole("button", { name: "Disconnect", exact: true }),
  ).toBeDisabled();
  await expect(
    page.getByRole("button", { name: "Forget connection" }),
  ).toBeDisabled();
  await page.evaluate(
    (view) =>
      window.postMessage(
        {
          type: "settings",
          view: { ...view, busy: true, reconnectable: true },
        },
        "*",
      ),
    view,
  );
  const reconnect = page.getByRole("button", {
    name: "Reconnect worker",
    exact: true,
  });
  await expect(reconnect).toBeEnabled();
  await reconnect.click();
  await expect
    .poll(() =>
      page.evaluate(
        () => (window as unknown as { actions: unknown[] }).actions,
      ),
    )
    .toContainEqual({ type: "connect" });
  await expect(
    page.getByRole("button", { name: "Forget connection" }),
  ).toBeDisabled();
});

test("a rejected palette write restores the saved palette and shows settings recovery without a worker error", async ({
  page,
}) => {
  await page.addInitScript(() => {
    const host = window as unknown as {
      acquireVsCodeApi: () => unknown;
      actions: unknown[];
    };
    host.actions = [];
    host.acquireVsCodeApi = () => ({
      postMessage: (action: unknown) => host.actions.push(action),
      getState: () => undefined,
      setState: () => undefined,
    });
  });
  await page.goto("/settings");
  const view: SettingsView = {
    preferences: DEFAULT_PREFERENCES,
    preferenceError: "",
    workspace: "Colossus",
    connected: true,
    connecting: false,
    busy: true,
    hasSavedConnection: true,
    version: "0.11.7",
    role: "primary",
    error: "",
  };
  await page.evaluate(
    (view) => window.postMessage({ type: "settings", view }, "*"),
    view,
  );
  await choose(page, "Surface palette", "Colossus blue");
  await expect(page.locator("html")).toHaveAttribute(
    "data-palette",
    "colossus",
  );
  await page.evaluate(
    (view) => window.postMessage({ type: "settings", view }, "*"),
    {
      ...view,
      preferenceError:
        "Could not save Surface palette. VS Code has not registered this setting. Reload Window after installing Colossus, then try again.",
    },
  );
  await expect(
    page.getByRole("combobox", { name: "Surface palette", exact: true }),
  ).toHaveText("Editor (Dark+)");
  await expect(page.locator("html")).toHaveAttribute("data-palette", "neutral");
  await expect(page.getByRole("alert")).toContainText("Reload Window");
  await expect(page.locator("#error")).toBeHidden();
  await page
    .getByRole("button", { name: "Open user settings", exact: true })
    .click();
  await expect
    .poll(() =>
      page.evaluate(
        () => (window as unknown as { actions: unknown[] }).actions,
      ),
    )
    .toContainEqual({ type: "openUserSettings" });
  expect((await new AxeBuilder({ page }).analyze()).violations).toEqual([]);
  await page.screenshot({ path: "artifacts/settings-save-error.png" });
  await page.evaluate(
    (view) => window.postMessage({ type: "settings", view }, "*"),
    {
      ...view,
      preferences: { ...view.preferences, palette: "colossus" },
    },
  );
  await expect(page.locator("html")).toHaveAttribute(
    "data-palette",
    "colossus",
  );
  await expect(page.getByRole("alert")).toHaveCount(0);
});
