import { useEffect, useRef, useState, type ReactNode, type Ref } from "react";
import { IconClock } from "@tabler/icons-react";

export type SessionWorkspaceView =
  | "conversation"
  | "topology"
  | "plans"
  | "snapshots"
  | "activity"
  | "inboxes"
  | "sources"
  | "resources";
export const SESSION_WORKSPACE_VIEWS: readonly {
  id: SessionWorkspaceView;
  label: string;
}[] = [
  { id: "conversation", label: "Conversation" },
  { id: "topology", label: "Topology" },
  { id: "plans", label: "Plans" },
  { id: "snapshots", label: "Snapshots" },
  { id: "activity", label: "Activity" },
  { id: "inboxes", label: "Inboxes" },
  { id: "sources", label: "Sources" },
  { id: "resources", label: "Resources" },
];
export function SessionWorkspaceTabs({
  active,
  onChange,
  icons,
  inlineLimit = SESSION_WORKSPACE_VIEWS.length,
  navRef,
}: {
  active: SessionWorkspaceView;
  icons?: Partial<Record<SessionWorkspaceView, ReactNode>>;
  navRef?: Ref<HTMLElement>;
  inlineLimit?: number;
  onChange: (view: SessionWorkspaceView) => void;
}) {
  return (
    <nav
      ref={navRef}
      className="session-workspace-tabs"
      aria-label="Session views"
    >
      {SESSION_WORKSPACE_VIEWS.map((tab, index) => (
        <button
          key={tab.id}
          data-overflow={
            index >= inlineLimit && active !== tab.id ? true : undefined
          }
          type="button"
          aria-current={active === tab.id ? "page" : undefined}
          onClick={() => onChange(tab.id)}
        >
          {icons?.[tab.id]}
          {tab.label}
        </button>
      ))}
    </nav>
  );
}
export interface WorkStatusPresentation {
  label: string;
  copy: string;
  tone: "neutral" | "progress" | "attention" | "success" | "danger";
}
export const WORK_STATUS_PRESENTATIONS: Readonly<
  Record<string, WorkStatusPresentation>
> = {
  queued: { label: "Queued", copy: "Waiting to start", tone: "neutral" },
  running: {
    label: "In progress",
    copy: "Work is in progress",
    tone: "progress",
  },
  waiting: {
    label: "Needs input",
    copy: "Waiting for your input",
    tone: "attention",
  },
  cancelling: { label: "Stopping", copy: "Stopping safely", tone: "attention" },
  completed: { label: "Completed", copy: "Work completed", tone: "success" },
  failed: { label: "Failed", copy: "Work failed", tone: "danger" },
  cancelled: { label: "Cancelled", copy: "Work cancelled", tone: "neutral" },
  interrupted: {
    label: "Interrupted",
    copy: "Work was interrupted",
    tone: "attention",
  },
  outcome_unknown: {
    label: "Outcome unknown",
    copy: "Verify the external outcome before retrying",
    tone: "danger",
  },
};
function WorkHeaderDetails({
  statusLabel,
  status,
  startedLabel,
  modeLabel,
  children,
}: {
  statusLabel: string;
  status?: WorkStatusPresentation | undefined;
  startedLabel?: string | null | undefined;
  modeLabel?: string | undefined;
  children?: ReactNode;
}) {
  const [open, setOpen] = useState(false);
  const disclosure = useRef<HTMLDetailsElement>(null);
  useEffect(() => {
    if (!open) return;
    const outside = (event: PointerEvent) => {
      if (
        event.target instanceof Node &&
        !disclosure.current?.contains(event.target)
      )
        setOpen(false);
    };
    const escape = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.preventDefault();
      event.stopPropagation();
      setOpen(false);
      disclosure.current?.querySelector("summary")?.focus();
    };
    document.addEventListener("pointerdown", outside, true);
    document.addEventListener("keydown", escape, true);
    return () => {
      document.removeEventListener("pointerdown", outside, true);
      document.removeEventListener("keydown", escape, true);
    };
  }, [open]);
  return (
    <details
      className="work-header-details"
      ref={disclosure}
      open={open}
      onBlur={(event) => {
        if (!event.currentTarget.contains(event.relatedTarget)) setOpen(false);
      }}
    >
      <summary
        className={status ? "tone-" + status.tone : undefined}
        aria-label={`Conversation details, ${statusLabel}`}
        title="Conversation details"
        onClick={(event) => {
          event.preventDefault();
          setOpen((value) => !value);
        }}
      >
        <span className="work-header-status-dot" aria-hidden="true" />
        <span>{statusLabel}</span>
      </summary>
      <div className="work-header-details-content">
        <strong>Conversation details</strong>
        <span className={status ? "tone-" + status.tone : undefined}>
          {status?.copy ?? statusLabel}
        </span>
        {startedLabel ? <span>Started {startedLabel}</span> : null}
        {modeLabel ? <span>{modeLabel}</span> : null}
        {children}
      </div>
    </details>
  );
}
export function WorkSurfaceHeader({
  title,
  titleId,
  titleRef,
  leading,
  statusLabel,
  status,
  startedLabel,
  modeLabel,
  breadcrumbTrailing,
  actions,
  editing,
  variant = "default",
  details,
}: {
  title: string;
  titleId?: string;
  titleRef?: Ref<HTMLHeadingElement>;
  leading?: ReactNode;
  statusLabel: string;
  status?: WorkStatusPresentation | undefined;
  startedLabel?: string | null | undefined;
  modeLabel?: string | undefined;
  breadcrumbTrailing?: ReactNode;
  actions?: ReactNode;
  editing?: ReactNode;
  variant?: "default" | "compact";
  details?: ReactNode;
}) {
  const compact = variant === "compact";
  return (
    <header
      className={`surface-header work-surface-header shared-work-header${compact ? " is-compact" : ""}`}
    >
      {leading}
      <div className="surface-title-copy">
        {!compact ? (
          <p className="surface-breadcrumb">
            <span>Work</span>
            <span aria-hidden="true">/</span>
            <span>{statusLabel}</span>
            {breadcrumbTrailing}
          </p>
        ) : null}
        {editing ?? (
          <h2
            title={title}
            id={titleId}
            ref={titleRef}
            tabIndex={titleRef ? -1 : undefined}
          >
            {title}
          </h2>
        )}
        {status && !compact ? (
          <p className="surface-run-meta">
            <span className={"tone-" + status.tone}>{status.copy}</span>
            {startedLabel ? (
              <span>
                <IconClock size={12} stroke={1.7} aria-hidden="true" />
                Started {startedLabel}
              </span>
            ) : null}
            {modeLabel ? <span>{modeLabel}</span> : null}
          </p>
        ) : null}
      </div>
      {compact ? (
        <WorkHeaderDetails
          statusLabel={statusLabel}
          status={status}
          startedLabel={startedLabel}
          modeLabel={modeLabel}
        >
          {breadcrumbTrailing}
          {details}
        </WorkHeaderDetails>
      ) : null}
      <div className="surface-header-actions">{actions}</div>
    </header>
  );
}
