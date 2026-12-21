import { expect, test } from "@playwright/test";

test.beforeEach(async ({ page }) => {
  await page.goto("/?fixture=plan-workflow");
  await page
    .getByRole("button", { name: "Close tool pane", exact: true })
    .click();
});

test("revising a plan retires the prior draft's actions", async ({ page }) => {
  const cards = page.locator(".plan-result-card");
  await cards.getByRole("button", { name: "Revise in chat" }).click();
  const prompt = page.getByRole("textbox", { name: "Prompt" });
  await prompt.fill("Include rollback verification.");
  await prompt.press("Enter");
  await expect(cards).toHaveCount(2);
  await page
    .getByRole("button", { name: "Close tool pane", exact: true })
    .click();
  await expect(
    cards.first().getByRole("button", { name: "Run once" }),
  ).toHaveCount(0);
  await expect(
    cards.first().getByRole("button", { name: "Revise in chat" }),
  ).toHaveCount(0);
  await expect(
    cards.last().getByRole("button", { name: "Run once" }),
  ).toBeEnabled();
  await expect(cards.last()).toContainText("Revision 4");
});

test("a blocked Goal warning belongs to the selected conversation", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1280, height: 900 });
  await page.goto("/?fixture=plan-workflow&codeMode=override");
  await page
    .getByRole("button", { name: "Close tool pane", exact: true })
    .click();
  await page.getByRole("combobox", { name: "Tool interface" }).click();
  await page
    .getByRole("option", { name: "Workspace only", exact: true })
    .click();
  await page.getByRole("button", { name: "Run as Goal" }).click();
  const warning = page.getByText(
    /Workspace-only is available for Execute runs/,
  );
  await expect(warning).toBeVisible();
  await page
    .getByRole("button", { name: /^Review prior release Execute/ })
    .click();
  await expect(
    page.getByRole("heading", { name: "Review prior release" }),
  ).toBeVisible();
  await expect(warning).toHaveCount(0);
});

for (const choice of ["override", "workspace-default"] as const) {
  test(`a Workspace only Plan can run once but cannot start a Goal (${choice})`, async ({
    page,
  }) => {
    await page.goto(`/?fixture=plan-workflow&codeMode=${choice}`);
    await page
      .getByRole("button", { name: "Close tool pane", exact: true })
      .click();
    await page.setViewportSize({
      width: choice === "override" ? 880 : 480,
      height: 800,
    });
    if (choice === "workspace-default") {
      await page.evaluate(() => {
        document.documentElement.dataset.textSize = "large";
      });
    }
    const selector = page.getByRole("combobox", { name: "Tool interface" });
    if (choice === "override") {
      await selector.click();
      await page
        .getByRole("option", { name: "Workspace only", exact: true })
        .click();
    }
    const description =
      choice === "override"
        ? "Workspace only"
        : "Agent default · Workspace only";
    await expect(selector).toHaveAccessibleDescription(description);
    const cards = page.locator(".plan-result-card");
    await cards.getByRole("button", { name: "Run as Goal" }).press("Enter");
    const warning = page.getByText(
      "Workspace-only is available for Execute runs without a Goal strategy.",
    );
    await expect(warning).toBeInViewport({ ratio: 1 });
    await expect(
      page.getByText("Retrying will use the same request key."),
    ).toHaveCount(0);
    await expect(selector).toHaveAccessibleDescription(description);
    await expect(cards).toHaveCount(1);
    if (choice === "override") {
      await selector.click();
      await page
        .getByRole("option", { name: "Direct tools", exact: true })
        .click();
      await expect(warning).toHaveCount(0);
      await selector.click();
      await page
        .getByRole("option", { name: "Workspace only", exact: true })
        .click();
    }
    await cards.getByRole("button", { name: "Run once" }).click();
    await expect(cards).toHaveCount(2);
    await expect(warning).toHaveCount(0);
  });
}

for (const strategy of ["Run once", "Run as Goal"] as const) {
  for (const status of ["queued", "waiting"] as const) {
    test(`${strategy} disables continuation immediately when accepted as ${status}`, async ({
      page,
    }) => {
      await page.goto(`/?fixture=plan-workflow&planExecutionStatus=${status}`);
      await page
        .getByRole("button", { name: "Close tool pane", exact: true })
        .click();
      const cards = page.locator(".plan-result-card");
      await cards.getByRole("button", { name: strategy, exact: true }).click();
      await expect(
        page.getByRole("radio", { name: "Execute", exact: true }),
      ).toBeChecked();
      await expect(
        page.locator(".conversation-timeline > [data-aside-source-run-id]"),
      ).toHaveCount(2);
      await expect(cards).toHaveCount(1);
      await expect(cards.getByRole("button", { name: "Run once" })).toHaveCount(
        0,
      );
      await expect(
        cards.getByRole("button", { name: "Revise in chat" }),
      ).toHaveCount(0);
      await page.getByRole("button", { name: "Plans", exact: true }).click();
      const plan = page.locator(".session-plan-list article");
      await expect(
        plan.getByRole("button", { name: "Revise", exact: true }),
      ).toBeDisabled();
      await plan.getByRole("button", { name: "Read plan" }).click();
      await expect(
        page
          .locator(".plan-details-actions")
          .getByRole("button", { name: "Revise in chat" }),
      ).toBeDisabled();
    });
  }

  test(`${strategy} retires draft actions in the conversation and plan inspectors`, async ({
    page,
  }) => {
    const prompt = page.getByRole("textbox", { name: "Prompt" });
    await prompt.fill("/plan on");
    await prompt.press("Enter");
    await expect(
      page.getByRole("radio", { name: "Plan", exact: true }),
    ).toBeChecked();
    const cards = page.locator(".plan-result-card");
    await cards.getByRole("button", { name: strategy, exact: true }).click();
    await expect(cards).toHaveCount(2);
    await expect(
      page.getByRole("radio", { name: "Execute", exact: true }),
    ).toBeChecked();
    await expect(cards.getByRole("button", { name: "Run once" })).toHaveCount(
      0,
    );
    await expect(
      cards.getByRole("button", { name: "Revise in chat" }),
    ).toHaveCount(0);
    await expect(
      page.getByRole("button", { name: "Close tool pane", exact: true }),
    ).toHaveCount(0);

    await page.getByRole("button", { name: "Plans", exact: true }).click();
    const plan = page.locator(".session-plan-list article");
    await expect(plan).toHaveCount(1);
    await expect(plan).toContainText("Executed");
    await expect(plan).toContainText("Desktop Plan workflow");
    await expect(
      plan.getByRole("button", { name: "Revise", exact: true }),
    ).toBeDisabled();
    await plan.getByRole("button", { name: "Read plan" }).click();
    await expect(
      page
        .locator(".plan-details-actions")
        .getByRole("button", { name: "Revise in chat" }),
    ).toBeDisabled();
  });
}
