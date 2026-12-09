import { expect, test } from "@playwright/test";

for (const [theme, palette] of [
  ["light", "colossus"],
  ["dark", "neutral"],
  ["dark", "hacker"],
] as const) {
  test(`activity totals keep their scope and fit at Large text in ${theme} ${palette}`, async ({
    page,
  }) => {
    await page.addInitScript(
      ({ theme, palette }) => {
        localStorage.setItem(
          "colossus.desktop.appearance.v1",
          JSON.stringify({
            colorTheme: theme,
            darkPalette: palette,
            textSize: "large",
          }),
        );
      },
      { theme, palette },
    );
    await page.goto(
      "/?fixture=operations-studio&activityStatistics=1&view=activity",
    );
    await expect(page.locator("html")).toHaveAttribute(
      "data-text-size",
      "large",
    );
    await expect(page.locator("html")).toHaveAttribute("data-theme", theme);
    await expect(page.locator("html")).toHaveAttribute("data-palette", palette);

    await expect(
      page.getByRole("heading", { name: "Session activity", exact: true }),
    ).toBeVisible({ timeout: 15_000 });
    const summary = page.getByRole("region", { name: "Session summary" });
    await expect(summary.getByText("15,256", { exact: true })).toBeVisible();
    await expect(summary.getByText("1m 52s", { exact: true })).toBeVisible();
    await expect(summary).toContainText("4 usage reports from 2 of 3 runs");
    await expect(summary).toContainText("includes waits");
    await expect(
      page.getByRole("region", { name: "Session activity timeline" }),
    ).toBeVisible();
    await expect(summary.getByText("512,000")).toHaveCount(0);
    await page.screenshot({
      path: `output/playwright/activity-statistics-session-${theme}-${palette}.png`,
    });

    const openNavigation = page.getByRole("button", {
      name: "Open work navigation",
    });
    if (await openNavigation.isVisible()) await openNavigation.click();
    const menu = page.getByRole("button", { name: "Manage Workspaces" });
    await menu.press("Enter");
    await page
      .getByRole("button", { name: "Workspace activity", exact: true })
      .click();
    const dialog = page.getByRole("dialog", { name: "Workspace activity" });
    const lifetime = dialog.getByRole("region", {
      name: "Workspace lifetime summary",
    });
    await expect(dialog).toContainText("Colossus");
    await expect(lifetime.getByText("12", { exact: true })).toBeVisible();
    await expect(lifetime.getByText("31", { exact: true })).toBeVisible();
    await expect(lifetime.getByText("512,000", { exact: true })).toBeVisible();
    await expect(lifetime.getByText("15,256")).toHaveCount(0);
    await expect(lifetime).toContainText("Lifetime totals");
    expect(
      await dialog.evaluate(
        (element) => element.scrollWidth <= element.clientWidth,
      ),
    ).toBe(true);
    await page.screenshot({
      path: `output/playwright/activity-statistics-workspace-${theme}-${palette}.png`,
    });
    await page.keyboard.press("Escape");
    await expect(dialog).toHaveCount(0);
    await expect(menu).toBeFocused();

    await menu.press("Enter");
    await page
      .getByRole("button", { name: "Workspace activity", exact: true })
      .click();
    await expect(dialog).toContainText("Colossus");
    await expect(lifetime.getByText("512,000", { exact: true })).toBeVisible();
    // Deliver a workspace change while modal focus keeps the shelf inert.
    await page
      .locator(".space-shelf-identity")
      .filter({ hasText: "Research Lab" })
      .dispatchEvent("click");
    await expect(dialog).toHaveCount(0);
    if (await openNavigation.isVisible()) await openNavigation.click();
    await menu.click();
    await page
      .getByRole("button", { name: "Workspace activity", exact: true })
      .click();
    await expect(dialog).toContainText("Research Lab");
    await expect(
      lifetime.getByText("Unavailable", { exact: true }),
    ).toBeVisible();
    await expect(lifetime.getByText("0s", { exact: true })).toBeVisible();
    await expect(lifetime.getByText("512,000")).toHaveCount(0);
  });
}

test("a paused session summary finishes indexing", async ({ page }) => {
  await page.clock.install();
  await page.goto(
    "/?fixture=operations-studio&activityStatistics=1&activityStatisticsIndexLag=1&view=activity",
  );
  const summary = page.getByRole("region", { name: "Session summary" });
  const partial = summary.getByText(
    "Partial totals while the activity index catches up",
  );
  await expect(partial).toBeVisible({ timeout: 15_000 });
  await page.getByRole("button", { name: "Live", exact: true }).click();
  await expect(
    page.getByRole("button", { name: "Paused", exact: true }),
  ).toHaveAttribute("aria-pressed", "false");
  await page.clock.fastForward(11_000);
  await expect(partial).toHaveCount(0);
  await expect(summary.getByText("15,256", { exact: true })).toBeVisible();
});
