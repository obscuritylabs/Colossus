import AxeBuilder from "@axe-core/playwright";
import { expect, test } from "@playwright/test";

const longTitle =
  "Review the shared workspace layout and keep this complete chat title visible";

test("Desktop chat rows keep one title line and keyboard actions at every text size", async ({
  page,
}) => {
  await page.setViewportSize({ width: 1280, height: 900 });
  await page.goto("/?fixture=operations-studio");
  const initialAction = page.getByRole("button", {
    name: "Thread actions for Audit ipc boundary",
    exact: true,
  });
  await expect(initialAction).toBeEnabled();
  await initialAction.press("ArrowDown");
  await page
    .getByRole("menuitem", { name: "Rename Audit ipc boundary", exact: true })
    .press("Enter");
  await page
    .getByRole("textbox", { name: "Thread name", exact: true })
    .fill(longTitle);
  await page
    .getByRole("button", { name: "Save thread name", exact: true })
    .click();
  const sidebar = page.locator(".work-sidebar");
  const row = sidebar.getByRole("button", {
    name: new RegExp(`^${longTitle} Execute`, "u"),
  });
  const action = sidebar.getByRole("button", {
    name: `Thread actions for ${longTitle}`,
    exact: true,
  });
  for (const textSize of ["compact", "comfortable", "large"]) {
    await page.evaluate((size) => {
      document.documentElement.dataset.textSize = size;
    }, textSize);
    await expect(row).toBeVisible();
    await expect(row).toHaveAttribute("title", new RegExp(longTitle, "u"));
    await expect(row).toHaveAttribute("title", /Execute/u);
    const title = row.locator(".shared-workspace-thread-copy > strong");
    const [geometry, rowBounds, actionBounds] = await Promise.all([
      title.evaluate((element) => {
        const bounds = element.getBoundingClientRect();
        const style = getComputedStyle(element);
        return {
          height: bounds.height,
          right: bounds.right,
          lineHeight: Number.parseFloat(style.lineHeight),
          clientWidth: element.clientWidth,
          scrollWidth: element.scrollWidth,
          textOverflow: style.textOverflow,
        };
      }),
      row.boundingBox(),
      action.boundingBox(),
    ]);
    expect(rowBounds!.height).toBeLessThanOrEqual(44);
    expect(geometry.height).toBeLessThanOrEqual(geometry.lineHeight + 1);
    expect(geometry.scrollWidth).toBeGreaterThan(geometry.clientWidth);
    expect(geometry.textOverflow).toBe("ellipsis");
    expect(geometry.right).toBeLessThanOrEqual(actionBounds!.x);
    await row.focus();
    await page.keyboard.press("Tab");
    await expect(action).toBeFocused();
  }
  await action.press("ArrowDown");
  const rename = page.getByRole("menuitem", {
    name: `Rename ${longTitle}`,
    exact: true,
  });
  await expect(rename).toBeFocused();
  const accessibility = await new AxeBuilder({ page })
    .include(".thread-actions-content")
    .analyze();
  expect(
    accessibility.violations.filter((violation) =>
      ["critical", "serious"].includes(violation.impact ?? ""),
    ),
  ).toEqual([]);
  await rename.press("Escape");
  await expect(action).toBeFocused();
  await sidebar.screenshot({
    path: "output/playwright/sidebar-compact-desktop-large.png",
  });
});

test("workspace destinations, search and folding remain usable at minimum width", async ({
  page,
}, testInfo) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto("/?fixture=operations-studio");
  const sidebar = page.locator(".work-sidebar");
  const resize = sidebar.getByRole("separator", {
    name: "Resize Workspace sidebar",
  });
  const recent = sidebar.getByRole("button", {
    name: "Collapse Recent threads",
  });
  const audit = sidebar.getByRole("button", { name: /^Audit ipc boundary/ });
  const search = sidebar.getByRole("searchbox", { name: "Search threads" });
  await expect(audit).toBeVisible();
  await page.evaluate(() => {
    document.documentElement.dataset.theme = "light";
  });
  await page.screenshot({ path: testInfo.outputPath("sidebar-day.png") });
  await recent.press("Enter");
  await expect(audit).toBeHidden();
  await expect(
    sidebar.getByRole("button", { name: "Expand Recent threads" }),
  ).toBeFocused();
  await expect(
    sidebar.getByRole("button", { name: /^Harden desktop agent bootstrap/ }),
  ).toBeVisible();
  await sidebar
    .getByRole("button", { name: "Collapse Colossus threads" })
    .click();
  await page.keyboard.press("Control+k");
  await expect(search).toBeFocused();
  await search.fill("Audit");
  await expect(audit).toBeVisible();
  await sidebar.getByRole("button", { name: "Clear search" }).press("Enter");
  await expect(search).toHaveValue("");
  await expect(search).toBeFocused();
  await expect(audit).toBeHidden();
  await sidebar
    .getByRole("button", { name: "Expand Recent threads" })
    .press("Space");
  await expect(audit).toBeVisible();
  await resize.press("Home");
  await expect(resize).toHaveAttribute("aria-valuenow", "260");
  for (const [palette, textSize] of [
    ["neutral", "comfortable"],
    ["hacker", "large"],
    ["black", "comfortable"],
    ["limewire", "large"],
    ["colossus", "compact"],
  ] as const) {
    await page.evaluate(
      ({ palette, textSize }) => {
        Object.assign(document.documentElement.dataset, {
          theme: "dark",
          palette,
          textSize,
        });
      },
      { palette, textSize },
    );
    const destinations = sidebar.getByRole("navigation", {
      name: "Workspace destinations",
    });
    await expect(destinations.getByRole("button")).toHaveCount(8);
    await expect(
      destinations.getByRole("button", { name: "Settings" }),
    ).toBeInViewport();
    for (const region of [
      sidebar,
      sidebar.locator(".space-tree-scroll"),
      destinations,
    ]) {
      expect(
        await region.evaluate((el) => el.scrollWidth - el.clientWidth),
      ).toBeLessThanOrEqual(1);
    }
    const menu = sidebar.getByRole("button", { name: "Manage Workspaces" });
    const title = menu.getByText("Workspaces", { exact: true });
    const [a, b] = await Promise.all([menu.boundingBox(), title.boundingBox()]);
    expect(Math.abs(a!.y + a!.height / 2 - b!.y - b!.height / 2)).toBeLessThan(
      2,
    );
    await sidebar.screenshot({
      path: testInfo.outputPath(`sidebar-${palette}.png`),
    });
  }
});

test("Workspaces switches directly without scrolling through the thread list", async ({
  page,
}, testInfo) => {
  await page.setViewportSize({ width: 1280, height: 760 });
  await page.goto("/?fixture=operations-studio");
  const menu = page.getByRole("button", { name: "Manage Workspaces" });
  const target = page.getByRole("button", { name: "Switch to Research Lab" });
  await menu.press("Enter");
  await expect(target).toBeVisible();
  await target.focus();
  await page
    .locator(".work-sidebar")
    .screenshot({ path: testInfo.outputPath("sidebar-switch.png") });
  await target.press("Escape");
  await expect(menu).toBeFocused();
  await expect(target).toBeHidden();
  await menu.press("Enter");
  await target.press("Enter");
  await expect(
    page.getByRole("button", { name: "New thread in Research Lab" }),
  ).toBeEnabled();
  await expect(menu).toBeFocused();

  await page.getByRole("button", { name: "Close tool pane" }).click();
  await page.setViewportSize({ width: 390, height: 740 });
  await page.evaluate(() => {
    document.documentElement.dataset.textSize = "large";
  });
  const open = page.getByRole("button", { name: "Open work navigation" });
  await open.click();
  const close = page.getByRole("button", {
    name: "Close navigation",
    exact: true,
  });
  const settings = page
    .locator(".work-sidebar")
    .getByRole("button", { name: "Settings", exact: true });
  await expect(close).toBeFocused();
  await close.press("Shift+Tab");
  await expect(settings).toBeFocused();
  await settings.press("Tab");
  await expect(close).toBeFocused();
  await page.screenshot({ path: testInfo.outputPath("sidebar-drawer.png") });
  await menu.press("Enter");
  const back = page.getByRole("button", { name: "Switch to Colossus" });
  await expect(back).toBeInViewport();
  await back.press("Escape");
  await expect(menu).toBeFocused();
  await expect(
    page.getByRole("dialog", { name: "Workspace navigation" }),
  ).toBeVisible();
  await menu.press("Enter");
  await back.press("Enter");
  await expect(open).toBeFocused();
});
