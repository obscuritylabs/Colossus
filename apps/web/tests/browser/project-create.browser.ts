import { expect, test } from "@playwright/test";
import { browserFixture } from "./fixture";
import { appearanceCases, selectAppearance } from "./appearance";

test("a global administrator can create the first project", async ({
  page,
}) => {
  const fixture = await browserFixture(page, {
    globalAdmin: true,
    emptyProjects: true,
  });
  await page.goto("/admin/projects");
  await page.getByRole("link", { name: "Create project", exact: true }).click();
  await expect(page).toHaveURL("/projects/new");
  await expect(
    page.getByRole("heading", { name: "Create project", level: 1 }),
  ).toBeVisible();

  await page.reload();
  await page
    .getByRole("textbox", { name: "Name", exact: true })
    .fill("First project");
  await page.getByRole("button", { name: "Save project", exact: true }).click();
  await expect(page).toHaveURL("/projects");
  await expect(
    page.getByRole("link", { name: "First project", exact: true }),
  ).toBeVisible();
  fixture.verify();
});

test("a denied selected project still shows the access error", async ({
  page,
}) => {
  const fixture = await browserFixture(page);
  await page.route(
    (url) => url.pathname === "/api/projects/browser-project/nodes",
    (route) => route.fulfill({ status: 403, json: { error: "Forbidden" } }),
  );
  await page.goto("/fleet?project=browser-project");
  await expect(
    page.getByRole("heading", { name: "Page unavailable" }),
  ).toBeVisible();
  await expect(
    page.getByText(
      "Your project access is unavailable. Refresh your identity or select an authorized project.",
      { exact: true },
    ),
  ).toBeVisible();
  fixture.verify([
    "Failed to load resource: the server responded with a status of 403 (Forbidden)",
  ]);
});

for (const appearance of appearanceCases) {
  test(`project creation has its own page in ${appearance.label}`, async ({
    page,
  }) => {
    const fixture = await browserFixture(page, { globalAdmin: true });
    await selectAppearance(page, appearance);
    await page.goto("/projects");
    await page.getByRole("link", { name: "New project", exact: true }).click();
    await expect(page).toHaveURL(/\/projects\/new$/u);
    await expect(
      page.getByRole("heading", { name: "Create project", level: 1 }),
    ).toBeVisible();
    await expect(
      page.getByRole("table", { name: "Projects", exact: true }),
    ).toHaveCount(0);
    await page
      .getByRole("textbox", { name: "Name", exact: true })
      .fill("New acceptance project");
    await page
      .getByRole("textbox", { name: "Description", exact: true })
      .fill("Created on a dedicated page.");
    await expect(
      page.getByRole("button", { name: "Save project", exact: true }),
    ).toBeEnabled();
    expect(
      await page.evaluate(
        () => document.documentElement.scrollWidth <= innerWidth,
      ),
    ).toBe(true);
    await page.screenshot({
      path: `output/playwright/project-create-${appearance.id}.png`,
      fullPage: true,
    });
    page.once("dialog", (dialog) => dialog.accept());
    await page.getByRole("button", { name: "Cancel", exact: true }).click();
    await expect(page).toHaveURL(/\/projects$/u);
    await page.goBack();
    await expect(page).toHaveURL(/\/projects\/new$/u);
    await page.reload();
    await page
      .getByRole("textbox", { name: "Name", exact: true })
      .fill("New acceptance project");
    await page
      .getByRole("button", { name: "Save project", exact: true })
      .click();
    await expect(page).toHaveURL(/\/projects$/u);
    await expect(
      page.getByRole("link", { name: "New acceptance project", exact: true }),
    ).toBeVisible();
    fixture.verify();
  });
}
test("project creation requires administrator access even for a direct URL", async ({
  page,
}) => {
  const fixture = await browserFixture(page);
  await page.goto("/projects/new");
  await expect(page.getByRole("alert")).toContainText(
    "Administrator access is required",
  );
  await expect(
    page.getByRole("button", { name: "Save project", exact: true }),
  ).toHaveCount(0);
  fixture.verify();
});
