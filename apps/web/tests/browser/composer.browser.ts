import { expect, test, type Page } from "@playwright/test";
import { browserFixture } from "./fixture";

for (const hosted of [false, true]) {
  test(`code-only approval, stop and reload in ${hosted ? "Hosted Chat" : "connected Fleet"}`, async ({
    page,
  }) => {
    const fixture = await browserFixture(page, {
      managedChat: hosted,
      hostedChat: hosted,
      codeMode: true,
      permissions: ["read", "execute", "control", "approve"],
    });
    await page.goto(
      hosted
        ? "/chat?project=browser-project"
        : "/projects/browser-project/agents/browser-node/threads?compose=1",
    );
    const selector = page.getByRole("combobox", { name: "Tool interface" });
    await expect(selector).toContainText(
      "Agent default · Direct tools and code",
    );
    await selector.click();
    await page.getByRole("option", { name: "Code only", exact: true }).click();
    const draft = page.locator("textarea:visible").first();
    await draft.fill("Summarize the release notes");
    await draft.press("Enter");
    await expect.poll(() => fixture.submissions.length).toBe(1);
    expect(fixture.submissions[0]!.request.tool_interface).toBe("code_only");
    expect(fixture.submissions[0]!.path).toContain(
      hosted ? "/chat/threads" : "/threads",
    );
    const tool = hosted ? "mcp.call" : "filesystem.write";
    const turn = page.locator("section[data-run-id='browser-code-run']");
    const activity = turn.locator("details.shared-conversation-activity");
    const cell = activity.locator(
      "details.shared-activity-tool:not([data-child])",
    );
    const child = cell.locator("details[data-child]");
    await expect(activity.locator(":scope > summary")).toContainText(
      "Code only",
    );
    await cell.locator(":scope > summary").click();
    await expect(child.locator(":scope > summary")).toContainText(
      "Cell call 1 · Write the release notes",
    );
    await child.locator(":scope > summary").click();
    await expect(
      child.getByText("Parent code cell outer-code", { exact: true }),
    ).toBeVisible();
    const approval = turn.getByRole("region", { name: "Approval required" });
    await expect(approval).toContainText(
      `${tool} · child 1 of code cell cell-42 (parent call outer-code)`,
    );
    await expect(approval).toContainText(
      hosted ? "https://notes.example" : "workspace resource",
    );
    await approval.getByRole("button", { name: "Approve this action" }).click();
    await expect.poll(() => fixture.approvalResponses.length).toBe(1);
    expect(fixture.approvalResponses[0]!.request).toMatchObject({
      run_id: "browser-code-run",
      interaction_id: "review-child-write",
      etag: "approval-revision-1",
      response: { approval: { approved: true, request_hash: "a".repeat(64) } },
    });
    await expect(approval).toBeHidden();
    await expect(child).toHaveAttribute("data-state", "completed");
    const stop = page.getByRole("button", {
      name: "Stop response",
      exact: true,
    });
    await stop.click();
    await expect.poll(() => fixture.cancellationIds.length).toBe(1);
    await expect(stop).toBeHidden();
    await page.reload();
    await expect(activity.locator(":scope > summary")).toContainText("Stopped");
    await activity.locator(":scope > summary").click();
    await cell.locator(":scope > summary").click();
    await expect(child).toHaveCount(1);
    await expect(child.locator(":scope > summary")).toContainText(
      "Cell call 1 · Saved the release notes",
    );
    await expect(child).toHaveAttribute("data-state", "completed");
    await expect(approval).toHaveCount(0);
    await expect(stop).toHaveCount(0);
    expect(fixture.submissions).toHaveLength(1);
    expect(fixture.approvalResponses).toHaveLength(1);
    expect(fixture.cancellationIds).toHaveLength(1);
    fixture.verify();
  });
}

async function noHorizontalOverflow(page: Page) {
  expect(
    await page.evaluate(
      () => document.documentElement.scrollWidth <= innerWidth,
    ),
  ).toBe(true);
}
async function selectByKeyboard(page: Page, label: string, steps: number) {
  const trigger = page.getByRole("button", {
    name: /Choose model and reasoning:/,
  });
  await trigger.scrollIntoViewIfNeeded();
  await expect(trigger).toBeInViewport({ ratio: 1 });
  await trigger.press("Enter");
  const search = page.getByRole("combobox", {
    name: "Search models",
    exact: true,
  });
  await expect(search).toBeFocused();
  await search.fill(label);
  // The role-default detail can also contain the requested model's name. Move
  // to the explicit configured option, then verify the keyboard selection.
  await search.press("End");
  await expect(
    page.locator('.ui-model-option[data-active="true"] strong'),
  ).toHaveText(label);
  await search.press("Enter");
  const slider = page.getByRole("slider", {
    name: "Reasoning effort for next message",
    exact: true,
  });
  await expect(slider).toBeFocused();
  await slider.press("Home");
  for (let index = 0; index < steps; index++) await slider.press("ArrowRight");
  await expect(slider).toHaveAttribute("aria-valuenow", String(steps));
  await expect(page.locator(".ui-model-picker")).toBeInViewport({ ratio: 1 });
  await noHorizontalOverflow(page);
  return { trigger, slider };
}
async function closePicker(page: Page) {
  await page.keyboard.press("Escape");
  await expect(page.locator(".ui-model-picker")).toHaveCount(0);
  await expect(
    page.getByRole("button", { name: /Choose model and reasoning:/ }),
  ).toBeFocused();
}

test.describe("compact touch composer", () => {
  test.use({
    hasTouch: true,
    isMobile: true,
    viewport: { width: 320, height: 640 },
  });

  test("Research and Send stay independently tappable with Large text", async ({
    page,
  }) => {
    const fixture = await browserFixture(page, { managedChat: true });
    await page.addInitScript(() =>
      localStorage.setItem(
        "colossus.web.appearance.v1",
        JSON.stringify({ textSize: "large" }),
      ),
    );
    await page.goto("/chat?project=browser-project");
    const research = page.locator(".mode-switch label").filter({
      hasText: "Research",
    });
    const send = page.getByRole("button", {
      name: "Send message",
      exact: true,
    });
    await page
      .getByRole("textbox", { name: "Message Colossus", exact: true })
      .fill("Research this from my phone");
    await expect(research).toBeInViewport({ ratio: 1 });
    await expect(send).toBeInViewport({ ratio: 1 });
    const modeBounds = (await research.boundingBox())!;
    const sendBounds = (await send.boundingBox())!;
    const overlapWidth =
      Math.min(
        modeBounds.x + modeBounds.width,
        sendBounds.x + sendBounds.width,
      ) - Math.max(modeBounds.x, sendBounds.x);
    const overlapHeight =
      Math.min(
        modeBounds.y + modeBounds.height,
        sendBounds.y + sendBounds.height,
      ) - Math.max(modeBounds.y, sendBounds.y);
    expect(overlapWidth <= 0 || overlapHeight <= 0).toBe(true);

    await research.tap();
    await expect(page.getByRole("radio", { name: "Research" })).toBeChecked();
    await send.tap();
    await expect
      .poll(() => fixture.submissions[0]?.request.mode)
      .toBe("research");
    fixture.verify();
  });
});

for (const theme of ["dark", "light"] as const) {
  test(`configured models work in the actual app with Large text and ${theme} narrow layout`, async ({
    page,
  }) => {
    const fixture = await browserFixture(page);
    await page.goto("/settings?project=browser-project");
    await page.locator("#appearance-text-size").click();
    await page.getByRole("option", { name: "Large", exact: true }).click();
    await page.locator("#appearance-color-theme").click();
    await page
      .getByRole("option", {
        name: theme === "dark" ? "Dark" : "Light",
        exact: true,
      })
      .click();
    await expect(page.locator("html")).toHaveAttribute(
      "data-text-size",
      "large",
    );
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    await page.goto(
      "/projects/browser-project/agents/browser-node/threads?compose=1",
    );
    await expect(page.locator("html")).toHaveAttribute(
      "data-text-size",
      "large",
    );
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);

    const { slider } = await selectByKeyboard(page, "Careful browser model", 3);
    await expect(slider).toHaveAttribute("aria-valuetext", "low");
    await page.screenshot({
      path: `output/playwright/composer-picker-${theme}-large.png`,
    });
    await closePicker(page);
    await page
      .getByRole("textbox", { name: "Start a conversation", exact: true })
      .fill("Start with the careful model");
    await page
      .getByRole("textbox", { name: "Start a conversation", exact: true })
      .press("Enter");
    await expect.poll(() => fixture.submissions.length).toBe(1);
    expect(fixture.submissions[0]).toMatchObject({
      path: "/api/projects/browser-project/threads",
      node_id: "browser-node",
      request: { model_profile: "careful", reasoning_effort: "low" },
    });
    await expect(
      page.getByRole("heading", {
        name: "Browser model conversation",
        exact: true,
      }),
    ).toBeVisible();

    const input = page.getByRole("textbox", {
      name: "Message the agent",
      exact: true,
    });
    await selectByKeyboard(page, "Fast browser model", 4);
    await closePicker(page);
    await input.fill("Continue with a different configured model");
    await input.press("Enter");
    await expect.poll(() => fixture.submissions.length).toBe(2);
    expect(fixture.submissions[1]).toMatchObject({
      path: "/api/projects/browser-project/threads/browser-thread/messages",
      request: { model_profile: "fast", reasoning_effort: "medium" },
    });

    await selectByKeyboard(page, "Role default", 0);
    await closePicker(page);
    await input.fill("Use the runtime role defaults");
    await input.press("Enter");
    await expect.poll(() => fixture.submissions.length).toBe(3);
    expect(fixture.submissions[2]!.request).not.toHaveProperty("model_profile");
    expect(fixture.submissions[2]!.request).not.toHaveProperty(
      "reasoning_effort",
    );

    await selectByKeyboard(page, "Fast browser model", 4);
    await closePicker(page);
    await page
      .locator(".mode-switch label")
      .filter({ hasText: "Research" })
      .click();
    await expect(
      page.getByRole("button", { name: /Choose model and reasoning:/ }),
    ).toHaveCount(0);
    await expect(
      page.getByText("Host research model", { exact: true }),
    ).toBeVisible();
    await input.fill("Research using the configured research route");
    await input.press("Enter");
    await expect.poll(() => fixture.submissions.length).toBe(4);
    expect(fixture.submissions[3]!.request).toMatchObject({
      mode: "research",
      research_sources: ["repo"],
    });
    expect(fixture.submissions[3]!.request).not.toHaveProperty("model_profile");
    expect(fixture.submissions[3]!.request).not.toHaveProperty(
      "reasoning_effort",
    );
    await page
      .locator(".mode-switch label")
      .filter({ hasText: "Execute" })
      .click();
    await expect(
      page.getByRole("button", {
        name: /Choose model and reasoning: Fast browser model/,
      }),
    ).toContainText("medium");
    await noHorizontalOverflow(page);
    await page.screenshot({
      path: `output/playwright/composer-conversation-${theme}-large.png`,
    });
    fixture.verify();
  });
}
