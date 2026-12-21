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
  runReads: string[];
  watchRequests: { runId: string; afterSequence: number }[];
  delayedRun?: string;
  finishRead?: () => void;
  finishWatch?: () => void;
  searches: string[];
  finishPage?: () => void;
  delayNextHistory?: boolean;
  finishHistory?: () => void;
  archivedRun?: string;
  completedAnswer?: string;
  dictationAborts: number;
  createRequests: number;
  sessionReads: (string | null)[];
  rebuilding: boolean;
  disconnected?: boolean;
  threadCount: number;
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
        runReads: [],
        watchRequests: [],
        searches: [],
        dictationAborts: 0,
        createRequests: 0,
        sessionReads: [],
        rebuilding: false,
        threadCount: 1,
        statusPolls: 0,
        finish() {
          throw new Error("Initialization has not started");
        },
        sendStarting() {
          throw new Error("Initialization has not started");
        },
      };
      window.managedStartup = fixture;
      const head = (index: number) => ({
        runId: `run-${index}`,
        sessionId: `thread-${index}`,
        title:
          index === 1 ? "Recovered conversation" : `Recovered thread ${index}`,
        threadTitleRevision: 0,
        mode: "execute",
        role: "primary",
        status: "completed",
        createdAt: "2026-11-18T00:00:00Z",
        updatedAt: "2026-11-18T00:00:00Z",
        startedAt: null,
        finishedAt: null,
        lastSequence: 1,
        pendingInteractionCount: 0,
        terminal: fixture.completedAnswer
          ? {
              type: "result",
              result: {
                output: fixture.completedAnswer,
                profile: "default",
                modelProfile: "default",
                providerProfile: "default",
                model: "fixture",
                elapsedSeconds: 1,
              },
            }
          : null,
        etag: "1",
        archived: false,
      });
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
              if (fixture.disconnected)
                return {
                  ...current,
                  connection: { ...current.connection, state: "disconnected" },
                };
              return current;
            }
            if (command === "dictation_status")
              return {
                enabled: true,
                model: "Tiny English",
                spokenPunctuation: true,
              };
            if (command === "start_dictation") return "capture";
            if (command === "poll_dictation")
              return [{ type: "state", phase: "recording" }];
            if (
              command === "control_dictation" &&
              (args.request as { action: string }).action === "abort"
            ) {
              fixture.dictationAborts++;
              return [{ type: "state", phase: "stopped" }];
            }
            if (command === "create_run") {
              fixture.createRequests++;
              if ((args.request as { branch?: unknown }).branch) return head(2);
            }
            if (command === "list_threads") {
              fixture.historyTargets.push(String(args.targetId));
              if (fixture.rebuilding)
                throw {
                  code: "thread_index_rebuilding",
                  message: "The thread index is updating.",
                  retryable: true,
                  outcomeUnknown: false,
                  violations: [],
                };
              const { pageToken } = args.request as { pageToken: string };
              const offset = Number(pageToken);
              const end = Math.min(fixture.threadCount, offset + 100);
              const runs = Array.from({ length: end - offset }, (_, i) =>
                head(offset + i + 1),
              ).filter((run) => run.runId !== fixture.archivedRun);
              if (fixture.delayNextHistory) {
                fixture.delayNextHistory = false;
                await new Promise<void>((resolve) => {
                  fixture.finishHistory = resolve;
                });
              }
              return {
                runs,
                nextPageToken: end < fixture.threadCount ? String(end) : "",
              };
            }
            if (command === "archive_thread") {
              fixture.archivedRun = (args.request as { runId: string }).runId;
              return null;
            }
            if (command === "get_run") {
              const { runId } = args.request as { runId: string };
              fixture.runReads.push(runId);
              if (fixture.delayedRun === runId)
                await new Promise<void>((resolve) => {
                  fixture.finishRead = resolve;
                });
              return {
                run: head(Number(runId.slice(4))),
                pendingInteractions: [],
              };
            }
            if (command === "list_runs") {
              const { sessionId } = args.request as { sessionId?: string };
              fixture.sessionReads.push(sessionId ?? null);
              return {
                runs: sessionId ? [head(Number(sessionId.slice(7)))] : [],
                nextPageToken: "",
              };
            }
            if (command === "watch_run") {
              const { runId, afterSequence } = args.request as {
                runId: string;
                afterSequence: number;
              };
              fixture.watchRequests.push({ runId, afterSequence });
              const channel = args.onEvent as {
                onmessage(event: unknown): void;
              };
              // A large message can arrive on the ordered channel after invoke resolves.
              fixture.finishWatch = () => {
                channel.onmessage({
                  type: "update",
                  update: {
                    runId,
                    sequence: 1,
                    createdAt: "2026-11-18T00:00:00Z",
                    update: {
                      type: "output_delta",
                      delta: "Delayed answer from " + runId,
                    },
                  },
                });
                channel.onmessage({ type: "complete", runId });
              };
              return null;
            }
            if (command === "search_space_threads") {
              const { query, cursor } = args.request as {
                query: string;
                cursor: string;
              };
              fixture.searches.push(query + cursor);
              if (cursor)
                await new Promise<void>((resolve) => {
                  fixture.finishPage = resolve;
                });
              return {
                results: [
                  {
                    ...head(cursor ? 2 : 1),
                    title: query + (cursor ? " old page" : " match"),
                    targetId: "local-workspace",
                    spaceId: "local-workspace",
                    spaceName: "Saved workspace",
                    threadArchived: false,
                    attention: false,
                  },
                ],
                nextCursor: query === "first" && !cursor ? "-next" : "",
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

test("the sidebar lists 100 threads in one read and opens only the selected history", async ({
  page,
}) => {
  await openStartup(page);
  await page.evaluate(() => {
    window.managedStartup.threadCount = 1_024;
    window.managedStartup.finish("ready");
  });
  await expect(historyRow(page)).toBeVisible();
  await page.clock.fastForward(100);
  await expect(page.locator('[data-history-row="run-1"]')).toHaveAttribute(
    "aria-setsize",
    "100",
  );
  expect(
    await page.evaluate(() => ({
      pages: window.managedStartup.historyTargets,
      details: window.managedStartup.runReads,
      sessions: window.managedStartup.sessionReads,
    })),
  ).toEqual({ pages: ["local-workspace"], details: [], sessions: [] });
  await historyRow(page).press("Enter");
  await expect
    .poll(() => page.evaluate(() => window.managedStartup.sessionReads))
    .toEqual(["thread-1"]);
  expect(await page.evaluate(() => window.managedStartup.runReads)).toEqual([
    "run-1",
  ]);
});

test("a recovered answer suggests a next prompt only while the draft is empty", async ({
  page,
}) => {
  await openStartup(page, "ready");
  await expect(historyRow(page)).toBeVisible();
  await page.evaluate(() => {
    window.managedStartup.completedAnswer = "Next steps:\n- Review the report.";
  });
  await historyRow(page).press("Enter");
  const prompt = page.getByRole("textbox", { name: "Prompt", exact: true });
  const suggestion = page.getByRole("button", {
    name: /Next Review the report Tab/,
  });
  await expect(suggestion).toBeVisible();
  await prompt.fill("x");
  await expect(suggestion).toHaveCount(0);
  await prompt.fill("");
  await expect(suggestion).toBeVisible();
  await prompt.press("Tab");
  await expect(prompt).toHaveValue("Review the report");
  await expect(suggestion).toHaveCount(0);
  expect(await page.evaluate(() => window.managedStartup.createRequests)).toBe(
    0,
  );
});

test("search navigation and archiving the selected thread stop dictation", async ({
  page,
}) => {
  await openStartup(page);
  await page.evaluate(() => {
    window.managedStartup.threadCount = 2;
    window.managedStartup.finish("ready");
  });
  const sidebar = page.locator(".work-sidebar");
  await sidebar
    .getByRole("button", { name: /^Recovered thread 2 Execute/ })
    .press("Enter");
  await expect
    .poll(() => page.evaluate(() => window.managedStartup.sessionReads))
    .toEqual(["thread-2"]);
  const start = page.getByRole("button", {
    name: "Start dictation",
    exact: true,
  });
  const listen = async () => {
    await start.press("Enter");
    await page.clock.runFor(300);
    await expect(page.getByText("Listening", { exact: true })).toBeVisible();
  };
  const aborts = () =>
    page.evaluate(() => window.managedStartup.dictationAborts);
  await listen();
  await sidebar.getByRole("searchbox", { name: "Search threads" }).fill("find");
  await page.clock.runFor(250);
  await sidebar.getByRole("button", { name: /^find match/ }).press("Enter");
  await expect.poll(aborts).toBe(1);
  await listen();
  const archive = async (title: string) => {
    await sidebar
      .getByRole("button", { name: "Thread actions for " + title })
      .press("Enter");
    await page
      .getByRole("menuitem", { name: "Archive " + title })
      .press("Enter");
  };
  await archive("Recovered thread 2");
  await expect(
    sidebar.getByRole("button", { name: /^Recovered thread 2 Execute/ }),
  ).toHaveCount(0);
  expect(await aborts()).toBe(1);
  await archive("Recovered conversation");
  await expect.poll(aborts).toBe(2);
  await expect(start).toBeVisible();
});

test("a delayed reply survives reopening without replaying a complete run", async ({
  page,
}) => {
  await openStartup(page, "ready");
  await historyRow(page).press("Enter");
  await expect
    .poll(() => page.evaluate(() => window.managedStartup.watchRequests))
    .toEqual([{ runId: "run-1", afterSequence: 0 }]);
  await page.evaluate(() => window.managedStartup.finishWatch!());
  const answer = page
    .locator(".conversation-timeline")
    .getByText("Delayed answer from run-1");
  await expect(answer).toBeVisible();
  await historyRow(page).press("Enter");
  await expect
    .poll(() => page.evaluate(() => window.managedStartup.sessionReads))
    .toEqual(["thread-1", "thread-1"]);
  await expect(answer).toHaveCount(1);
  expect(
    await page.evaluate(() => ({
      reads: window.managedStartup.runReads,
      watches: window.managedStartup.watchRequests,
    })),
  ).toEqual({
    reads: ["run-1", "run-1"],
    watches: [{ runId: "run-1", afterSequence: 0 }],
  });
});

test("a missing final delivery pauses only that watch until the operator resumes", async ({
  page,
}) => {
  await openStartup(page, "external");
  await page.evaluate(() => window.managedStartup.finish("ready"));
  await page.clock.runFor(250);
  await historyRow(page).press("Enter");
  const watches = () =>
    page.evaluate(() => window.managedStartup.watchRequests);
  await expect.poll(watches).toHaveLength(1);
  await page.clock.runFor(10_100);
  const paused = page.getByText("Live updates paused");
  await expect(
    page.getByText(/The run stream ended before all updates arrived/),
  ).toBeVisible();
  await page.clock.runFor(15_000);
  expect(
    await page.evaluate(() => window.managedStartup.statusPolls),
  ).toBeGreaterThanOrEqual(4);
  expect(await watches()).toHaveLength(1);
  await expect(paused).toBeVisible();
  await page
    .getByRole("button", { name: "Resume", exact: true })
    .press("Enter");
  await expect.poll(watches).toHaveLength(2);
  await page.evaluate(() => window.managedStartup.finishWatch!());
  await expect(paused).toBeHidden();
  await expect(
    page
      .locator(".conversation-timeline")
      .getByText("Delayed answer from run-1"),
  ).toBeVisible();
});

test("an Aside resumes after reconnecting while the thread index rebuilds", async ({
  page,
}) => {
  await openStartup(page, "ready");
  await historyRow(page).press("Enter");
  const watches = () =>
    page.evaluate(() => window.managedStartup.watchRequests);
  await expect.poll(watches).toHaveLength(1);
  await page.evaluate(() => window.managedStartup.finishWatch!());
  await expect(page.locator(".conversation-timeline")).toContainText(
    "Delayed answer from run-1",
  );
  await page
    .getByRole("button", { name: "Open tools", exact: true })
    .press("Enter");
  await page.getByRole("menuitemradio", { name: /^Aside/ }).press("Enter");
  const prompt = page.getByRole("textbox", {
    name: "Aside message",
    exact: true,
  });
  await prompt.fill("Check one thing");
  await prompt.press("Enter");
  await expect.poll(watches).toHaveLength(2);
  await page.evaluate(() => {
    window.managedStartup.disconnected = true;
  });
  await page.clock.fastForward(5_000);
  await expect(
    page.getByRole("button", { name: "Retry connection" }),
  ).toBeVisible();
  await page.evaluate(() => {
    window.managedStartup.disconnected = false;
    window.managedStartup.rebuilding = true;
  });
  await page.clock.fastForward(5_000);
  const indexing = page.getByText(
    "Updating the thread index. History will refresh automatically.",
  );
  await expect(indexing).toBeVisible();
  await page.evaluate(() => {
    window.managedStartup.rebuilding = false;
  });
  await page.clock.fastForward(3_000);
  await expect(indexing).toBeHidden();
  await expect.poll(watches).toEqual([
    { runId: "run-1", afterSequence: 0 },
    { runId: "run-2", afterSequence: 0 },
    { runId: "run-2", afterSequence: 0 },
  ]);
  await page.evaluate(() => window.managedStartup.finishWatch!());
  await expect(page.getByText("Delayed answer from run-2")).toBeVisible();
});

test("a slow read of the previous thread cannot start another replay", async ({
  page,
}) => {
  await openStartup(page);
  await page.evaluate(() => {
    window.managedStartup.threadCount = 2;
    window.managedStartup.delayedRun = "run-1";
    window.managedStartup.finish("ready");
  });
  await historyRow(page).press("Enter");
  await expect
    .poll(() => page.evaluate(() => Boolean(window.managedStartup.finishRead)))
    .toBe(true);
  await page
    .locator(".work-sidebar")
    .getByRole("button", { name: /^Recovered thread 2 Execute/ })
    .press("Enter");
  await expect
    .poll(() => page.evaluate(() => window.managedStartup.sessionReads))
    .toEqual(["thread-2"]);
  await page.evaluate(() => {
    window.managedStartup.finishRead!();
    window.managedStartup.finishWatch!();
  });
  await expect(page.locator(".conversation-timeline")).toContainText(
    "Delayed answer from run-2",
  );
  expect(
    await page.evaluate(() => window.managedStartup.watchRequests),
  ).toEqual([{ runId: "run-2", afterSequence: 0 }]);
  expect(await page.evaluate(() => window.managedStartup.sessionReads)).toEqual(
    ["thread-2"],
  );
});

test("status refreshes and an old search page leave the new search alone", async ({
  page,
}) => {
  await openStartup(page, "ready");
  const sidebar = page.locator(".work-sidebar");
  const query = sidebar.getByRole("searchbox", { name: "Search threads" });
  await expect(historyRow(page)).toBeVisible();
  await query.fill("first");
  await page.clock.runFor(250);
  await expect(sidebar).toContainText("first match");
  await sidebar.getByRole("button", { name: "More results" }).press("Enter");
  await expect
    .poll(() => page.evaluate(() => Boolean(window.managedStartup.finishPage)))
    .toBe(true);
  await query.fill("second");
  await page.clock.runFor(250);
  await expect(sidebar).toContainText("second match");
  await page.evaluate(() => window.managedStartup.finishPage!());
  await page.clock.runFor(5500);
  await expect(sidebar).not.toContainText("old page");
  await expect(sidebar).toContainText("second match");
  expect(
    await page.evaluate(() => window.managedStartup.statusPolls),
  ).toBeGreaterThan(0);
  expect(await page.evaluate(() => window.managedStartup.searches)).toEqual([
    "first",
    "first-next",
    "second",
  ]);
  await sidebar.getByRole("button", { name: /^second match/ }).press("Enter");
  await expect
    .poll(() => page.evaluate(() => window.managedStartup.watchRequests))
    .toEqual([{ runId: "run-1", afterSequence: 0 }]);
  await page.evaluate(() => window.managedStartup.finishWatch!());
  await expect(page.locator(".conversation-timeline")).toContainText(
    "Delayed answer from run-1",
  );
});

test("a delayed history poll cannot resurrect an archived thread", async ({
  page,
}) => {
  await openStartup(page);
  await page.evaluate(() => {
    window.managedStartup.threadCount = 2;
    window.managedStartup.finish("ready");
  });
  const sidebar = page.locator(".work-sidebar");
  await sidebar
    .getByRole("button", { name: /^Recovered thread 2 Execute/ })
    .press("Enter");
  await expect
    .poll(() => page.evaluate(() => window.managedStartup.watchRequests.length))
    .toBe(1);
  await page.evaluate(() => {
    window.managedStartup.finishWatch!();
    window.managedStartup.delayNextHistory = true;
  });
  await page.clock.runFor(3200);
  await expect
    .poll(() =>
      page.evaluate(() => Boolean(window.managedStartup.finishHistory)),
    )
    .toBe(true);
  await sidebar
    .getByRole("button", { name: "Thread actions for Recovered conversation" })
    .press("Enter");
  await page
    .getByRole("menuitem", { name: "Archive Recovered conversation" })
    .press("Enter");
  await expect
    .poll(() =>
      page.evaluate(() => window.managedStartup.historyTargets.length),
    )
    .toBe(3);
  await expect(historyRow(page)).toHaveCount(0);
  await page.evaluate(() => window.managedStartup.finishHistory!());
  await page.clock.runFor(3200);
  await expect(historyRow(page)).toHaveCount(0);
  await expect(page.locator(".conversation-timeline")).toContainText(
    "Delayed answer from run-2",
  );
});

test("an older journal refreshes after index catch-up without reading run history", async ({
  page,
}) => {
  await openStartup(page);
  await page.evaluate(() => {
    window.managedStartup.rebuilding = true;
    window.managedStartup.finish("ready");
  });
  await expect(
    page.getByText(
      "Updating the thread index. History will refresh automatically.",
    ),
  ).toBeVisible();
  await page.evaluate(() => {
    window.managedStartup.rebuilding = false;
  });
  await page.clock.fastForward(3_000);
  await expect(historyRow(page)).toBeVisible();
  expect(
    await page.evaluate(() => window.managedStartup.historyTargets),
  ).toEqual(["local-workspace", "local-workspace"]);
  await page.evaluate(() => {
    window.managedStartup.rebuilding = true;
  });
  await page.clock.fastForward(3_000);
  const notice = page.getByText(
    "Updating the thread index. History will refresh automatically.",
  );
  await expect(notice).toBeVisible();
  await expect(historyRow(page)).toBeVisible();
  await page.evaluate(() => {
    window.managedStartup.rebuilding = false;
  });
  await page.clock.fastForward(3_000);
  await expect(notice).toBeHidden();
  await expect(historyRow(page)).toBeVisible();
  expect(await page.evaluate(() => window.managedStartup.sessionReads)).toEqual(
    [],
  );
  expect(await page.evaluate(() => window.managedStartup.runReads)).toEqual([]);
});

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
