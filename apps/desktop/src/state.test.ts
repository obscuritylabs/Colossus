import { describe, expect, it, vi } from "vitest";

import {
  MAX_CACHED_IDEMPOTENCY_ATTEMPTS,
  MAX_CACHED_RUN_VIEWS,
  MAX_CONVERSATION_RUNS,
  MAX_FEED_ITEMS,
  MAX_FEED_TEXT_CHARACTERS,
  MAX_OUTPUT_CHARACTERS,
  MAX_PROMPT_BYTES,
  chatReducer,
  clampMaxTurns,
  connectionStateForError,
  initialChatState,
  isConnectionError,
  isPromptWithinByteLimit,
  operationFingerprint,
  runReplayCursor,
  selectConversationViews,
  stableIdempotentAttempt,
  utf8ByteLength,
  withBoundedEntry,
  withoutEntry,
} from "./state";
import type { Interaction, Run, RunUpdate } from "./types";
import { USE_CONFIGURED_MAX_TURNS } from "./types";

const baseRun: Run = {
  runId: "run-1",
  sessionId: "session-1",
  title: "Test work",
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
  etag: "run-etag",
  archived: false,
};

describe("reopening a durable run", () => {
  it("replays missing feed events even for a terminal snapshot", () => {
    const run = runFixture("closed", "completed", 4);
    const state = chatReducer(initialChatState, {
      type: "hydrate_run",
      details: { run, pendingInteractions: [] },
    });
    const view = state.views.get(run.runId)!;
    expect(runReplayCursor(run, undefined)).toBe(0);
    expect(runReplayCursor(run, view)).toBe(0);
    expect(runReplayCursor(run, { ...view, lastSequence: 2 })).toBe(2);
    const complete = {
      ...view,
      streamState: "complete" as const,
      lastSequence: 4,
    };
    expect(runReplayCursor(run, complete)).toBeNull();
    expect(runReplayCursor({ ...run, lastSequence: 5 }, complete)).toBe(4);
    expect(runReplayCursor({ ...run, sessionId: "different" }, complete)).toBe(
      0,
    );
    expect(runReplayCursor(run, { ...complete, streamState: "error" })).toBe(4);
  });
});

function withRun() {
  return chatReducer(initialChatState, { type: "upsert_run", run: baseRun });
}

function update(sequence: number, updateKind: RunUpdate["update"]): RunUpdate {
  return {
    runId: baseRun.runId,
    sequence,
    createdAt: `2026-07-20T12:00:0${sequence}Z`,
    update: updateKind,
  };
}

function runFixture(
  runId: string,
  status: Run["status"] = "completed",
  lastSequence = 1,
): Run {
  const terminal =
    status === "completed"
      ? {
          type: "result" as const,
          result: {
            output: `Output for ${runId}`,
            profile: "default",
            modelProfile: "default",
            providerProfile: "default-provider",
            model: "test-model",
            elapsedSeconds: 1,
          },
        }
      : null;
  return {
    ...baseRun,
    runId,
    sessionId: `session-${runId}`,
    status,
    createdAt: `2026-07-${String((lastSequence % 28) + 1).padStart(2, "0")}T12:00:00Z`,
    updatedAt: `2026-07-20T12:00:${String(lastSequence % 60).padStart(2, "0")}Z`,
    lastSequence,
    finishedAt: terminal === null ? null : "2026-07-20T12:01:00Z",
    terminal,
  };
}

const pendingInteraction: Interaction = {
  interactionId: "interaction-1",
  runId: baseRun.runId,
  kind: "user_prompt",
  status: "pending",
  createdAt: "2026-07-20T12:00:01Z",
  expiresAt: "2026-07-20T12:05:01Z",
  respondableByCaller: true,
  etag: "interaction-etag",
  content: {
    type: "user_prompt",
    question: "Choose a target",
    choices: [{ choiceId: "safe", label: "Safe target" }],
    allowFreeForm: false,
  },
};

describe("chatReducer", () => {
  it("deduplicates replayed sequences while accumulating output deltas", () => {
    const first = update(1, { type: "output_delta", delta: "Hello" });
    const second = update(2, { type: "output_delta", delta: " world" });

    let state = chatReducer(withRun(), {
      type: "ingest_update",
      update: first,
    });
    state = chatReducer(state, { type: "ingest_update", update: first });
    state = chatReducer(state, { type: "ingest_update", update: second });

    const view = state.views.get(baseRun.runId);
    expect(view?.output).toBe("Hello world");
    expect(view?.updates).toHaveLength(0);
    expect(view?.lastSequence).toBe(2);
  });

  describe.each(["hydrate_run", "upsert_run"] as const)("%s replay", (type) => {
    it.each([false, true])(
      "keeps saved output while replaying history (partial stream: %s)",
      (hasPartialStream) => {
        const result = {
          output: "Hello world",
          profile: "default",
          modelProfile: "default",
          providerProfile: "default-provider",
          model: "test-model",
          elapsedSeconds: 1,
        };
        const run: Run = {
          ...baseRun,
          status: "completed",
          lastSequence: 6,
          terminal: { type: "result", result },
        };
        const replay = [
          update(1, { type: "state", status: "running" }),
          update(2, {
            type: "notice",
            reason: "progress",
            message: "Read source file",
          }),
          update(3, { type: "output_delta", delta: "Hello" }),
          update(4, { type: "output_delta", delta: " world" }),
          update(5, {
            type: "usage",
            usage: {
              inputTokens: 100,
              outputTokens: 2,
              totalTokens: 102,
              cachedInputTokens: null,
              reasoningTokens: null,
            },
          }),
          update(6, { type: "result", result }),
        ];
        let state = hasPartialStream ? withRun() : initialChatState;
        if (hasPartialStream) {
          for (const event of replay.slice(0, 3)) {
            state = chatReducer(state, {
              type: "ingest_update",
              update: event,
            });
          }
        }
        state = chatReducer(
          state,
          type === "hydrate_run"
            ? { type, details: { run, pendingInteractions: [] } }
            : { type, run },
        );
        expect(state.views.get(run.runId)?.output).toBe(result.output);
        const history = state.recentRuns;
        for (const event of replay) {
          state = chatReducer(state, { type: "ingest_update", update: event });
          expect(state.views.get(run.runId)?.output).toBe(result.output);
          expect(state.views.get(run.runId)?.run.status).toBe("completed");
          expect(state.views.get(run.runId)?.run.updatedAt).toBe(run.updatedAt);
          expect(state.recentRuns).toBe(history);
        }
        const view = state.views.get(run.runId);
        expect(view?.lastSequence).toBe(6);
        expect(view?.updates.map((event) => event.update.type)).toEqual([
          "state",
          "notice",
          "usage",
          "result",
        ]);
        expect(view?.usage?.outputTokens).toBe(2);
        expect(view?.run.status).toBe("completed");
      },
    );
  });

  it.each([false, true])(
    "keeps tool commentary in order and the response separate (reopened: %s)",
    (reopened) => {
      const terminalRun = {
        ...runFixture(baseRun.runId, "completed", 13),
        sessionId: baseRun.sessionId,
      };
      const terminal = terminalRun.terminal;
      if (terminal?.type !== "result") throw new Error("Expected a result");
      let state = reopened
        ? chatReducer(initialChatState, {
            type: "hydrate_run",
            details: { run: terminalRun, pendingInteractions: [] },
          })
        : withRun();
      const scan = {
        callId: "call-scan-" + "x".repeat(160),
        toolName: "filesystem.list",
        state: "requested" as const,
        summary: "Scan the workspace",
      };
      const inspect = {
        callId: "call-inspect-" + "y".repeat(160),
        toolName: "code.exec",
        state: "requested" as const,
        summary: "Inspect the matching files",
      };
      const updates: RunUpdate[] = [
        update(1, { type: "output_delta", delta: "I will locate " }),
        update(2, { type: "output_delta", delta: "the matching files." }),
        update(3, { type: "tool_activity", activity: scan }),
        update(4, {
          type: "output_delta",
          delta: "I found the matching files.",
        }),
        update(5, {
          type: "reasoning_summary",
          summary: "The filenames match.",
        }),
        update(6, {
          type: "tool_activity",
          activity: { ...scan, state: "completed" },
        }),
        update(7, {
          type: "output_delta",
          delta: "I will inspect their contents.",
        }),
        update(8, { type: "tool_activity", activity: inspect }),
        update(9, { type: "output_delta", delta: "The cell is ready." }),
        update(10, {
          type: "tool_activity",
          activity: {
            ...scan,
            callId: "nested-call",
            parentCallId: inspect.callId,
            childOrdinal: 0,
          },
        }),
        update(11, {
          type: "notice",
          reason: "run.phase.waiting_for_model",
          message: "Waiting for model: example",
        }),
        update(12, { type: "output_delta", delta: "Streaming answer" }),
        update(13, { type: "result", result: terminal.result }),
      ];
      for (const event of updates) {
        state = chatReducer(state, { type: "ingest_update", update: event });
        if (reopened) {
          expect(state.views.get(baseRun.runId)?.output).toBe(
            terminal.result.output,
          );
        }
        if (!reopened) {
          const output = state.views.get(baseRun.runId)?.output;
          if (event.sequence === 6)
            expect(output).toBe("I found the matching files.");
          if (event.sequence === 8) expect(output).toBe("");
          if (event.sequence === 10) expect(output).toBe("The cell is ready.");
        }
      }

      const view = state.views.get(baseRun.runId);
      expect(view?.output).toBe(terminal.result.output);
      expect(
        view?.updates.flatMap((event) =>
          event.update.type === "output_delta"
            ? [[event.sequence, event.update.delta]]
            : [],
        ),
      ).toEqual([
        [1, "I will locate the matching files."],
        [4, "I found the matching files."],
        [7, "I will inspect their contents."],
        [9, "The cell is ready."],
      ]);
    },
  );

  it("keeps request-first commentary in the feed without changing sequence or swallowing the answer", () => {
    const tool = {
      callId: "read",
      toolName: "repo.read_many",
      summary: "Read the proposal",
    };
    const waiting = {
      type: "notice" as const,
      reason: "run.phase.waiting_for_model",
      message: "Waiting",
    };
    const responding = {
      type: "notice" as const,
      reason: "run.phase.responding",
      message: "Responding",
    };
    let state = withRun();
    for (const event of [
      update(1, waiting),
      ...(["retrying", "recovered"] as const).map((state, index) =>
        update(index + 2, {
          type: "provider_retry",
          retry: {
            attempt: 2,
            max_retries: 5,
            http_status: 503,
            state,
            retry_at: null,
          },
        }),
      ),
      update(4, {
        type: "tool_activity",
        activity: { ...tool, state: "requested" },
      }),
      update(5, responding),
      update(6, { type: "output_delta", delta: "Checking " }),
      update(7, { type: "output_delta", delta: "the proposal." }),
      update(8, {
        type: "tool_activity",
        activity: { ...tool, state: "started" },
      }),
    ]) {
      state = chatReducer(state, { type: "ingest_update", update: event });
    }
    const view = state.views.get(baseRun.runId);
    expect(view?.output).toBe("");
    expect(view?.updates.map((event) => event.sequence)).toEqual([
      1, 2, 3, 4, 5, 6, 8,
    ]);
    expect(view?.updates[5]?.update).toEqual({
      type: "output_delta",
      delta: "Checking the proposal.",
    });
    for (const event of [
      update(9, waiting),
      update(10, responding),
      update(11, { type: "output_delta", delta: "Done." }),
      update(12, {
        type: "notice",
        reason: "model.final_output",
        message: "Final",
      }),
    ]) {
      state = chatReducer(state, { type: "ingest_update", update: event });
    }
    expect(state.views.get(baseRun.runId)?.output).toBe("Done.");
  });

  it("replays the feed without reviving resolved interactions or replacing a newer prompt", () => {
    const current = { ...pendingInteraction, interactionId: "new" };
    for (const status of ["completed", "waiting"] as const) {
      const prompts = status === "waiting" ? [current] : [];
      const run = {
        ...baseRun,
        status,
        pendingInteractionCount: prompts.length,
        lastSequence: 12,
      };
      let state = chatReducer(initialChatState, {
        type: "hydrate_run",
        details: { run, pendingInteractions: prompts },
      });
      for (const event of [
        update(1, { type: "state", status: "running" }),
        update(2, { type: "interaction", interaction: pendingInteraction }),
      ]) {
        state = chatReducer(state, { type: "ingest_update", update: event });
        const view = state.views.get(run.runId)!;
        expect(view.run.status).toBe(status);
        expect(view.pendingInteractions).toEqual(prompts);
        expect(view.run.pendingInteractionCount).toBe(prompts.length);
      }
      expect(
        state.views.get(run.runId)?.updates.map((item) => item.sequence),
      ).toEqual([1, 2]);
    }
  });

  it("clears prompts at a zero-count summary and ignores their late replay", () => {
    const run = {
      ...baseRun,
      lastSequence: 1,
      pendingInteractionCount: 1,
      status: "waiting" as const,
    };
    let state = chatReducer(initialChatState, {
      type: "hydrate_run",
      details: { run, pendingInteractions: [pendingInteraction] },
    });
    state = chatReducer(state, {
      type: "upsert_run",
      run: { ...baseRun, lastSequence: 3 },
    });
    expect(state.views.get(run.runId)?.pendingInteractions).toEqual([]);
    state = chatReducer(state, {
      type: "upsert_run",
      run: { ...run, lastSequence: 5 },
    });
    for (const sequence of [1, 2, 3]) {
      state = chatReducer(state, {
        type: "ingest_update",
        update: update(sequence, {
          type: "interaction",
          interaction: pendingInteraction,
        }),
      });
      expect(state.views.get(run.runId)?.pendingInteractions).toEqual([]);
    }
    const current = { ...pendingInteraction, interactionId: "current" };
    state = chatReducer(state, {
      type: "ingest_update",
      update: update(4, { type: "interaction", interaction: current }),
    });
    expect(state.views.get(run.runId)?.pendingInteractions).toEqual([current]);
  });

  it("can recover a prompt body from the feed when only its summary was loaded", () => {
    let state = chatReducer(initialChatState, {
      type: "upsert_run",
      run: {
        ...baseRun,
        status: "waiting",
        lastSequence: 8,
        pendingInteractionCount: 1,
      },
    });
    state = chatReducer(state, {
      type: "ingest_update",
      update: update(2, {
        type: "interaction",
        interaction: pendingInteraction,
      }),
    });
    expect(state.views.get(baseRun.runId)?.pendingInteractions).toEqual([
      pendingInteraction,
    ]);
    state = chatReducer(state, {
      type: "ingest_update",
      update: update(9, {
        type: "interaction",
        interaction: { ...pendingInteraction, status: "answered" },
      }),
    });
    expect(state.views.get(baseRun.runId)?.pendingInteractions).toEqual([]);
    expect(state.views.get(baseRun.runId)?.run.pendingInteractionCount).toBe(0);
  });

  it("preserves sorted history and its untouched entries when a delta advances one run", () => {
    const others = Array.from({ length: 200 }, (_, index) =>
      runFixture("other-" + index, "completed", index + 2),
    );
    let state = chatReducer(withRun(), {
      type: "append_recent",
      runs: others,
      nextPageToken: "next",
    });
    const before = state.recentRuns;
    const parse = vi.spyOn(Date, "parse");
    try {
      state = chatReducer(state, {
        type: "ingest_update",
        update: update(4, { type: "output_delta", delta: "current" }),
      });
      expect(parse).not.toHaveBeenCalled();
    } finally {
      parse.mockRestore();
    }
    expect(state.recentRuns.map((run) => run.runId)).toEqual(
      before.map((run) => run.runId),
    );
    for (const [index, run] of before.entries()) {
      if (run.runId === baseRun.runId)
        expect(state.recentRuns[index]?.lastSequence).toBe(4);
      else expect(state.recentRuns[index]).toBe(run);
    }
    const stale = chatReducer(state, {
      type: "ingest_update",
      update: update(3, { type: "output_delta", delta: "stale" }),
    });
    expect(stale).toBe(state);
  });

  it("rebuilds streamed output when a terminal summary omits its text", () => {
    const result = {
      output: "",
      profile: "default",
      modelProfile: "default",
      providerProfile: "default-provider",
      model: "test-model",
      elapsedSeconds: 1,
    };
    let state = chatReducer(initialChatState, {
      type: "upsert_run",
      run: {
        ...baseRun,
        status: "completed",
        lastSequence: 2,
        terminal: { type: "result", result },
      },
    });
    state = chatReducer(state, {
      type: "ingest_update",
      update: update(1, { type: "output_delta", delta: "Saved answer" }),
    });
    state = chatReducer(state, {
      type: "ingest_update",
      update: update(2, { type: "result", result }),
    });
    expect(state.views.get(baseRun.runId)?.output).toBe("Saved answer");
  });

  it("projects result, failure, and cancellation updates into terminal run state", () => {
    const result = update(1, {
      type: "result",
      result: {
        output: "Done",
        profile: "default",
        modelProfile: "default",
        providerProfile: "default-provider",
        model: "test-model",
        elapsedSeconds: 1.25,
      },
    });
    let state = chatReducer(withRun(), {
      type: "ingest_update",
      update: result,
    });
    expect(state.views.get(baseRun.runId)?.run.status).toBe("completed");
    expect(state.views.get(baseRun.runId)?.output).toBe("Done");

    state = chatReducer(withRun(), {
      type: "ingest_update",
      update: update(1, {
        type: "failure",
        status: "outcome_unknown",
        failure: {
          reason: "transport_lost",
          message: "The outcome could not be confirmed.",
          outcomeCertainty: "unknown",
        },
      }),
    });
    expect(state.views.get(baseRun.runId)?.run.status).toBe("outcome_unknown");
    expect(state.views.get(baseRun.runId)?.run.terminal?.type).toBe("failure");

    state = chatReducer(withRun(), {
      type: "ingest_update",
      update: update(1, {
        type: "cancellation",
        cancellation: { turn: 2, message: "Cancelled safely." },
      }),
    });
    expect(state.views.get(baseRun.runId)?.run.status).toBe("cancelled");
    expect(state.views.get(baseRun.runId)?.run.terminal?.type).toBe(
      "cancellation",
    );
  });

  it("adds pending interactions and removes them after a response", () => {
    let state = chatReducer(withRun(), {
      type: "ingest_update",
      update: update(1, {
        type: "interaction",
        interaction: pendingInteraction,
      }),
    });
    expect(state.views.get(baseRun.runId)?.pendingInteractions).toEqual([
      pendingInteraction,
    ]);

    state = chatReducer(state, {
      type: "interaction_resolved",
      interaction: {
        ...pendingInteraction,
        status: "answered",
        respondableByCaller: false,
        etag: "",
      },
    });
    expect(state.views.get(baseRun.runId)?.pendingInteractions).toEqual([]);
    expect(state.views.get(baseRun.runId)?.run.pendingInteractionCount).toBe(0);
  });

  it("bounds renderer history and streamed output", () => {
    let state = chatReducer(withRun(), {
      type: "ingest_update",
      update: update(1, {
        type: "output_delta",
        delta: "x".repeat(MAX_OUTPUT_CHARACTERS + 100),
      }),
    });
    for (let sequence = 2; sequence <= MAX_FEED_ITEMS + 5; sequence += 1) {
      state = chatReducer(state, {
        type: "ingest_update",
        update: update(sequence, {
          type: "notice",
          reason: "progress",
          message: `Checkpoint ${sequence}`,
        }),
      });
    }

    const view = state.views.get(baseRun.runId);
    expect(view?.output.length).toBe(MAX_OUTPUT_CHARACTERS);
    expect(view?.output).toMatch(/^\[Earlier output omitted/);
    expect(view?.updates).toHaveLength(MAX_FEED_ITEMS);
  });

  it("retains only bounded display projections and strips duplicate result output", () => {
    const oversized = "x".repeat(MAX_FEED_TEXT_CHARACTERS + 100);
    let state = chatReducer(withRun(), {
      type: "ingest_update",
      update: update(1, { type: "reasoning_summary", summary: oversized }),
    });
    state = chatReducer(state, {
      type: "ingest_update",
      update: update(2, {
        type: "result",
        result: {
          output: oversized,
          profile: "default",
          modelProfile: "default",
          providerProfile: "default-provider",
          model: "test-model",
          elapsedSeconds: 1,
        },
      }),
    });

    const view = state.views.get(baseRun.runId);
    const retained = view?.updates[0];
    expect(view?.updates).toHaveLength(2);
    expect(retained?.update.type).toBe("reasoning_summary");
    if (retained?.update.type === "reasoning_summary") {
      expect(retained.update.summary).toHaveLength(MAX_FEED_TEXT_CHARACTERS);
      expect(retained.update.summary).toMatch(/Content truncated/);
    }
    expect(view?.output).toBe(oversized);
    expect(view?.run.terminal?.type).toBe("result");
    if (view?.run.terminal?.type === "result") {
      expect(view.run.terminal.result.output).toBe("");
    }
    const retainedResult = view?.updates[1];
    expect(retainedResult?.update.type).toBe("result");
    if (retainedResult?.update.type === "result") {
      expect(retainedResult.update.result.output).toBe("");
    }
  });

  it("clears pending interactions whenever a run becomes terminal", () => {
    let state = chatReducer(withRun(), {
      type: "ingest_update",
      update: update(1, {
        type: "interaction",
        interaction: pendingInteraction,
      }),
    });
    state = chatReducer(state, {
      type: "ingest_update",
      update: update(2, { type: "state", status: "cancelled" }),
    });

    let view = state.views.get(baseRun.runId);
    expect(view?.pendingInteractions).toEqual([]);
    expect(view?.run.pendingInteractionCount).toBe(0);

    state = chatReducer(withRun(), {
      type: "ingest_update",
      update: update(1, {
        type: "interaction",
        interaction: pendingInteraction,
      }),
    });
    state = chatReducer(state, {
      type: "upsert_run",
      run: {
        ...baseRun,
        status: "completed",
        lastSequence: 2,
        pendingInteractionCount: 1,
        terminal: {
          type: "result",
          result: {
            output: "Done",
            profile: "default",
            modelProfile: "default",
            providerProfile: "default-provider",
            model: "test-model",
            elapsedSeconds: 1,
          },
        },
      },
    });
    view = state.views.get(baseRun.runId);
    expect(view?.pendingInteractions).toEqual([]);
    expect(view?.run.pendingInteractionCount).toBe(0);
  });

  it("retains a fetched tool interface when a newer thread summary omits it", () => {
    const summary: Run = {
      ...baseRun,
      lastSequence: 1,
      updatedAt: "2026-07-20T12:00:01Z",
    };
    const loaded = chatReducer(initialChatState, {
      type: "upsert_run",
      run: { ...baseRun, toolInterface: "code_only" },
    });
    const refreshed = chatReducer(loaded, { type: "upsert_run", run: summary });
    expect(refreshed.views.get(baseRun.runId)?.run.toolInterface).toBe(
      "code_only",
    );

    const discovered = chatReducer(initialChatState, {
      type: "upsert_run",
      run: summary,
    });
    expect(
      discovered.views.get(baseRun.runId)?.run.toolInterface,
    ).toBeUndefined();
  });

  it("does not let a stale snapshot regress feed state or pending interactions", () => {
    let state = chatReducer(withRun(), {
      type: "ingest_update",
      update: update(1, {
        type: "interaction",
        interaction: pendingInteraction,
      }),
    });
    state = chatReducer(state, {
      type: "ingest_update",
      update: update(2, { type: "state", status: "waiting" }),
    });

    const staleRun = {
      ...baseRun,
      status: "queued" as const,
      lastSequence: 1,
      pendingInteractionCount: 0,
    };
    state = chatReducer(state, {
      type: "hydrate_run",
      details: { run: staleRun, pendingInteractions: [] },
    });
    state = chatReducer(state, { type: "upsert_run", run: staleRun });

    const view = state.views.get(baseRun.runId);
    expect(view?.lastSequence).toBe(2);
    expect(view?.run.status).toBe("waiting");
    expect(view?.pendingInteractions).toEqual([pendingInteraction]);
    expect(view?.run.pendingInteractionCount).toBe(1);
  });

  it("keeps a submitted prompt local to its run across daemon hydration", () => {
    let state = withRun();
    state = chatReducer(state, {
      type: "record_local_prompt",
      runId: baseRun.runId,
      prompt: "Inspect the release safely",
    });
    state = chatReducer(state, {
      type: "hydrate_run",
      details: {
        run: { ...baseRun, lastSequence: 1 },
        pendingInteractions: [],
      },
    });

    expect(state.views.get(baseRun.runId)?.localPrompt).toBe(
      "Inspect the release safely",
    );
    expect(baseRun).not.toHaveProperty("localPrompt");
  });

  it("projects continuation runs as one ordered bounded conversation", () => {
    let state = initialChatState;
    for (let index = MAX_CONVERSATION_RUNS + 1; index >= 0; index -= 1) {
      state = chatReducer(state, {
        type: "upsert_run",
        run: {
          ...baseRun,
          runId: `continuation-${index}`,
          sessionId: baseRun.sessionId,
          createdAt: `2026-07-20T12:00:${String(index).padStart(2, "0")}Z`,
        },
      });
    }

    const views = selectConversationViews(state, baseRun.sessionId);
    expect(views).toHaveLength(MAX_CONVERSATION_RUNS);
    expect(views.map((view) => view.run.runId)).toEqual(
      Array.from(
        { length: MAX_CONVERSATION_RUNS },
        (_, index) => `continuation-${index + 2}`,
      ),
    );
    expect(selectConversationViews(state, null)).toEqual([]);
  });

  it("orders conversation turns by exact instant, then by run ID for ties", () => {
    let state = initialChatState;
    for (const [runId, createdAt] of [
      ["b-tie", "2026-07-20T13:00:00.001000000+01:00"],
      ["z-earlier", "2026-07-20T12:00:00Z"],
      ["a-later", "2026-07-20T12:00:00.001000001Z"],
      ["a-tie", "2026-07-20T12:00:00.001Z"],
    ] as const) {
      state = chatReducer(state, {
        type: "upsert_run",
        run: { ...baseRun, runId, createdAt },
      });
    }
    expect(
      selectConversationViews(state, baseRun.sessionId).map(
        ({ run }) => run.runId,
      ),
    ).toEqual(["z-earlier", "a-tie", "b-tie", "a-later"]);
    expect(state.recentRuns.map(({ runId }) => runId)).toEqual([
      "a-later",
      "b-tie",
      "a-tie",
      "z-earlier",
    ]);
  });

  it("retains earlier answers and their cursors when a history page fills the view cache", () => {
    const earlier = { ...runFixture("earlier"), terminal: null };
    const selected = { ...runFixture("newest"), sessionId: earlier.sessionId };
    const oldest = { ...runFixture("oldest"), sessionId: earlier.sessionId };
    let state = chatReducer(initialChatState, {
      type: "upsert_run",
      run: earlier,
    });
    state = chatReducer(state, {
      type: "ingest_update",
      update: {
        ...update(1, { type: "output_delta", delta: "Kept answer" }),
        runId: earlier.runId,
      },
    });
    state = chatReducer(state, {
      type: "watch_complete",
      runId: earlier.runId,
    });
    for (let i = 2; i < MAX_CACHED_RUN_VIEWS; ++i) {
      state = chatReducer(state, {
        type: "upsert_run",
        run: runFixture("other-" + i),
      });
    }
    state = chatReducer(state, { type: "upsert_run", run: selected });
    state = chatReducer(state, { type: "select_run", runId: selected.runId });
    state = chatReducer(state, {
      type: "upsert_history",
      runs: [selected, earlier, oldest],
    });
    const view = state.views.get(earlier.runId);
    expect(view?.output).toBe("Kept answer");
    expect(runReplayCursor(earlier, view)).toBeNull();
    expect(state.views.has(oldest.runId)).toBe(true);
    expect(state.views.size).toBe(MAX_CACHED_RUN_VIEWS);
  });

  it("bounds caches while preserving the active and nonterminal run views", () => {
    const active = runFixture("active-terminal");
    const live = runFixture("background-live", "running");
    let state = chatReducer(initialChatState, {
      type: "upsert_run",
      run: active,
    });
    state = chatReducer(state, {
      type: "select_run",
      runId: active.runId,
    });
    state = chatReducer(state, { type: "upsert_run", run: live });

    for (let index = 0; index < MAX_CACHED_RUN_VIEWS + 8; index += 1) {
      state = chatReducer(state, {
        type: "upsert_run",
        run: runFixture(`terminal-${index}`, "completed", index + 2),
      });
    }

    expect(state.views.size).toBeLessThanOrEqual(MAX_CACHED_RUN_VIEWS);
    expect(state.views.has(active.runId)).toBe(true);
    expect(state.views.has(live.runId)).toBe(true);

    const summaries = Array.from({ length: 225 }, (_, index) =>
      runFixture(`summary-${index}`, "completed", index + 1),
    );
    state = chatReducer(state, {
      type: "replace_recent",
      runs: summaries,
      nextPageToken: "",
    });
    expect(state.recentRuns).toHaveLength(summaries.length);
    for (const summary of state.recentRuns) {
      if (summary.terminal?.type === "result") {
        expect(summary.terminal.result.output).toBe("");
      }
    }
  });

  it("retains more than 4096 thin summaries while polling preserves the older cursor", () => {
    const runs = Array.from({ length: 4505 }, (_, index) =>
      runFixture(`history-${index}`),
    );
    let state = chatReducer(initialChatState, {
      type: "replace_recent",
      runs,
      nextPageToken: "older-4505",
    });
    expect(state.recentRuns).toHaveLength(4505);
    expect(state.views.size).toBe(0);
    expect(
      state.recentRuns.every(
        (run) =>
          run.terminal?.type !== "result" || run.terminal.result.output === "",
      ),
    ).toBe(true);
    state = chatReducer(state, {
      type: "reconcile_recent",
      runs: [{ ...runs[0]!, lastSequence: 99, title: "New title" }],
    });
    expect(state.nextPageToken).toBe("older-4505");
    expect(
      state.recentRuns.find((run) => run.runId === runs[0]!.runId)?.title,
    ).toBe("New title");
    state = chatReducer(state, {
      type: "append_recent",
      runs: [runs[0]!],
      nextPageToken: "",
    });
    state = chatReducer(state, { type: "reconcile_recent", runs: [runs[0]!] });
    expect(state.nextPageToken).toBe("");
    expect(state.recentRuns).toHaveLength(4505);
    expect(
      state.recentRuns.find((run) => run.runId === runs[0]!.runId)?.title,
    ).toBe("New title");
  });

  it("bounds failure details independently from progressively retained metadata", () => {
    const run: Run = {
      ...runFixture("failed", "failed"),
      terminal: {
        type: "failure",
        failure: {
          reason: "failure",
          message: "x".repeat(65_536),
          outcomeCertainty: "known",
        },
      },
    };
    const state = chatReducer(initialChatState, {
      type: "append_recent",
      runs: [run],
      nextPageToken: "older",
    });
    const terminal = state.recentRuns[0]!.terminal;
    expect(
      terminal?.type === "failure" && terminal.failure.message.length,
    ).toBe(512);
  });

  it("preserves an opaque history receipt across newer snapshots that omit it", () => {
    const run = {
      ...runFixture("old-history"),
      discoveryProof: "native-opaque-proof",
    };
    let state = chatReducer(initialChatState, {
      type: "append_recent",
      runs: [run],
      nextPageToken: "older",
    });
    state = chatReducer(state, {
      type: "reconcile_recent",
      runs: [runFixture("old-history", "completed", 99)],
    });
    expect(state.recentRuns[0]?.discoveryProof).toBe("native-opaque-proof");
    expect(state.recentRuns[0]?.lastSequence).toBe(99);
  });

  it("retains a selected deep view receipt after newer snapshots and history replacement", () => {
    const run = {
      ...runFixture("deep-history", "completed", 1),
      discoveryProof: "opaque-deep-proof",
    };
    let state = chatReducer(initialChatState, {
      type: "hydrate_run",
      details: { run, pendingInteractions: [] },
    });
    state = chatReducer(state, { type: "select_run", runId: run.runId });
    state = chatReducer(state, {
      type: "upsert_run",
      run: runFixture(run.runId, "completed", 2),
    });
    state = chatReducer(state, {
      type: "replace_recent",
      runs: [runFixture("new-history-head")],
      nextPageToken: "fresh-chain",
    });
    expect(
      state.recentRuns.some((summary) => summary.runId === run.runId),
    ).toBe(false);
    expect(state.views.get(run.runId)?.run.discoveryProof).toBe(
      "opaque-deep-proof",
    );
    state = chatReducer(state, {
      type: "hydrate_run",
      details: {
        run: runFixture(run.runId, "completed", 3),
        pendingInteractions: [],
      },
    });
    expect(state.views.get(run.runId)?.run.discoveryProof).toBe(
      "opaque-deep-proof",
    );
  });

  it("preserves indexed thread titles and hydrated terminal metadata across history refreshes", () => {
    const full = runFixture("latest", "completed", 12);
    const head = {
      ...full,
      title: "Opening question",
      threadTitleRevision: 0,
      terminal: null,
      finishedAt: null,
      startedAt: null,
    };
    let state = chatReducer(initialChatState, {
      type: "replace_recent",
      runs: [head],
      nextPageToken: "",
    });
    state = chatReducer(state, {
      type: "hydrate_run",
      details: { run: full, pendingInteractions: [] },
    });
    state = chatReducer(state, {
      type: "replace_recent",
      runs: [head],
      nextPageToken: "",
    });
    expect(state.recentRuns[0]).toMatchObject({
      title: head.title,
      threadTitleRevision: 0,
      finishedAt: full.finishedAt,
      terminal: { type: "result", result: { output: "" } },
    });
    expect(state.views.get(full.runId)?.run.title).toBe(full.title);
  });

  it.each(["upsert_run", "hydrate_run"] as const)(
    "does not inherit a receipt across conflicting session identity in %s",
    (type) => {
      const run = {
        ...runFixture("old-history"),
        discoveryProof: "old-session-proof",
      };
      let state = chatReducer(initialChatState, {
        type: "hydrate_run",
        details: { run, pendingInteractions: [] },
      });
      const conflicting = {
        ...runFixture(run.runId, "completed", 99),
        sessionId: "different-session",
      };
      state = chatReducer(
        state,
        type === "upsert_run"
          ? { type, run: conflicting }
          : { type, details: { run: conflicting, pendingInteractions: [] } },
      );
      expect(state.views.get(run.runId)?.run.sessionId).toBe(
        "different-session",
      );
      expect(state.views.get(run.runId)?.run.discoveryProof).toBeUndefined();
      expect(
        state.recentRuns.find((summary) => summary.runId === run.runId)
          ?.discoveryProof,
      ).toBeUndefined();
    },
  );

  it("removes every cached run in an archived session and clears its selection", () => {
    const first = { ...runFixture("archive-1"), sessionId: "session-archive" };
    const second = {
      ...runFixture("archive-2"),
      sessionId: "session-archive",
    };
    const retained = runFixture("retained");
    let state = chatReducer(initialChatState, {
      type: "upsert_run",
      run: first,
    });
    state = chatReducer(state, { type: "upsert_run", run: second });
    state = chatReducer(state, { type: "upsert_run", run: retained });
    state = chatReducer(state, { type: "select_run", runId: second.runId });

    state = chatReducer(state, {
      type: "remove_session",
      sessionId: "session-archive",
    });

    expect(state.activeRunId).toBeNull();
    expect([...state.views.keys()]).toEqual([retained.runId]);
    expect(state.recentRuns.map((run) => run.runId)).toEqual([retained.runId]);
  });
});

describe("stableIdempotentAttempt", () => {
  it("keeps the same key for retries and rotates it when the operation changes", () => {
    let generated = 0;
    const createKey = () => `key-${++generated}`;
    const fingerprint = operationFingerprint(["run-1", "cancel"]);

    const first = stableIdempotentAttempt(null, fingerprint, createKey);
    const retry = stableIdempotentAttempt(first, fingerprint, createKey);
    const changed = stableIdempotentAttempt(
      retry,
      operationFingerprint(["run-2", "cancel"]),
      createKey,
    );

    expect(retry.key).toBe(first.key);
    expect(changed.key).not.toBe(first.key);
    expect(generated).toBe(2);
  });

  it("bounds renderer attempt caches by evicting the oldest entry", () => {
    let attempts = new Map<number, string>();
    for (
      let index = 0;
      index < MAX_CACHED_IDEMPOTENCY_ATTEMPTS + 1;
      index += 1
    ) {
      attempts = withBoundedEntry(attempts, index, `attempt-${index}`);
    }

    expect(attempts.size).toBe(MAX_CACHED_IDEMPOTENCY_ATTEMPTS);
    expect(attempts.has(0)).toBe(false);
    expect(attempts.get(MAX_CACHED_IDEMPOTENCY_ATTEMPTS)).toBe(
      `attempt-${MAX_CACHED_IDEMPOTENCY_ATTEMPTS}`,
    );
  });

  it("rotates a lifecycle key after a completed operation is removed", () => {
    let generated = 0;
    const createKey = () => `key-${++generated}`;
    const fingerprint = operationFingerprint(["session-1", "archive"]);
    const first = stableIdempotentAttempt(null, fingerprint, createKey);
    const attempts = withoutEntry(
      withBoundedEntry(new Map(), "session-1:archive", first),
      "session-1:archive",
    );
    const next = stableIdempotentAttempt(
      attempts.get("session-1:archive") ?? null,
      fingerprint,
      createKey,
    );

    expect(next.key).not.toBe(first.key);
    expect(generated).toBe(2);
  });
});

describe("clampMaxTurns", () => {
  it("preserves the configured-default sentinel and bounds explicit overrides", () => {
    expect(clampMaxTurns(USE_CONFIGURED_MAX_TURNS)).toBe(
      USE_CONFIGURED_MAX_TURNS,
    );
    expect(clampMaxTurns(-1)).toBe(1);
    expect(clampMaxTurns(24)).toBe(24);
    expect(clampMaxTurns(8.7)).toBe(8);
    expect(clampMaxTurns(128)).toBe(128);
    expect(clampMaxTurns(500)).toBe(500);
    expect(clampMaxTurns(501)).toBe(500);
    expect(clampMaxTurns(Number.NaN)).toBe(1);
  });
});

describe("isConnectionError", () => {
  const error = (code: string) => ({
    code,
    message: "Safe message",
    retryable: true,
    outcomeUnknown: false,
    violations: [],
  });

  it("requires a reconnect for transport and identity failures only", () => {
    expect(isConnectionError(error("transport"))).toBe(true);
    expect(isConnectionError(error("unavailable"))).toBe(true);
    expect(isConnectionError(error("identity_mismatch"))).toBe(true);
    expect(isConnectionError(error("invalid_argument"))).toBe(false);
    expect(isConnectionError(error("outcome_unknown"))).toBe(false);
  });

  it("preserves the setup state for a missing native enrollment", () => {
    expect(connectionStateForError(error("not_configured"))).toBe(
      "not_configured",
    );
    expect(connectionStateForError(error("transport"))).toBe("disconnected");
  });
});

describe("UTF-8 prompt limits", () => {
  it("counts encoded bytes rather than JavaScript code units", () => {
    expect(utf8ByteLength("hello")).toBe(5);
    expect(utf8ByteLength("😀")).toBe(4);
    expect("😀").toHaveLength(2);
  });

  it("accepts the exact byte limit and rejects Unicode content over it", () => {
    expect(isPromptWithinByteLimit("a".repeat(MAX_PROMPT_BYTES))).toBe(true);
    expect(isPromptWithinByteLimit("😀".repeat(MAX_PROMPT_BYTES / 4))).toBe(
      true,
    );
    expect(
      isPromptWithinByteLimit("😀".repeat(MAX_PROMPT_BYTES / 4) + "a"),
    ).toBe(false);
  });
});
