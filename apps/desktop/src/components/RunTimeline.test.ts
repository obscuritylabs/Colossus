import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";

import type { RunView, StreamState } from "../state";
import type { Run, RunStatus, RunUpdate, ToolActivity } from "../types";
import { RunTimeline } from "./RunTimeline";

function renderOutput(
  output: string,
  status: RunStatus,
  streamState: StreamState,
  updates: RunUpdate[] = [],
  runOverrides: Partial<Run> = {},
  planContinuationAvailable = true,
  activityComparison = true,
): string {
  const run: Run = {
    runId: "run-markdown-test",
    sessionId: "session-markdown-test",
    title: "Render markdown output",
    role: "primary",
    mode: "execute",
    status,
    createdAt: "2026-07-21T12:00:00Z",
    updatedAt: "2026-07-21T12:00:01Z",
    startedAt: "2026-07-21T12:00:00Z",
    finishedAt: status === "completed" ? "2026-07-21T12:00:01Z" : null,
    lastSequence: 0,
    pendingInteractionCount: 0,
    terminal: null,
    etag: "etag-markdown-test",
    archived: false,
    ...runOverrides,
  };
  const view: RunView = {
    run,
    localPrompt: null,
    output,
    updates,
    seenSequences: new Set(),
    lastSequence: 0,
    pendingInteractions: [],
    usage: null,
    streamState,
    streamError: null,
  };

  return renderToStaticMarkup(
    createElement(RunTimeline, {
      view,
      showToolInterface: true,
      activityComparison,
      planContinuationAvailable,
      planWorkflowAvailable: true,
      onInspectPlan: vi.fn(),
      onOpenPlanWorkflow: vi.fn(),
      onRevisePlan: vi.fn(),
      onExecutePlan: vi.fn(async () => undefined),
    }),
  );
}

describe("RunTimeline assistant output", () => {
  it("groups code-mode children in ordinal order while retaining their outcomes", () => {
    const tool = (sequence: number, activity: ToolActivity): RunUpdate => ({
      runId: "run-markdown-test",
      sequence,
      createdAt: "2026-07-21T12:00:00Z",
      update: { type: "tool_activity", activity },
    });
    const secondChild: ToolActivity = {
      callId: "child-2",
      parentCallId: "evaluation",
      childOrdinal: 2,
      toolName: "filesystem.write",
      state: "waiting_approval",
      summary: "Second child requested approval",
    };
    const markup = renderOutput(
      "",
      "completed",
      "complete",
      [
        tool(1, {
          callId: "evaluation",
          toolName: "code.evaluate",
          state: "completed",
          summary: "Evaluation completed",
        }),
        tool(2, secondChild),
        tool(3, {
          callId: "child-1",
          parentCallId: "evaluation",
          childOrdinal: 1,
          toolName: "filesystem.read",
          state: "completed",
          summary: "First child completed",
        }),
        tool(4, {
          ...secondChild,
          state: "outcome_unknown",
          summary: "Second child outcome unknown",
        }),
        tool(5, {
          callId: "orphan",
          parentCallId: "earlier-page",
          childOrdinal: 1,
          toolName: "filesystem.list",
          state: "completed",
          summary: "A child from a partial history",
        }),
      ],
      { toolInterface: "code_only" },
    );

    expect(markup).toContain(
      'class="run-tool-interface">Tool interface <strong>Code only',
    );
    expect(markup).toContain('aria-label="Child tool actions"');
    expect(markup.indexOf("First child completed")).toBeLessThan(
      markup.indexOf("Second child outcome unknown"),
    );
    expect(markup).toContain("Second child requested approval");
    expect(markup).toContain("A child from a partial history");
    expect(markup).toContain("4 actions");
  });

  it("attaches reported run usage to the response and sums model calls", () => {
    const markup = renderOutput("Released response", "completed", "complete", [
      {
        runId: "run-markdown-test",
        sequence: 1,
        createdAt: "2026-10-21T12:00:00Z",
        update: {
          type: "usage",
          usage: {
            inputTokens: 10,
            outputTokens: 3,
            totalTokens: 13,
            cachedInputTokens: 2,
            reasoningTokens: 1,
          },
        },
      },
      {
        runId: "run-markdown-test",
        sequence: 2,
        createdAt: "2026-10-21T12:00:01Z",
        update: {
          type: "usage",
          usage: {
            inputTokens: 2,
            outputTokens: 3,
            totalTokens: 5,
            cachedInputTokens: null,
            reasoningTokens: null,
          },
        },
      },
    ]);
    expect(markup).toContain(
      'aria-label="Reported run usage: 18 tokens; 12 input, 6 output"',
    );
    expect(markup).not.toContain("Cached input tokens");
    expect(markup.match(/aria-label="Copy Colossus response"/g)).toHaveLength(
      1,
    );
  });

  it("offers copy actions for user messages and the Colossus response", () => {
    const markup = renderOutput("Copy this response", "completed", "complete", [
      {
        runId: "run-markdown-test",
        sequence: 1,
        createdAt: "2026-07-21T12:00:00Z",
        update: {
          type: "message",
          message: {
            sessionId: "session-markdown-test",
            runId: "run-markdown-test",
            sequence: 1,
            role: "user",
            content: [{ type: "text", text: "Copy this prompt" }],
            createdAt: "2026-07-21T12:00:00Z",
          },
        },
      },
    ]);

    expect(markup).toContain('aria-label="Copy message"');
    expect(markup).toContain('aria-label="Copy Colossus response"');
    expect(markup.match(/shared-message-copy /g)).toHaveLength(2);
  });

  it("surfaces the canonical draft and its authenticated Plan workflow handoff", () => {
    const markup = renderOutput("", "completed", "complete", [], {
      mode: "plan",
      terminal: {
        type: "result",
        result: {
          output: "Draft saved.",
          planId: "plan-1",
          planRevision: 3,
          planStatus: "draft",
          profile: "primary",
          modelProfile: "primary",
          providerProfile: "provider",
          model: "model",
          elapsedSeconds: 0.5,
        },
      },
    });

    expect(markup).toContain("Plan ready for your decision");
    expect(markup).toContain("Revision 3");
    expect(markup).toContain("Revise in chat");
    expect(markup).toContain("Run once");
    expect(markup).toContain("Run as Goal");
    expect(markup).toContain("Read plan");
    expect(markup).toContain("<dd>plan-1</dd>");
    expect(markup).toContain("Advanced workflow");
  });

  it("shows completed Goal lineage without offering stale draft actions", () => {
    const markup = renderOutput("", "completed", "complete", [], {
      terminal: {
        type: "result",
        result: {
          output: "Goal started.",
          planId: "plan-1",
          planRevision: 5,
          planStatus: "executed",
          goalId: "goal-1",
          profile: "goal",
          modelProfile: "goal",
          providerProfile: "goal",
          model: "goal",
          elapsedSeconds: 1,
        },
      },
    });

    expect(markup).toContain("Plan started as a Goal");
    expect(markup).toContain("<dd>goal-1</dd>");
    expect(markup).not.toContain("Revise in chat");
    expect(markup).not.toContain("Run once");
  });

  it("keeps Plan actions unavailable when the runtime did not advertise continuation", () => {
    const markup = renderOutput(
      "",
      "completed",
      "complete",
      [],
      {
        mode: "plan",
        terminal: {
          type: "result",
          result: {
            output: "Draft saved.",
            planId: "plan-1",
            planRevision: 3,
            planStatus: "draft",
            profile: "primary",
            modelProfile: "primary",
            providerProfile: "provider",
            model: "model",
            elapsedSeconds: 0.5,
          },
        },
      },
      false,
    );

    expect(markup).not.toContain("Revise in chat");
    expect(markup).not.toContain("Run once");
    expect(markup).not.toContain("Run as Goal");
    expect(markup).toContain("Open the advanced Plan workflow");
  });

  it("renders completed assistant responses as Markdown", () => {
    const markup = renderOutput(
      "# Ready\n\n- **security** checked",
      "completed",
      "complete",
    );

    expect(markup).toContain('class="shared-markdown markdown-content"');
    expect(markup).toContain("<strong>Colossus</strong>");
    expect(markup).toContain("<h4>Ready</h4>");
    expect(markup).toContain("<strong>security</strong>");
  });

  it("turns a Research report source list into drawer launch controls", () => {
    const markup = renderOutput(
      "# Finding\n\nEvidence.\n\n## Sources\n\n- [R1] Runtime docs — repo://docs/runtime.md\n- [R2] Web docs — https://example.test/docs",
      "completed",
      "complete",
      [],
      { mode: "research" },
    );

    expect(markup).toContain('class="inline-research-sources"');
    expect(markup).toContain("View evidence");
    expect(markup).toContain("Runtime docs");
    expect(markup).toContain("Web docs");
    expect(markup).not.toContain("repo://docs/runtime.md");
  });

  it("renders Markdown while the response is still streaming", () => {
    const markup = renderOutput("# Still streaming", "running", "watching");

    expect(markup).toContain('aria-busy="true"');
    expect(markup).toContain('class="shared-markdown markdown-content"');
    expect(markup).toMatch(/<h[3-6]>Still streaming<\/h[3-6]>/u);
  });

  it("shows one live phase status instead of raw lifecycle notices", () => {
    const updates: RunUpdate[] = [
      {
        runId: "run-markdown-test",
        sequence: 1,
        createdAt: "2026-07-21T12:00:00Z",
        update: {
          type: "notice",
          reason: "run.phase.preparing",
          message: "run phase changed to preparing at turn 1",
        },
      },
      {
        runId: "run-markdown-test",
        sequence: 2,
        createdAt: "2026-07-21T12:00:01Z",
        update: {
          type: "notice",
          reason: "run.phase.responding",
          message: "run phase changed to responding at turn 1",
        },
      },
      {
        runId: "run-markdown-test",
        sequence: 3,
        createdAt: "2026-07-21T12:00:02Z",
        update: {
          type: "notice",
          reason: "model.final_output",
          message: "the final visible output is available in the run result",
        },
      },
    ];

    const markup = renderOutput("", "running", "watching", updates);

    expect(markup).toContain("Responding…");
    expect(
      markup.match(/<div class="feed-entry live-run-status">/g),
    ).toHaveLength(1);
    expect(markup).not.toContain("run phase changed");
    expect(markup).not.toContain("final visible output");
    expect(markup).not.toContain("message-assistant");
  });

  it("replaces the live status with the assistant message when output starts", () => {
    const markup = renderOutput(
      "What would you like to build?",
      "running",
      "watching",
      [
        {
          runId: "run-markdown-test",
          sequence: 1,
          createdAt: "2026-07-21T12:00:00Z",
          update: {
            type: "notice",
            reason: "run.phase.responding",
            message: "run phase changed to responding at turn 1",
          },
        },
      ],
    );

    expect(markup).not.toContain("Responding…");
    expect(markup).toContain("What would you like to build?");
    expect(markup).toContain("message-assistant");
  });

  it("labels failed output as partial and shows safe response metadata", () => {
    const updates: RunUpdate[] = [
      {
        runId: "run-markdown-test",
        sequence: 1,
        createdAt: "2026-07-21T12:00:00Z",
        update: {
          type: "failure",
          status: "failed",
          failure: {
            reason: "provider.temporarily_unavailable",
            message: "The provider endpoint is not ready.",
            outcomeCertainty: "known",
            recoverable: true,
            httpStatus: 503,
            retryAfterMs: 1_000,
          },
        },
      },
    ];

    const markup = renderOutput(
      "The response began before the provider failed.",
      "failed",
      "complete",
      updates,
    );

    expect(markup).toContain("Partial response");
    expect(markup).toContain("provider.temporarily_unavailable");
    expect(markup).toContain("HTTP 503");
    expect(markup).toContain("Retry after 1000 ms");
    expect(markup).toContain("<dd>Recoverable</dd>");
    expect(markup).toContain('class="failure-title"');
    expect(markup).toContain('aria-label="Failure details"');
  });

  it.each([
    ["filesystem.read", "books"],
    ["filesystem.search", "search"],
    ["repo.map", "folder-open"],
    ["filesystem.write", "pencil"],
    ["image.view", "photo"],
    ["web.fetch", "world"],
    ["mcp.call", "plug"],
    ["browser.snapshot", "browser"],
    ["agent.delegate", "arrow-right"],
    ["shell.run", "terminal-2"],
    ["extension.review", "terminal-2"],
  ])(
    "renders the existing %s icon beside its canonical summary",
    (toolName, icon) => {
      const markup = renderOutput("Done", "completed", "complete", [
        {
          runId: "run-markdown-test",
          sequence: 1,
          createdAt: "2026-07-21T12:00:00Z",
          update: {
            type: "tool_activity",
            activity: {
              callId: "call-icon",
              toolName,
              state: "completed",
              summary: "Canonical released summary",
            },
          },
        },
      ]);
      const heading = markup.match(
        /class="compact-tool-activity[^>]*><summary>(.*?)<\/summary>/su,
      )?.[1];
      expect(heading).toContain(`tabler-icon-${icon}`);
      expect(heading).toContain("Canonical released summary");
      expect(heading).toContain('class="feed-marker" aria-hidden="true"');
    },
  );

  it("coalesces tool transitions into one expandable compact row", () => {
    const updates: RunUpdate[] = [
      {
        runId: "run-markdown-test",
        sequence: 1,
        createdAt: "2026-07-21T12:00:00Z",
        update: {
          type: "tool_activity",
          activity: {
            callId: "call-1",
            toolName: "repo.map",
            state: "requested",
            summary: "Preparing to map the repository",
          },
        },
      },
      {
        runId: "run-markdown-test",
        sequence: 2,
        createdAt: "2026-07-21T12:00:01Z",
        update: {
          type: "tool_activity",
          activity: {
            callId: "call-1",
            toolName: "repo.map",
            state: "started",
            summary: "Mapping repository structure",
          },
        },
      },
      {
        runId: "run-markdown-test",
        sequence: 3,
        createdAt: "2026-07-21T12:00:02Z",
        update: {
          type: "tool_activity",
          activity: {
            callId: "call-1",
            toolName: "repo.map",
            state: "completed",
            summary: "Mapped repository structure",
            preview:
              '{"root":".","files":[{"path":"src/main.rs","bytes":42}],"file_count":1}',
          },
        },
      },
    ];

    const markup = renderOutput("Done", "completed", "complete", updates);

    expect(
      markup.match(
        /<details class="compact-tool-activity activity-tool-thread activity-state-completed activity-kind-list">/g,
      ),
    ).toHaveLength(1);
    expect(markup).toContain("Mapped repository structure");
    expect(markup).toContain("repo.map");
    expect(markup).toContain("requested");
    expect(markup).toContain("started");
    expect(markup).toContain("completed");
    expect(markup).toContain("Mapping repository structure");
    expect(markup).toContain('class="tool-activity-preview"');
    expect(markup).toContain("<pre>");
    expect(markup).toContain("src/main.rs");
    expect(markup).toContain("file_count");
    expect(markup).not.toContain(
      "The tool completed, but this activity feed does not include an output preview.",
    );
  });

  it.each(["completed", "failed"] as const)(
    "keeps the MCP server in the collapsed heading after a %s update without input",
    (state) => {
      const updates: RunUpdate[] = [
        {
          runId: "run-markdown-test",
          sequence: 1,
          createdAt: "2026-07-21T12:00:00Z",
          update: {
            type: "tool_activity",
            activity: {
              callId: "call-mcp",
              toolName: "mcp.call",
              state: "started",
              summary: "Calling GitLab · list_issues",
              input: JSON.stringify({
                server: "GitLab",
                tool: "list_issues",
                arguments: { server: "payload-server" },
              }),
            },
          },
        },
        {
          runId: "run-markdown-test",
          sequence: 2,
          createdAt: "2026-07-21T12:00:01Z",
          update: {
            type: "tool_activity",
            activity: {
              callId: "call-mcp",
              toolName: "mcp.call",
              state,
              summary:
                state === "completed"
                  ? "Called GitLab · list_issues"
                  : "Couldn’t call GitLab · list_issues",
            },
          },
        },
      ];
      const markup = renderOutput("Done", "completed", "complete", updates);
      const heading = markup.match(
        /class="compact-tool-activity[^>]*><summary>(.*?)<\/summary>/su,
      )?.[1];
      expect(heading).toContain("GitLab · list_issues");
      expect(heading).not.toContain("payload-server");
      expect(markup).toContain("activity-kind-mcp");
      expect(markup.match(/class="compact-tool-activity/gu)).toHaveLength(1);
    },
  );

  it("keeps released summaries, their tools, and the answer under one assistant heading", () => {
    const updates: RunUpdate[] = [
      {
        runId: "run-markdown-test",
        sequence: 1,
        createdAt: "2026-07-21T12:00:00Z",
        update: {
          type: "reasoning_summary",
          summary: "Checking the workspace boundary",
        },
      },
      {
        runId: "run-markdown-test",
        sequence: 2,
        createdAt: "2026-07-21T12:00:01Z",
        update: {
          type: "tool_activity",
          activity: {
            callId: "call-map",
            toolName: "repo.map",
            state: "completed",
            summary: "Mapped repository structure",
          },
        },
      },
      {
        runId: "run-markdown-test",
        sequence: 3,
        createdAt: "2026-07-21T12:00:02Z",
        update: {
          type: "reasoning_summary",
          summary: "The package is nearly complete",
        },
      },
    ];

    const markup = renderOutput(
      "Done",
      "completed",
      "complete",
      updates,
      {},
      true,
    );

    expect(markup.match(/class="conversation-progress-group"/gu)).toHaveLength(
      2,
    );
    expect(markup.match(/data-role="assistant"/gu)).toHaveLength(1);
    expect(markup.match(/shared-assistant-marker/gu)).toHaveLength(1);
    expect(markup.match(/data-aside-selectable="true"/gu)).toHaveLength(3);
    expect(markup.match(/aria-label="Copy Colossus response"/gu)).toHaveLength(
      1,
    );
    expect(markup.indexOf("The package is nearly complete")).toBeLessThan(
      markup.indexOf("Done"),
    );
    expect(markup).toContain("activity-state-completed");
    expect(markup).toContain("Reasoning summary");
    expect(markup.indexOf("Checking the workspace boundary")).toBeLessThan(
      markup.indexOf("Mapped repository structure"),
    );
    expect(markup.indexOf("Mapped repository structure")).toBeLessThan(
      markup.indexOf("The package is nearly complete"),
    );
  });

  it("exposes active run and tool states for timeline color treatment", () => {
    const markup = renderOutput(
      "",
      "running",
      "watching",
      [
        {
          runId: "run-markdown-test",
          sequence: 1,
          createdAt: "2026-07-21T12:00:00Z",
          update: {
            type: "tool_activity",
            activity: {
              callId: "call-map",
              toolName: "repo.map",
              state: "started",
              summary: "Mapping repository structure",
            },
          },
        },
      ],
      {},
      true,
    );

    expect(markup).toContain("run-state-running");
    expect(markup).toContain("activity-state-started");
  });

  it("renders failed canonical activity in the working timeline", () => {
    const updates: RunUpdate[] = [
      {
        runId: "run-markdown-test",
        sequence: 1,
        createdAt: "2026-07-21T12:00:00Z",
        update: {
          type: "reasoning_summary",
          summary: "Inspecting released context",
        },
      },
      {
        runId: "run-markdown-test",
        sequence: 2,
        createdAt: "2026-07-21T12:00:01Z",
        update: {
          type: "tool_activity",
          activity: {
            callId: "call-shell",
            toolName: "shell.run",
            state: "failed",
            summary: "Command denied by workspace policy",
            input: '{"command":"ps"}',
          },
        },
      },
    ];

    const markup = renderOutput(
      "Done",
      "completed",
      "complete",
      updates,
      {},
      true,
    );

    expect(markup).toContain("conversation-progress-group");
    expect(markup).toContain("conversation-progress-activity");
    expect(markup).toContain("activity-state-failed");
    expect(markup).toContain("Command denied by workspace policy");
    expect(markup).toContain("ps");
  });

  it("keeps commentary visible after a model failure following successful tools", () => {
    const note: RunUpdate = {
      runId: "run-markdown-test",
      sequence: 1,
      createdAt: "2026-07-21T12:00:00Z",
      update: { type: "output_delta", delta: "I will inspect the workspace." },
    };
    const tool: RunUpdate = {
      ...note,
      sequence: 2,
      update: {
        type: "tool_activity",
        activity: {
          callId: "call-map",
          toolName: "repo.map",
          state: "completed",
          summary: "Mapped the workspace",
        },
      },
    };
    const failure: RunUpdate = {
      ...note,
      sequence: 3,
      update: {
        type: "failure",
        status: "failed",
        failure: {
          reason: "provider.failed",
          message: "The model stopped responding.",
          outcomeCertainty: "known",
        },
      },
    };
    const markup = renderOutput(
      "",
      "failed",
      "complete",
      [note, tool, failure],
      {},
      true,
      false,
    );
    expect(markup).not.toContain('aria-label="Run activity"');
    expect(markup).toContain('role="alert"');
    expect(markup).toContain("The model stopped responding.");
    expect(markup.match(/data-role="assistant"/gu)).toHaveLength(1);
    expect(markup.match(/data-aside-selectable="true"/gu)).toHaveLength(1);
    expect(markup).not.toContain('aria-label="Copy Colossus response"');
    expect(markup.indexOf("I will inspect the workspace.")).toBeLessThan(
      markup.indexOf("Mapped the workspace"),
    );
  });

  it("does not create thinking rows when the runtime released none", () => {
    const markup = renderOutput("Done", "completed", "complete", [
      {
        runId: "run-markdown-test",
        sequence: 1,
        createdAt: "2026-07-21T12:00:00Z",
        update: {
          type: "tool_activity",
          activity: {
            callId: "call-map",
            toolName: "repo.map",
            state: "completed",
            summary: "Mapped repository structure",
          },
        },
      },
    ]);

    expect(markup).not.toContain("conversation-progress-group");
    expect(markup).toContain("run-activity-thread");
  });

  it("labels an unstarted tool as cancelled instead of failed", () => {
    const updates: RunUpdate[] = [
      {
        runId: "run-markdown-test",
        sequence: 1,
        createdAt: "2026-07-21T12:00:00Z",
        update: {
          type: "tool_activity",
          activity: {
            callId: "call-cancelled",
            toolName: "filesystem.list",
            state: "cancelled",
            summary: "tool execution was cancelled before start at turn 1",
          },
        },
      },
    ];

    const markup = renderOutput("", "failed", "complete", updates);

    expect(markup).toContain("filesystem.list");
    expect(markup).toContain("tool-state-cancelled");
    expect(markup).toContain(">cancelled<");
    expect(markup).not.toContain("tool-state-failed");
    expect(markup).toContain('class="tool-activity-preview"');
    expect(markup).toContain("Preview");
    expect(markup).toContain(
      "No preview was generated because the tool was cancelled before it started.",
    );
  });

  it("shows the validated shell command while execution is running", () => {
    const updates: RunUpdate[] = [
      {
        runId: "run-shell-input",
        sequence: 1,
        createdAt: "2026-07-21T12:00:00Z",
        update: {
          type: "tool_activity",
          activity: {
            callId: "call-shell",
            toolName: "shell.run",
            state: "requested",
            summary: "Preparing to run a shell command",
          },
        },
      },
      {
        runId: "run-shell-input",
        sequence: 2,
        createdAt: "2026-07-21T12:00:01Z",
        update: {
          type: "tool_activity",
          activity: {
            callId: "call-shell",
            toolName: "shell.run",
            state: "started",
            summary: "Running git status --short",
            input: '{"command":"git status --short","cwd":"."}',
          },
        },
      },
    ];

    const markup = renderOutput("", "running", "watching", updates);

    expect(markup).toContain('aria-label="Tool input"');
    expect(markup).toContain("Input");
    expect(markup).toContain("git status --short");
    expect(markup).toContain("Running git status --short");
    expect(markup).toContain(
      "No preview is available while the tool is still running.",
    );
  });

  it("uses a concrete filename for a released file action", () => {
    const markup = renderOutput("Done", "completed", "complete", [
      {
        runId: "run-markdown-test",
        sequence: 1,
        createdAt: "2026-07-21T12:00:00Z",
        update: {
          type: "tool_activity",
          activity: {
            callId: "call-write",
            toolName: "filesystem.write",
            state: "completed",
            summary: "Created sample.txt",
            input: '{"path":"notes/sample.txt","mode":"create"}',
          },
        },
      },
    ]);

    expect(markup).toContain("Created sample.txt");
    expect(markup).toContain("activity-kind-write");
  });

  it("uses friendly Research labels and collapses adjacent duplicate notices", () => {
    const skipped: RunUpdate = {
      runId: "run-markdown-test",
      sequence: 2,
      createdAt: "2026-07-21T12:00:01Z",
      update: {
        type: "notice",
        reason: "research.collecting.skipped",
        message: "bounded research worker or source budget exhausted",
      },
    };
    const markup = renderOutput("Report", "completed", "complete", [
      {
        runId: "run-markdown-test",
        sequence: 1,
        createdAt: "2026-07-21T12:00:00Z",
        update: {
          type: "notice",
          reason: "research.collecting.completed",
          message: "released 20 repository source(s)",
        },
      },
      skipped,
      { ...skipped, sequence: 3, createdAt: "2026-07-21T12:00:02Z" },
    ]);

    expect(markup).toContain("Gathered sources");
    expect(markup).toContain("Added 20 repository sources.");
    expect(markup.match(/Source search skipped/g)).toHaveLength(1);
    expect(markup).toContain("Source or worker limit reached.");
    expect(markup).not.toContain("research.collecting.skipped");
    expect(markup).not.toContain("source(s)");
  });

  it("counts Research progress as steps and uses its canonical duration", () => {
    const updates: RunUpdate[] = [
      {
        runId: "run-markdown-test",
        sequence: 1,
        createdAt: "2026-07-21T12:00:01Z",
        update: {
          type: "notice",
          reason: "research.planning.completed",
          message: "Accepted model-generated research queries.",
        },
      },
      {
        runId: "run-markdown-test",
        sequence: 2,
        createdAt: "2026-07-21T12:00:40Z",
        update: {
          type: "notice",
          reason: "research.synthesis.completed",
          message: "Accepted model-synthesized cited report.",
        },
      },
    ];
    const markup = renderOutput("Report", "completed", "complete", updates, {
      mode: "research",
      terminal: {
        type: "result",
        result: {
          output: "Report",
          profile: "research",
          modelProfile: "research",
          providerProfile: "research",
          model: "research",
          elapsedSeconds: 42.25,
        },
      },
    });

    expect(markup).toContain("2 steps");
    expect(markup).toContain("42s");
    expect(markup).not.toContain("0 actions");
    expect(markup).not.toContain("<small>0 steps · 0s</small>");
  });
});

describe("provider recovery presentation", () => {
  const retryUpdate = (
    state: "backoff" | "retrying" | "recovered",
  ): RunUpdate => ({
    runId: "run-markdown-test",
    sequence: 4,
    createdAt: "2026-10-03T00:00:00Z",
    update: {
      type: "provider_retry",
      retry: {
        attempt: 2,
        max_retries: 5,
        http_status: 503,
        state,
        retry_at: state === "backoff" ? "2026-10-03T00:00:04Z" : null,
      },
    },
  });

  it("shows one inline countdown without adding recovery to the transcript", () => {
    vi.useFakeTimers();
    try {
      vi.setSystemTime(new Date("2026-10-03T00:00:00Z"));
      const markup = renderOutput("", "running", "watching", [
        retryUpdate("backoff"),
      ]);
      expect(markup).toContain("provider-retry-status");
      expect(markup).toContain("Next attempt in 4s");
      expect(markup).toContain('role="status"');
      expect(markup).toContain('aria-live="polite"');
      expect(markup.match(/Reconnecting to provider/g)).toHaveLength(1);
      expect(markup).not.toContain("HTTP 503");
    } finally {
      vi.useRealTimers();
    }
  });

  it("replaces the countdown while dispatching and clears on recovery or cancellation", () => {
    expect(
      renderOutput("", "running", "watching", [retryUpdate("retrying")]),
    ).toContain("Retrying now…");
    for (const status of [
      "running",
      "cancelling",
      "failed",
      "cancelled",
    ] as const) {
      const state = status === "running" ? "recovered" : "backoff";
      expect(
        renderOutput("", status, "watching", [retryUpdate(state)]),
      ).not.toContain("provider-retry-status");
    }
  });

  it("keeps automatic retry progress visible alongside already released output", () => {
    const markup = renderOutput("Earlier response", "running", "watching", [
      retryUpdate("backoff"),
    ]);
    expect(markup).toContain("Earlier response");
    expect(markup).toContain("Retry 2 of 5");
    expect(markup.match(/Reconnecting to provider/g)).toHaveLength(1);
  });
});
