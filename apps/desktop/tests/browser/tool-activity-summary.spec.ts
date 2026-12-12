import { expect, test } from "@playwright/test";

for (const [colorTheme, darkPalette, width] of [
  ["light", "colossus", 960],
  ["dark", "neutral", 760],
  ["dark", "hacker", 760],
] as const) {
  test(`canonical tool summary stays compact and expandable with Large text in ${colorTheme}/${darkPalette}`, async ({
    page,
  }, testInfo) => {
    await page.setViewportSize({ width, height: 900 });
    await page.addInitScript(
      ({ colorTheme, darkPalette }) => {
        localStorage.setItem(
          "colossus.desktop.appearance.v1",
          JSON.stringify({ colorTheme, darkPalette, textSize: "large" }),
        );
      },
      { colorTheme, darkPalette },
    );
    await page.goto("/?fixture=activity-comparison");
    const row = page.locator(".compact-tool-activity").filter({
      has: page.getByText("Mapped repository structure", { exact: true }),
    });
    await expect(row).toHaveCount(1);
    await expect(row).toBeVisible();
    const heading = row.locator(":scope > summary");
    await expect(heading).toContainText("Mapped repository structure");
    await expect(heading).toContainText("repo.map_structure");
    await expect(heading.locator(".tabler-icon-folder-open")).toBeVisible();
    await expect(row).toHaveJSProperty("open", false);
    await heading.click();
    await expect(row).toHaveJSProperty("open", true);
    await expect(row.locator(".tool-activity-preview")).toContainText(
      "file_count",
    );
    await heading.focus();
    await expect(heading).toBeFocused();
    expect(
      await page.evaluate(
        () => document.documentElement.scrollWidth <= innerWidth,
      ),
    ).toBe(true);
    await page.screenshot({
      path: testInfo.outputPath("canonical-tool-summary.png"),
      fullPage: true,
    });
  });
}

for (const [reopened, colorTheme, darkPalette, width] of [
  [false, "light", "colossus", 960],
  [false, "dark", "hacker", 760],
  [true, "dark", "neutral", 760],
] as const) {
  test(
    "progress, tools and answer share one Colossus heading in " +
      (reopened ? "reopened" : "live") +
      " conversation in " +
      darkPalette,
    async ({ page }, testInfo) => {
      await page.setViewportSize({ width, height: 900 });
      await page.addInitScript(
        ({ colorTheme, darkPalette }) => {
          localStorage.setItem(
            "colossus.desktop.appearance.v1",
            JSON.stringify({ colorTheme, darkPalette, textSize: "large" }),
          );
        },
        { colorTheme, darkPalette },
      );
      await page.goto(
        reopened
          ? "/?fixture=transcript-order&reopened=1"
          : "/?fixture=transcript-order",
      );
      const assistant = page.locator(
        '.timeline > article[data-role="assistant"]',
      );
      await expect(assistant).toHaveCount(1);
      await expect(assistant.locator(".shared-assistant-marker")).toHaveCount(
        1,
      );
      await expect(assistant.locator(".shared-assistant-marker")).toBeVisible();
      await expect(assistant.locator(".shared-feed-heading strong")).toHaveText(
        "Colossus",
      );
      const progress = assistant.locator(".conversation-progress-group");
      await expect(progress).toHaveCount(2);
      const first = progress.nth(0);
      const second = progress.nth(1);
      const firstMessage = first.locator("[data-aside-selectable]");
      const secondMessage = second.locator("[data-aside-selectable]");
      await expect(firstMessage).toBeVisible();
      await expect(firstMessage).toContainText("I will map the workspace");
      await expect(secondMessage).toBeVisible();
      await expect(secondMessage).toContainText("I found the proposal.");
      const firstTools = first.locator(".compact-tool-activity");
      const firstTool = firstTools.nth(0);
      const searchTool = firstTools.nth(1);
      const secondTool = second.locator(".compact-tool-activity");
      await expect(firstTools).toHaveCount(2);
      await expect(searchTool).toContainText("repo.search");
      await expect(searchTool).toBeVisible();
      await expect(firstTool).toContainText("repo.map_structure");
      await expect(firstTool).toBeVisible();
      await expect(secondTool).toHaveCount(1);
      await expect(secondTool).toContainText("repo.read_many");
      await expect(secondTool).toBeVisible();
      await expect(
        assistant.locator("[data-aside-selectable] .compact-tool-activity"),
      ).toHaveCount(0);
      const firstText = (await firstMessage.boundingBox())!;
      const secondText = (await secondMessage.boundingBox())!;
      const map = (await firstTool.boundingBox())!;
      const search = (await searchTool.boundingBox())!;
      const read = (await secondTool.boundingBox())!;
      expect(secondText.x).toBeCloseTo(firstText.x);
      expect(map.x).toBeGreaterThan(firstText.x);
      expect(read.x).toBeCloseTo(map.x);
      expect(map.y).toBeGreaterThanOrEqual(firstText.y + firstText.height);
      expect(search.x).toBeCloseTo(map.x);
      expect(search.y).toBeGreaterThanOrEqual(map.y + map.height);
      expect(secondText.y).toBeGreaterThan(search.y + search.height);
      expect(read.y).toBeGreaterThanOrEqual(secondText.y + secondText.height);
      const finalAnswer = assistant.locator(
        ":scope > .shared-feed-content > .shared-message-body",
      );
      const copy = assistant.getByRole("button", {
        name: "Copy Colossus response",
      });
      await page.screenshot({
        path: testInfo.outputPath("transcript-order.png"),
        fullPage: true,
      });
      if (reopened) {
        await expect(finalAnswer).toHaveCount(1);
        await expect(finalAnswer).toContainText("Review complete.");
        await expect(finalAnswer).toBeVisible();
        const answer = (await finalAnswer.boundingBox())!;
        expect(answer.x).toBeCloseTo(firstText.x);
        expect(answer.y).toBeGreaterThan(read.y + read.height);
        await expect(copy).toHaveCount(1);
        await page.evaluate(() => {
          Object.defineProperty(navigator, "clipboard", {
            value: {
              writeText: async (text: string) => {
                document.body.dataset.copied = text;
              },
            },
          });
        });
        await copy.click();
        await expect(page.locator("body")).toHaveAttribute(
          "data-copied",
          "Review complete.",
        );
        const heading = secondTool.locator(":scope > summary");
        await heading.press("Enter");
        await expect(heading).toBeFocused();
        await expect(secondTool).toHaveJSProperty("open", true);
        await expect(
          secondTool.locator(".tool-activity-preview"),
        ).toBeVisible();
        await heading.press("Enter");
      } else {
        await expect(finalAnswer).toHaveCount(0);
        await expect(copy).toHaveCount(0);
        await expect(secondTool).toBeInViewport();
        await expect(assistant.locator(".live-run-status")).toBeVisible();
      }
      await expect(
        page.getByText(
          "I will map the workspace before choosing files to inspect.",
          { exact: true },
        ),
      ).toHaveCount(1);
      expect(
        await page.evaluate(
          () => document.documentElement.scrollWidth <= innerWidth,
        ),
      ).toBe(true);
    },
  );
}
