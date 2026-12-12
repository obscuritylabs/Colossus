import {
  ConversationActivity,
  ConversationEntry,
  ConversationUsageDetails,
  MessageCopyButton,
  sumConversationUsage,
} from "@colossus/ui/conversation";
import { toolInterfaceLabel } from "@colossus/ui/lib/tool-interface";
import {
  IconAlertTriangle,
  IconArrowRight,
  IconBrowser,
  IconBooks,
  IconCheck,
  IconChevronDown,
  IconEdit,
  IconFile,
  IconFolderOpen,
  IconInfoCircle,
  IconListDetails,
  IconLoader2,
  IconPencil,
  IconPhoto,
  IconPlayerPlay,
  IconPlayerStop,
  IconPlug,
  IconRefresh,
  IconSearch,
  IconTargetArrow,
  IconTerminal2,
  IconWorld,
} from "@tabler/icons-react";
import { lazy, Suspense, useMemo, useState } from "react";
import type { ReactNode } from "react";

import { RetryStatus, currentProviderRetry } from "./RetryStatus";

import {
  presentNotice,
  presentToolActivity,
  type ActivityLabelKind,
} from "../activity-labels";
import {
  isLifecycleNotice,
  requestsBeforeResponse,
  type RunView,
} from "../state";
import { canContinuePlan } from "../session-resources";
import type {
  MessageContentPart,
  RunFailure,
  PlanStatus,
  RunTerminal,
  RunUpdate,
  SessionMessage,
  ToolActivity,
} from "../types";
import { DropdownSelect } from "./DropdownSelect";
import { MarkdownContent } from "./MarkdownContent";
import { viewedImages, type ImagePreviewLoader } from "../viewed-images";
import { researchSources } from "./ResearchSourcesPanel";

import {
  ScheduleActivityCard,
  type InspectSchedule,
} from "./ScheduleActivityCard";

interface RunTimelineProps {
  onLoadViewedImage?: ImagePreviewLoader | undefined;
  onInspectSchedule?: InspectSchedule | undefined;
  view: RunView;
  showToolInterface?: boolean;
  activityComparison?: boolean;
  planContinuationAvailable?: boolean;
  planWorkflowAvailable?: boolean;
  onOpenPlanWorkflow?: (sessionId: string, planId: string) => void;
  onInspectPlan?: (sourceRunId: string, planId: string) => void;
  onRevisePlan?: (
    sourceRunId: string,
    planId: string,
    revision: number,
  ) => void;
  onExecutePlan?: (
    sourceRunId: string,
    planId: string,
    revision: number,
    strategy: { type: "direct" } | { type: "goal"; maxIterations: number },
  ) => Promise<void>;
  onOpenResearchSources?: () => void;
  providerRetry?: { description: string; onRetry: () => void } | undefined;
}

const ViewedImageActivity = lazy(() =>
  import("./ViewedImageActivity").then((module) => ({
    default: module.ViewedImageActivity,
  })),
);

type ToolActivityUpdate = RunUpdate & {
  update: Extract<RunUpdate["update"], { type: "tool_activity" }>;
};

interface ToolActivityGroup {
  key: string;
  updates: ToolActivityUpdate[];
  parentCallId?: string;
  childOrdinal?: number;
  children: ToolActivityGroup[];
}

type TimelineItem =
  | { type: "update"; update: RunUpdate }
  | { type: "tool_activity"; group: ToolActivityGroup };

function readable(value: string): string {
  return value.replaceAll("_", " ");
}

function compactTime(timestamp: string): string {
  const date = new Date(timestamp);
  return Number.isNaN(date.getTime())
    ? "Recent"
    : date.toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });
}

function FailureMetadata({ failure }: { failure: RunFailure }) {
  const values = [
    ["Code", failure.reason],
    failure.httpStatus == null
      ? null
      : ["Response", `HTTP ${failure.httpStatus}`],
    failure.retryAfterMs == null
      ? null
      : ["Retry after", `Retry after ${failure.retryAfterMs} ms`],
    [
      "Recovery",
      failure.recoverable === true ? "Recoverable" : "Not recoverable",
    ],
  ].filter((value): value is string[] => value !== null);
  return (
    <dl className="failure-metadata" aria-label="Failure details">
      {values.map(([label, value]) => (
        <div key={label}>
          <dt className="sr-only">{label}</dt>
          <dd>{value}</dd>
        </div>
      ))}
    </dl>
  );
}

function formatBytes(size: number): string {
  if (!Number.isFinite(size) || size < 0) {
    return "Unknown size";
  }
  if (size < 1024) {
    return `${size} B`;
  }
  if (size < 1024 * 1024) {
    return `${(size / 1024).toFixed(1)} KB`;
  }
  return `${(size / (1024 * 1024)).toFixed(1)} MB`;
}

function ContentPart({ part }: { part: MessageContentPart }) {
  if (part.type === "text") {
    return <span className="preserve-lines">{part.text}</span>;
  }
  return (
    <span className="artifact-chip">
      <IconFile size={16} stroke={1.7} aria-hidden="true" />
      <span>
        {part.artifact.fileName} · {formatBytes(part.artifact.sizeBytes)}
      </span>
    </span>
  );
}

function messageCopyText(message: SessionMessage): string {
  return message.content
    .map((part) =>
      part.type === "text"
        ? part.text
        : `[Attachment: ${part.artifact.fileName}]`,
    )
    .join("\n")
    .trim();
}

function ResearchResponse({
  output,
  onOpenSources,
}: {
  output: string;
  onOpenSources?: (() => void) | undefined;
}) {
  const sources = researchSources(output);
  const heading = /^## Sources\s*$/m.exec(output);
  if (sources.length === 0 || heading?.index === undefined) {
    return <MarkdownContent content={output} />;
  }
  const report = output.slice(0, heading.index).trimEnd();
  return (
    <>
      {report === "" ? null : <MarkdownContent content={report} />}
      <section className="inline-research-sources" aria-label="Report sources">
        <button type="button" onClick={onOpenSources}>
          <IconBooks size={16} stroke={1.7} aria-hidden="true" />
          <strong>Sources</strong>
          <span>{sources.length}</span>
          <span>View evidence</span>
        </button>
        <ol>
          {sources.map((source) => (
            <li key={`${source.label}:${source.uri}`}>
              <button type="button" onClick={onOpenSources}>
                <span>{source.label}</span>
                <span>{source.title}</span>
              </button>
            </li>
          ))}
        </ol>
      </section>
    </>
  );
}

function Message({ message }: { message: SessionMessage }) {
  if (message.role === "assistant") {
    return null;
  }
  return (
    <ConversationEntry
      role={message.role}
      author={message.role === "user" ? "You" : readable(message.role)}
      createdAt={message.createdAt}
      actions={
        <MessageCopyButton text={messageCopyText(message)} label="message" />
      }
    >
      {message.content.map((part, index) => (
        <ContentPart key={`${message.sequence}-${index}`} part={part} />
      ))}
    </ConversationEntry>
  );
}

function toolActivityKey(activity: ToolActivity, sequence: number): string {
  return activity.callId.trim() === ""
    ? "sequence-" + sequence
    : activity.callId;
}

function compactTimelineItems(updates: readonly RunUpdate[]): TimelineItem[] {
  const toolGroups = new Map<string, ToolActivityGroup>();
  for (const item of updates) {
    if (item.update.type !== "tool_activity") {
      continue;
    }
    const activity = item.update.activity;
    const key = toolActivityKey(activity, item.sequence);
    const group: ToolActivityGroup = toolGroups.get(key) ?? {
      key,
      updates: [],
      children: [],
    };
    if (activity.parentCallId) group.parentCallId ??= activity.parentCallId;
    if (activity.childOrdinal !== undefined)
      group.childOrdinal ??= activity.childOrdinal;
    group.updates.push(item as ToolActivityUpdate);
    toolGroups.set(key, group);
  }

  const groupedChildren = new Set<string>();
  for (const group of toolGroups.values()) {
    const parent = group.parentCallId && toolGroups.get(group.parentCallId);
    // A partial history can contain a child without its evaluator.
    if (!parent || parent === group || parent.parentCallId) continue;
    parent.children.push(group);
    groupedChildren.add(group.key);
  }
  for (const group of toolGroups.values()) {
    group.children.sort(
      (left, right) =>
        (left.childOrdinal ?? Number.MAX_SAFE_INTEGER) -
        (right.childOrdinal ?? Number.MAX_SAFE_INTEGER),
    );
  }

  // Move only the displayed paragraph. The sequenced feed and the lifecycle
  // history shown inside each tool keep their original ordering.
  const ordered: RunUpdate[] = [];
  for (const [index, item] of updates.entries()) {
    const start =
      item.update.type === "output_delta"
        ? requestsBeforeResponse(updates, index)
        : null;
    if (start === null) ordered.push(item);
    else ordered.splice(start, 0, item);
  }
  const emittedTools = new Set<string>();
  const items: TimelineItem[] = [];
  for (const item of ordered) {
    if (
      isLifecycleNotice(item.update) ||
      item.update.type === "provider_retry"
    ) {
      continue;
    }
    if (item.update.type !== "tool_activity") {
      const previous = items.at(-1);
      if (
        item.update.type === "notice" &&
        previous?.type === "update" &&
        previous.update.update.type === "notice" &&
        previous.update.update.reason === item.update.reason &&
        previous.update.update.message === item.update.message
      ) {
        continue;
      }
      items.push({ type: "update", update: item });
      continue;
    }
    const key = toolActivityKey(item.update.activity, item.sequence);
    if (emittedTools.has(key) || groupedChildren.has(key)) {
      continue;
    }
    emittedTools.add(key);
    const group = toolGroups.get(key);
    if (group !== undefined) {
      items.push({ type: "tool_activity", group });
    }
  }
  return items;
}

function formatToolActivityText(value: string): string {
  try {
    return JSON.stringify(JSON.parse(value), null, 2);
  } catch {
    return value;
  }
}

function toolActivityInputValue(group: ToolActivityGroup): string | null {
  for (let index = group.updates.length - 1; index >= 0; index -= 1) {
    const input = group.updates[index]?.update.activity.input;
    if (input?.trim()) {
      return input;
    }
  }
  return null;
}

function ToolActivityIcon({ kind }: { kind: ActivityLabelKind }) {
  switch (kind) {
    case "browser":
      return <IconBrowser size={16} stroke={1.7} />;
    case "image":
      return <IconPhoto size={16} stroke={1.7} />;
    case "read":
      return <IconBooks size={16} stroke={1.7} />;
    case "search":
      return <IconSearch size={16} stroke={1.7} />;
    case "list":
      return <IconFolderOpen size={16} stroke={1.7} />;
    case "write":
      return <IconPencil size={16} stroke={1.7} />;
    case "web":
      return <IconWorld size={16} stroke={1.7} />;
    case "mcp":
      return <IconPlug size={16} stroke={1.7} />;
    case "delegate":
      return <IconArrowRight size={16} stroke={1.8} />;
    case "run":
    case "generic":
      return <IconTerminal2 size={16} stroke={1.7} />;
  }
}

function toolActivityPreview(activity: ToolActivity): string {
  const releasedPreview = activity.preview;
  if (releasedPreview?.trim()) {
    return formatToolActivityText(releasedPreview);
  }
  switch (activity.state) {
    case "requested":
      return "No preview is available until the tool starts.";
    case "waiting_approval":
      return "No preview is available while the tool is waiting for approval.";
    case "started":
      return "No preview is available while the tool is still running.";
    case "completed":
      return "The tool completed, but this activity feed does not include an output preview.";
    case "cancelled":
      return "No preview was generated because the tool was cancelled before it started.";
    case "failed":
      return "No preview was generated because the tool did not complete successfully.";
    case "outcome_unknown":
      return "A preview is unavailable because the tool's final outcome is unknown.";
  }
}

function ToolActivityItem({
  group,
  onInspectSchedule,
  onLoadViewedImage,
}: {
  group: ToolActivityGroup;
  onInspectSchedule?: InspectSchedule | undefined;
  onLoadViewedImage?: ImagePreviewLoader | undefined;
}) {
  const latest = group.updates.at(-1);
  const images = useMemo(
    () => (latest ? viewedImages(latest.update.activity) : []),
    [latest],
  );
  if (latest === undefined || latest.update.type !== "tool_activity") {
    return null;
  }
  const activity = latest.update.activity;
  const releasedInput = toolActivityInputValue(group);
  const input =
    releasedInput === null ? null : formatToolActivityText(releasedInput);
  const label = presentToolActivity(activity);
  if (images.length > 0) {
    return (
      <Suspense fallback={<p>{label.title}</p>}>
        <ViewedImageActivity
          images={images}
          createdAt={latest.createdAt}
          load={onLoadViewedImage}
          caption={
            activity.toolName === "code.exec" ? activity.preview : undefined
          }
          screenshot={
            activity.toolName === "computer.screenshot"
              ? "computer"
              : activity.toolName.startsWith("browser.screenshot")
                ? "browser"
                : activity.toolName === "code.exec"
                  ? "code"
                  : undefined
          }
        />
      </Suspense>
    );
  }
  return (
    <>
      <ScheduleActivityCard
        activity={activity}
        input={releasedInput}
        onInspect={onInspectSchedule}
      />
      <details
        className={`compact-tool-activity activity-tool-thread activity-state-${activity.state} activity-kind-${label.kind}`}
      >
        <summary>
          <span className="feed-marker" aria-hidden="true">
            <ToolActivityIcon kind={label.kind} />
          </span>
          <span className="compact-tool-copy">
            <span className="compact-tool-heading">
              <strong title={label.kind === "mcp" ? label.title : undefined}>
                {label.title}
              </strong>
              <span className="compact-tool-name">{activity.toolName}</span>
              <span className={`event-state tool-state-${activity.state}`}>
                {readable(activity.state)}
              </span>
              <time dateTime={latest.createdAt}>
                {compactTime(latest.createdAt)}
              </time>
            </span>
          </span>
          <IconChevronDown
            className="compact-tool-chevron"
            size={16}
            stroke={1.8}
            aria-hidden="true"
          />
        </summary>
        <ol className="tool-activity-history">
          {group.updates.map((item) => {
            const update = item.update;
            return (
              <li key={item.sequence}>
                <span
                  className={`tool-history-state state-${update.activity.state}`}
                >
                  {readable(update.activity.state)}
                </span>
                <span>{update.activity.summary}</span>
                <time dateTime={item.createdAt}>
                  {compactTime(item.createdAt)}
                </time>
              </li>
            );
          })}
        </ol>
        {input !== null ? (
          <section className="tool-activity-input" aria-label="Tool input">
            <strong>Input</strong>
            <pre>{input}</pre>
          </section>
        ) : null}
        <section
          className="tool-activity-preview"
          aria-label="Tool output preview"
        >
          <strong>Preview</strong>
          <pre>{toolActivityPreview(activity)}</pre>
        </section>
      </details>
    </>
  );
}

function isUserMessageItem(item: TimelineItem): boolean {
  return (
    item.type === "update" &&
    item.update.update.type === "message" &&
    item.update.update.message.role === "user"
  );
}

function isVisibleActivityItem(item: TimelineItem): boolean {
  if (item.type === "tool_activity") {
    return true;
  }
  switch (item.update.update.type) {
    case "reasoning_summary":
    case "output_delta":
    case "notice":
    case "failure":
    case "cancellation":
      return true;
    case "message":
      return (
        item.update.update.message.role === "tool" ||
        item.update.update.message.role === "system"
      );
    case "provider_retry":
    case "state":
    case "usage":
    case "interaction":
    case "result":
    case "tool_activity":
      return false;
  }
}

function activityDuration(view: RunView): string {
  const terminalSeconds =
    view.run.terminal?.type === "result"
      ? view.run.terminal.result.elapsedSeconds
      : null;
  if (terminalSeconds !== null && Number.isFinite(terminalSeconds)) {
    return `${Math.max(0, Math.round(terminalSeconds))}s`;
  }
  const start = new Date(view.run.startedAt ?? view.run.createdAt).getTime();
  const finish = new Date(view.run.finishedAt ?? view.run.updatedAt).getTime();
  if (Number.isNaN(start) || Number.isNaN(finish) || finish < start) {
    return "";
  }
  return `${Math.round((finish - start) / 1_000)}s`;
}

function activityStatus(view: RunView): {
  label: string;
  tone: "success" | "warning" | "danger" | "active" | "neutral";
} {
  switch (view.run.status) {
    case "completed":
      return { label: "Completed", tone: "success" };
    case "failed":
    case "outcome_unknown":
      return { label: "Failed", tone: "danger" };
    case "cancelled":
    case "interrupted":
      return { label: "Stopped", tone: "neutral" };
    case "waiting":
      return { label: "Needs input", tone: "warning" };
    case "cancelling":
      return { label: "Stopping", tone: "warning" };
    case "queued":
    case "running":
      return { label: "Working", tone: "active" };
  }
}

function ActivityItem({
  item,
  onInspectSchedule,
  onLoadViewedImage,
}: {
  item: TimelineItem;
  onInspectSchedule?: InspectSchedule | undefined;
  onLoadViewedImage?: ImagePreviewLoader | undefined;
}) {
  if (item.type === "tool_activity") {
    return (
      <>
        <ToolActivityItem
          group={item.group}
          onInspectSchedule={onInspectSchedule}
          onLoadViewedImage={onLoadViewedImage}
        />
        {item.group.children.length > 0 ? (
          <ol
            className="tool-activity-children"
            aria-label="Child tool actions"
          >
            {item.group.children.map((child) => (
              <li key={child.key}>
                <ToolActivityItem
                  group={child}
                  onInspectSchedule={onInspectSchedule}
                  onLoadViewedImage={onLoadViewedImage}
                />
              </li>
            ))}
          </ol>
        ) : null}
      </>
    );
  }
  return <FeedItem item={item.update} />;
}

type ProgressUpdate = Extract<
  RunUpdate["update"],
  { type: "output_delta" | "reasoning_summary" }
>;

function groupRunActivity(items: readonly TimelineItem[]) {
  const leadingActivity: TimelineItem[] = [];
  const progressMessages: {
    sequence: number;
    createdAt: string;
    update: ProgressUpdate;
    activity: TimelineItem[];
  }[] = [];
  let activity = leadingActivity;
  for (const item of items) {
    const entry = item.type === "update" ? item.update : undefined;
    if (
      entry?.update.type === "output_delta" ||
      entry?.update.type === "reasoning_summary"
    ) {
      const { sequence, createdAt, update } = entry;
      activity = [];
      progressMessages.push({ sequence, createdAt, update, activity });
    } else {
      activity.push(item);
    }
  }

  return { leadingActivity, progressMessages };
}

function LeadingActivity({
  view,
  items,
  comparison,
  showDuration,
  children,
}: {
  view: RunView;
  items: readonly TimelineItem[];
  comparison: boolean;
  showDuration: boolean;
  children: ReactNode;
}) {
  const toolActions = items.flatMap((item) =>
    item.type === "tool_activity" ? [item.group, ...item.group.children] : [],
  );
  const researchStepCount = items.filter(
    (item) =>
      item.type === "update" &&
      item.update.update.type === "notice" &&
      item.update.update.reason.startsWith("research."),
  ).length;
  const actionCount = toolActions.length + researchStepCount;
  const failedActionCount = toolActions.filter((group) =>
    ["failed", "outcome_unknown"].includes(
      group.updates.at(-1)?.update.activity.state ?? "",
    ),
  ).length;
  const duration = showDuration ? activityDuration(view) : "";
  const status = activityStatus(view);
  const active = ["queued", "running", "waiting", "cancelling"].includes(
    view.run.status,
  );
  const summaryParts = [
    view.run.mode === "research"
      ? `${actionCount} ${actionCount === 1 ? "step" : "steps"}`
      : `${actionCount} ${actionCount === 1 ? "action" : "actions"}`,
    duration === "" ? null : duration,
  ].filter((part): part is string => part !== null);

  return (
    <ConversationActivity
      className={"run-state-" + view.run.status}
      description={summaryParts.join(" · ")}
      statusLabel={status.label}
      tone={status.tone}
      exceptionCount={failedActionCount}
      open={comparison || active || failedActionCount > 0}
    >
      {children}
    </ConversationActivity>
  );
}

function ProgressGroup({
  update,
  children,
}: {
  update: ProgressUpdate;
  children: ReactNode;
}) {
  return (
    <div className="conversation-progress-group">
      {update.type === "reasoning_summary" ? (
        <span className="conversation-summary-label">Reasoning summary</span>
      ) : null}
      <div className="shared-message-body" data-aside-selectable="true">
        {update.type === "output_delta" ? (
          <MarkdownContent content={update.delta} />
        ) : (
          <div className="preserve-lines">{update.summary}</div>
        )}
      </div>
      {children}
    </div>
  );
}

function liveRunStatus(view: RunView): { label: string; detail: string } {
  const notice = [...view.updates]
    .reverse()
    .find(
      (item) =>
        item.update.type === "notice" &&
        item.update.reason.startsWith("run.phase."),
    );
  if (notice?.update.type !== "notice") {
    return {
      label: view.run.status === "queued" ? "Preparing…" : "Working…",
      detail: "",
    };
  }
  const detailSeparator = notice.update.message.indexOf(": ");
  const detail =
    detailSeparator === -1
      ? ""
      : notice.update.message.slice(detailSeparator + 2);
  switch (notice.update.reason) {
    case "run.phase.preparing":
      return { label: "Preparing…", detail: "" };
    case "run.phase.waiting_for_model":
      return { label: "Waiting for model…", detail };
    case "run.phase.responding":
      return { label: "Responding…", detail: "" };
    case "run.phase.cancelling":
      return { label: "Cancelling…", detail: "" };
    default:
      return { label: "Working…", detail: "" };
  }
}

function LiveRunStatus({ view }: { view: RunView }) {
  const status = liveRunStatus(view);
  return (
    <div className="feed-entry live-run-status">
      <span className="feed-marker" aria-hidden="true">
        <IconLoader2 size={16} stroke={1.8} />
      </span>
      <span className="live-run-status-copy">
        <strong>{status.label}</strong>
        {status.detail === "" ? null : <small>{status.detail}</small>}
      </span>
    </div>
  );
}

function FeedItem({ item }: { item: RunUpdate }): ReactNode {
  const update = item.update;
  switch (update.type) {
    case "provider_retry":
      return null;
    case "message":
      return <Message message={update.message} />;
    case "tool_activity":
      return null;
    case "notice": {
      const label = presentNotice(update.reason, update.message);
      return (
        <article
          className={`feed-entry process-row notice-row notice-kind-${label.kind}`}
        >
          <div className="feed-marker" aria-hidden="true">
            {label.kind === "handoff" ? (
              <IconArrowRight size={17} stroke={1.8} />
            ) : label.kind === "research" ? (
              <IconSearch size={17} stroke={1.7} />
            ) : (
              <IconInfoCircle size={17} stroke={1.7} />
            )}
          </div>
          <div className="feed-entry-content">
            <header className="feed-entry-heading">
              <strong>{label.title}</strong>
              <time dateTime={item.createdAt}>
                {compactTime(item.createdAt)}
              </time>
            </header>
            <p>{label.detail}</p>
          </div>
        </article>
      );
    }
    case "failure":
      return (
        <article className="feed-entry process-row failure-row" role="alert">
          <div className="feed-marker" aria-hidden="true">
            <IconAlertTriangle size={17} stroke={1.8} />
          </div>
          <div className="feed-entry-content">
            <header className="feed-entry-heading">
              <strong className="failure-title">Run failed</strong>
              <time dateTime={item.createdAt}>
                {compactTime(item.createdAt)}
              </time>
            </header>
            <p>{update.failure.message}</p>
            <FailureMetadata failure={update.failure} />
            {update.failure.outcomeCertainty === "unknown" ? (
              <p className="outcome-warning">
                The external outcome is unknown. Do not retry automatically.
              </p>
            ) : null}
          </div>
        </article>
      );
    case "cancellation":
      return (
        <article className="feed-entry process-row notice-row">
          <div className="feed-marker" aria-hidden="true">
            <IconPlayerStop size={17} stroke={1.7} />
          </div>
          <div className="feed-entry-content">
            <header className="feed-entry-heading">
              <strong>Run cancelled</strong>
              <time dateTime={item.createdAt}>
                {compactTime(item.createdAt)}
              </time>
            </header>
            <p>{update.cancellation.message}</p>
          </div>
        </article>
      );
    case "state":
    case "reasoning_summary":
    case "output_delta":
    case "usage":
    case "interaction":
    case "result":
      return null;
  }
}

function TerminalSummary({ terminal }: { terminal: RunTerminal }) {
  if (terminal.type === "failure") {
    return (
      <article className="feed-entry process-row failure-row" role="alert">
        <div className="feed-marker" aria-hidden="true">
          <IconAlertTriangle size={17} stroke={1.8} />
        </div>
        <div className="feed-entry-content">
          <strong className="failure-title">Run failed</strong>
          <p>{terminal.failure.message}</p>
          <FailureMetadata failure={terminal.failure} />
          {terminal.failure.outcomeCertainty === "unknown" ? (
            <p className="outcome-warning">
              The external outcome is unknown. Do not retry automatically.
            </p>
          ) : null}
        </div>
      </article>
    );
  }
  if (terminal.type === "cancellation") {
    return (
      <article className="feed-entry process-row notice-row">
        <div className="feed-marker" aria-hidden="true">
          <IconPlayerStop size={17} stroke={1.7} />
        </div>
        <div className="feed-entry-content">
          <strong>Run cancelled</strong>
          <p>{terminal.cancellation.message}</p>
        </div>
      </article>
    );
  }
  return null;
}

interface PlanReference {
  planId: string;
  revision?: number;
  status?: PlanStatus;
  goalId?: string;
}

function terminalPlanReference(
  terminal: RunTerminal | null,
): PlanReference | null {
  if (terminal?.type === "result") {
    const planId = terminal.result.planId;
    return planId === undefined
      ? null
      : {
          planId,
          ...(terminal.result.planRevision === undefined
            ? {}
            : { revision: terminal.result.planRevision }),
          ...(terminal.result.planStatus === undefined
            ? {}
            : { status: terminal.result.planStatus }),
          ...(terminal.result.goalId === undefined
            ? {}
            : { goalId: terminal.result.goalId }),
        };
  }
  if (terminal?.type === "cancellation") {
    const planId = terminal.cancellation.planId;
    return planId === undefined
      ? null
      : {
          planId,
          ...(terminal.cancellation.planRevision === undefined
            ? {}
            : { revision: terminal.cancellation.planRevision }),
          ...(terminal.cancellation.planStatus === undefined
            ? {}
            : { status: terminal.cancellation.planStatus }),
          ...(terminal.cancellation.goalId === undefined
            ? {}
            : { goalId: terminal.cancellation.goalId }),
        };
  }
  return null;
}

function PlanResultCard({
  sourceRunId,
  plan,
  sessionId,
  cancelled,
  continuationAvailable,
  workflowAvailable,
  onInspect,
  onOpenWorkflow,
  onRevise,
  onExecute,
}: {
  sourceRunId: string;
  plan: PlanReference;
  sessionId: string;
  cancelled: boolean;
  continuationAvailable: boolean;
  workflowAvailable: boolean;
  onInspect: ((sourceRunId: string, planId: string) => void) | undefined;
  onOpenWorkflow: ((sessionId: string, planId: string) => void) | undefined;
  onRevise:
    | ((sourceRunId: string, planId: string, revision: number) => void)
    | undefined;
  onExecute:
    | ((
        sourceRunId: string,
        planId: string,
        revision: number,
        strategy: { type: "direct" } | { type: "goal"; maxIterations: number },
      ) => Promise<void>)
    | undefined;
}) {
  const [goalIterations, setGoalIterations] = useState(5);
  const [busyAction, setBusyAction] = useState<"direct" | "goal" | null>(null);
  const actionable =
    canContinuePlan(plan, continuationAvailable) &&
    onRevise !== undefined &&
    onExecute !== undefined;
  const executed = plan.status === "executed";

  async function execute(
    strategy: { type: "direct" } | { type: "goal"; maxIterations: number },
  ) {
    if (plan.revision === undefined || onExecute === undefined) {
      return;
    }
    setBusyAction(strategy.type);
    try {
      await onExecute(sourceRunId, plan.planId, plan.revision, strategy);
    } finally {
      setBusyAction(null);
    }
  }

  return (
    <article className="feed-entry plan-result-card">
      <div className="feed-marker" aria-hidden="true">
        <IconCheck size={17} stroke={2} />
      </div>
      <div className="feed-entry-content">
        <header className="feed-entry-heading">
          <strong>
            {executed
              ? plan.goalId === undefined
                ? "Plan executed"
                : "Plan started as a Goal"
              : cancelled
                ? "Draft saved before cancellation"
                : "Plan ready for your decision"}
          </strong>
          <span>
            {plan.revision === undefined
              ? "Durable Plan"
              : `Revision ${plan.revision}`}
          </span>
        </header>
        <p>
          {executed
            ? plan.goalId === undefined
              ? "The approved revision was consumed by a policy-bound execution run."
              : "The approved revision was consumed by bounded Goal Mode."
            : actionable
              ? "Revise it in this chat, run it once, or hand it to bounded Goal Mode."
              : "Open the advanced Plan workflow to inspect or continue this durable Plan."}
        </p>
        {actionable ? (
          <div className="plan-decision-actions">
            <button
              className="button secondary compact"
              type="button"
              disabled={busyAction !== null}
              onClick={() =>
                onRevise?.(sourceRunId, plan.planId, plan.revision ?? 0)
              }
            >
              <IconEdit size={15} stroke={1.8} aria-hidden="true" />
              Revise in chat
            </button>
            <button
              className="button primary compact"
              type="button"
              disabled={busyAction !== null}
              onClick={() => void execute({ type: "direct" })}
            >
              {busyAction === "direct" ? (
                <span className="spinner" aria-hidden="true" />
              ) : (
                <IconPlayerPlay size={15} stroke={1.8} aria-hidden="true" />
              )}
              Run once
            </button>
            <div className="plan-goal-action">
              <label>
                <span className="sr-only">Goal iteration budget</span>
                <DropdownSelect
                  aria-label="Goal iteration budget"
                  value={goalIterations}
                  disabled={busyAction !== null}
                  onChange={(event) =>
                    setGoalIterations(Number(event.target.value))
                  }
                >
                  <option value={3}>3 iterations</option>
                  <option value={5}>5 iterations</option>
                  <option value={10}>10 iterations</option>
                  <option value={20}>20 iterations</option>
                </DropdownSelect>
              </label>
              <button
                className="button secondary compact"
                type="button"
                disabled={busyAction !== null}
                onClick={() =>
                  void execute({
                    type: "goal",
                    maxIterations: goalIterations,
                  })
                }
              >
                {busyAction === "goal" ? (
                  <span className="spinner" aria-hidden="true" />
                ) : (
                  <IconTargetArrow size={15} stroke={1.8} aria-hidden="true" />
                )}
                Run as Goal
              </button>
            </div>
          </div>
        ) : null}
        <div className="plan-workflow-handoff">
          <details>
            <summary>Plan details</summary>
            <dl className="plan-workflow-identifiers">
              <div>
                <dt>Session</dt>
                <dd>{sessionId}</dd>
              </div>
              <div>
                <dt>Plan</dt>
                <dd>{plan.planId}</dd>
              </div>
              {plan.goalId === undefined ? null : (
                <div>
                  <dt>Goal</dt>
                  <dd>{plan.goalId}</dd>
                </div>
              )}
            </dl>
          </details>
          <button
            className="button tertiary compact"
            type="button"
            onClick={() => onInspect?.(sourceRunId, plan.planId)}
          >
            <IconListDetails size={15} stroke={1.8} aria-hidden="true" />
            Read plan
          </button>
          <button
            className="button tertiary compact"
            type="button"
            disabled={!workflowAvailable}
            title={
              workflowAvailable
                ? "Open the authenticated Colossus TUI"
                : "Enable the local Colossus TUI in Settings to continue this plan"
            }
            onClick={() => onOpenWorkflow?.(sessionId, plan.planId)}
          >
            <IconTerminal2 size={15} stroke={1.8} aria-hidden="true" />
            Advanced workflow
          </button>
        </div>
      </div>
    </article>
  );
}

export function RunTimeline({
  view,
  showToolInterface = false,
  onInspectSchedule,
  onLoadViewedImage,
  activityComparison = false,
  planContinuationAvailable = false,
  planWorkflowAvailable = false,
  onInspectPlan,
  onOpenPlanWorkflow,
  onRevisePlan,
  onExecutePlan,
  onOpenResearchSources,
  providerRetry,
}: RunTimelineProps) {
  const hasTerminalFeedItem = view.updates.some(
    ({ update }) => update.type === "failure" || update.type === "cancellation",
  );
  const hasDurableUserMessage = view.updates.some(
    ({ update }) => update.type === "message" && update.message.role === "user",
  );
  const isGenerating =
    view.streamState === "watching" &&
    (view.run.status === "queued" || view.run.status === "running");
  const timelineItems = compactTimelineItems(view.updates);
  const userTimelineItems = timelineItems.filter(isUserMessageItem);
  const { leadingActivity, progressMessages } = groupRunActivity(
    timelineItems.filter(isVisibleActivityItem),
  );
  const firstProgress = progressMessages[0];
  const hasOutput = view.output !== "";
  const retryProgress = isGenerating ? currentProviderRetry(view) : null;
  const liveStatus =
    isGenerating && !hasOutput && retryProgress === null ? (
      <LiveRunStatus view={view} />
    ) : null;
  const partialResponse =
    hasOutput &&
    !isGenerating &&
    (view.run.status === "failed" ||
      view.run.status === "outcome_unknown" ||
      view.run.terminal?.type === "failure");
  const plan = terminalPlanReference(view.run.terminal);
  const usageReports = view.updates.flatMap((item) =>
    item.runId === view.run.runId && item.update.type === "usage"
      ? [item.update.usage]
      : [],
  );
  const usage = sumConversationUsage(usageReports) ?? view.usage;
  const usageLabel = usageReports.length
    ? "Reported run usage"
    : "Latest model usage";
  const renderActivity = (entries: readonly TimelineItem[]) =>
    entries.map((item) => (
      <ActivityItem
        onInspectSchedule={onInspectSchedule}
        onLoadViewedImage={onLoadViewedImage}
        item={item}
        key={
          item.type === "tool_activity"
            ? "tool-" + item.group.key
            : item.update.sequence
        }
      />
    ));

  return (
    <div className="timeline">
      <p className="sr-only" role="status" aria-live="polite">
        {view.run.status === "waiting"
          ? "Colossus is waiting for your input."
          : isGenerating
            ? "Colossus is working."
            : `Run ${readable(view.run.status)}.`}
      </p>
      {view.localPrompt !== null && !hasDurableUserMessage ? (
        <ConversationEntry
          role="user"
          content={view.localPrompt}
          markdown={false}
        />
      ) : null}
      {userTimelineItems.map((item) =>
        item.type === "update" ? (
          <FeedItem item={item.update} key={item.update.sequence} />
        ) : null,
      )}
      {showToolInterface && view.run.toolInterface !== undefined ? (
        <p className="run-tool-interface">
          Tool interface{" "}
          <strong>{toolInterfaceLabel(view.run.toolInterface)}</strong>
        </p>
      ) : null}
      {leadingActivity.length > 0 ? (
        <LeadingActivity
          view={view}
          items={leadingActivity}
          comparison={activityComparison}
          showDuration={!firstProgress}
        >
          {renderActivity(leadingActivity)}
        </LeadingActivity>
      ) : null}
      {firstProgress || hasOutput ? (
        <ConversationEntry
          role="assistant"
          {...(firstProgress ? { createdAt: firstProgress.createdAt } : {})}
          streaming={isGenerating && hasOutput}
          copyText={view.output}
          usage={hasOutput ? usage : null}
          usageLabel={usageLabel}
          status={
            partialResponse
              ? "Partial response"
              : isGenerating && hasOutput
                ? "Working"
                : firstProgress
                  ? undefined
                  : "Response"
          }
          activity={
            firstProgress ? (
              <>
                {progressMessages.map(({ sequence, update, activity }) => (
                  <ProgressGroup key={sequence} update={update}>
                    {activity.length > 0 ? (
                      <div
                        className="conversation-progress-activity"
                        role="group"
                        aria-label="Message activity"
                      >
                        {renderActivity(activity)}
                      </div>
                    ) : null}
                  </ProgressGroup>
                ))}
                {liveStatus}
              </>
            ) : null
          }
        >
          {!hasOutput ? null : isGenerating ? (
            <MarkdownContent content={view.output} isStreaming />
          ) : view.run.mode === "research" ? (
            <ResearchResponse
              output={view.output}
              onOpenSources={onOpenResearchSources}
            />
          ) : (
            <MarkdownContent content={view.output} />
          )}
        </ConversationEntry>
      ) : null}
      {!firstProgress ? liveStatus : null}
      {retryProgress !== null ? <RetryStatus retry={retryProgress} /> : null}
      {!hasTerminalFeedItem && view.run.terminal !== null ? (
        <TerminalSummary terminal={view.run.terminal} />
      ) : null}
      {providerRetry !== undefined ? (
        <div className="response-utilities">
          <button
            className="button secondary compact"
            type="button"
            onClick={providerRetry.onRetry}
            title={providerRetry.description}
          >
            <IconRefresh size={15} stroke={1.8} aria-hidden="true" />
            Retry
          </button>
        </div>
      ) : null}
      {plan !== null ? (
        <PlanResultCard
          sourceRunId={view.run.runId}
          plan={plan}
          sessionId={view.run.sessionId}
          cancelled={view.run.terminal?.type === "cancellation"}
          continuationAvailable={
            planContinuationAvailable && view.run.controllable !== false
          }
          workflowAvailable={planWorkflowAvailable}
          onInspect={onInspectPlan}
          onOpenWorkflow={onOpenPlanWorkflow}
          onRevise={onRevisePlan}
          onExecute={onExecutePlan}
        />
      ) : null}
      {usage !== null && !hasOutput ? (
        <div className="response-utilities">
          <ConversationUsageDetails usage={usage} label={usageLabel} />
        </div>
      ) : null}
    </div>
  );
}
