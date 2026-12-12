import { expect, type Page } from "@playwright/test";

export async function openSessionResources(page: Page) {
  const resources = page
    .getByRole("navigation", { name: "Session views" })
    .getByRole("button", { name: "Resources", exact: true });
  const picker = page.getByRole("button", { name: "All session views" });

  // Font metrics and the open tool pane determine how many views fit.
  await expect(resources.or(picker).first()).toBeVisible();
  if (await resources.isVisible()) {
    await resources.click();
  } else {
    await picker.click();
    await page
      .getByRole("menuitemradio", { name: "Resources", exact: true })
      .click();
  }
  await expect(resources).toHaveAttribute("aria-current", "page");
}
