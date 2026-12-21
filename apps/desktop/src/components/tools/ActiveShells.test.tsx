import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { ActiveShells } from "./ActiveShells";
import {
  appendShellLog,
  mergeShellList,
  mergeShellSession,
  shellIsActive,
  type ShellSession,
} from "../../shellSessions";

describe("managed shell output", () => {
  it("bounds a long log while preserving the newest released output", () => {
    const result = appendShellLog("old".repeat(30000), [
      { sequence: 19, stdout: "latest stdout", stderr: "latest stderr" },
    ]);
    expect(result.truncated).toBe(true);
    expect(result.text.length).toBe(65536);
    expect(result.text.endsWith("latest stdoutlatest stderr")).toBe(true);
  });
  it("keeps stopping active until termination is confirmed", () => {
    expect(shellIsActive("stopping")).toBe(true);
    for (const status of [
      "stopped",
      "timed_out",
      "outcome_unknown",
      "interrupted",
    ] as const)
      expect(shellIsActive(status)).toBe(false);
  });
  const session: ShellSession = {
    id: "shell-1",
    session_id: "chat-1",
    run_id: "run-1",
    lifetime: "workspace",
    status: "running",
    command: '<script>alert(1)</script><a href="javascript:evil">x</a>',
    cwd: "/workspace",
    created_at_ms: 1,
    deadline_ms: 200,
    exit_code: null,
    reason: null,
    truncated: false,
    output_sequence: 0,
  };
  it.each([
    ["starting", "running", "running"],
    ["running", "starting", "running"],
    ["running", "stopping", "stopping"],
    ["stopping", "running", "stopping"],
    ["stopping", "stopped", "stopped"],
    ["stopped", "stopping", "stopped"],
    ["exited", "running", "exited"],
    ["outcome_unknown", "running", "outcome_unknown"],
  ] as const)("merges %s then %s as %s", (first, second, expected) => {
    expect(
      mergeShellSession(
        { ...session, status: first },
        { ...session, status: second },
      ).status,
    ).toBe(expected);
  });
  it("keeps the latest output sequence without carrying it into another shell", () => {
    const current = { ...session, output_sequence: 5 };
    const other = { ...session, id: "shell-2" };
    expect(mergeShellSession(null, session)).toBe(session);
    expect(mergeShellSession(current, session)).toBe(current);
    expect(mergeShellSession(current, other)).toBe(other);
  });
  it("keeps the latest status while dropping absent and duplicate shell rows", () => {
    const exited = { ...session, status: "exited" as const };
    const second = { ...session, id: "second" };
    const stopping = { ...second, status: "stopping" as const };
    expect(
      mergeShellList(
        [exited, { ...session, id: "gone" }],
        [session, stopping, second],
      ),
    ).toEqual([exited, stopping]);
  });
  it("renders untrusted command text without creating markup or executable links", () => {
    const markup = renderToStaticMarkup(
      createElement(ActiveShells, {
        scope: "target",
        sessions: [session],
        activeCount: 1,
        observeSession: vi.fn(),
        error: null,
        refresh: vi.fn(),
      }),
    );
    expect(markup).toContain("Active shells · 1");
    expect(markup).toContain("&lt;script&gt;");
    expect(markup).not.toContain("<script>");
    expect(markup).not.toContain("<a href=");
  });
  it("does not report zero while shell discovery is loading or unavailable", () => {
    for (const state of [
      { loading: true, error: null, label: "Loading…" },
      { loading: false, error: "Disconnected", label: "Unavailable" },
    ]) {
      const markup = renderToStaticMarkup(
        createElement(ActiveShells, {
          scope: "target",
          sessions: [],
          activeCount: 0,
          observeSession: vi.fn(),
          refresh: vi.fn(),
          ...state,
        }),
      );
      expect(markup).toContain("Active shells · " + state.label);
      expect(markup).not.toContain("Active shells · 0");
      expect(markup).not.toContain("No tracked shells");
    }
  });
});
