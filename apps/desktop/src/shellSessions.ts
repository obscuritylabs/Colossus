import { useCallback, useEffect, useMemo, useState } from "react";
import { listShellSessions } from "./api";

export type ShellStatus =
  | "starting"
  | "running"
  | "stopping"
  | "exited"
  | "stopped"
  | "timed_out"
  | "failed"
  | "interrupted"
  | "outcome_unknown";
export interface ShellSession {
  id: string;
  session_id: string;
  run_id: string;
  lifetime: "run" | "workspace";
  status: ShellStatus;
  command: string;
  cwd: string;
  created_at_ms: number;
  deadline_ms: number | null;
  exit_code: number | null;
  reason: string | null;
  truncated: boolean;
  output_sequence: number;
}
export interface ShellChunk {
  sequence: number;
  stdout: string;
  stderr: string;
}
export interface ShellSnapshot {
  session: ShellSession;
  chunks: ShellChunk[];
  next_sequence: number;
  gap: boolean;
}
export interface ShellPage {
  sessions: ShellSession[];
  next_cursor: string | null;
}
const activeStages: readonly ShellStatus[] = [
  "starting",
  "running",
  "stopping",
];

export function shellIsActive(status: ShellStatus): boolean {
  return activeStages.includes(status);
}

// Stop and Read use separate requests. Either can carry the first terminal
// status, even if the other started later. A read still owns its log cursor.
export function mergeShellSession(
  current: ShellSession | null,
  next: ShellSession,
): ShellSession {
  if (!current || current.id !== next.id) return next;
  const stage = (status: ShellStatus) =>
    shellIsActive(status) ? activeStages.indexOf(status) : activeStages.length;
  if (stage(next.status) < stage(current.status)) return current;
  if (
    current.status === next.status &&
    current.output_sequence > next.output_sequence
  )
    return current;
  return next;
}

// Only retain sessions in the latest discovery window. A status observed
// during pagination can be newer than any page, including a repeated row.
export function mergeShellList(previous: ShellSession[], page: ShellSession[]) {
  const known = new Map(previous.map((session) => [session.id, session]));
  const rows = new Map<string, ShellSession>();
  for (const session of page) {
    const current = rows.get(session.id) ?? known.get(session.id) ?? null;
    rows.set(session.id, mergeShellSession(current, session));
  }
  return [...rows.values()];
}

export function appendShellLog(
  previous: string,
  chunks: ShellChunk[],
): { text: string; truncated: boolean } {
  const text =
    previous + chunks.map((chunk) => chunk.stdout + chunk.stderr).join("");
  return { text: text.slice(-65536), truncated: text.length > 65536 };
}

export function useShellSessions(scope: string | null, fixture: boolean) {
  const [state, setState] = useState<{
    scope: string | null;
    sessions: ShellSession[];
    error: string | null;
  }>({ scope: null, sessions: [], error: null });
  const [revision, refresh] = useState(0);
  const observeSession = useCallback(
    (next: ShellSession) => {
      setState((previous) => {
        if (previous.scope !== scope) return previous;
        const index = previous.sessions.findIndex(
          (item) => item.id === next.id,
        );
        const current = previous.sessions[index];
        // Keep log traffic out of the work surface. Only a status change
        // affects discovery, ordering or the shared count.
        if (
          !current ||
          current.status === next.status ||
          mergeShellSession(current, next) === current
        )
          return previous;
        const sessions = previous.sessions.slice();
        sessions[index] = next;
        return { ...previous, sessions };
      });
    },
    [scope],
  );
  useEffect(() => {
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    if (!scope || fixture) {
      setState({ scope: null, sessions: [], error: null });
      return;
    }
    async function load() {
      try {
        let after: string | null = null;
        const sessions: ShellSession[] = [];
        for (let pageNumber = 0; pageNumber < 3; pageNumber++) {
          const page: ShellPage = await listShellSessions(scope!, after);
          if (cancelled) return;
          sessions.push(...page.sessions);
          after = page.next_cursor;
          if (!after) break;
          // Page at the public API's default two-requests-per-second rate.
          await new Promise((resolve) => setTimeout(resolve, 550));
          if (cancelled) return;
        }
        setState((previous) => ({
          scope,
          sessions: mergeShellList(
            previous.scope === scope ? previous.sessions : [],
            sessions,
          ),
          error: null,
        }));
      } catch {
        if (!cancelled)
          setState((previous) => ({
            scope,
            sessions: previous.scope === scope ? previous.sessions : [],
            error:
              "Shell sessions are unavailable on this runtime. Reconnect or update the runtime, then refresh.",
          }));
      }
      if (!cancelled) timer = setTimeout(() => void load(), 5000);
    }
    void load();
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  }, [scope, fixture, revision]);
  const current = state.scope === scope ? state : { sessions: [], error: null };
  const activeCount = useMemo(
    () =>
      current.sessions.filter((session) => shellIsActive(session.status))
        .length,
    [current.sessions],
  );
  return {
    ...current,
    activeCount,
    observeSession,
    loading: Boolean(scope && !fixture && state.scope !== scope),
    refresh: () => refresh((value) => value + 1),
  };
}
