import { expect, test, type Page } from "@playwright/test";
import {
  emitAppshot,
  installDesktopExtrasFixture,
} from "./support/desktop-extras";

declare global {
  interface Window {
    desktopExtrasFixture: {
      delayAttach: boolean;
      resolveAttach: (() => void) | null;
      rejectAttach: ((message: string) => void) | null;
      emit(event: string, payload: unknown): void;
    };
  }
}

const expiry =
  "This App Shot preview expired. Capture the window again to attach it.";

function previewOf(page: Page) {
  return page.getByRole("dialog", { name: "App Shot", exact: true });
}

async function startDelayedUpload(page: Page) {
  await page.evaluate(() => {
    window.desktopExtrasFixture.delayAttach = true;
  });
  await emitAppshot(page, "upload");
  const preview = previewOf(page);
  await preview
    .getByRole("button", { name: "Attach to current draft" })
    .click();
  await expect(
    preview.getByRole("button", { name: "Attaching…" }),
  ).toBeDisabled();
}

test.beforeEach(async ({ page }) => {
  await installDesktopExtrasFixture(page);
  await page.setViewportSize({ width: 1280, height: 900 });
  await page.goto("/?fixture=operations-studio&fixtureAttachments=1");
  await expect(
    page.getByRole("textbox", { name: "Prompt", exact: true }),
  ).toBeVisible();
});

test("a completed upload reaches the same draft while a newer preview stays open", async ({
  page,
}) => {
  const preview = previewOf(page);
  await startDelayedUpload(page);
  await emitAppshot(page, "newer", true, null);
  await expect(preview).toContainText("The screenshot is available.");
  await page.evaluate(() => window.desktopExtrasFixture.resolveAttach!());
  await expect(
    preview.getByRole("button", { name: "Attach to current draft" }),
  ).toBeEnabled();
  await preview.getByRole("button", { name: "Discard" }).click();
  await expect(
    page.getByRole("button", { name: "Remove owned-capture.png" }),
  ).toBeVisible();
  await expect(
    page.getByRole("button", { name: "Remove owned-capture.txt" }),
  ).toBeVisible();
});

test("a completed upload is retired if the user leaves and returns to the draft", async ({
  page,
}) => {
  await startDelayedUpload(page);
  await emitAppshot(page, "newer", false);
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await page.getByRole("button", { name: "Back to work", exact: true }).click();
  await page.evaluate(() => window.desktopExtrasFixture.resolveAttach!());
  await emitAppshot(page, "current", true, null);
  const preview = previewOf(page);
  await expect(
    preview.getByRole("button", { name: "Attach to current draft" }),
  ).toBeEnabled();
  await preview.getByRole("button", { name: "Discard" }).click();
  await expect(
    page.getByRole("button", { name: "Remove owned-capture.png" }),
  ).toHaveCount(0);
});

test("one attachment slot accepts a screenshot with text omitted or unavailable", async ({
  page,
}, testInfo) => {
  for (let index = 1; index <= 15; index += 1) {
    await page
      .getByRole("button", { name: "Attach a file", exact: true })
      .click();
    await expect(
      page.getByRole("button", { name: `Remove fixture-file-${index}.txt` }),
    ).toBeVisible();
  }
  const preview = previewOf(page);
  const attach = preview.getByRole("button", {
    name: "Attach to current draft",
  });
  const discard = preview.getByRole("button", { name: "Discard" });
  await emitAppshot(page, "with-text");
  await expect(preview).toContainText(
    "Attach uploads to Managed Local (local runtime)",
  );
  await expect(preview.getByRole("status")).toContainText(
    "One attachment slot remains.",
  );
  await expect(attach).toBeDisabled();
  await page.setViewportSize({ width: 880, height: 640 });
  await preview.screenshot({
    path: testInfo.outputPath("appshot-one-slot.png"),
  });
  await page.setViewportSize({ width: 1280, height: 900 });
  await preview
    .getByRole("checkbox", { name: "Include captured text" })
    .uncheck();
  await attach.click();
  const screenshot = page.getByRole("button", {
    name: "Remove owned-capture.png",
  });
  await expect(screenshot).toBeVisible();
  await expect(
    page.getByRole("button", { name: "Remove owned-capture.txt" }),
  ).toHaveCount(0);

  await emitAppshot(page, "image-only-full-draft", true, null);
  await expect(preview.getByRole("status")).toContainText(
    "This draft is full.",
  );
  await expect(attach).toBeDisabled();
  await discard.click();
  await screenshot.click();
  await emitAppshot(page, "image-only-one-slot", true, null);
  await attach.click();
  await expect(screenshot).toBeVisible();
});

for (const result of ["success", "failure"] as const) {
  test(`preview expiry during upload is resolved by the upload result: ${result}`, async ({
    page,
  }) => {
    await startDelayedUpload(page);
    const preview = previewOf(page);
    const expiryAlert = page.getByText(expiry, { exact: true });
    await page.evaluate((message) => {
      window.desktopExtrasFixture.emit("appshot-error", {
        captureId: "upload",
        message,
      });
    }, expiry);
    await expect(preview).toBeVisible();
    await expect(expiryAlert).toHaveCount(0);

    if (result === "success") {
      await page.evaluate(() => window.desktopExtrasFixture.resolveAttach!());
      await expect(
        page.getByRole("button", { name: "Remove owned-capture.png" }),
      ).toBeVisible();
      await expect(expiryAlert).toHaveCount(0);
    } else {
      await page.evaluate(() =>
        window.desktopExtrasFixture.rejectAttach!("Upload failed"),
      );
      await expect(expiryAlert).toBeVisible();
      await expect(
        page.getByRole("button", { name: "Remove owned-capture.png" }),
      ).toHaveCount(0);
    }
    await expect(preview).toHaveCount(0);
  });
}
