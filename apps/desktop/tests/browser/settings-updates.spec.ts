import { expect, test, type Page } from "@playwright/test";

test.beforeEach(async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 900 });
  await page.goto("/?fixture=operations-studio");
});

async function installNativeSettingsMock(
  page: Page,
  mode: "idle" | "waiting" | "failed",
) {
  await page.evaluate(async (mode) => {
    const modulePath = "/src/components/ManagedSettingsPane.tsx";
    const { buildManagedSettingsFixture } = await import(modulePath);
    const snapshot = buildManagedSettingsFixture({
      selectedSpaceId: "fixture-managed-local",
      spaces: [
        {
          spaceId: "fixture-managed-local",
          displayName: "Colossus",
          displayPath: "~/Colossus",
          archived: false,
        },
      ],
      managedModelConfiguration: { providers: [], models: [], roles: {} },
      accessProfile: "allow_all",
      executionBoundary: "full_access",
    });
    const workspace = snapshot.spaces[0];
    workspace.pendingGlobalRevision = null;
    workspace.status = "active";
    workspace.configuration.acceptedGlobalRevision =
      snapshot.globalConfiguration.revision;
    const mock = {
      snapshot,
      mode,
      syncCalls: 0,
      applyCalls: 0,
      failApply: false,
      workspaceRequests: [] as any[],
    };
    const host = window as unknown as Record<string, any>;
    host.settingsUpdateMock = mock;
    const apply = () => {
      workspace.pendingGlobalRevision = null;
      workspace.status = "active";
      workspace.statusMessage = "Settings applied";
      workspace.configuration.acceptedGlobalRevision =
        snapshot.globalConfiguration.revision;
      for (const descriptor of snapshot.fieldDescriptors) {
        const local = workspace.configuration.fieldOverrides.find(
          (field: any) => field.fieldId === descriptor.id,
        );
        const global = snapshot.globalConfiguration.defaults.revisions
          .at(-1)
          .value.fieldOverrides.find(
            (field: any) => field.fieldId === descriptor.id,
          );
        const effective = workspace.effectiveValues.find(
          (value: any) => value.fieldId === descriptor.id,
        );
        if (effective) {
          effective.value =
            local?.value ?? global?.value ?? descriptor.defaultValue;
          effective.source = local ? "space" : global ? "global" : "built_in";
        }
      }
    };
    host.__TAURI_INTERNALS__ = {
      invoke: async (command: string, args: any) => {
        if (command === "list_setup_packages") return [];
        if (command === "get_managed_configuration")
          return structuredClone(snapshot);
        if (command === "save_space_configuration") {
          mock.workspaceRequests.push(structuredClone(args.request));
          workspace.configuration.fieldOverrides = args.request.fieldOverrides;
          apply();
          return structuredClone(snapshot);
        }
        if (command === "save_global_defaults") {
          snapshot.globalConfiguration.revision++;
          const revision = snapshot.globalConfiguration.revision;
          snapshot.globalConfiguration.defaults.currentRevision = revision;
          snapshot.globalConfiguration.defaults.revisions.push({
            revision,
            value: args.request,
          });
          workspace.pendingGlobalRevision = revision;
          workspace.status = "update_available";
          return structuredClone(snapshot);
        }
        if (command === "sync_managed_configuration") {
          mock.syncCalls++;
          if (!workspace.pendingGlobalRevision) return null;
          if (mock.mode === "idle") apply();
          else {
            workspace.status =
              mock.mode === "waiting" ? "update_waiting" : "update_failed";
            workspace.statusMessage =
              mock.mode === "waiting"
                ? "Global changes saved. They will apply automatically when active work finishes."
                : "Global changes are saved but could not be applied. Retry to see the error.";
          }
          return structuredClone(snapshot);
        }
        if (command === "apply_space_configuration") {
          mock.applyCalls++;
          if (mock.failApply)
            throw {
              code: "configuration",
              message: "The provider configuration is unavailable.",
              retryable: true,
              outcomeUnknown: false,
              violations: [],
            };
          apply();
          return structuredClone(snapshot);
        }
        throw new Error(`Unexpected settings test command: ${command}`);
      },
    };
  }, mode);
}

async function saveGlobalTurns(page: Page) {
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await page.getByRole("button", { name: "Global", exact: true }).click();
  await page
    .getByRole("navigation", { name: "Settings sections" })
    .getByRole("button", { name: "Defaults", exact: true })
    .click();
  await page.getByRole("spinbutton", { name: "Maximum turns" }).fill("75");
  await page
    .getByRole("button", { name: "Save global changes", exact: true })
    .click();
}

test("Global defaults persist the Code Mode interface, keyboard-entered list and role defaults", async ({
  page,
}) => {
  await installNativeSettingsMock(page, "idle");
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await page.getByRole("button", { name: "Global", exact: true }).click();
  await page
    .getByRole("navigation", { name: "Settings sections" })
    .getByRole("button", { name: "Defaults", exact: true })
    .click();
  await page.getByRole("combobox", { name: "Default tool interface" }).click();
  await page.getByRole("option", { name: "hybrid", exact: true }).click();
  const allowed = page.getByRole("textbox", {
    name: "Allowed tool interfaces",
  });
  await allowed.fill("hybrid");
  await allowed.press("End");
  await allowed.press("Enter");
  await allowed.pressSequentially("code_only");
  await expect(allowed).toHaveValue("hybrid\ncode_only");
  const roles = page.getByRole("textbox", { name: "Role tool interfaces" });
  await roles.fill('{"primary":"code_only"}');
  await roles.press("Tab");
  await page
    .getByRole("button", { name: "Save global changes", exact: true })
    .click();
  await expect(page.locator(".managed-settings-actions")).toContainText(
    "All changes saved and applied",
  );
  const saved = await page.evaluate(
    () =>
      (
        window as any
      ).settingsUpdateMock.snapshot.globalConfiguration.defaults.revisions.at(
        -1,
      ).value.fieldOverrides,
  );
  expect(saved).toEqual(
    expect.arrayContaining([
      { fieldId: "agent.toolInterface", value: "hybrid" },
      {
        fieldId: "agent.allowedToolInterfaces",
        value: ["hybrid", "code_only"],
      },
      { fieldId: "agent.roleToolInterfaces", value: { primary: "code_only" } },
    ]),
  );
});

test("browser settings persist globally and support workspace overrides and inheritance", async ({
  page,
}) => {
  await installNativeSettingsMock(page, "idle");
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await page.getByRole("button", { name: "Global", exact: true }).click();
  const sections = page.getByRole("navigation", { name: "Settings sections" });
  await sections.getByRole("button", { name: "Browser", exact: true }).click();
  const enabled = page.getByRole("switch", { name: "Browser access" });
  await expect(enabled).toBeChecked();
  await enabled.focus();
  await page.keyboard.press("Space");
  await expect(enabled).not.toBeChecked();
  await page
    .getByRole("spinbutton", { name: "Maximum browser tabs" })
    .fill("3");
  await page
    .getByRole("button", { name: "Save global changes", exact: true })
    .click();
  await expect(page.locator(".managed-settings-actions")).toContainText(
    "All changes saved and applied",
  );
  await page.getByRole("button", { name: "Workspace", exact: true }).click();
  await sections.getByRole("button", { name: "Browser", exact: true }).click();
  await expect(enabled).not.toBeChecked();
  const tabs = page.getByRole("spinbutton", { name: "Maximum browser tabs" });
  await expect(tabs).toHaveValue("3");
  await tabs.fill("2");
  await page
    .getByRole("button", { name: "Apply Workspace changes", exact: true })
    .click();
  expect(
    await page.evaluate(
      () =>
        (window as any).settingsUpdateMock.workspaceRequests.at(-1)
          .fieldOverrides,
    ),
  ).toContainEqual({ fieldId: "browser.maxTabs", value: 2 });
  await page
    .getByRole("group", { name: "Maximum browser tabs" })
    .getByRole("button", { name: "Inherit" })
    .click();
  await page
    .getByRole("button", { name: "Apply Workspace changes", exact: true })
    .click();
  await expect(tabs).toHaveValue("3");
});

test("pending global updates and workspace edits share a single footer action", async ({
  page,
}) => {
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  const footer = page.locator(".managed-settings-actions");
  await expect(
    page
      .locator(".settings-context-actions")
      .getByRole("button", { name: /apply/i }),
  ).toHaveCount(0);
  await expect(
    footer.getByRole("button", { name: "Apply global updates" }),
  ).toBeEnabled();
  await expect(
    footer.getByRole("button", { name: "Apply Workspace changes" }),
  ).toHaveCount(0);
  await page.getByRole("spinbutton", { name: "Maximum turns" }).fill("60");
  await expect(footer).toContainText("Saved global updates will be included");
  await expect(
    footer.getByRole("button", { name: "Apply global updates" }),
  ).toHaveCount(0);
  await footer.getByRole("button", { name: "Apply Workspace changes" }).click();
  await expect(footer).toContainText("All changes saved and applied");
  await expect(footer.getByRole("button")).toHaveCount(0);
});

test("saved global edits apply automatically to idle workspaces", async ({
  page,
}) => {
  await installNativeSettingsMock(page, "idle");
  await saveGlobalTurns(page);
  const footer = page.locator(".managed-settings-actions");
  await expect(footer).toContainText("All changes saved and applied");
  await expect(footer.getByRole("button")).toHaveCount(0);
  await page.getByRole("button", { name: "Workspace", exact: true }).click();
  await expect(
    page.getByRole("spinbutton", { name: "Maximum turns" }),
  ).toHaveValue("75");
  expect(
    await page.evaluate(() => (window as any).settingsUpdateMock.applyCalls),
  ).toBe(0);
});

test("redirect limits persist globally, allow a zero workspace override, and inherit again", async ({
  page,
}) => {
  await installNativeSettingsMock(page, "idle");
  await page.getByRole("button", { name: "Settings", exact: true }).click();
  await page.getByRole("button", { name: "Global", exact: true }).click();
  await page
    .getByRole("navigation", { name: "Settings sections" })
    .getByRole("button", { name: "Defaults", exact: true })
    .click();
  const redirects = page.getByRole("spinbutton", { name: "Maximum redirects" });
  await expect(redirects).toHaveValue("10");
  await expect(redirects).toHaveAttribute("min", "0");
  await expect(redirects).toHaveAttribute("max", "20");
  await redirects.fill("4");
  await page
    .getByRole("button", { name: "Save global changes", exact: true })
    .click();
  expect(
    await page.evaluate(
      () =>
        (
          window as any
        ).settingsUpdateMock.snapshot.globalConfiguration.defaults.revisions.at(
          -1,
        ).value.fieldOverrides,
    ),
  ).toContainEqual({ fieldId: "network.maxRedirects", value: 4 });

  await page.getByRole("button", { name: "Workspace", exact: true }).click();
  await expect(redirects).toHaveValue("4");
  await redirects.fill("0");
  await page
    .getByRole("button", { name: "Apply Workspace changes", exact: true })
    .click();
  await expect(redirects).toHaveValue("0");
  expect(
    await page.evaluate(
      () =>
        (window as any).settingsUpdateMock.workspaceRequests.at(-1)
          .fieldOverrides,
    ),
  ).toContainEqual({ fieldId: "network.maxRedirects", value: 0 });

  const row = page.locator(".managed-field-row").filter({ has: redirects });
  await row.getByRole("button", { name: "Inherit", exact: true }).click();
  await expect(redirects).toHaveValue("4");
  await page
    .getByRole("button", { name: "Apply Workspace changes", exact: true })
    .click();
  await expect(redirects).toHaveValue("4");
  expect(
    await page.evaluate(
      () =>
        (window as any).settingsUpdateMock.workspaceRequests.at(-1)
          .fieldOverrides,
    ),
  ).not.toContainEqual(
    expect.objectContaining({ fieldId: "network.maxRedirects" }),
  );
});

test("waiting updates stay visible and a background apply preserves unsaved edits", async ({
  page,
}) => {
  await installNativeSettingsMock(page, "waiting");
  await saveGlobalTurns(page);
  await page.getByRole("button", { name: "Workspace", exact: true }).click();
  const footer = page.locator(".managed-settings-actions");
  await expect(footer).toContainText("automatically when active work finishes");
  await expect(footer.getByRole("button")).toHaveCount(0);
  await page.setViewportSize({ width: 700, height: 900 });
  await expect(footer.getByRole("status")).toBeVisible();
  await page.getByRole("spinbutton", { name: "Maximum turns" }).fill("60");
  await page.evaluate(async () => {
    (window as any).settingsUpdateMock.mode = "idle";
    // Reuse Vite's loaded URL, including its HMR timestamp, to notify the UI's listeners.
    const modulePath = performance
      .getEntriesByType("resource")
      .find(
        (entry) =>
          new URL(entry.name).pathname === "/src/managed-settings-updates.ts",
      )?.name;
    if (!modulePath) throw new Error("Settings update module was not loaded");
    await (await import(modulePath)).syncSavedSettings();
  });
  await expect(
    page.getByRole("spinbutton", { name: "Maximum turns" }),
  ).toHaveValue("60");
  await expect(footer).toContainText("Unsaved changes");
  await footer.getByRole("button", { name: "Discard" }).click();
  await expect(
    page.getByRole("spinbutton", { name: "Maximum turns" }),
  ).toHaveValue("75");
  await expect(footer.getByRole("button")).toHaveCount(0);
  await page.screenshot({
    path: "output/playwright/settings-updates-saved.png",
  });
});

test("a failed automatic update offers retry and keeps the native error visible", async ({
  page,
}) => {
  await installNativeSettingsMock(page, "failed");
  await saveGlobalTurns(page);
  await page.getByRole("button", { name: "Workspace", exact: true }).click();
  const footer = page.locator(".managed-settings-actions");
  await page.evaluate(() => {
    (window as any).settingsUpdateMock.failApply = true;
  });
  await footer.getByRole("button", { name: "Retry global update" }).click();
  await expect(footer.getByRole("alert")).toContainText(
    "provider configuration is unavailable",
  );
  await page.evaluate(() => {
    (window as any).settingsUpdateMock.failApply = false;
  });
  await footer.getByRole("button", { name: "Retry global update" }).click();
  await expect(footer).toContainText("All changes saved and applied");
  await expect(footer.getByRole("button")).toHaveCount(0);
});
