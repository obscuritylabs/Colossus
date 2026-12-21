import { expect, test } from "@playwright/test";

function runningSession() {
  return {
    id: "shell-1",
    session_id: "chat-1",
    run_id: "run-1",
    lifetime: "workspace" as const,
    status: "running" as const,
    command: "python3 -m http.server 8000",
    cwd: "/workspace/demo",
    created_at_ms: Date.now() - 12000,
    deadline_ms: Date.now() + 900000,
    exit_code: null,
    reason: null,
    truncated: false,
    output_sequence: 1,
  };
}

test("released output reconnects, follows cursors, and confirms stop", async ({
  page,
}) => {
  const session = runningSession();
  await page.addInitScript(
    ({ session }) => {
      const host = window as unknown as {
        __TAURI_INTERNALS__: unknown;
        shellCalls: { command: string; args: Record<string, unknown> }[];
        confirmExit(): void;
        unmountShells: () => void;
      };
      host.shellCalls = [];
      let firstRead = true;
      let stopping = false;
      const exit = new Promise<void>((resolve) => {
        host.confirmExit = resolve;
      });
      host.__TAURI_INTERNALS__ = {
        invoke: async (command: string, args: Record<string, unknown> = {}) => {
          if (command === "list_setup_packages") return [];
          if (command === "list_shell_sessions")
            return { sessions: [session], next_cursor: null };
          if (!command.endsWith("shell_session")) return null;
          host.shellCalls.push({ command, args });
          if (command === "read_shell_session" && firstRead) {
            firstRead = false;
            throw new Error("Disconnected");
          }
          if (command === "stop_shell_session") stopping = true;
          // A poll may be due at the moment Stop is clicked. Hold the exit
          // independently of the stop acknowledgement until we check both.
          if (stopping && command === "read_shell_session") await exit;
          const status = stopping
            ? command === "read_shell_session"
              ? "stopped"
              : "stopping"
            : "running";
          return {
            session: { ...session, status },
            chunks:
              args.afterSequence === 0
                ? [
                    {
                      sequence: 1,
                      stdout:
                        "Listening on 8000\n<script>window.injected=true</script>\nGET / 200\n",
                      stderr: "",
                    },
                  ]
                : [],
            next_sequence: 1,
            gap: false,
          };
        },
      };
    },
    { session },
  );
  await page.goto("/?fixture=operations-studio");
  await page.evaluate(async () => {
    // Vite serves this test-only entry; the app never references it.
    const harnessPath = "/src/dev/active-shells-harness.tsx";
    const module = await import(/* @vite-ignore */ harnessPath);
    (window as unknown as { unmountShells: () => void }).unmountShells =
      module.mountLive("test-target");
  });
  const panel = page.getByRole("region", {
    name: "Active shells",
    exact: true,
  });
  await panel.getByRole("button", { name: /python3/ }).click();
  await expect(panel.getByRole("alert")).toContainText("Refresh to reconnect");
  await panel.getByRole("button", { name: "Refresh", exact: true }).click();
  const output = panel.getByLabel("Released shell output");
  await expect(output).toContainText("Listening on 8000");
  await expect(output).toContainText("<script>");
  expect(
    await page.evaluate(
      () => (window as unknown as { injected?: boolean }).injected,
    ),
  ).toBeUndefined();
  await panel.getByRole("textbox", { name: "Search shell output" }).fill("GET");
  await expect(output).toHaveText("GET / 200");
  await panel.getByRole("textbox", { name: "Search shell output" }).fill("");
  await panel.getByRole("checkbox", { name: "Follow" }).uncheck();
  await expect
    .poll(() =>
      page.evaluate(() =>
        (
          window as unknown as {
            shellCalls: { args: { afterSequence?: number } }[];
          }
        ).shellCalls.some((call) => call.args.afterSequence === 1),
      ),
    )
    .toBe(true);
  await page.screenshot({
    path: "output/playwright/colossus-active-shells.png",
  });
  await panel.getByRole("button", { name: "Stop", exact: true }).click();
  await expect(panel.getByRole("button", { name: "Stopping…" })).toBeDisabled();
  await page.evaluate(() =>
    (window as unknown as { confirmExit(): void }).confirmExit(),
  );
  await expect(panel.locator(".shells-detail strong")).toHaveText("stopped");
  await expect(panel.locator(".shells-detail")).not.toContainText("s elapsed");
  await page.evaluate(() =>
    (window as unknown as { unmountShells: () => void }).unmountShells(),
  );
  const calls = await page.evaluate(
    () => (window as unknown as { shellCalls: unknown[] }).shellCalls.length,
  );
  await page.waitForTimeout(1100);
  expect(
    await page.evaluate(
      () => (window as unknown as { shellCalls: unknown[] }).shellCalls.length,
    ),
  ).toBe(calls);
});

for (const outcome of [
  "late reply",
  "late rejection",
  "list-only exit",
  "unconfirmed stop",
  "overlapping rejections",
] as const) {
  test(
    "Active shells reconciles a pending stop after refresh (" + outcome + ")",
    async ({ page }) => {
      const session = runningSession();
      const other = { ...session, id: "shell-2", command: "second command" };
      const overlapping = outcome === "overlapping rejections";
      let exited = false;
      let replied = false;
      let refreshed = false;
      let pruned = false;
      let stops = 0;
      let releaseStop!: () => void;
      const reply = new Promise<void>((resolve) => {
        releaseStop = resolve;
      });
      await page.exposeFunction(
        "invokeShellFixture",
        async (command: string, afterSequence?: number, sessionId?: string) => {
          if (command === "list_shell_sessions") {
            if (replied) refreshed = true;
            if (overlapping)
              return { sessions: [session, other], next_cursor: null };
            if (pruned) return { sessions: [], next_cursor: null };
            // Most responses here lag behind the more recent detail read.
            const status =
              exited && outcome === "list-only exit" ? "stopped" : "running";
            return { sessions: [{ ...session, status }], next_cursor: null };
          }
          if (command === "stop_shell_session") {
            stops++;
            if (sessionId === other.id) throw new Error("Second stop failed");
            await reply;
            replied = true;
            if (
              overlapping ||
              outcome === "late rejection" ||
              outcome === "unconfirmed stop"
            )
              throw new Error("Disconnected");
            return {
              session: { ...session, status: "stopping" },
              chunks: [],
              next_sequence: 1,
              gap: false,
            };
          }
          if (exited && outcome === "list-only exit")
            throw new Error("Output unavailable");
          const stdout = stops ? "reconnected" : "ready";
          return {
            session:
              sessionId === other.id
                ? other
                : { ...session, status: exited ? "stopped" : "running" },
            chunks:
              afterSequence === 0 ? [{ sequence: 1, stdout, stderr: "" }] : [],
            next_sequence: 1,
            gap: false,
          };
        },
      );
      await page.addInitScript(() => {
        const host = window as unknown as {
          __TAURI_INTERNALS__: unknown;
          invokeShellFixture(
            command: string,
            afterSequence?: number,
            sessionId?: string,
          ): Promise<unknown>;
        };
        host.__TAURI_INTERNALS__ = {
          invoke: async (
            command: string,
            args: { afterSequence?: number; sessionId?: string } = {},
          ) => {
            if (command === "list_setup_packages") return [];
            if (!command.includes("shell_session")) return null;
            return host.invokeShellFixture(
              command,
              args.afterSequence,
              args.sessionId,
            );
          },
        };
      });
      await page.goto("/?fixture=operations-studio");
      await page.evaluate(async () => {
        const path = "/src/dev/active-shells-harness.tsx";
        const module = await import(/* @vite-ignore */ path);
        module.mountLive("test-target");
      });
      const panel = page.getByRole("region", {
        name: "Active shells",
        exact: true,
      });
      await panel.getByRole("button", { name: /python3/ }).click();
      const output = panel.getByLabel("Released shell output");
      const stop = panel.getByRole("button", { name: "Stop", exact: true });
      const refresh = panel.getByRole("button", {
        name: "Refresh",
        exact: true,
      });
      const alert = panel.getByRole("alert");
      const detail = panel.locator(".shells-detail strong");
      await expect(output).toHaveText("ready");
      await stop.click();
      await refresh.click();
      await expect(output).toHaveText("reconnected");
      await expect(
        panel.getByRole("button", { name: "Stopping…" }),
      ).toBeDisabled();
      if (overlapping) {
        await panel.getByRole("button", { name: /second command/ }).click();
        await expect(output).toHaveText("reconnected");
        await stop.click();
        await expect(alert).toContainText("Stop was not confirmed");
      } else if (outcome !== "unconfirmed stop") {
        exited = true;
        if (outcome === "list-only exit") {
          await refresh.click();
          await expect(alert).toContainText("Could not read");
        }
        await expect(detail).toHaveText("stopped");
      }
      releaseStop();
      // Wait for reconciliation after the reply, even if the command failed.
      await expect.poll(() => refreshed).toBe(true);
      expect(stops).toBe(overlapping ? 2 : 1);
      if (overlapping || outcome === "unconfirmed stop") {
        await expect(alert).toContainText("Stop was not confirmed");
        await expect(stop).toBeEnabled();
        return;
      }
      await expect(panel.locator(".shells-list")).toContainText("stopped");
      await expect(detail).toHaveText("stopped");
      await expect(panel.getByRole("button", { name: /^Stop/ })).toHaveCount(0);
      if (outcome === "list-only exit") {
        await expect(alert).toContainText("Could not read");
        pruned = true;
        await refresh.click();
        await expect(
          panel.getByText("No tracked shells in this runtime."),
        ).toBeVisible();
        await expect(detail).toHaveText("stopped");
      } else await expect(alert).toHaveCount(0);
    },
  );
}

test("a confirmed exit survives selection changes and stale discovery", async ({
  page,
}) => {
  await page.addInitScript((first) => {
    const second = { ...first, id: "shell-2", command: "other command" };
    let reported = false;
    let secondReads = 0;
    const host = window as unknown as { __TAURI_INTERNALS__: unknown };
    host.__TAURI_INTERNALS__ = {
      invoke: async (
        command: string,
        args: { sessionId: string; afterSequence: number },
      ) => {
        if (command === "list_setup_packages") return [];
        if (command === "list_shell_sessions")
          return { sessions: [first, second], next_cursor: null };
        if (command !== "read_shell_session") return null;
        // On reconnect the bridge returns a reply for the wrong shell.
        const mismatch =
          args.sessionId === second.id &&
          args.afterSequence === 0 &&
          ++secondReads === 2;
        const session =
          args.sessionId === first.id || mismatch ? first : second;
        const finished = session === first && !reported;
        if (finished) reported = true;
        return {
          session: finished
            ? { ...session, status: "exited", exit_code: 0 }
            : session,
          chunks:
            args.afterSequence === 0
              ? [
                  {
                    sequence: 1,
                    stdout: finished ? "done" : session.id,
                    stderr: "",
                  },
                ]
              : [],
          next_sequence: 1,
          gap: false,
        };
      },
    };
  }, runningSession());
  await page.goto("/?fixture=operations-studio");
  await page.evaluate(async () => {
    const path = "/src/dev/active-shells-harness.tsx";
    const module = await import(/* @vite-ignore */ path);
    module.mountLive("test-target");
  });
  const panel = page.getByRole("region", {
    name: "Active shells",
    exact: true,
  });
  const first = panel.getByRole("button", { name: /python3/ });
  const output = panel.getByLabel("Released shell output");
  const count = panel.getByText("Active shells · 1", { exact: true });
  await first.click();
  await expect(output).toHaveText("done");
  await expect(count).toBeVisible();
  await panel.getByRole("button", { name: /other command/ }).click();
  await expect(output).toHaveText("shell-2");
  await expect(first).toContainText("exited");
  await panel.getByRole("button", { name: "Refresh", exact: true }).click();
  await expect(panel.getByRole("alert")).toContainText("Could not read");
  await expect(
    panel.getByRole("button", { name: /other command/ }),
  ).toHaveAttribute("aria-pressed", "true");
  await expect(output).not.toContainText("shell-1");
  await first.click();
  await expect(output).toHaveText("shell-1");
  await expect(panel.locator(".shells-detail strong")).toHaveText(
    "exited · exit 0",
  );
  await expect(panel.getByRole("button", { name: /^Stop/ })).toHaveCount(0);
  await expect(count).toBeVisible();
});

test("unsupported runtimes do not poll and removing support cancels polling", async ({
  page,
}) => {
  await page.addInitScript(() => {
    const host = window as unknown as {
      __TAURI_INTERNALS__: unknown;
      shellListCalls: number;
    };
    host.shellListCalls = 0;
    host.__TAURI_INTERNALS__ = {
      invoke: async (command: string) => {
        if (command === "list_setup_packages") return [];
        if (command === "list_shell_sessions") {
          host.shellListCalls++;
          return { sessions: [], next_cursor: null };
        }
        return null;
      },
    };
  });
  await page.goto("/?fixture=operations-studio");
  await page.clock.install();
  await page.evaluate(async () => {
    const path = "/src/dev/active-shells-harness.tsx";
    const module = await import(/* @vite-ignore */ path);
    (window as unknown as { shellPolling: unknown }).shellPolling =
      module.mountPolling();
  });
  await expect(page.getByTestId("shell-polling")).toHaveText("0");
  const count = () =>
    page.evaluate(
      () => (window as unknown as { shellListCalls: number }).shellListCalls,
    );
  await page.clock.runFor(6000);
  expect(await count()).toBe(0);
  await page.evaluate(() =>
    (
      window as unknown as {
        shellPolling: { setScope(scope: string | null): void };
      }
    ).shellPolling.setScope("supported-runtime"),
  );
  await expect.poll(count).toBe(1);
  await page.clock.runFor(5000);
  await expect.poll(count).toBe(2);
  await page.evaluate(() =>
    (
      window as unknown as {
        shellPolling: { setScope(scope: string | null): void };
      }
    ).shellPolling.setScope(null),
  );
  // React commits the new scope asynchronously; await it before advancing time.
  await expect(page.getByTestId("shell-polling")).toHaveAttribute(
    "data-scope",
    "",
  );
  await page.clock.runFor(100);
  const stoppedCount = await count();
  await page.clock.runFor(10000);
  expect(await count()).toBe(stoppedCount);
  await page.evaluate(() =>
    (
      window as unknown as { shellPolling: { unmount(): void } }
    ).shellPolling.unmount(),
  );
});

test("shell discovery distinguishes loading, unavailable, and an empty runtime across target switches", async ({
  page,
}) => {
  await page.addInitScript(() => {
    const host = window as unknown as {
      __TAURI_INTERNALS__: unknown;
      requests: {
        targetId: string;
        resolve(value: unknown): void;
        reject(error: Error): void;
      }[];
    };
    host.requests = [];
    host.__TAURI_INTERNALS__ = {
      invoke: (command: string, args: { targetId: string }) => {
        if (command === "list_setup_packages") return Promise.resolve([]);
        if (command !== "list_shell_sessions") return Promise.resolve(null);
        return new Promise((resolve, reject) =>
          host.requests.push({ targetId: args.targetId, resolve, reject }),
        );
      },
    };
  });
  await page.goto("/?fixture=operations-studio");
  await page.clock.install();
  await page.evaluate(async () => {
    const path = "/src/dev/active-shells-harness.tsx";
    const module = await import(/* @vite-ignore */ path);
    const host = window as unknown as {
      shellPolling: { setScope(scope: string | null): void };
    };
    host.shellPolling = module.mountPolling();
    host.shellPolling.setScope("11111111-1111-4111-8111-111111111111");
  });
  const output = page.getByTestId("shell-polling");
  await expect(output).toHaveAttribute("data-loading", "true");
  await page.evaluate(() =>
    (
      window as unknown as { shellPolling: { setScope(scope: string): void } }
    ).shellPolling.setScope("22222222-2222-4222-8222-222222222222"),
  );
  await expect
    .poll(() =>
      page.evaluate(
        () => (window as unknown as { requests: unknown[] }).requests.length,
      ),
    )
    .toBe(2);
  await page.evaluate(() => {
    const requests = (
      window as unknown as {
        requests: {
          resolve(value: unknown): void;
          reject(error: Error): void;
        }[];
      }
    ).requests;
    requests[0].resolve({ sessions: [{ id: "stale" }], next_cursor: null });
    requests[1].reject(new Error("runtime restarting"));
  });
  await expect(output).toHaveText("0");
  await expect(output).toHaveAttribute("data-loading", "false");
  await expect(output).toHaveAttribute("data-error", /unavailable/);
  await page.clock.runFor(5000);
  await expect
    .poll(() =>
      page.evaluate(
        () => (window as unknown as { requests: unknown[] }).requests.length,
      ),
    )
    .toBe(3);
  await page.evaluate(() =>
    (
      window as unknown as { requests: { resolve(value: unknown): void }[] }
    ).requests[2].resolve({ sessions: [], next_cursor: null }),
  );
  await expect(output).toHaveAttribute("data-error", "");
  await expect(output).toHaveText("0");
  await page.evaluate(() =>
    (
      window as unknown as {
        shellPolling: { setScope(scope: string | null): void };
      }
    ).shellPolling.setScope(null),
  );
  await expect(output).toHaveAttribute("data-loading", "false");
});
