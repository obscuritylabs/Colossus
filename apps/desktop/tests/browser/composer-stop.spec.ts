import { expect, test } from "@playwright/test";

test("Stop pauses Next up, preserves the draft, and Resume sends queued messages", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1440, height: 950 });
  await page.goto("/?fixture=interaction-question");
  const prompt = page.getByRole("textbox", { name: "Prompt", exact: true });
  const stop = page.getByRole("button", { name: "Stop response", exact: true });
  await expect(stop).toBeEnabled();
  await expect(
    page.getByRole("combobox", { name: "Tool interface" }),
  ).toHaveCount(0);
  await expect(
    page.getByRole("button", { name: "Add message to Next up" }),
  ).toHaveCount(0);
  await prompt.fill("Inspect the Windows path next");
  await page.getByRole("button", { name: "Add message to Next up" }).click();
  const queue = page.getByRole("region", { name: "Next up", exact: true });
  await expect(queue).toContainText("Inspect the Windows path next");
  await prompt.fill("Keep this unsent draft");
  await stop.click();
  await expect(stop).toHaveCount(0);
  await expect(queue.getByRole("status")).toContainText("Paused");
  await expect(prompt).toHaveValue("Keep this unsent draft");
  await expect(
    queue.getByRole("button", { name: "Resume queue" }),
  ).toBeEnabled();
  // Adding another message while paused must not start either one.
  await page.getByRole("button", { name: "Add message to Next up" }).click();
  await expect(queue.locator("li")).toHaveCount(2);
  await expect(queue.getByRole("status")).toContainText("Paused");
  await prompt.fill("Another unsent draft");
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await page.getByRole("button", { name: "Back to work", exact: true }).click();
  await expect(queue.getByRole("status")).toContainText("Paused");
  await queue.getByRole("button", { name: "Resume queue" }).click();
  await expect(queue).toHaveCount(0);
  await expect(
    page.getByText("Inspect the Windows path next", { exact: true }),
  ).toBeVisible();
  await expect(
    page.getByText("Keep this unsent draft", { exact: true }),
  ).toBeVisible();
  await expect(prompt).toHaveValue("Another unsent draft");
});

test("each queued and immediate run captures its own tool interface", async ({
  page,
}) => {
  await page.setViewportSize({ width: 880, height: 950 });
  await page.goto("/?fixture=interaction-question&codeMode=1");
  const prompt = page.getByRole("textbox", { name: "Prompt", exact: true });
  const selector = page.getByRole("combobox", {
    name: "Tool interface",
    exact: true,
  });
  const queue = page.getByRole("region", { name: "Next up", exact: true });
  const effective = page.locator(".run-tool-interface");
  await expect(selector).toContainText("Default");
  await selector.press("Enter");
  await page
    .getByRole("option", { name: "Workspace only", exact: true })
    .click();
  await expect(selector).toHaveAccessibleDescription("Workspace only");
  await prompt.fill("Queue one run with Workspace only");
  await page.getByRole("button", { name: "Add message to Next up" }).click();
  await expect(queue).toContainText("Workspace only");
  await expect(selector).toContainText("Default");

  await selector.click();
  await page
    .getByRole("option", { name: "Direct tools and code", exact: true })
    .click();
  await page
    .getByRole("button", { name: "Stop response", exact: true })
    .click();
  await queue.getByRole("button", { name: "Resume queue" }).click();
  await expect(queue).toHaveCount(0);
  await expect(effective).toContainText("Workspace only");
  await expect(selector).toContainText("Tools · Hybrid");

  await prompt.fill("Use a different interface for the next run");
  await page.getByRole("button", { name: "Send prompt", exact: true }).click();
  await expect(effective).toContainText("Direct tools and code");
  await expect(selector).toContainText("Default");
});

test("tool interface choices follow the runtime's role preferences", async ({
  page,
}) => {
  await page.goto("/?fixture=interaction-question&codeMode=restricted");
  const selector = page.getByRole("combobox", {
    name: "Tool interface",
    exact: true,
  });
  await expect(selector).toContainText("Default · Hybrid");
  await expect(selector).toHaveAccessibleDescription(
    /Agent default · Direct tools and code/,
  );
  await selector.press("Enter");
  await expect(
    page.getByRole("option", { name: "Direct tools", exact: true }),
  ).toBeEnabled();
  await expect(
    page.getByRole("option", { name: "Code only", exact: true }),
  ).toBeDisabled();
  await expect(
    page.getByRole("option", { name: "Workspace only", exact: true }),
  ).toBeDisabled();

  await page.goto("/?fixture=interaction-question&codeMode=missing-profiles");
  await expect(selector).toBeDisabled();
});

test("the compact tool interface control fits and preserves keyboard selection at Large text", async ({
  page,
}) => {
  await page.addInitScript(() => {
    localStorage.setItem(
      "colossus.desktop.appearance.v1",
      JSON.stringify({
        colorTheme: "dark",
        darkPalette: "hacker",
        textSize: "large",
      }),
    );
  });
  await page.goto("/?fixture=interaction-question&codeMode=restricted");
  const selector = page.getByRole("combobox", { name: "Tool interface" });
  await expect(selector).toContainText("Default · Hybrid");
  await expect
    .poll(() =>
      selector.evaluate((element) => {
        const header = element.closest(".composer-header")!;
        const model = header.querySelector(
          ".composer-model-controls, .composer-model-chip",
        );
        if (model === null) return false;
        const trigger = element.getBoundingClientRect();
        const modelRect = model.getBoundingClientRect();
        return (
          trigger.width < header.clientWidth / 3 &&
          trigger.top < modelRect.bottom &&
          modelRect.top < trigger.bottom
        );
      }),
    )
    .toBe(true);
  await page.screenshot({
    path: "output/playwright/compact-tool-interface.png",
  });

  await selector.press("Enter");
  const fullDefault = page.getByRole("option", {
    name: "Agent default · Direct tools and code",
    exact: true,
  });
  await expect(fullDefault).toBeVisible();
  await selector.press("Escape");
  await expect(fullDefault).toHaveCount(0);
  await expect(selector).toBeFocused();
  await selector.press("Enter");
  await selector.press("ArrowDown");
  await selector.press("Enter");
  await expect(selector).toContainText("Tools · Direct");
  await expect(selector).toHaveAccessibleDescription("Direct tools");
  await expect(selector).toBeFocused();
});

test("Stop remains available for an oversized draft and reduced motion disables its glow animation", async ({
  page,
}) => {
  await page.emulateMedia({ reducedMotion: "reduce" });
  await page.goto("/?fixture=interaction-question");
  const prompt = page.getByRole("textbox", { name: "Prompt", exact: true });
  await prompt.fill("\u00e9".repeat(32769));
  const stop = page.getByRole("button", { name: "Stop response", exact: true });
  await expect(stop).toBeEnabled();
  await expect(
    page.getByRole("button", { name: "Add message to Next up" }),
  ).toBeDisabled();
  expect(
    await stop.evaluate((element) => getComputedStyle(element).animationName),
  ).toBe("none");
  await stop.click();
  await expect(prompt).toHaveValue("\u00e9".repeat(32769));
  await expect(stop).toHaveCount(0);
});
