import { useCallback, useEffect, useId, useRef, useState } from "react";
import { Button } from "@colossus/ui";
import { tokenCount } from "@colossus/ui/lib/conversation-usage";
import type { ActivityStatistics } from "../types";
import "./activity-statistics.css";

type StatisticsLoader = () => Promise<ActivityStatistics>;

export interface SessionStatisticsSource {
  scope: string;
  load: (sourceRunId: string) => Promise<ActivityStatistics>;
}

function durationLabel(value: string | null): string | null {
  const milliseconds = tokenCount(value);
  if (milliseconds === null) return null;
  if (milliseconds > 0n && milliseconds < 1000n) return "<1s";
  const seconds = milliseconds / 1000n;
  const hours = seconds / 3600n;
  const minutes = (seconds / 60n) % 60n;
  if (hours >= 24n) {
    return `${(hours / 24n).toLocaleString()}d ${hours % 24n}h`;
  }
  if (hours > 0n) return `${hours}h ${minutes}m`;
  if (minutes > 0n) return `${minutes}m ${seconds % 60n}s`;
  return `${seconds}s`;
}

function countLabel(value: string | undefined): string | null {
  return tokenCount(value)?.toLocaleString() ?? null;
}

function Metric({ label, value }: { label: string; value: string | null }) {
  return (
    <div className="activity-statistic">
      <dt>{label}</dt>
      <dd className={value === null ? "is-unavailable" : undefined}>
        {value ?? "Unavailable"}
      </dd>
    </div>
  );
}

export function ActivityStatisticsSummary({
  statistics,
  workspace = false,
}: {
  statistics: ActivityStatistics;
  workspace?: boolean;
}) {
  const runs = countLabel(statistics.runCount);
  const reportedRuns = countLabel(statistics.usageRunCount);
  const reports = countLabel(statistics.usageReportCount);
  const timedRuns = countLabel(statistics.timedRunCount);
  const tokens = countLabel(statistics.usage?.totalTokens);
  const input = countLabel(statistics.usage?.inputTokens);
  const output = countLabel(statistics.usage?.outputTokens);

  return (
    <>
      <dl className="activity-statistics-values">
        {workspace ? (
          <Metric
            label="Sessions"
            value={countLabel(statistics.sessionCount)}
          />
        ) : null}
        <Metric label="Runs" value={runs} />
        <Metric label="Reported tokens" value={tokens} />
        <Metric label="Run time" value={durationLabel(statistics.runTimeMs)} />
      </dl>
      <ul className="activity-statistics-notes">
        {workspace ? <li>Lifetime totals</li> : null}
        {tokens !== null && input !== null && output !== null ? (
          <li>
            {input} input · {output} output
          </li>
        ) : (
          <li>Provider token usage unavailable</li>
        )}
        {tokens !== null && reportedRuns !== null && runs !== null ? (
          <li>
            {reports === null
              ? `Usage from ${reportedRuns} of ${runs} runs`
              : `${reports} usage ${reports === "1" ? "report" : "reports"} from ${reportedRuns} of ${runs} runs`}
          </li>
        ) : null}
        {statistics.runTimeMs !== null &&
        timedRuns !== null &&
        runs !== null ? (
          <li>
            Elapsed time for {timedRuns} of {runs} runs · includes waits
          </li>
        ) : null}
        {!statistics.caughtUp ? (
          <li>Partial totals while the activity index catches up</li>
        ) : null}
      </ul>
    </>
  );
}

export function ActivityStatisticsPanel({
  load,
  live = false,
  workspace = false,
}: {
  load: StatisticsLoader;
  live?: boolean;
  workspace?: boolean;
}) {
  const loadRef = useRef(load);
  const requestRef = useRef<symbol | null>(null);
  const [statistics, setStatistics] = useState<ActivityStatistics | null>(null);
  const [pending, setPending] = useState(true);
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    loadRef.current = load;
  }, [load]);

  const refresh = useCallback(async () => {
    if (requestRef.current !== null) return;
    const request = Symbol("activity statistics");
    requestRef.current = request;
    setPending(true);
    try {
      const result = await loadRef.current();
      if (requestRef.current !== request) return;
      setStatistics(result);
      setFailed(false);
    } catch {
      if (requestRef.current === request) setFailed(true);
    } finally {
      if (requestRef.current === request) {
        requestRef.current = null;
        setPending(false);
      }
    }
  }, []);

  useEffect(() => {
    void refresh();
    return () => {
      requestRef.current = null;
    };
  }, [refresh]);

  const catchingUp = statistics?.caughtUp === false;
  useEffect(() => {
    if (!live && !catchingUp) return;
    const timer = window.setInterval(() => void refresh(), 10_000);
    return () => window.clearInterval(timer);
  }, [catchingUp, live, refresh]);

  return (
    <section
      className="activity-statistics-panel"
      aria-label={workspace ? "Workspace lifetime summary" : "Session summary"}
    >
      {statistics ? (
        <ActivityStatisticsSummary
          statistics={statistics}
          workspace={workspace}
        />
      ) : null}
      {pending && !statistics ? (
        <p role="status" className="activity-statistics-status">
          Loading totals…
        </p>
      ) : null}
      {failed && !pending ? (
        <div className="activity-statistics-actions" role="status">
          <p>
            {statistics
              ? "Couldn’t refresh totals. Showing the last available figures."
              : "Activity totals are unavailable."}
          </p>
          <Button
            type="button"
            variant="secondary"
            onClick={() => void refresh()}
          >
            Retry
          </Button>
        </div>
      ) : null}
      {workspace && statistics && !failed ? (
        <div className="activity-statistics-actions">
          <Button
            type="button"
            variant="secondary"
            disabled={pending}
            onClick={() => void refresh()}
          >
            {pending ? "Refreshing…" : "Refresh totals"}
          </Button>
        </div>
      ) : null}
    </section>
  );
}

export function WorkspaceActivityDialog({
  workspaceName,
  load,
  returnFocus,
  onClose,
}: {
  workspaceName: string;
  load: StatisticsLoader;
  returnFocus: HTMLElement | null;
  onClose: () => void;
}) {
  const dialogRef = useRef<HTMLDialogElement>(null);
  const headingId = useId();
  const descriptionId = useId();

  useEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog) return;
    dialog.showModal();
    return () => {
      dialog.close();
      requestAnimationFrame(() => {
        if (
          returnFocus?.isConnected &&
          !document.querySelector("dialog[open]")
        ) {
          returnFocus.focus();
        }
      });
    };
  }, [returnFocus]);

  return (
    <dialog
      ref={dialogRef}
      className="settings-dialog workspace-activity-dialog"
      aria-labelledby={headingId}
      aria-describedby={descriptionId}
      onCancel={(event) => {
        event.preventDefault();
        onClose();
      }}
    >
      <header>
        <div>
          <h3 id={headingId}>Workspace activity</h3>
          <p id={descriptionId}>{workspaceName}</p>
        </div>
        <Button type="button" variant="secondary" onClick={onClose}>
          Close
        </Button>
      </header>
      <ActivityStatisticsPanel load={load} workspace />
    </dialog>
  );
}
