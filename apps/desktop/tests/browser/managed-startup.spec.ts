import { expect, test, type Page } from "@playwright/test";
import { openWorkspaceWithPausedClock } from "./support/paused-workspace";

type Phase = "starting" | "ready" | "failed";

function status(phase: Phase, external: boolean) {
  const targetId = "local-workspace";
  const workspace = {
    workspaceId: targetId,
    displayName: "Saved workspace",
    displayPath: "/workspace",
  };
  const message = phase === "failed" ? "Managed Local could not start." : phase;
  const snapshot = {
    releaseChannel: "development",
    connection: {
      state: phase === "ready" ? "connected" : phase,
      targetId,
      message,
    },
    selectedTargetId: targetId,
    selectedSpaceId: targetId,
    managedState: phase,
    workspace,
    spaces: [
      {
        spaceId: targetId,
        targetId,
        displayName: workspace.displayName,
        displayPath: workspace.displayPath,
        selected: true,
        archived: false,
        providerConfigured: true,
        lastOpenedAtMs: 0,
        lastActivityAt: null,
        attentionCount: 0,
        state: phase,
        message,
      },
    ],
    targets: [
      {
        targetId,
        kind: "managed_local",
        label: workspace.displayName,
        state: phase,
        message,
        selected: true,
        workspace,
        terminalAvailable: false,
        failureCode: null,
      },
    ],
    provider: { configured: true, kind: "openai_compatible", model: "fixture" },
    codexAuth: { state: "unavailable", message: "" },
    managedModelConfiguration: { providers: [], models: [], roles: {} },
    accessProfile: "minimal",
    executionBoundary: "offline_isolated",
    approvalMode: "ask",
    terminalEnabled: false,
    additionalCaBundle: {
      configured: false,
      certificateCount: 0,
      fingerprintsSha256: [],
    },
    clientIdentity: { configured: false, leafFingerprintSha256: null },
    capabilities: {
      delegation: false,
      plugins: false,
      tui: false,
      shellTerminal: false,
      files: false,
      artifacts: false,
      planContinuation: false,
      updateAvailable: false,
      agentWorkflows: false,
      attachments: false,
    },
  };
  if (!external) return snapshot;
  return {
    ...snapshot,
    selectedTargetId: "external-target",
    connection: {
      state: "connected",
      targetId: "external-target",
      message: "External target ready.",
    },
    targets: [
      { ...snapshot.targets[0], selected: false },
      {
        ...snapshot.targets[0],
        targetId: "external-target",
        kind: "external_daemon",
        state: "ready",
        label: "External target",
        workspace: null,
      },
    ],
  };
}

interface StartupFixture {
  finish(phase: "ready" | "failed"): void;
  sendStarting(): void;
  historyTargets: string[];
  statusPolls: number;
}

declare global {
  interface Window {
    managedStartup: StartupFixture;
  }
}

async function openStartup(
  page: Page,
  mode: "managed" | "ready" | "external" = "managed",
) {
  await page.setViewportSize({ width: 1440, height: 960 });
  await page.addInitScript(
    ({ starting, ready, failed, alreadyReady }) => {
      let current = alreadyReady ? ready : starting;
      let callbackId = 0;
      const fixture: StartupFixture = {
        historyTargets: [],
        statusPolls: 0,
        finish() {
          throw new Error("Initialization has not started");
        },
        sendStarting() {
          throw new Error("Initialization has not started");
        },
      };
      window.managedStartup = fixture;
      Object.assign(window, {
        __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} },
        __TAURI_INTERNALS__: {
          transformCallback: () => ++callbackId,
          unregisterCallback() {},
          async invoke(command: string, args: Record<string, unknown> = {}) {
            if (command === "initialize_desktop") {
              const channel = args.onStarting as {
                onmessage: (value: ReturnType<typeof status>) => void;
              };
              fixture.sendStarting = () => channel.onmessage(starting);
              if (alreadyReady) return ready;
              fixture.sendStarting();
              return new Promise<ReturnType<typeof status>>((resolve) => {
                fixture.finish = (phase) => {
                  current = phase === "ready" ? ready : failed;
                  resolve(current);
                };
              });
            }
            if (command === "desktop_status") {
              fixture.statusPolls++;
              return current;
            }
            if (command === "list_runs") {
              fixture.historyTargets.push(String(args.targetId));
              return {
                runs: [
                  {
                    runId: "run-1",
                    sessionId: "thread-1",
                    title: "Recovered conversation",
                    mode: "execute",
                    role: "primary",
                    status: "completed",
                    createdAt: "2026-11-18T00:00:00Z",
                    updatedAt: "2026-11-18T00:00:00Z",
                    lastSequence: 1,
                    pendingInteractionCount: 0,
                    terminal: null,
                    etag: "1",
                    archived: false,
                  },
                ],
                nextPageToken: "",
              };
            }
            if (command === "desktop_release_metadata")
              return { channel: "development" };
            if (command === "plugin:event|listen") return ++callbackId;
            if (command === "plugin:event|unlisten") return null;
            if (
              command === "list_setup_packages" ||
              command === "list_asides" ||
              command === "list_desktop_always_on"
            )
              return [];
            throw {
              code: "unavailable",
              message: "Unavailable in the startup fixture.",
            };
          },
        },
      });
    },
    {
      starting: status("starting", mode === "external"),
      ready: status("ready", mode === "external"),
      failed: status("failed", mode === "external"),
      alreadyReady: mode === "ready",
    },
  );
  await openWorkspaceWithPausedClock(page, "/");
}

const historyRow = (page: Page) =>
  page
    .locator(".work-sidebar")
    .getByRole("button", { name: /^Recovered conversation Execute/ });

test("managed readiness displays history before the first health poll", async ({
  page,
}) => {
  await openStartup(page);
  expect(
    await page.evaluate(() => window.managedStartup.historyTargets),
  ).toEqual([]);
  await page.evaluate(() => window.managedStartup.finish("ready"));
  await expect(historyRow(page)).toBeVisible();
  expect(await page.evaluate(() => window.managedStartup.statusPolls)).toBe(0);
  expect(
    await page.evaluate(() => window.managedStartup.historyTargets),
  ).toEqual(["local-workspace"]);
  // The independent conversation refresh runs at three seconds.
  await page.clock.fastForward(3_000);
  await expect
    .poll(() =>
      page.evaluate(() => window.managedStartup.historyTargets.length),
    )
    .toBe(2);
  await page.clock.fastForward(2_000);
  await expect
    .poll(() => page.evaluate(() => window.managedStartup.statusPolls))
    .toBeGreaterThan(0);
  expect(
    await page.evaluate(() => window.managedStartup.historyTargets),
  ).toEqual(["local-workspace", "local-workspace"]);
});

test("a failed managed launch shows the failure without fetching history", async ({
  page,
}) => {
  await openStartup(page);
  await page.evaluate(() => window.managedStartup.finish("failed"));
  await expect(
    page.getByText("Managed Local could not start.", { exact: true }).first(),
  ).toBeVisible();
  expect(
    await page.evaluate(() => window.managedStartup.historyTargets),
  ).toEqual([]);
  expect(await page.evaluate(() => window.managedStartup.statusPolls)).toBe(0);
});

test("a late starting snapshot cannot replace an already-ready connection", async ({
  page,
}) => {
  await openStartup(page, "ready");
  await expect(historyRow(page)).toBeVisible();
  await page.evaluate(() => window.managedStartup.sendStarting());
  await page.clock.runFor(100);
  await expect(historyRow(page)).toBeVisible();
  expect(
    await page.evaluate(() => window.managedStartup.historyTargets),
  ).toEqual(["local-workspace"]);
});

test("an external target loads its history while the managed sidecar is starting", async ({
  page,
}) => {
  await openStartup(page, "external");
  await expect(historyRow(page)).toBeVisible();
  await page.evaluate(() => window.managedStartup.finish("failed"));
  await page.clock.runFor(100);
  await expect(historyRow(page)).toBeVisible();
  expect(
    await page.evaluate(() => window.managedStartup.historyTargets),
  ).toEqual(["external-target"]);
  expect(await page.evaluate(() => window.managedStartup.statusPolls)).toBe(0);
});
