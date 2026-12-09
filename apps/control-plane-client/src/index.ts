export type Permission =
  "read" | "execute" | "control" | "approve" | "administer" | "terminal";
export type * from "./human-terminal";
export interface Membership {
  subject: string;
  project_id: string;
  permissions: Permission[];
}
export interface Node {
  execution_kind?: "connected" | "hosted";
  node_id: string;
  project_id: string;
  instance_id: string;
  label: string;
  certificate_sha256: string;
  roles: string[];
  revoked: boolean;
  revision: number;
  host_id?: string | null;
  workspace_id?: string | null;
  workspace_label?: string | null;
  policy?: RuntimePolicyPosture | null;
  policy_observed_at?: number | null;
}
export interface RuntimePolicyPosture {
  schema_version: number;
  provenance: string;
  fingerprint: string;
  configuration_revision: number | null;
  access_profile: string;
  sandbox_backend: string;
  sandbox_profile: string;
  boundary_acknowledged: boolean;
  approval_mode: string;
  allowed_roles: string[];
  allowed_tools: string[];
  capabilities: string[];
  models: { profile: string; label: string }[];
  findings: { code: string; severity: string }[];
  telemetry: {
    provenance: string;
    denied_requests: number | null;
    approval_requests: number | null;
    outcome_unknown_runs: number | null;
  };
}
export interface Host {
  host_id: string;
  project_id: string;
  label: string;
  platform: string;
  deployment_kind: string;
  revision: number;
  last_seen_at: number | null;
}
export type ThreadBranchKind = "fork" | "aside";
export interface ThreadBranch {
  kind: ThreadBranchKind;
  parent_thread_id: string;
  source_task_id: string;
  source_run_id: string;
}
export interface CreateThreadBranchRequest<Request> {
  source_task_id: string;
  kind: ThreadBranchKind;
  expected_revision: number;
  title?: string | null;
  request: Request;
}
export interface ThreadBranchPage {
  threads: Thread[];
  next_cursor: string | null;
}
export interface ThreadBranchResponse {
  thread: Thread;
  task: Task;
}
export interface Thread {
  owner_user_id?: string | null;
  branch?: ThreadBranch | null;
  thread_id: string;
  project_id: string;
  node_id: string;
  host_id?: string | null;
  workspace_id?: string | null;
  title: string;
  created_at: string;
  updated_at: string;
  revision: number;
  archived: boolean;
  session_id?: string | null;
  sync_status: "current" | "incomplete";
  source: "cloud" | "runtime";
  can_continue: boolean;
  active_task_id?: string | null;
  queued_task_ids?: string[];
}
export interface ThreadMessage {
  message_id: string;
  role: string;
  text: string;
  created_at: string;
  task_id?: string | null;
}
export interface ThreadDetailResponse {
  thread: Thread;
  tasks: Task[];
  messages: ThreadMessage[];
  message_authors?: Record<string, { user_id: string; display_name: string }>;
  next_task_cursor?: string | null;
  next_message_cursor?: string | null;
}
export interface FleetNode {
  node: Node;
  presence: {
    ready: boolean;
    capabilities: string[];
    connection_id: string;
  } | null;
}
export interface Interaction {
  interaction_id: string;
  run_id: string;
  kind: "approval" | "user_prompt";
  status: string;
  respondable_by_caller: boolean;
  etag: string;
  content: {
    approval?: {
      action: string;
      resource: string;
      reason: string;
      risk: string | null;
      request_hash: string;
      command_context: {
        justification: string;
        executable: string;
        arguments: string[];
        working_directory: string;
        redacted: boolean;
      } | null;
    };
    user_prompt?: {
      question: string;
      choices: { choice_id: string; label: string }[];
      allow_free_form: boolean;
    };
  };
}
export interface Run {
  tool_interface?: "direct" | "hybrid" | "code_only" | "workspace_only";
  run_id: string;
  session_id?: string;
  title: string;
  status: string;
  created_at: string;
  updated_at: string;
  role: string;
  mode: string;
  archived?: boolean;
  last_sequence: number;
  terminal: unknown;
}
export interface Task {
  task_id: string;
  project_id: string;
  node_id: string;
  subject: string;
  created_at?: string;
  updated_at?: string;
  request: {
    tool_interface?: "direct" | "hybrid" | "code_only" | "workspace_only";
    input: (
      { text: string; artifact?: never } | { artifact: string; text?: never }
    )[];
    mode: string;
    role: string;
  };
  run_id: string | null;
  snapshot: { run: Run; pending_interactions: Interaction[] } | null;
  last_sequence: number;
  revision: number;
  dispatch_error?: { message: string; code: string } | null;
  output_limited?: boolean;
  thread_id?: string | null;
  source_read_only?: boolean;
  history_bounded?: boolean;
  history_complete?: boolean;
}
export interface Update {
  run_id: string;
  sequence: number;
  created_at: string;
  update: Record<string, unknown>;
  task_id?: string;
}
export interface CommandReceipt {
  command_id: string;
  reply: { kind: string; error?: { code: string; message: string } } | null;
}

// Shared interpretation of retained Control Plane task data; no transport or UI state.
export function taskStatus(task: Task) {
  return task.dispatch_error?.code === "outcome_unknown"
    ? "outcome_unknown"
    : task.dispatch_error
      ? "failed"
      : task.snapshot?.run.status || "queued";
}
export const terminalStatuses = new Set([
  "completed",
  "failed",
  "cancelled",
  "interrupted",
  "outcome_unknown",
]);
export function statusLabel(value: string) {
  return value
    .split("_")
    .map((word) => word[0]?.toUpperCase() + word.slice(1))
    .join(" ");
}
export function visibleOutput(updates: Update[]): string {
  let output = "";
  for (const event of updates) {
    if (typeof event.update.output_delta === "string")
      output += event.update.output_delta;
    const result = event.update.result as { output?: string } | undefined;
    if (result?.output) output = result.output;
  }
  return output;
}

export * from "./conversation.js";
