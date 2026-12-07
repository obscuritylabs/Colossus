import { expect, test } from "@playwright/test";
import { createServer } from "node:http";
import { createInterface } from "node:readline";
import {
  chmod,
  cp,
  mkdir,
  mkdtemp,
  readFile,
  readdir,
  realpath,
  rm,
} from "node:fs/promises";
import { homedir, tmpdir } from "node:os";
import { join } from "node:path";
import { AcceptanceProcesses } from "./support/acceptance-processes";
import { approvalMarkerCommand } from "./support/approval-command";
import { approvalProcessDiagnostics } from "./support/approval-diagnostics";

test.skip(
  process.env.COLOSSUS_APPROVAL_RUNTIME_ACCEPTANCE !== "1",
  "Run npm run test:approval-runtime",
);

async function removePrivateFixture(path: string): Promise<void> {
  // Only this test's fresh mkdtemp tree, after its processes exit. Never follow links.
  await chmod(path, 0o700);
  for (const entry of await readdir(path, { withFileTypes: true })) {
    if (entry.isDirectory() && !entry.isSymbolicLink())
      await removePrivateFixture(join(path, entry.name));
  }
  await rm(path, {
    recursive: true,
    force: true,
    maxRetries: 5,
    retryDelay: 100,
  });
}

for (const invocation of ["foreground", "managed", "code"] as const) {
  for (const outcome of ["allow", "always", "deny", "cancel"] as const) {
    const codeMode = invocation === "code";
    if (codeMode && outcome !== "allow") continue;
    test(`browser → production review adapter → authenticated worker and broker: ${invocation} ${outcome}`, async ({
      page,
    }) => {
      test.setTimeout(120_000);
      const root = await realpath(
        await mkdtemp(
          join(process.platform === "win32" ? homedir() : tmpdir(), "ca-"),
        ),
      );
      await chmod(root, 0o700);
      const workspace = join(root, "work");
      await mkdir(workspace, { mode: 0o700 });
      await mkdir(join(root, "instance"), { mode: 0o700 });
      const sidecar = join(
        root,
        process.platform === "win32"
          ? "colossus-sidecar.exe"
          : "colossus-sidecar",
      );
      await cp(process.env.COLOSSUS_APPROVAL_TEST_SIDECAR!, sidecar);
      await chmod(sidecar, 0o500);
      const marker = join(workspace, "approved-marker.txt");
      const startedMarker = join(workspace, "started-marker.txt");
      const requests: string[] = [];
      const server = createServer(async (request, response) => {
        let input = "";
        for await (const chunk of request) input += chunk.toString();
        requests.push(input);
        let script = approvalMarkerCommand(
          process.platform === "win32",
          // Exercise the shared collector's former ten-second deadline on Unix.
          // Windows' same effect budget also includes AppContainer setup and its
          // seven-second cleanup reserve; don't spend that headroom on test sleep.
          outcome === "allow" && !codeMode && process.platform !== "win32",
        );
        if (codeMode) {
          const helper =
            process.platform === "win32"
              ? "[System.IO.File]::WriteAllText('cell-helper.ps1', '[System.IO.File]::AppendAllText(''helper-proof.txt'', ''reused'' + [char]10)'); $helper = [scriptblock]::Create([System.IO.File]::ReadAllText('cell-helper.ps1')); & $helper; & $helper; "
              : "printf '%s\\n' 'echo reused >> helper-proof.txt' > cell-helper.sh; sh ./cell-helper.sh; sh ./cell-helper.sh; ";
          script = helper + script;
        }
        if (outcome === "always") {
          // Keep this case literal: the other cases intentionally exercise
          // credential/dynamic-expression redaction, which cannot be remembered.
          script =
            process.platform === "win32"
              ? "'approved' # COMMAND_TAIL"
              : "printf 'approved\\n' # COMMAND_TAIL";
          if (requests.length >= 5) script += " CHANGED_COMMAND";
        }
        const call =
          requests.length === 1 ||
          (outcome === "always" && requests.length % 2 === 1);
        const shellRequest = {
          command: script,
          ...(invocation === "managed"
            ? { yield_time_ms: 30000, lifetime: "run" }
            : {}),
          cwd: ".",
          justification: "Verify command approval with a local marker.",
        };
        const delta = call
          ? {
              tool_calls: [
                {
                  index: 0,
                  id: "approval-command",
                  type: "function",
                  function: {
                    name: codeMode ? "code_exec" : "shell_run",
                    arguments: JSON.stringify(
                      codeMode
                        ? {
                            code: `await tools.call("shell.run", ${JSON.stringify(shellRequest)}); return "nested-shell-finished";`,
                          }
                        : shellRequest,
                    ),
                  },
                },
              ],
            }
          : { content: "Command finished." };
        response.writeHead(200, { "content-type": "text/event-stream" });
        response.end(
          `data: ${JSON.stringify({ id: `turn-${requests.length}`, choices: [{ index: 0, delta, finish_reason: call ? "tool_calls" : "stop" }] })}\n\ndata: [DONE]\n\n`,
        );
      });
      await new Promise<void>((resolve) =>
        server.listen(0, "127.0.0.1", resolve),
      );
      const address = server.address();
      if (!address || typeof address === "string")
        throw new Error("loopback server unavailable");
      const processes = new AcceptanceProcesses();
      const bridge = processes.start(
        process.env.COLOSSUS_APPROVAL_TEST_BRIDGE!,
        [
          sidecar,
          root,
          `http://127.0.0.1:${address.port}/v1`,
          ...(codeMode ? ["code-mode-acceptance"] : []),
        ],
        {
          cwd: workspace,
          env: {
            ...process.env,
            HOME: root,
            COLOSSUS_HOME: join(root, "home"),
          },
          stdio: "pipe",
        },
      );
      let diagnostic = "";
      bridge.stderr?.on("data", (chunk: Buffer) => {
        diagnostic = (diagnostic + chunk.toString()).slice(-64 * 1024);
      });
      const lines: unknown[] = [];
      const reader = createInterface({ input: bridge.stdout! });
      reader.on("line", (line) => {
        lines.push(JSON.parse(line));
      });
      const pendingLines = () => {
        if (bridge.exitCode !== null || bridge.signalCode !== null)
          throw new Error(`Native approval bridge exited: ${diagnostic}`);
        return lines.length;
      };
      let chain: Promise<unknown> = Promise.resolve();
      const invoke = (command: string, args: unknown = {}) => {
        const pending = chain.then(async () => {
          bridge.stdin!.write(`${JSON.stringify({ command, args })}\n`);
          // Only terminal activity collection waits through the normal effect
          // budget: 45 seconds in the bridge plus bounded diagnostic/IPC time.
          await expect
            .poll(pendingLines, {
              timeout: ["released_activity", "repeat_command"].includes(command)
                ? 55_000
                : 15_000,
              message: `native approval bridge: ${command}`,
            })
            .toBeGreaterThan(0);
          const result = lines.shift() as {
            result?: unknown;
            error?: string;
            diagnostics?: { run_status: string; pending_count?: number };
          };
          if (result.error)
            throw new Error(
              `${command}: ${result.error}${result.diagnostics ? ` (${JSON.stringify(result.diagnostics)})` : ""}`,
            );
          return result.result;
        });
        chain = pending.catch(() => undefined);
        return pending;
      };
      try {
        await expect
          .poll(pendingLines, {
            timeout: 45_000,
            message: "native sidecar approval readiness",
          })
          .toBeGreaterThan(0);
        expect(lines.shift(), diagnostic).toEqual({ ready: true });
        if (codeMode) {
          const request = JSON.parse(requests[0]!) as {
            tools: { function: { name: string } }[];
          };
          expect(request.tools.map((tool) => tool.function.name)).toEqual([
            "code_exec",
          ]);
        } else {
          expect(requests[0]).toContain("justification");
        }
        expect(await readFile(marker, "utf8").catch(() => "")).toBe("");
        expect(await readFile(startedMarker, "utf8").catch(() => "")).toBe("");
        await page.exposeFunction("nativeCommandApproval", invoke);
        await page.addInitScript(() =>
          Object.assign(window, {
            __TAURI_INTERNALS__: {
              invoke: (command: string, args: unknown) =>
                (
                  window as unknown as {
                    nativeCommandApproval: (
                      command: string,
                      args: unknown,
                    ) => Promise<unknown>;
                  }
                ).nativeCommandApproval(command, args),
            },
          }),
        );
        await page.goto("/?surface=command-approval");
        const full = page.getByRole("region", {
          name: "Full prepared argument vector, executable first",
        });
        await expect(full).toContainText("COMMAND_TAIL");
        if (codeMode) {
          await page.reload();
          await expect(full).toContainText("COMMAND_TAIL");
        }
        await expect(
          page.getByText("Verify command approval with a local marker.", {
            exact: true,
          }),
        ).toBeVisible();
        await expect(full).not.toContainText("fixture-private-token");
        await expect(full).not.toContainText("fixture-bearer-suffix");
        await expect(full).not.toContainText("fixture-concat-tail");
        await expect(full).not.toContainText("fixture-name-tail");
        await expect(full).not.toContainText("fixture-keygen-tail");
        await expect(full).not.toContainText("fixture-storepass-tail");
        await expect(full).not.toContainText("fixture-pwri-tail");
        await expect(full).not.toContainText("fixture-openpgp-tail");
        await full.focus();
        await page.keyboard.press("End");
        await expect
          .poll(() =>
            full.evaluate(
              (element) =>
                element.scrollTop + element.clientHeight >=
                element.scrollHeight - 1,
            ),
          )
          .toBe(true);
        expect(await readFile(marker, "utf8").catch(() => "")).toBe("");
        expect(await readFile(startedMarker, "utf8").catch(() => "")).toBe("");
        if (outcome === "cancel") {
          await invoke("cancel_run");
          await page.getByRole("button", { name: "Allow once" }).click();
          await expect(page.getByRole("alert")).toContainText(
            "changed or expired",
          );
        } else {
          await page
            .getByRole("button", {
              name:
                outcome === "always"
                  ? "Always allow"
                  : outcome === "allow"
                    ? "Allow once"
                    : "Deny",
              exact: true,
            })
            .click();
          await expect(
            page.getByRole("button", { name: "Applying decision…" }),
          ).toBeDisabled();
          // Re-fetch after submission must reject the no-longer-pending challenge.
          await expect(invoke("command_review_context")).rejects.toThrow(
            "stale or unavailable",
          );
        }
        const { activity, terminal, toolInterface } = (await invoke(
          "released_activity",
        )) as {
          activity: {
            name: string;
            state: string;
            callId: string;
            input: string | null;
            preview: string | null;
            parentCallId: string | null;
            childOrdinal: number | null;
          }[];
          terminal: { status: string; reason: string; outcome: string | null };
          toolInterface: string;
        };
        const shell = activity.filter((item) => item.name === "shell.run");
        expect(shell.length).toBeGreaterThan(0);
        expect(shell.every((item) => item.input === null)).toBe(true);
        if (codeMode) {
          expect(toolInterface).toBe("code_only");
          expect(shell.filter((item) => item.state === "Completed")).toEqual([
            expect.objectContaining({
              parentCallId: "approval-command",
              childOrdinal: 1,
            }),
          ]);
          expect(activity).toEqual(
            expect.arrayContaining([
              expect.objectContaining({
                name: "code.exec",
                state: "Completed",
                callId: "approval-command",
              }),
            ]),
          );
          expect(requests).toHaveLength(2);
          const followup = JSON.parse(requests[1]!) as {
            messages: {
              role: string;
              tool_call_id?: string;
              content: unknown;
            }[];
          };
          expect(
            followup.messages.filter((message) => message.role === "tool"),
          ).toEqual([
            expect.objectContaining({
              tool_call_id: "approval-command",
              content: expect.stringContaining("nested-shell-finished"),
            }),
          ]);
        }
        const released = JSON.stringify(shell);
        for (const withheld of [
          "fixture-private-token",
          "fixture-bearer-suffix",
          "fixture-concat-tail",
          "fixture-name-tail",
          "fixture-keygen-tail",
          "fixture-storepass-tail",
          "fixture-pwri-tail",
          "fixture-openpgp-tail",
          "resolved_argv",
          "invocation",
        ])
          expect(released).not.toContain(withheld);
        if (outcome === "allow" || outcome === "always") {
          const completed = shell.find((item) => item.state === "Completed");
          const started = await readFile(startedMarker, "utf8").catch(() => "");
          const approved = await readFile(marker, "utf8").catch(() => "");
          const diagnostic = JSON.stringify({
            ...approvalProcessDiagnostics(requests),
            started:
              started ===
              (process.platform === "win32" ? "started\r\n" : "started\n"),
            approved:
              approved ===
              (process.platform === "win32" ? "approved\r\n" : "approved\n"),
            activity: shell,
            terminal,
          });
          expect(completed, diagnostic).toBeDefined();
          expect(terminal).toEqual({
            status: "Completed",
            reason: "completed",
            outcome: "Known",
          });
          if (codeMode) {
            expect(
              (await readFile(join(workspace, "helper-proof.txt"), "utf8"))
                .trim()
                .split(/\r?\n/u),
            ).toEqual(["reused", "reused"]);
            // Nested completion exposes the outcome and lineage. The worker
            // keeps the child's raw result out of the public run feed.
            expect(completed!.preview).toBeNull();
          } else {
            expect(JSON.parse(completed!.preview!)).toMatchObject({
              exit_code: 0,
              command_details_withheld: true,
            });
          }
          if (outcome === "allow") {
            expect(await readFile(marker, "utf8")).toBe(
              process.platform === "win32" ? "approved\r\n" : "approved\n",
            );
            expect(started).toBe(
              process.platform === "win32" ? "started\r\n" : "started\n",
            );
          } else {
            expect(
              shell.filter((item) => item.state === "Completed"),
            ).toHaveLength(1);
            expect(requests).toHaveLength(2);
          }
        } else {
          expect(await readFile(marker, "utf8").catch(() => "")).toBe("");
          expect(await readFile(startedMarker, "utf8").catch(() => "")).toBe(
            "",
          );
        }
        await page.screenshot({
          path: `output/playwright/command-approval-${invocation}-${outcome}.png`,
        });
        if (outcome === "always") {
          const repeated = (await invoke("repeat_command")) as {
            approved: boolean;
            resolvedInteractionStatus: string | null;
            respondableByCaller: boolean;
            result: {
              terminal: { status: string };
              activity: { state: string }[];
            };
          };
          expect(repeated.approved).toBe(true);
          expect(repeated.resolvedInteractionStatus).toBe("Answered");
          expect(repeated.respondableByCaller).toBe(false);
          expect(repeated.result.terminal.status).toBe("Completed");
          expect(
            repeated.result.activity.filter(
              (item) => item.state === "Completed",
            ),
          ).toHaveLength(1);
          expect(requests).toHaveLength(4);
          const changed = (await invoke("repeat_command")) as typeof repeated;
          expect(changed.approved).toBe(false);
          expect(
            changed.result.activity.filter(
              (item) => item.state === "Completed",
            ),
          ).toHaveLength(0);
        }
      } finally {
        await page
          .goto("about:blank", { timeout: 5000 })
          .catch(() => undefined);
        bridge.stdin?.end(`${JSON.stringify({ command: "close" })}\n`);
        await new Promise<void>((resolve) => {
          if (bridge.exitCode !== null || bridge.signalCode !== null)
            return resolve();
          const deadline = setTimeout(resolve, 15_000);
          bridge.once("close", () => {
            clearTimeout(deadline);
            resolve();
          });
        });
        reader.close();
        await processes.close();
        await new Promise<void>((resolve) => server.close(() => resolve()));
        await removePrivateFixture(root);
      }
    });
  }
}
