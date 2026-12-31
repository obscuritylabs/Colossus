import { compareTimestamps } from "./timestamps";
import type {
  CommandError,
  ConnectionState,
  Interaction,
  Run,
  RunDetails,
  RunTerminal,
  RunUpdate,
  TokenUsage,
} from "./types";
import { USE_CONFIGURED_MAX_TURNS, isTerminalStatus } from "./types";

export const MAX_FEED_ITEMS = 200;
export const MAX_FEED_TEXT_CHARACTERS = 65_536;
export const MAX_OUTPUT_CHARACTERS = 2_000_000;
export const MAX_TURNS = 500;
export const MAX_PROMPT_BYTES = 65_536;
export const MAX_CACHED_RUN_VIEWS = 12;
export const MAX_CONVERSATION_RUNS = MAX_CACHED_RUN_VIEWS;
// The browser retains only thin metadata for discovered history. Detailed views
// and message bodies have independent bounded caches below.
export const MAX_CACHED_IDEMPOTENCY_ATTEMPTS = 256;
const MAX_PENDING_OUTPUT_NOTES = Math.floor(
  MAX_OUTPUT_CHARACTERS / MAX_FEED_TEXT_CHARACTERS,
);
const MAX_TOOL_CALL_ID_CHARACTERS = 128;
const MAX_MESSAGE_CONTENT_PARTS = 64;
const OUTPUT_OMISSION = "[Earlier output omitted from this view]\n";
const TEXT_OMISSION = "\n[Content truncated in this desktop view]";

export type StreamState = "idle" | "watching" | "complete" | "error";

type OutputDeltaUpdate = RunUpdate & {
  update: Extract<RunUpdate["update"], { type: "output_delta" }>;
};

interface PendingOutput {
  notes: readonly OutputDeltaUpdate[];
  current: OutputDeltaUpdate | null;
}

export interface RunView {
  run: Run;
  /** Volatile renderer-only create input; never hydrated from daemon state. */
  localPrompt: string | null;
  /** Accepted renderer request, retained across snapshots until lifecycle metadata arrives. */
  localPlanContinuation?: { planId: string; revision: number };
  output: string;
  /** The current model exchange, held until it becomes commentary or a response. */
  pendingOutput?: PendingOutput | undefined;
  /** Output deltas at or before this cursor are already represented in the response. */
  outputSnapshotSequence?: number;
  updates: RunUpdate[];
  /** Ordered feed cursor. A detail snapshot does not include the feed. */
  lastSequence: number;
  /** A full detail snapshot (unlike a summary) includes the live prompts. */
  interactionSnapshotSequence?: number;
  pendingInteractions: Interaction[];
  usage: TokenUsage | null;
  streamState: StreamState;
  streamError: CommandError | null;
}

export interface ChatState {
  activeRunId: string | null;
  views: ReadonlyMap<string, RunView>;
  recentRuns: Run[];
  nextPageToken: string;
}

export type ChatAction =
  | { type: "reset" }
  | { type: "select_run"; runId: string | null }
  | { type: "upsert_run"; run: Run }
  | { type: "upsert_history"; runs: Run[] }
  | { type: "record_local_prompt"; runId: string; prompt: string }
  | {
      type: "record_plan_continuation";
      runId: string;
      planId: string;
      revision: number;
    }
  | { type: "hydrate_run"; details: RunDetails }
  | { type: "ingest_update"; update: RunUpdate }
  | { type: "watch_started"; runId: string }
  | { type: "watch_complete"; runId: string }
  | { type: "watch_error"; runId: string; error: CommandError }
  | { type: "interaction_resolved"; interaction: Interaction }
  | { type: "replace_recent"; runs: Run[]; nextPageToken: string }
  | { type: "append_recent"; runs: Run[]; nextPageToken: string }
  | { type: "reconcile_recent"; runs: Run[] }
  | { type: "remove_session"; sessionId: string };

export const initialChatState: ChatState = {
  activeRunId: null,
  views: new Map(),
  recentRuns: [],
  nextPageToken: "",
};

/** A run summary describes the server head. Only ingested events advance the local feed. */
export function runReplayCursor(
  run: Run,
  view: RunView | undefined,
): number | null {
  if (
    view === undefined ||
    view.run.sessionId !== run.sessionId ||
    view.run.runId !== run.runId
  ) {
    return 0;
  }
  if (
    view.streamState === "complete" &&
    isTerminalStatus(run.status) &&
    view.run.status === run.status &&
    view.lastSequence === view.run.lastSequence &&
    view.lastSequence >= run.lastSequence
  ) {
    return null;
  }
  return view.lastSequence;
}

export function selectConversationViews(
  state: ChatState,
  sessionId: string | null,
): RunView[] {
  if (sessionId === null) {
    return [];
  }
  return [...state.views.values()]
    .filter((view) => view.run.sessionId === sessionId)
    .sort(
      (left, right) =>
        compareTimestamps(left.run.createdAt, right.run.createdAt) ||
        left.run.runId.localeCompare(right.run.runId),
    )
    .slice(-MAX_CONVERSATION_RUNS);
}

function terminalOutput(terminal: RunTerminal | null): string {
  return terminal?.type === "result"
    ? boundedOutput(terminal.result.output)
    : "";
}

function snapshotOutput(
  run: Run,
  current?: RunView,
): Pick<RunView, "output" | "outputSnapshotSequence"> {
  const output = terminalOutput(run.terminal);
  return output !== ""
    ? { output, outputSnapshotSequence: run.lastSequence }
    : {
        output: current?.output ?? "",
        outputSnapshotSequence: current?.outputSnapshotSequence ?? 0,
      };
}

function boundedFeedText(
  value: string,
  maxCharacters = MAX_FEED_TEXT_CHARACTERS,
): string {
  if (value.length <= maxCharacters) {
    return value;
  }
  if (maxCharacters <= TEXT_OMISSION.length) {
    return TEXT_OMISSION.slice(0, maxCharacters);
  }
  return value.slice(0, maxCharacters - TEXT_OMISSION.length) + TEXT_OMISSION;
}

function compactRun(run: Run, previous?: Run): Run {
  const retainedRun =
    previous?.runId === run.runId && previous.sessionId === run.sessionId
      ? {
          ...run,
          ...(run.discoveryProof === undefined &&
          previous.discoveryProof !== undefined
            ? { discoveryProof: previous.discoveryProof }
            : {}),
          ...(run.toolInterface === undefined &&
          previous.toolInterface !== undefined
            ? { toolInterface: previous.toolInterface }
            : {}),
        }
      : run;
  const normalizedRun = isTerminalStatus(retainedRun.status)
    ? { ...retainedRun, pendingInteractionCount: 0 }
    : retainedRun;
  if (normalizedRun.terminal === null) {
    return normalizedRun;
  }
  switch (normalizedRun.terminal.type) {
    case "result":
      return {
        ...normalizedRun,
        terminal: {
          type: "result",
          result: {
            ...normalizedRun.terminal.result,
            output: "",
            profile: boundedFeedText(
              normalizedRun.terminal.result.profile,
              512,
            ),
            model: boundedFeedText(normalizedRun.terminal.result.model, 512),
          },
        },
      };
    case "failure":
      return {
        ...normalizedRun,
        terminal: {
          type: "failure",
          failure: {
            ...normalizedRun.terminal.failure,
            reason: boundedFeedText(normalizedRun.terminal.failure.reason, 512),
            message: boundedFeedText(normalizedRun.terminal.failure.message),
          },
        },
      };
    case "cancellation":
      return {
        ...normalizedRun,
        terminal: {
          type: "cancellation",
          cancellation: {
            ...normalizedRun.terminal.cancellation,
            message: boundedFeedText(
              normalizedRun.terminal.cancellation.message,
            ),
          },
        },
      };
  }
}

function boundedOutput(output: string): string {
  if (output.length <= MAX_OUTPUT_CHARACTERS) {
    return output;
  }
  return (
    OUTPUT_OMISSION +
    output.slice(-(MAX_OUTPUT_CHARACTERS - OUTPUT_OMISSION.length))
  );
}

function hasNoPendingInteractions(run: Run): boolean {
  return isTerminalStatus(run.status) || run.pendingInteractionCount === 0;
}

function newView(run: Run, pendingInteractions: Interaction[] = []): RunView {
  return {
    run: compactRun(run),
    localPrompt: null,
    ...snapshotOutput(run),
    updates: [],
    lastSequence: 0,
    pendingInteractions: hasNoPendingInteractions(run)
      ? []
      : pendingInteractions,
    interactionSnapshotSequence: hasNoPendingInteractions(run)
      ? run.lastSequence
      : 0,
    usage: null,
    streamState: "idle",
    streamError: null,
  };
}

function updateViewMap(
  views: ReadonlyMap<string, RunView>,
  runId: string,
  update: (view: RunView) => RunView,
): ReadonlyMap<string, RunView> {
  const current = views.get(runId);
  if (current === undefined) {
    return views;
  }
  const next = new Map(views);
  next.set(runId, update(current));
  return next;
}

function trimViewCache(
  views: ReadonlyMap<string, RunView>,
  activeRunId: string | null,
  protectedRunId?: string,
): ReadonlyMap<string, RunView> {
  if (views.size <= MAX_CACHED_RUN_VIEWS) {
    return views;
  }

  const next = new Map(views);
  for (const [runId, view] of next) {
    if (next.size <= MAX_CACHED_RUN_VIEWS) {
      break;
    }
    if (
      runId !== activeRunId &&
      runId !== protectedRunId &&
      isTerminalStatus(view.run.status)
    ) {
      next.delete(runId);
    }
  }
  return next;
}

function isStaleSnapshot(view: RunView, incoming: Run): boolean {
  return (
    incoming.lastSequence < Math.max(view.lastSequence, view.run.lastSequence)
  );
}

function upsertInteraction(
  interactions: Interaction[],
  interaction: Interaction,
): Interaction[] {
  const remaining = interactions.filter(
    (item) => item.interactionId !== interaction.interactionId,
  );
  return interaction.status === "pending"
    ? [...remaining, interaction]
    : remaining;
}

function compactInteraction(interaction: Interaction): Interaction {
  const common = {
    ...interaction,
    interactionId: boundedFeedText(interaction.interactionId, 128),
    runId: boundedFeedText(interaction.runId, 128),
    createdAt: boundedFeedText(interaction.createdAt, 128),
    expiresAt: boundedFeedText(interaction.expiresAt, 128),
    etag: boundedFeedText(interaction.etag, 256),
  };
  if (interaction.content.type === "approval") {
    return {
      ...common,
      content: {
        ...interaction.content,
        reason: boundedFeedText(interaction.content.reason),
        action: boundedFeedText(interaction.content.action, 1_024),
        resource: boundedFeedText(interaction.content.resource, 1_024),
        requestHash: boundedFeedText(interaction.content.requestHash, 256),
      },
    };
  }
  return {
    ...common,
    content: {
      ...interaction.content,
      question: boundedFeedText(interaction.content.question),
      choices: interaction.content.choices
        .slice(0, MAX_MESSAGE_CONTENT_PARTS)
        .map((choice) => ({
          choiceId: boundedFeedText(choice.choiceId, 128),
          label: boundedFeedText(choice.label, 512),
        })),
    },
  };
}

function insertOrdered(updates: RunUpdate[], update: RunUpdate): RunUpdate[] {
  if (
    updates.length === 0 ||
    (updates.at(-1)?.sequence ?? 0) < update.sequence
  ) {
    return [...updates, update].slice(-MAX_FEED_ITEMS);
  }
  const next = [...updates, update];
  next.sort((left, right) => left.sequence - right.sequence);
  return next.slice(-MAX_FEED_ITEMS);
}

function compactMessageContent(
  content: Extract<
    RunUpdate["update"],
    { type: "message" }
  >["message"]["content"],
): Extract<RunUpdate["update"], { type: "message" }>["message"]["content"] {
  const compacted: typeof content = [];
  let remaining = MAX_FEED_TEXT_CHARACTERS;
  for (const part of content.slice(0, MAX_MESSAGE_CONTENT_PARTS)) {
    if (remaining === 0) {
      break;
    }
    if (part.type === "text") {
      const text = boundedFeedText(part.text, remaining);
      compacted.push({ type: "text", text });
      remaining -= text.length;
      continue;
    }
    const fileName = boundedFeedText(
      part.artifact.fileName,
      Math.min(512, remaining),
    );
    compacted.push({
      type: "artifact",
      artifact: {
        ...part.artifact,
        artifactId: boundedFeedText(part.artifact.artifactId, 128),
        fileName,
        mediaType: boundedFeedText(part.artifact.mediaType, 128),
        sha256: boundedFeedText(part.artifact.sha256, 128),
        createdAt: boundedFeedText(part.artifact.createdAt, 128),
      },
    });
    remaining -= fileName.length;
  }
  return compacted;
}

function feedProjection(update: RunUpdate): RunUpdate | null {
  const base = {
    runId: boundedFeedText(update.runId, 128),
    sequence: update.sequence,
    createdAt: boundedFeedText(update.createdAt, 128),
  };
  switch (update.update.type) {
    case "provider_retry":
      return {
        ...base,
        update: {
          type: "provider_retry",
          retry: {
            ...update.update.retry,
            retry_at:
              update.update.retry.retry_at == null
                ? null
                : boundedFeedText(update.update.retry.retry_at, 64),
          },
        },
      };
    case "message":
      return {
        ...base,
        update: {
          type: "message",
          message: {
            ...update.update.message,
            sessionId: boundedFeedText(update.update.message.sessionId, 128),
            runId: boundedFeedText(update.update.message.runId, 128),
            createdAt: boundedFeedText(update.update.message.createdAt, 128),
            content: compactMessageContent(update.update.message.content),
          },
        },
      };
    case "reasoning_summary":
      return {
        ...base,
        update: {
          type: "reasoning_summary",
          summary: boundedFeedText(update.update.summary),
        },
      };
    case "tool_activity":
      return {
        ...base,
        update: {
          type: "tool_activity",
          activity: {
            ...update.update.activity,
            callId: boundedFeedText(
              update.update.activity.callId,
              MAX_TOOL_CALL_ID_CHARACTERS,
            ),
            ...(update.update.activity.parentCallId === undefined
              ? {}
              : {
                  parentCallId: boundedFeedText(
                    update.update.activity.parentCallId,
                    MAX_TOOL_CALL_ID_CHARACTERS,
                  ),
                }),
            toolName: boundedFeedText(update.update.activity.toolName, 512),
            summary: boundedFeedText(update.update.activity.summary),
            input:
              update.update.activity.input == null
                ? null
                : boundedFeedText(update.update.activity.input),
            preview:
              update.update.activity.preview == null
                ? null
                : boundedFeedText(update.update.activity.preview),
          },
        },
      };
    case "notice":
      return {
        ...base,
        update: {
          type: "notice",
          reason: boundedFeedText(update.update.reason, 512),
          message: boundedFeedText(update.update.message),
        },
      };
    case "failure":
      return {
        ...base,
        update: {
          type: "failure",
          status: update.update.status,
          failure: {
            ...update.update.failure,
            reason: boundedFeedText(update.update.failure.reason, 512),
            message: boundedFeedText(update.update.failure.message),
          },
        },
      };
    case "cancellation":
      return {
        ...base,
        update: {
          type: "cancellation",
          cancellation: {
            ...update.update.cancellation,
            message: boundedFeedText(update.update.cancellation.message),
          },
        },
      };
    case "state":
      return {
        ...base,
        update: {
          type: "state",
          status: update.update.status,
        },
      };
    case "usage":
      return {
        ...base,
        update: {
          type: "usage",
          usage: { ...update.update.usage },
        },
      };
    case "interaction":
      return {
        ...base,
        update: {
          type: "interaction",
          interaction: compactInteraction(update.update.interaction),
        },
      };
    case "result":
      return {
        ...base,
        update: {
          type: "result",
          result: {
            ...update.update.result,
            output: "",
            profile: boundedFeedText(update.update.result.profile, 512),
            model: boundedFeedText(update.update.result.model, 512),
          },
        },
      };
    case "output_delta":
      return null;
  }
}

// Some buffered responses release all requests before the accompanying text.
// Require the complete phase boundary so a previous exchange or a partial
// history can never lend its tools to the next paragraph.
export function requestsBeforeResponse(
  updates: readonly RunUpdate[],
  textIndex: number,
): number | null {
  const phase = updates[textIndex - 1]?.update;
  if (phase?.type !== "notice" || phase.reason !== "run.phase.responding") {
    return null;
  }
  let start = textIndex - 1;
  while (start > 0) {
    const previous = updates[start - 1]?.update;
    if (
      previous?.type !== "tool_activity" ||
      previous.activity.state !== "requested" ||
      previous.activity.parentCallId
    )
      break;
    start--;
  }
  let boundary = start - 1;
  while (updates[boundary]?.update.type === "provider_retry") boundary--;
  const waiting = updates[boundary]?.update;
  return start < textIndex - 1 &&
    waiting?.type === "notice" &&
    waiting.reason === "run.phase.waiting_for_model"
    ? start
    : null;
}

function startsActivityAfterOutput(
  update: RunUpdate["update"],
  previous: readonly RunUpdate[],
): boolean {
  if (update.type === "notice") {
    return update.reason === "run.phase.waiting_for_model";
  }
  if (update.type !== "tool_activity") return false;
  const { callId, parentCallId } = update.activity;
  const hasCallId = callId.trim() !== "";
  // Later phases and nested Code Mode calls update an existing row.
  return !previous.some(
    ({ update }) =>
      update.type === "tool_activity" &&
      ((hasCallId && update.activity.callId === callId) ||
        (parentCallId !== undefined &&
          update.activity.callId === parentCallId)),
  );
}

export function isLifecycleNotice(update: RunUpdate["update"]): boolean {
  return (
    update.type === "notice" &&
    (update.reason.startsWith("run.phase.") ||
      update.reason === "model.final_output")
  );
}

function splitsOutputNote(update: RunUpdate["update"]): boolean {
  return (
    update.type === "reasoning_summary" ||
    (update.type === "notice" && !isLifecycleNotice(update)) ||
    (update.type === "message" &&
      (update.message.role === "tool" || update.message.role === "system"))
  );
}

function finishOutputNote({
  notes,
  current,
}: PendingOutput): readonly OutputDeltaUpdate[] {
  if (current === null || current.update.delta.trim() === "") return notes;
  const note: OutputDeltaUpdate = {
    ...current,
    update: {
      type: "output_delta",
      delta: boundedFeedText(current.update.delta),
    },
  };
  return [...notes, note].slice(-MAX_PENDING_OUTPUT_NOTES);
}

function applyUpdate(view: RunView, update: RunUpdate): RunView {
  const replay = update.sequence <= view.run.lastSequence;
  let run = replay
    ? view.run
    : {
        ...view.run,
        lastSequence: update.sequence,
        updatedAt: update.createdAt,
      };
  let output = view.output;
  let pendingOutput = view.pendingOutput;
  let outputSnapshotSequence = view.outputSnapshotSequence ?? 0;
  let updates = view.updates;
  let pendingInteractions = view.pendingInteractions;
  let usage = view.usage;
  const feedUpdate = feedProjection(update);

  if (pendingOutput && feedUpdate) {
    if (
      startsActivityAfterOutput(feedUpdate.update, updates) ||
      (pendingOutput.current &&
        requestsBeforeResponse(updates, updates.length) !== null)
    ) {
      for (const note of finishOutputNote(pendingOutput)) {
        updates = insertOrdered(updates, note);
      }
      pendingOutput = undefined;
      if (update.sequence > outputSnapshotSequence) output = "";
    } else if (pendingOutput.current && splitsOutputNote(feedUpdate.update)) {
      pendingOutput = { notes: finishOutputNote(pendingOutput), current: null };
    }
  }

  switch (update.update.type) {
    case "state":
      run = { ...run, status: update.update.status };
      break;
    case "output_delta": {
      if (update.update.delta === "") break;
      const source = pendingOutput?.current;
      const notes = pendingOutput?.notes ?? [];
      const delta = boundedOutput(
        (source?.update.delta ?? "") + update.update.delta,
      );
      pendingOutput = {
        notes,
        current: {
          runId: view.run.runId,
          sequence: source?.sequence ?? update.sequence,
          createdAt:
            source?.createdAt ?? boundedFeedText(update.createdAt, 128),
          update: { type: "output_delta", delta },
        },
      };
      // Replay reconstructs commentary even when the snapshot already has the answer.
      if (update.sequence > outputSnapshotSequence) {
        output =
          notes.length === 0
            ? delta
            : boundedOutput(output + update.update.delta);
      }
      break;
    }
    case "interaction":
      if (
        update.sequence <= (view.interactionSnapshotSequence ?? 0) ||
        (replay && hasNoPendingInteractions(view.run))
      )
        break;
      pendingInteractions = upsertInteraction(
        pendingInteractions,
        update.update.interaction,
      );
      run = {
        ...run,
        pendingInteractionCount: pendingInteractions.length,
      };
      break;
    case "usage":
      usage = update.update.usage;
      break;
    case "result":
      run = {
        ...run,
        status: "completed",
        terminal: {
          type: "result",
          result: {
            ...update.update.result,
            output: "",
            profile: boundedFeedText(update.update.result.profile, 512),
            model: boundedFeedText(update.update.result.model, 512),
          },
        },
      };
      if (
        update.update.result.output !== "" &&
        update.sequence > outputSnapshotSequence
      ) {
        output = boundedOutput(update.update.result.output);
        outputSnapshotSequence = update.sequence;
      }
      pendingOutput = undefined;
      break;
    case "failure":
      run = {
        ...run,
        status: update.update.status,
        terminal: {
          type: "failure",
          failure: {
            ...update.update.failure,
            reason: boundedFeedText(update.update.failure.reason, 512),
            message: boundedFeedText(update.update.failure.message),
          },
        },
      };
      break;
    case "cancellation":
      run = {
        ...run,
        status: "cancelled",
        terminal: {
          type: "cancellation",
          cancellation: {
            ...update.update.cancellation,
            message: boundedFeedText(update.update.cancellation.message),
          },
        },
      };
      break;
    case "provider_retry":
    case "reasoning_summary":
    case "tool_activity":
    case "message":
    case "notice":
      break;
  }

  // Rebuild history, commentary and missing response text without rolling a
  // newer snapshot backwards while the ordered feed catches up.
  if (replay) {
    run =
      view.run.terminal === null &&
      run.terminal !== null &&
      run.status === view.run.status
        ? { ...view.run, terminal: run.terminal }
        : view.run;
  } else if (isTerminalStatus(run.status)) {
    pendingInteractions = [];
    run = { ...run, pendingInteractionCount: 0 };
  }

  return {
    ...view,
    run,
    output,
    outputSnapshotSequence,
    pendingOutput,
    updates: feedUpdate === null ? updates : insertOrdered(updates, feedUpdate),
    lastSequence: update.sequence,
    pendingInteractions,
    usage,
    streamError: null,
  };
}

function mergeRuns(existing: Run[], incoming: Run[]): Run[] {
  const byId = new Map(existing.map((run) => [run.runId, run]));
  for (const incomingRun of incoming) {
    const current = byId.get(incomingRun.runId);
    const run = compactHistoryRun(incomingRun, current);
    if (current === undefined || run.lastSequence >= current.lastSequence) {
      byId.set(run.runId, run);
    }
  }
  return [...byId.values()].sort((left, right) =>
    compareTimestamps(right.createdAt, left.createdAt),
  );
}

function compactHistoryRun(run: Run, previous?: Run): Run {
  // A selected run can have its own prompt title and richer terminal metadata.
  // Reconcile each field with the thread head returned by indexed discovery.
  let snapshot = run;
  if (previous && previous.sessionId === run.sessionId) {
    const retainTitle =
      previous.threadTitleRevision !== undefined &&
      previous.threadTitleRevision > (run.threadTitleRevision ?? -1);
    const sameState =
      previous.lastSequence === run.lastSequence &&
      previous.status === run.status;
    snapshot = {
      ...run,
      ...(retainTitle
        ? {
            title: previous.title,
            threadTitleRevision: previous.threadTitleRevision,
          }
        : {}),
      startedAt: run.startedAt ?? previous.startedAt,
      finishedAt: run.finishedAt ?? (sameState ? previous.finishedAt : null),
      terminal: run.terminal ?? (sameState ? previous.terminal : null),
    };
  }
  const compact = compactRun(snapshot, previous);
  return {
    ...compact,
    title: boundedFeedText(compact.title, 1024),
    terminal:
      compact.terminal?.type === "failure"
        ? {
            type: "failure",
            failure: {
              ...compact.terminal.failure,
              message: boundedFeedText(compact.terminal.failure.message, 512),
            },
          }
        : compact.terminal?.type === "cancellation"
          ? {
              type: "cancellation",
              cancellation: {
                ...compact.terminal.cancellation,
                message: boundedFeedText(
                  compact.terminal.cancellation.message,
                  512,
                ),
              },
            }
          : compact.terminal,
  };
}

function refreshRecentRuns(existing: Run[], incoming: Run[]): Run[] {
  const incomingIds = new Set(incoming.map((run) => run.runId));
  return mergeRuns(
    existing.filter((run) => incomingIds.has(run.runId)),
    incoming,
  );
}

function updateRecentRun(recentRuns: Run[], run: Run): Run[] {
  const index = recentRuns.findIndex((item) => item.runId === run.runId);
  const current = recentRuns[index];
  if (current === undefined || current.createdAt !== run.createdAt) {
    return mergeRuns(recentRuns, [run]);
  }
  if (current.lastSequence > run.lastSequence) return recentRuns;
  // Creation time is the sole sort key. Streaming updates leave it unchanged.
  const next = recentRuns.slice();
  next[index] = compactHistoryRun(run, current);
  return next;
}

export function chatReducer(state: ChatState, action: ChatAction): ChatState {
  switch (action.type) {
    case "reset":
      return initialChatState;
    case "select_run":
      return {
        ...state,
        activeRunId: action.runId,
        views: trimViewCache(state.views, action.runId),
      };
    case "upsert_run":
    case "upsert_history": {
      const incoming =
        action.type === "upsert_run"
          ? [action.run]
          : [...action.runs].reverse();
      if (!incoming.length) return state;
      const views = new Map(state.views);
      const changed: Run[] = [];
      // Promote the whole conversation before eviction. Replay uses the
      // existing cursors and cannot recover a view evicted halfway through.
      for (const run of incoming) {
        const current = views.get(run.runId);
        if (current !== undefined && isStaleSnapshot(current, run)) {
          if (action.type === "upsert_run") return state;
          views.delete(run.runId);
          views.set(run.runId, current);
          continue;
        }
        changed.push(run);
        views.delete(run.runId);
        views.set(
          run.runId,
          current === undefined
            ? newView(run)
            : {
                ...current,
                run: compactRun(run, current.run),
                ...snapshotOutput(run, current),
                ...(hasNoPendingInteractions(run)
                  ? {
                      pendingInteractions: [],
                      interactionSnapshotSequence: run.lastSequence,
                    }
                  : {}),
              },
        );
      }
      return {
        ...state,
        views: trimViewCache(views, state.activeRunId, incoming.at(-1)?.runId),
        recentRuns:
          action.type === "upsert_run"
            ? updateRecentRun(state.recentRuns, action.run)
            : changed.length
              ? mergeRuns(state.recentRuns, changed)
              : state.recentRuns,
      };
    }
    case "record_local_prompt":
      return {
        ...state,
        views: updateViewMap(state.views, action.runId, (view) => ({
          ...view,
          localPrompt: view.localPrompt ?? action.prompt,
        })),
      };
    case "record_plan_continuation":
      return {
        ...state,
        views: updateViewMap(state.views, action.runId, (view) => ({
          ...view,
          localPlanContinuation: {
            planId: action.planId,
            revision: action.revision,
          },
        })),
      };
    case "hydrate_run": {
      const { run, pendingInteractions } = action.details;
      const retainedInteractions = hasNoPendingInteractions(run)
        ? []
        : pendingInteractions;
      const current = state.views.get(run.runId);
      if (current !== undefined && isStaleSnapshot(current, run)) {
        return state;
      }
      const views = new Map(state.views);
      views.set(
        run.runId,
        current === undefined
          ? {
              ...newView(run, retainedInteractions),
              interactionSnapshotSequence: run.lastSequence,
              localPrompt: action.details.initialPrompt ?? null,
            }
          : {
              ...current,
              run: compactRun(run, current.run),
              ...snapshotOutput(run, current),
              pendingInteractions: retainedInteractions,
              interactionSnapshotSequence: run.lastSequence,
              localPrompt:
                current.localPrompt ?? action.details.initialPrompt ?? null,
            },
      );
      return {
        ...state,
        views: trimViewCache(views, state.activeRunId, run.runId),
        recentRuns: updateRecentRun(state.recentRuns, run),
      };
    }
    case "ingest_update": {
      const current = state.views.get(action.update.runId);
      if (
        current === undefined ||
        action.update.sequence <= current.lastSequence
      ) {
        return state;
      }
      const nextView = applyUpdate(current, action.update);
      return {
        ...state,
        views: trimViewCache(
          updateViewMap(state.views, action.update.runId, () => nextView),
          state.activeRunId,
        ),
        recentRuns:
          nextView.run === current.run
            ? state.recentRuns
            : updateRecentRun(state.recentRuns, nextView.run),
      };
    }
    case "watch_started":
      return {
        ...state,
        views: updateViewMap(state.views, action.runId, (view) => ({
          ...view,
          streamState: "watching",
          streamError: null,
        })),
      };
    case "watch_complete":
      return {
        ...state,
        views: updateViewMap(state.views, action.runId, (view) => ({
          ...view,
          streamState: "complete",
          streamError: null,
        })),
      };
    case "watch_error":
      return {
        ...state,
        views: updateViewMap(state.views, action.runId, (view) => ({
          ...view,
          streamState: "error",
          streamError: action.error,
        })),
      };
    case "interaction_resolved":
      return {
        ...state,
        views: updateViewMap(state.views, action.interaction.runId, (view) => {
          const pendingInteractions = upsertInteraction(
            view.pendingInteractions,
            action.interaction,
          );
          return {
            ...view,
            pendingInteractions,
            run: {
              ...view.run,
              pendingInteractionCount: pendingInteractions.length,
            },
          };
        }),
      };
    case "replace_recent":
      return {
        ...state,
        recentRuns: refreshRecentRuns(state.recentRuns, action.runs),
        nextPageToken: action.nextPageToken,
      };
    case "append_recent":
      return {
        ...state,
        recentRuns: mergeRuns(state.recentRuns, action.runs),
        nextPageToken: action.nextPageToken,
      };
    case "reconcile_recent":
      return { ...state, recentRuns: mergeRuns(state.recentRuns, action.runs) };
    case "remove_session": {
      const views = new Map(state.views);
      for (const [runId, view] of views) {
        if (view.run.sessionId === action.sessionId) {
          views.delete(runId);
        }
      }
      const active =
        state.activeRunId === null
          ? undefined
          : state.views.get(state.activeRunId);
      return {
        ...state,
        activeRunId:
          active?.run.sessionId === action.sessionId ? null : state.activeRunId,
        views,
        recentRuns: state.recentRuns.filter(
          (run) => run.sessionId !== action.sessionId,
        ),
      };
    }
  }
}

export interface IdempotentAttempt {
  fingerprint: string;
  key: string;
}

export function stableIdempotentAttempt(
  previous: IdempotentAttempt | null,
  fingerprint: string,
  createKey: () => string = () => crypto.randomUUID(),
): IdempotentAttempt {
  return previous?.fingerprint === fingerprint
    ? previous
    : { fingerprint, key: createKey() };
}

export function withBoundedEntry<Key, Value>(
  entries: ReadonlyMap<Key, Value>,
  key: Key,
  value: Value,
  maxEntries = MAX_CACHED_IDEMPOTENCY_ATTEMPTS,
): Map<Key, Value> {
  const next = new Map(entries);
  next.delete(key);
  next.set(key, value);
  const limit = Math.max(0, Math.trunc(maxEntries));
  while (next.size > limit) {
    const oldest = next.keys().next();
    if (oldest.done) {
      break;
    }
    next.delete(oldest.value);
  }
  return next;
}

export function withoutEntry<Key, Value>(
  entries: ReadonlyMap<Key, Value>,
  key: Key,
): Map<Key, Value> {
  const next = new Map(entries);
  next.delete(key);
  return next;
}

export function operationFingerprint(parts: readonly unknown[]): string {
  return JSON.stringify(parts);
}

export function clampMaxTurns(value: number): number {
  const integer = Number.isFinite(value) ? Math.trunc(value) : 1;
  if (integer === USE_CONFIGURED_MAX_TURNS) {
    return USE_CONFIGURED_MAX_TURNS;
  }
  return Math.min(MAX_TURNS, Math.max(1, integer));
}

const UTF8_ENCODER = new TextEncoder();

export function utf8ByteLength(value: string): number {
  return UTF8_ENCODER.encode(value).byteLength;
}

export function isPromptWithinByteLimit(value: string): boolean {
  return utf8ByteLength(value) <= MAX_PROMPT_BYTES;
}

const CONNECTION_ERROR_CODES = new Set([
  "not_configured",
  "disconnected",
  "transport",
  "unavailable",
  "unauthenticated",
  "identity_mismatch",
  "version_mismatch",
]);

export function isConnectionError(error: CommandError): boolean {
  return CONNECTION_ERROR_CODES.has(error.code);
}

export function connectionStateForError(error: CommandError): ConnectionState {
  return error.code === "not_configured" ? "not_configured" : "disconnected";
}
