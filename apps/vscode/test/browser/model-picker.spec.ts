import { expect, test, type Page } from "@playwright/test";
import { AxeBuilder } from "@axe-core/playwright";
import { initialView, type WorkView } from "../../src/model.js";

function fixture(): WorkView {
  return {
    ...initialView("model-picker-workspace"),
    connected: true,
    status: "Ready",
    modelSelectionContext: "picker-context",
    capabilities: [
      { name: "agent_runs.model_selection", enabled: true, detail: "" },
      { name: "research.create", enabled: true, detail: "" },
    ],
    modelProfiles: [
      {
        profile: "fast",
        model: "Fast model",
        provider: "OpenAI",
        providerProfile: "first",
        reasoningEffort: "low",
        defaultRoles: ["primary"],
      },
      {
        profile: "deep",
        model: "Deep model",
        provider: "Anthropic",
        providerProfile: "second",
        reasoningEffort: "high",
        defaultRoles: [],
      },
    ],
  };
}
async function open(page: Page, view = fixture()) {
  await page.addInitScript(() => {
    const host = window as unknown as {
      acquireVsCodeApi: () => unknown;
      actions: unknown[];
      view: WorkView;
      pendingModelAcks: number;
    };
    host.actions = [];
    host.pendingModelAcks = 0;
    host.acquireVsCodeApi = () => ({
      getState() {},
      setState() {},
      postMessage(message: {
        type: string;
        selection?: WorkView["modelSelection"];
        revision?: number;
      }) {
        host.actions.push(message);
        if (message.type === "setModelSelection") {
          host.view = {
            ...host.view,
            modelSelection: message.selection!,
            modelSelectionRevision: message.revision!,
          };
          const snapshot = structuredClone(host.view);
          host.pendingModelAcks++;
          // A real webview crosses an asynchronous extension-host boundary.
          setTimeout(() => {
            window.postMessage({ type: "state", view: snapshot }, "*");
            host.pendingModelAcks--;
          }, 250);
        }
      },
    });
  });
  await page.goto("/");
  await publish(page, view);
}
async function publish(page: Page, view: WorkView) {
  await page.evaluate((view) => {
    (window as unknown as { view: WorkView }).view = view;
    window.postMessage({ type: "state", view }, "*");
  }, view);
}
async function actions(page: Page) {
  return page.evaluate(
    () => (window as unknown as { actions: unknown[] }).actions,
  );
}

test("a Goal captures its tool interface and iteration budget and fails closed on reconnect", async ({
  page,
}) => {
  const view = fixture();
  view.toolInterfaceProfile = {
    role: "primary",
    defaultInterface: "direct",
    allowedInterfaces: ["direct", "code_only"],
  };
  view.capabilities.push(
    { name: "tools.code_mode.v1", enabled: true, detail: "" },
    { name: "goal.create", enabled: true, detail: "" },
  );
  await open(page, view);
  await page.locator(".mode-switch").getByText("Goal", { exact: true }).click();
  await page.getByRole("spinbutton", { name: "Goal iterations" }).fill("3");
  await page.getByRole("combobox", { name: "Tool interface" }).click();
  await page.getByRole("option", { name: "Code only" }).click();
  await page
    .getByRole("textbox", { name: "Task for Colossus" })
    .fill("Summarize the changelog");
  const send = page.getByRole("button", { name: "Send", exact: true });
  await publish(page, {
    ...view,
    capabilities: view.capabilities.filter(
      (cap) => cap.name !== "tools.code_mode.v1",
    ),
  });
  await expect(send).toBeDisabled();
  await publish(page, view);
  await send.click();
  await expect
    .poll(() => actions(page))
    .toContainEqual({
      type: "send",
      text: "Summarize the changelog",
      mode: "goal",
      goalMaxIterations: 3,
      toolInterface: "code_only",
    });
});

test("Workspace-only is available for Execute runs", async ({ page }) => {
  const view = fixture();
  view.toolInterfaceProfile = {
    role: "primary",
    defaultInterface: "direct",
    allowedInterfaces: ["direct", "workspace_only"],
  };
  view.capabilities.push(
    { name: "tools.code_mode.v1", enabled: true, detail: "" },
    { name: "tools.workspace.isolated.v1", enabled: true, detail: "" },
    { name: "tools.workspace.node.v1", enabled: true, detail: "" },
    { name: "tools.workspace.python.v1", enabled: false, detail: "" },
    { name: "goal.create", enabled: true, detail: "" },
  );
  await open(page, view);

  const modes = page.locator(".mode-switch");
  const picker = page.getByRole("combobox", { name: "Tool interface" });
  const workspace = page.getByRole("option", { name: "Workspace only" });
  await modes.getByText("Goal", { exact: true }).click();
  await picker.click();
  await expect(workspace).toBeDisabled();
  await expect(workspace).not.toContainText("Node.js");
  await page.keyboard.press("Escape");

  await modes.getByText("Execute", { exact: true }).click();
  await picker.click();
  await expect(workspace).toHaveText("Workspace only · Isolated · Node.js");
  await workspace.click();
  await page
    .getByRole("textbox", { name: "Task for Colossus" })
    .fill("Run the workspace tests");
  await page.getByRole("button", { name: "Send", exact: true }).click();
  await expect
    .poll(() => actions(page))
    .toContainEqual({
      type: "send",
      text: "Run the workspace tests",
      mode: "execute",
      toolInterface: "workspace_only",
    });
});

test("tool choices follow the selected model and keep explicit Direct on a restricted connection", async ({
  page,
}) => {
  const view = fixture();
  view.toolInterfaceProfile = {
    role: "primary",
    defaultInterface: "code_only",
    allowedInterfaces: ["direct"],
    modelOverrideInterfaces: ["direct", "code_only"],
    unavailableReason: "The role's default model cannot call tools.",
  };
  view.modelProfiles = view.modelProfiles.map((entry) => ({
    ...entry,
    toolCalls: entry.profile === "deep",
  }));
  view.capabilities.push({
    name: "tools.code_mode.v1",
    enabled: true,
    detail: "",
  });
  await open(page, view);
  await page
    .getByRole("textbox", { name: "Task for Colossus" })
    .fill("Inspect this workspace");
  await expect(
    page.getByRole("button", { name: "Send", exact: true }),
  ).toBeDisabled();
  const picker = page.getByRole("combobox", { name: "Tool interface" });
  await picker.click();
  await expect(
    page.getByRole("option", { name: "Code only", exact: true }),
  ).toBeDisabled();
  await page.keyboard.press("Escape");
  await publish(page, {
    ...view,
    modelSelection: { modelProfile: "deep" },
    modelSelectionRevision: 1,
  });
  await picker.click();
  await page.getByRole("option", { name: "Code only", exact: true }).click();
  await publish(page, { ...view, capabilities: [], modelSelectionRevision: 2 });
  await picker.click();
  await page.getByRole("option", { name: "Direct tools", exact: true }).click();
  await page
    .getByRole("textbox", { name: "Task for Colossus" })
    .fill("Inspect the selected workspace");
  await page.getByRole("button", { name: "Send", exact: true }).click();
  await expect
    .poll(() => actions(page))
    .toContainEqual(
      expect.objectContaining({ type: "send", toolInterface: "direct" }),
    );
});

test("one shared bubble searches providers, focuses reasoning, snapshots sends and resets model defaults", async ({
  page,
}) => {
  await open(page);
  const prompt = page.getByRole("textbox", { name: "Task for Colossus" });
  await prompt.fill("Keep this conversation draft");
  const trigger = page.getByRole("button", {
    name: /Choose model and reasoning/,
  });
  await trigger.click();
  const search = page.getByRole("combobox", { name: "Search models" });
  await search.fill("Anthropic");
  await expect(page.getByRole("option")).toHaveCount(1);
  await search.press("Enter");
  const slider = page.getByRole("slider", {
    name: "Reasoning effort for next message",
  });
  await expect(slider).toBeFocused();
  await expect(slider).toHaveAttribute(
    "aria-valuetext",
    "Model default · high",
  );
  await slider.press("Home");
  for (let i = 0; i < 3; i++) await slider.press("ArrowRight");
  await expect(slider).toHaveAttribute("aria-valuetext", "low");
  await expect
    .poll(() =>
      page.evaluate(
        () =>
          (window as unknown as { pendingModelAcks: number }).pendingModelAcks,
      ),
    )
    .toBe(0);
  await expect(slider).toHaveAttribute("aria-valuetext", "low");
  await page.getByRole("option", { name: /Deep model/ }).click();
  await expect(slider).toHaveAttribute("aria-valuetext", "low");
  await slider.press("Escape");
  await expect(trigger).toBeFocused();
  await expect(prompt).toHaveValue("Keep this conversation draft");
  await page.getByRole("button", { name: "Send", exact: true }).click();
  await expect
    .poll(() => actions(page))
    .toContainEqual({
      type: "send",
      text: "Keep this conversation draft",
      mode: "plan",
      modelSelection: { modelProfile: "deep", reasoningEffort: "low" },
    });
  await trigger.click();
  await page.getByRole("option", { name: /Fast model OpenAI/ }).click();
  await expect(slider).toHaveAttribute("aria-valuetext", "Model default · low");
  await page.getByRole("option", { name: /Role default/ }).click();
  await page.getByRole("button", { name: "Done", exact: true }).click();
  await page.getByRole("button", { name: "Send", exact: true }).click();
  await expect
    .poll(() => actions(page))
    .toContainEqual({
      type: "send",
      text: "Keep this conversation draft",
      mode: "plan",
    });
});

test("model selection follows authenticated capability and Research routing", async ({
  page,
}) => {
  const view = fixture();
  await open(page, { ...view, capabilities: [] });
  const trigger = page.getByRole("button", {
    name: /Choose model and reasoning/,
  });
  await expect(trigger).toHaveCount(0);
  await publish(page, view);
  await expect(trigger).toBeVisible();
  await page
    .locator(".mode-switch")
    .getByText("Research", { exact: true })
    .click();
  await expect(trigger).toHaveCount(0);
  await page
    .locator(".mode-switch")
    .getByText("Execute", { exact: true })
    .click();
  await expect(trigger).toBeVisible();
  await publish(page, { ...view, busy: true, sessionId: "" });
  await expect(trigger).toBeDisabled();
  await publish(page, { ...view, busy: true, sessionId: "existing-session" });
  await expect(trigger).toBeEnabled();
});

test("shared picker stays accessible at compact widths, Large text and every host palette", async ({
  page,
}) => {
  await open(page);
  for (const [palette, light] of [
    ["editor", false],
    ["colossus", false],
    ["black", false],
    ["hacker", false],
    ["editor", true],
  ] as const) {
    await page.setViewportSize({ width: 320, height: 850 });
    await page.evaluate(
      ({ palette, light }) => {
        document.body.className = light ? "vscode-light" : "vscode-dark";
        document.documentElement.dataset.textSize = "large";
        window.postMessage({ type: "palette", palette }, "*");
      },
      { palette, light },
    );
    await page
      .getByRole("button", { name: /Choose model and reasoning/ })
      .click();
    const search = page.getByRole("combobox", { name: "Search models" });
    await expect(search).toBeFocused();
    await search.fill("no matching provider");
    await expect(page.getByText("No matching models")).toBeVisible();
    await search.fill("");
    const bounds = await page
      .getByRole("dialog", { name: "Model and reasoning" })
      .boundingBox();
    expect(bounds!.x).toBeGreaterThanOrEqual(0);
    expect(bounds!.x + bounds!.width).toBeLessThanOrEqual(320);
    expect((await new AxeBuilder({ page }).analyze()).violations).toEqual([]);
    await page.screenshot({
      path: `artifacts/review/model-picker-${palette}-${light ? "light" : "dark"}.png`,
    });
    await search.press("Escape");
  }
  await page.emulateMedia({ forcedColors: "active" });
  await page
    .getByRole("button", { name: /Choose model and reasoning/ })
    .click();
  expect((await new AxeBuilder({ page }).analyze()).violations).toEqual([]);
  await page.screenshot({
    path: "artifacts/review/model-picker-forced-colors.png",
  });
});
