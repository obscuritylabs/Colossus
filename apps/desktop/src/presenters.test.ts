import { describe, expect, it } from "vitest";

import {
  MAX_PRESENTED_ARTIFACTS,
  MAX_PRESENTED_WORK_ITEMS,
  agentRoleLabel,
  createRecentWorkSelector,
  presentRunStatus,
  safeDisplayLabel,
  selectRecentWork,
  selectReleasedArtifacts,
} from "./presenters";
import type { RunView } from "./state";
import type { ArtifactReference, Run, RunUpdate, RunUpdateKind } from "./types";

const BASE_RUN: Run = {
  runId: "run-1",
  sessionId: "opaque-session-1",
  title: "Review the workspace",
  role: "primary",
  mode: "execute",
  status: "running",
  createdAt: "2026-07-20T12:00:00Z",
  updatedAt: "2026-07-20T12:00:00Z",
  startedAt: "2026-07-20T12:00:00Z",
  finishedAt: null,
  lastSequence: 0,
  pendingInteractionCount: 0,
  terminal: null,
  etag: "private-etag",
  archived: false,
};

function runFixture(overrides: Partial<Run>): Run {
  return { ...BASE_RUN, ...overrides };
}

function update(
  sequence: number,
  kind: RunUpdateKind,
  createdAt = `2026-07-20T12:00:${String(sequence % 60).padStart(2, "0")}Z`,
): RunUpdate {
  return {
    runId: BASE_RUN.runId,
    sequence,
    createdAt,
    update: kind,
  };
}

function viewFixture(updates: RunUpdate[], run = BASE_RUN): RunView {
  return {
    run,
    localPrompt: null,
    output: "",
    updates,
    lastSequence: updates.at(-1)?.sequence ?? 0,
    pendingInteractions: [],
    usage: null,
    streamState: "idle",
    streamError: null,
  };
}

function artifactFixture(
  artifactId: string,
  overrides: Partial<ArtifactReference> = {},
): ArtifactReference {
  return {
    artifactId,
    fileName: "report.pdf",
    mediaType: "application/pdf",
    sizeBytes: 2048,
    sha256: "a".repeat(64),
    purpose: "run_output",
    state: "available",
    createdAt: "2026-07-20T12:00:00Z",
    ...overrides,
  };
}

function artifactMessage(
  sequence: number,
  artifact: ArtifactReference,
): RunUpdate {
  return update(sequence, {
    type: "message",
    message: {
      sessionId: "opaque-session-1",
      runId: BASE_RUN.runId,
      sequence,
      role: "tool",
      content: [{ type: "artifact", artifact }],
      createdAt: `2026-07-20T12:00:${String(sequence).padStart(2, "0")}Z`,
    },
  });
}

describe("safe presentation copy", () => {
  it("uses explicit, concise status semantics", () => {
    expect(presentRunStatus("waiting")).toEqual({
      label: "Needs input",
      copy: "Waiting for your input",
      tone: "attention",
    });
    expect(presentRunStatus("outcome_unknown").copy).toMatch(
      /verify.*before retrying/i,
    );
  });

  it("removes control and bidi formatting characters and bounds labels", () => {
    expect(safeDisplayLabel("  alpha\n\u202Ebeta  ", "Fallback")).toBe(
      "alpha beta",
    );
    expect(safeDisplayLabel("x".repeat(100), "Fallback", 12)).toBe(
      `${"x".repeat(11)}…`,
    );
    expect(agentRoleLabel("document-review")).toBe("Document review");
    expect(agentRoleLabel("\n\u202E")).toBe("Default agent");
  });
});

describe("selectRecentWork", () => {
  const now = new Date(2026, 6, 20, 18, 0, 0);
  const today = new Date(2026, 6, 20, 12, 0, 0).toISOString();
  const yesterday = new Date(2026, 6, 19, 12, 0, 0).toISOString();
  const earlier = new Date(2026, 6, 15, 12, 0, 0).toISOString();

  it("reuses unchanged summaries across pages without caching pins, search or edits", () => {
    const select = createRecentWorkSelector();
    const run = runFixture({});
    const next = runFixture({ ...run, runId: "other", sessionId: "other" });
    const first = select([run])[0]!.items[0];
    const pinned = select([run, next], {
      pinnedSessionIds: new Set([run.sessionId]),
    }).find((group) => group.key === "pinned");
    expect(pinned?.items[0]).toBe(first);
    expect(select([run], { query: "missing title" })).toEqual([]);
    const changed = {
      ...run,
      title: "New title",
      status: "completed" as const,
    };
    expect(select([changed])[0]?.items[0]).toMatchObject({
      title: "New title",
      status: "completed",
    });
    expect(select([next, run])[0]?.items.map((item) => item.runId)).toEqual([
      next.runId,
      run.runId,
    ]);
  });

  it("groups runs as work without manufacturing session labels", () => {
    const groups = selectRecentWork(
      [
        runFixture({
          runId: "old-active",
          sessionId: "session-do-not-display",
          title: "Investigate fleet health",
          role: "fleet-primary",
          status: "running",
          updatedAt: earlier,
        }),
        runFixture({
          runId: "today",
          sessionId: "session-today",
          role: "document-editor",
          status: "completed",
          updatedAt: today,
        }),
        runFixture({
          runId: "yesterday",
          sessionId: "session-yesterday",
          role: "code-review",
          mode: "plan",
          status: "completed",
          updatedAt: yesterday,
        }),
        runFixture({
          runId: "earlier",
          sessionId: "session-earlier",
          role: "research",
          status: "failed",
          updatedAt: earlier,
        }),
      ],
      { now },
    );

    expect(groups.map(({ key }) => key)).toEqual(["active", "recent"]);
    expect(groups[0]?.items[0]?.title).toBe("Investigate fleet health");
    expect(JSON.stringify(groups)).not.toContain("session-do-not-display");
    expect(groups.flatMap(({ items }) => items)).toHaveLength(4);
  });

  it("places pinned sessions in a dedicated group ahead of attention", () => {
    const groups = selectRecentWork(
      [
        runFixture({
          runId: "waiting",
          sessionId: "session-waiting",
          title: "Needs a response",
          status: "waiting",
          updatedAt: today,
        }),
        runFixture({
          runId: "pinned",
          sessionId: "session-pinned",
          title: "Keep this handy",
          status: "completed",
          updatedAt: yesterday,
        }),
      ],
      { now, pinnedSessionIds: new Set(["session-pinned"]) },
    );

    expect(groups.map(({ key }) => key)).toEqual(["pinned", "attention"]);
    expect(groups[0]?.items[0]?.title).toBe("Keep this handy");
  });

  it("searches only safe display fields and preserves the renderer bound", () => {
    const runs = Array.from(
      { length: MAX_PRESENTED_WORK_ITEMS + 25 },
      (_, index) =>
        runFixture({
          runId: `run-${index}`,
          sessionId: `secret-session-${index}`,
          title: index === 3 ? "Plan the migration" : `Work item ${index}`,
          role: index === 3 ? "planner" : "primary",
          mode: index === 3 ? "plan" : "execute",
          status: "completed",
          updatedAt: new Date(today).toISOString(),
        }),
    );

    expect(
      selectRecentWork(runs, { now }).flatMap(({ items }) => items),
    ).toHaveLength(MAX_PRESENTED_WORK_ITEMS);
    expect(
      selectRecentWork(runs, { now, query: "plan the migration" }).flatMap(
        ({ items }) => items,
      ),
    ).toHaveLength(1);
    expect(selectRecentWork(runs, { now, query: "secret-session-3" })).toEqual(
      [],
    );
  });

  it("presents all loaded summaries to a virtualized host beyond 4096 runs", () => {
    const runs = Array.from({ length: 4505 }, (_, index) =>
      runFixture({ runId: `history-${index}`, sessionId: `session-${index}` }),
    );
    expect(
      selectRecentWork(runs, { virtualized: true }).flatMap(
        (group) => group.items,
      ),
    ).toHaveLength(4505);
    expect(selectRecentWork(runs).flatMap((group) => group.items)).toHaveLength(
      MAX_PRESENTED_WORK_ITEMS,
    );
  });

  it("presents continuation runs as one work item with its opening title", () => {
    const groups = selectRecentWork(
      [
        runFixture({
          runId: "continuation",
          sessionId: "shared-session",
          title: "Answer the follow-up",
          status: "running",
          createdAt: "2026-07-20T12:05:00Z",
          updatedAt: "2026-07-20T12:05:10Z",
        }),
        runFixture({
          runId: "opening",
          sessionId: "shared-session",
          title: "Audit the desktop release",
          status: "completed",
          createdAt: "2026-07-20T12:00:00Z",
          updatedAt: "2026-07-20T12:01:00Z",
        }),
      ],
      { now },
    );

    const items = groups.flatMap(({ items }) => items);
    expect(items).toHaveLength(1);
    expect(items[0]).toMatchObject({
      runId: "continuation",
      title: "Audit the desktop release",
      status: "running",
    });
  });

  it("keeps the opening title and ranks threads by activity down to nanoseconds", () => {
    const turn = (runId: string, sessionId: string, time: string) =>
      runFixture({
        runId,
        sessionId,
        title: runId,
        createdAt: time,
        updatedAt: time,
      });
    const items = selectRecentWork(
      [
        turn("opening", "shared", "2026-07-20T12:00:00.001Z"),
        turn("competing", "other", "2026-07-20T12:00:00.001000001Z"),
        turn("latest", "shared", "2026-07-20T13:00:00.001001+01:00"),
        turn("whole", "third", "2026-07-20T12:00:00Z"),
      ],
      { now },
    ).flatMap((group) => group.items);
    expect(items.map(({ runId, title }) => [runId, title])).toEqual([
      ["latest", "opening"],
      ["competing", "competing"],
      ["whole", "whole"],
    ]);
  });
});

describe("selectReleasedArtifacts", () => {
  it("keeps the indexed thread title when a middle turn is loaded", () => {
    const middle = runFixture({ runId: "middle", title: "A follow-up" });
    const head = runFixture({
      runId: "head",
      title: "Opening question",
      threadTitleRevision: 0,
      createdAt: "2026-07-21T00:00:00Z",
      updatedAt: "2026-07-21T00:00:01Z",
    });
    expect(selectRecentWork([head, middle])[0]?.items[0]).toMatchObject({
      runId: head.runId,
      title: head.title,
    });
  });

  it("deduplicates released references, exposes safe metadata, and gates opening", () => {
    const first = artifactFixture("artifact-1", {
      state: "quarantined",
      sha256: "private-old-digest",
    });
    const released = artifactFixture("artifact-1", {
      fileName: "final\nreport.pdf",
      state: "available",
      sha256: "private-new-digest",
      createdAt: "2026-07-20T12:00:02Z",
    });
    const pending = artifactFixture("artifact-2", {
      fileName: "source.docx",
      mediaType:
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
      state: "quarantined",
      createdAt: "2026-07-20T12:00:03Z",
    });
    const artifacts = selectReleasedArtifacts(
      viewFixture([
        artifactMessage(1, first),
        artifactMessage(2, released),
        artifactMessage(3, pending),
      ]),
    );

    expect(artifacts).toHaveLength(2);
    expect(artifacts[0]).toMatchObject({
      artifactId: "artifact-2",
      stateLabel: "Pending review",
      canOpen: false,
    });
    expect(artifacts[1]).toMatchObject({
      artifactId: "artifact-1",
      fileName: "final report.pdf",
      stateLabel: "Available",
      canOpen: true,
      sizeLabel: "2.0 KB",
    });
    expect(artifacts[1]).not.toHaveProperty("sha256");
    expect(JSON.stringify(artifacts)).not.toContain("private-new-digest");
  });

  it("bounds artifacts even when messages contain more references", () => {
    const updates = Array.from(
      { length: MAX_PRESENTED_ARTIFACTS + 10 },
      (_, index) =>
        artifactMessage(
          index + 1,
          artifactFixture(`artifact-${index}`, {
            createdAt: `2026-07-20T12:${String(index % 60).padStart(2, "0")}:00Z`,
          }),
        ),
    );
    expect(selectReleasedArtifacts(viewFixture(updates))).toHaveLength(
      MAX_PRESENTED_ARTIFACTS,
    );
  });
});
