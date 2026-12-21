import { Channel, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { SetupPackage } from "./setupPackages";
import type {
  TranscriptExportOptions,
  TranscriptExportResult,
} from "./transcript-export";

export function exportConversation(
  targetId: string,
  runId: string,
  discoveryProof: string | undefined,
  options: TranscriptExportOptions,
): Promise<TranscriptExportResult> {
  const onProgress = new Channel<
    import("./transcript-export").TranscriptExportProgress
  >();
  onProgress.onmessage = options.onProgress;
  return call("export_conversation", {
    targetId,
    request: {
      action: "start",
      operationId: options.operationId,
      runId,
      discoveryProof,
      format: options.format,
      destination: options.destination,
    },
    onProgress,
  });
}

export async function cancelConversationExport(
  targetId: string,
  operationId: string,
): Promise<void> {
  await call("export_conversation", {
    targetId,
    request: { action: "cancel", operationId },
    onProgress: new Channel<
      import("./transcript-export").TranscriptExportProgress
    >(),
  });
}

import type {
  AlwaysOnProfile,
  AlwaysOnStatus,
  AlwaysOnWorkspace,
} from "./types";

export function listDesktopAlwaysOn(): Promise<AlwaysOnWorkspace[]> {
  return call("list_desktop_always_on");
}

export function alwaysOnStatus(targetId: string): Promise<AlwaysOnStatus> {
  return call("desktop_always_on_status", { targetId });
}

export function enableAlwaysOn(
  targetId: string,
  selectionEpoch: number,
  sessionId: string,
  expectedRevision: number,
): Promise<AlwaysOnProfile> {
  return call("desktop_always_on_enable", {
    targetId,
    selectionEpoch,
    sessionId,
    expectedRevision,
  });
}

export function pauseAlwaysOn(
  targetId: string,
  selectionEpoch: number,
  expectedRevision: number,
): Promise<AlwaysOnProfile> {
  return call("desktop_always_on_pause", {
    targetId,
    selectionEpoch,
    expectedRevision,
  });
}

export function wakeAlwaysOn(
  targetId: string,
  selectionEpoch: number,
  expectedRevision: number,
): Promise<AlwaysOnProfile> {
  return call("desktop_always_on_wake", {
    targetId,
    selectionEpoch,
    expectedRevision,
  });
}

export function getCapabilityInventory(
  targetId: string,
): Promise<import("./capabilities").CapabilityInventory> {
  return call("get_capability_inventory", { targetId });
}
import type {
  StartWorkflowRunRequest,
  CreateScheduleRequest,
  RegisteredWorkflow,
  WorkflowContext,
  WorkflowPage,
  WorkflowRun,
  WorkflowSchedule,
} from "./workflows";

export function workflowContext(targetId: string): Promise<WorkflowContext> {
  return call("workflow_context", { targetId });
}
export function listRegisteredWorkflows(
  targetId: string,
  selectionEpoch: number,
  after: string | null,
): Promise<WorkflowPage<RegisteredWorkflow>> {
  return call("list_registered_workflows", { targetId, selectionEpoch, after });
}
export function getRegisteredWorkflow(
  targetId: string,
  selectionEpoch: number,
  workflowId: string,
): Promise<RegisteredWorkflow> {
  return call("get_registered_workflow", {
    targetId,
    selectionEpoch,
    workflowId,
  });
}
export function validateWorkflowDefinition(
  targetId: string,
  selectionEpoch: number,
  yaml: string,
): Promise<RegisteredWorkflow> {
  return call("validate_workflow_definition", {
    targetId,
    selectionEpoch,
    yaml,
  });
}
export function registerWorkflowDefinition(
  targetId: string,
  selectionEpoch: number,
  yaml: string,
  expectedHash: string,
  idempotencyKey: string,
): Promise<RegisteredWorkflow> {
  return call("register_workflow_definition", {
    targetId,
    selectionEpoch,
    yaml,
    expectedHash,
    idempotencyKey,
  });
}
export function listWorkflowSchedules(
  targetId: string,
  selectionEpoch: number,
  after: string | null,
): Promise<WorkflowPage<WorkflowSchedule>> {
  return call("list_workflow_schedules", { targetId, selectionEpoch, after });
}
export function getWorkflowSchedule(
  targetId: string,
  selectionEpoch: number,
  scheduleId: string,
): Promise<WorkflowSchedule> {
  return call("get_workflow_schedule", {
    targetId,
    selectionEpoch,
    scheduleId,
  });
}
export function createWorkflowSchedule(
  targetId: string,
  selectionEpoch: number,
  request: CreateScheduleRequest,
): Promise<WorkflowSchedule> {
  return call("create_workflow_schedule", {
    targetId,
    selectionEpoch,
    request,
  });
}
export function deleteWorkflowSchedule(
  targetId: string,
  selectionEpoch: number,
  scheduleId: string,
  etag: string,
): Promise<{ schedule_id: string }> {
  return call("delete_workflow_schedule", {
    targetId,
    selectionEpoch,
    request: { schedule_id: scheduleId, etag },
  });
}
export function setWorkflowScheduleEnabled(
  targetId: string,
  selectionEpoch: number,
  scheduleId: string,
  enabled: boolean,
  etag: string,
): Promise<WorkflowSchedule> {
  return call("set_workflow_schedule_enabled", {
    targetId,
    selectionEpoch,
    request: { schedule_id: scheduleId, enabled, etag },
  });
}
export function getScheduledWorkflowRun(
  targetId: string,
  selectionEpoch: number,
  runId: string,
): Promise<WorkflowRun> {
  return call("get_scheduled_workflow_run", {
    targetId,
    selectionEpoch,
    runId,
  });
}
import type {
  OutlookCompanionStatus,
  PluginInventory,
  PluginRequest,
} from "./plugins";
import { readNativeDialogAppearance } from "./theme/appearance";
import type { ProviderPreset, ProviderCatalogModel } from "./providerCatalog";
import type { GitStatus, GitCommitPage, GitCommitDetails } from "./git";

export function getWorkspaceGitDiff(
  workspaceId: string,
  path: string,
  selection: import("./git").GitDiffSelection,
): Promise<import("./git").GitFileDiff> {
  return call("get_workspace_git_diff", {
    request: { workspaceId, path, ...selection },
  });
}

export function rememberedCommandCount(spaceId: string): Promise<number> {
  return call("remembered_command_count", { spaceId });
}
export function clearRememberedCommands(spaceId: string): Promise<void> {
  return call("clear_remembered_commands", { spaceId });
}

export interface WorkspaceSearchResults {
  paths: string[];
  truncated: boolean;
  scanned: number;
}
export function searchWorkspaceFiles(
  workspaceId: string,
  query: string,
): Promise<WorkspaceSearchResults> {
  return call("search_workspace_files", { request: { workspaceId, query } });
}

export function getWorkspaceGitStatus(
  workspaceId: string,
  approveRepository = false,
): Promise<GitStatus> {
  return call("get_workspace_git_status", {
    request: { workspaceId, approveRepository },
  });
}
export function listWorkspaceGitCommits(
  workspaceId: string,
  repositoryId: string,
  cursor: string | null,
): Promise<GitCommitPage> {
  return call("list_workspace_git_commits", {
    request: { workspaceId, repositoryId, cursor },
  });
}
export function getWorkspaceGitCommit(
  workspaceId: string,
  repositoryId: string,
  commitId: string,
): Promise<GitCommitDetails> {
  return call("get_workspace_git_commit", {
    request: { workspaceId, repositoryId, commitId },
  });
}

// Setup controls often mount or refresh together. Share only the scheduled
// read so later changes get a fresh request even while a reply is pending.
let scheduledPackages: Promise<SetupPackage[]> | undefined;
export function listSetupPackages(): Promise<SetupPackage[]> {
  scheduledPackages ??= Promise.resolve().then(() => {
    scheduledPackages = undefined;
    return call<SetupPackage[]>("list_setup_packages");
  });
  return scheduledPackages;
}
export function inspectSetupPackage(
  packageId: string | null,
): Promise<SetupPackage | null> {
  return call("inspect_setup_package", { packageId });
}
export function cancelSetupPackageReview(sha256: string): Promise<void> {
  return call("cancel_setup_package_review", { sha256 });
}
export function applySetupPackage(request: {
  sha256: string;
  trustCertificates: boolean;
  replaceExisting: boolean;
  applyDefaults?: boolean;
}): Promise<void> {
  return call("apply_setup_package", { request });
}
export function configureSetupCredential(request: {
  id: string;
  sha256: string;
  profile: string;
  credentialId?: string;
}): Promise<void> {
  return call("configure_setup_credential", {
    request,
    appearance: readNativeDialogAppearance(),
  });
}
export function useSetupModel(request: {
  id: string;
  sha256: string;
  profile: string;
  modelProfile: string;
  workspaceId: string;
  replaceConflicts: boolean;
}): Promise<DesktopStatus> {
  return call("use_setup_model", {
    request,
    appearance: readNativeDialogAppearance(),
  });
}
export function removeSetupPackage(request: {
  id: string;
  sha256: string;
}): Promise<void> {
  return call("remove_setup_package", { request });
}
export function exportSetupPackage(packageId: string | null): Promise<boolean> {
  return call("export_setup_package", { packageId });
}
export function openSetupLink(id: string, url: string): Promise<void> {
  return call("open_setup_link", { request: { id, url } });
}

export function openProviderInstructionsLink(
  resourceId: string,
  url: string,
): Promise<void> {
  return call("open_setup_link", {
    request: { id: "", providerResourceId: resourceId, url },
  });
}

export function getProviderPresets(): Promise<ProviderPreset[]> {
  return call("get_provider_presets");
}

export interface DiscoverProviderModelsRequest {
  workspaceId: string;
  providerKind: import("./types").ProviderKind;
  baseUrl: string;
  credentialAction: import("./types").CredentialAction;
  credentialId?: string;
  providerProfile?: string;
}

export function discoverManagedProviderModels(
  request: DiscoverProviderModelsRequest,
): Promise<{
  models: ProviderCatalogModel[];
  credentialId: string | null;
  errorMessage?: string | null;
}> {
  return call("discover_managed_provider_models", {
    request,
    appearance: readNativeDialogAppearance(),
  });
}

export function getPluginInventory(targetId: string): Promise<PluginInventory> {
  return call("get_plugin_inventory", { targetId });
}
export function getOutlookCompanionStatus(
  spaceId: string,
): Promise<OutlookCompanionStatus> {
  return call("outlook_companion_status", { spaceId });
}
export function configureOutlookCompanion(
  spaceId: string,
  enabled: boolean,
): Promise<OutlookCompanionStatus> {
  return call("configure_outlook_companion", { spaceId, enabled });
}
export function resolvePluginSelection(
  targetId: string,
  prompt: string,
  pluginSkillIds: readonly string[],
): Promise<{ prompt: string; pluginSkillIds: string[] }> {
  return call("resolve_plugin_selection", {
    targetId,
    request: { prompt, pluginSkillIds },
  });
}
export function readPluginPreview<T>(
  targetId: string,
  request: {
    kind: "skill" | "resources" | "resource";
    skillId: string;
    digest: string;
    path?: string;
  },
): Promise<T> {
  return call("read_plugin_preview", { targetId, request });
}
export function managePlugin(
  targetId: string,
  operationId: string,
  request: PluginRequest,
  verifyArchive = false,
): Promise<{ cancelled?: boolean; digest?: string; integrity?: string }> {
  return call("manage_plugin", {
    targetId,
    input: { operationId, request, verifyArchive },
  });
}
export function cancelPluginOperation(
  targetId: string,
  operationId: string,
): Promise<void> {
  return call("cancel_plugin_operation", { targetId, operationId });
}
import type { UnlistenFn } from "@tauri-apps/api/event";

import type {
  CancelRunRequest,
  CommandError,
  ApplyManagedModelConfigurationRequest,
  ApprovalMode,
  ArtifactContent,
  ArtifactReference,
  Aside,
  ConfigureManagedRuntimeRequest,
  CodexAuthStatus,
  ConnectionStatus,
  ControlPlaneProfiles,
  CreateRunRequest,
  DesktopStatus,
  DesktopReleaseChannel,
  DesktopReleaseMetadata,
  DesktopUpdateCheck,
  GetRunRequest,
  Interaction,
  ActivityStatistics,
  ActivityStatisticsRequest,
  ListSessionActivityRequest,
  ListRunsRequest,
  ManagedCredentialKind,
  ManagedExtensionInventory,
  ManagedMcpServer,
  ManagedMcpDiagnostic,
  ManagedMcpOAuthLogin,
  ManagedMcpOAuthStatus,
  ManagedRuntimeDiagnostic,
  ManagedModelCatalogValue,
  ManagedProviderCatalogValue,
  ManagedSearchProvider,
  ManagedSettingsSnapshot,
  ManagedTelemetryProfile,
  RepositoryConfigurationProposal,
  SaveGlobalDefaultsRequest,
  SaveSpaceConfigurationRequest,
  RespondInteractionRequest,
  SearchSpaceThreadsRequest,
  SpaceAttentionEvent,
  SpaceStatusEvent,
  SpaceSearchPage,
  SpaceSummary,
  Run,
  RunDetails,
  RunPage,
  SessionMap,
  SessionActivityPage,
  TerminalContext,
  TerminalEvent,
  TerminalKind,
  TerminalPlanContext,
  OpenTerminalResponse,
  TerminalSignal,
  ThreadDelegateInspection,
  ThreadLifecycle,
  ThreadLifecycleRequest,
  WatchEvent,
  WatchRunRequest,
  WorkspaceDirectory,
  WorkspaceFile,
  WorkspaceSummary,
} from "./types";

const FALLBACK_ERROR: CommandError = {
  code: "desktop_request_failed",
  message: "The desktop request failed. Retry after checking the connection.",
  retryable: true,
  outcomeUnknown: false,
  violations: [],
};

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

function normalizeViolations(value: unknown): CommandError["violations"] {
  if (!Array.isArray(value)) {
    return [];
  }

  return value.flatMap((entry) => {
    if (!isRecord(entry)) {
      return [];
    }
    const { field, description } = entry;
    return typeof field === "string" && typeof description === "string"
      ? [{ field, description }]
      : [];
  });
}

export function normalizeCommandError(value: unknown): CommandError {
  if (!isRecord(value)) {
    return FALLBACK_ERROR;
  }

  const { code, message, retryable, outcomeUnknown, violations } = value;
  if (
    typeof code !== "string" ||
    typeof message !== "string" ||
    typeof retryable !== "boolean" ||
    typeof outcomeUnknown !== "boolean"
  ) {
    return FALLBACK_ERROR;
  }

  return {
    code,
    message,
    retryable,
    outcomeUnknown,
    violations: normalizeViolations(violations),
  };
}

export class CommandFailure extends Error {
  readonly detail: CommandError;

  constructor(detail: CommandError) {
    super(detail.message);
    this.name = "CommandFailure";
    this.detail = detail;
  }
}

async function call<T>(
  command: string,
  args?: Record<string, unknown>,
): Promise<T> {
  try {
    return await invoke<T>(command, args);
  } catch (error: unknown) {
    throw new CommandFailure(normalizeCommandError(error));
  }
}

export function initializeDesktop() {
  const onStarting = new Channel<DesktopStatus>();
  const starting = new Promise<DesktopStatus>((resolve) => {
    onStarting.onmessage = resolve;
  });
  const completed = call<DesktopStatus>("initialize_desktop", { onStarting });
  // The final reply can arrive first, including when the sidecar is already running.
  return { initial: Promise.race([starting, completed]), completed };
}

export function desktopReleaseChannel(): Promise<DesktopReleaseChannel> {
  return call("desktop_release_channel");
}

export function desktopReleaseMetadata(): Promise<DesktopReleaseMetadata> {
  return call("desktop_release_metadata");
}

export function exportDiagnostics(): Promise<boolean> {
  return call("export_diagnostics");
}

export function checkDesktopUpdate(): Promise<DesktopUpdateCheck> {
  return call("check_desktop_update");
}

export function installDesktopUpdate(): Promise<boolean> {
  return call("install_desktop_update");
}

export function desktopStatus(): Promise<DesktopStatus> {
  return call("desktop_status");
}

/** Cached public status and saved bookmarks; does not read the enrollment vault. */
export function controlPlaneProfiles(): Promise<ControlPlaneProfiles> {
  return call("control_plane_profiles");
}

export function codexAuthStatus(): Promise<CodexAuthStatus> {
  return call("codex_auth_status");
}

export function codexAuthLogin(): Promise<CodexAuthStatus> {
  return call("codex_auth_login");
}

export function codexAuthLogout(): Promise<CodexAuthStatus> {
  return call("codex_auth_logout");
}

export function importCaBundle(): Promise<DesktopStatus | null> {
  return call("import_ca_bundle");
}

export function removeCaBundle(): Promise<DesktopStatus> {
  return call("remove_ca_bundle");
}

export function importClientIdentity(): Promise<DesktopStatus | null> {
  return call("import_client_identity");
}

export function removeClientIdentity(): Promise<DesktopStatus> {
  return call("remove_client_identity");
}

export function addExternalTarget(): Promise<DesktopStatus | null> {
  return call("add_external_target");
}

export function removeExternalTarget(targetId: string): Promise<DesktopStatus> {
  return call("remove_external_target", { targetId });
}

export function connectColossus(targetId?: string): Promise<ConnectionStatus> {
  return call("connect_colossus", { targetId: targetId ?? null });
}

export function connectionStatus(): Promise<ConnectionStatus> {
  return call("connection_status");
}

export function chooseWorkspace(): Promise<WorkspaceSummary | null> {
  return call("choose_workspace");
}

export function createSpace(): Promise<DesktopStatus | null> {
  return call("create_space");
}

export function listSpaces(): Promise<SpaceSummary[]> {
  return call("list_spaces");
}

export function selectSpace(spaceId: string): Promise<DesktopStatus> {
  return call("select_space", { spaceId });
}

export function renameSpace(
  spaceId: string,
  displayName: string,
): Promise<DesktopStatus> {
  return call("rename_space", { spaceId, displayName });
}

export function archiveSpace(spaceId: string): Promise<DesktopStatus> {
  return call("archive_space", { spaceId });
}

export function restoreSpace(spaceId: string): Promise<DesktopStatus> {
  return call("restore_space", { spaceId });
}

export function searchSpaceThreads(
  request: SearchSpaceThreadsRequest,
): Promise<SpaceSearchPage> {
  return call("search_space_threads", {
    request: {
      query: request.query,
      spaceId: request.spaceId ?? null,
      includeArchived: request.includeArchived ?? false,
      cursor: request.cursor ?? "",
      pageSize: request.pageSize ?? 50,
    },
  });
}

export function getManagedConfiguration(): Promise<ManagedSettingsSnapshot> {
  return call("get_managed_configuration");
}

export function syncManagedConfiguration(): Promise<ManagedSettingsSnapshot | null> {
  return call("sync_managed_configuration");
}

export function diagnoseManagedMcpServer(
  spaceId: string,
  server: string,
): Promise<ManagedMcpDiagnostic> {
  return call("diagnose_managed_mcp_server", {
    request: { spaceId, server },
  });
}

export function managedMcpOAuthStatus(
  spaceId: string,
  server: string,
): Promise<ManagedMcpOAuthStatus> {
  return call("managed_mcp_oauth_status", {
    request: { spaceId, server },
  });
}

export function beginManagedMcpOAuth(
  spaceId: string,
  server: string,
): Promise<ManagedMcpOAuthLogin> {
  return call("begin_managed_mcp_oauth", {
    request: { spaceId, server },
  });
}

export function completeManagedMcpOAuth(
  spaceId: string,
  server: string,
  callbackUrl: string,
): Promise<ManagedMcpOAuthStatus> {
  return call("complete_managed_mcp_oauth", {
    request: { spaceId, server, callbackUrl },
  });
}

export function logoutManagedMcpOAuth(
  spaceId: string,
  server: string,
): Promise<ManagedMcpOAuthStatus> {
  return call("logout_managed_mcp_oauth", {
    request: { spaceId, server },
  });
}

export function diagnoseManagedProvider(
  spaceId: string,
  profile: string,
): Promise<ManagedRuntimeDiagnostic> {
  return call("diagnose_managed_provider", {
    request: { spaceId, profile },
  });
}

export function diagnoseManagedModel(
  spaceId: string,
  profile: string,
): Promise<ManagedRuntimeDiagnostic> {
  return call("diagnose_managed_model", {
    request: { spaceId, profile },
  });
}

export function diagnoseManagedSearch(
  spaceId: string,
  role: "agent" | "research",
): Promise<ManagedRuntimeDiagnostic> {
  return call("diagnose_managed_search", {
    request: { spaceId, role },
  });
}

export function diagnoseManagedTelemetry(
  spaceId: string,
  profile: string,
): Promise<ManagedRuntimeDiagnostic> {
  return call("diagnose_managed_telemetry", {
    request: { spaceId, profile },
  });
}

export function getManagedExtensionInventory(
  spaceId: string,
): Promise<ManagedExtensionInventory> {
  return call("get_managed_extension_inventory", { request: { spaceId } });
}

export function inspectRepositoryConfiguration(
  spaceId: string,
): Promise<RepositoryConfigurationProposal> {
  return call("inspect_repository_configuration", { request: { spaceId } });
}

export function applyRepositoryConfiguration(request: {
  spaceId: string;
  expectedSha256: string;
  credentialMappings: Record<string, string>;
  conflictDecisions: Record<
    string,
    {
      action: "rename" | "replace" | "skip";
      renamedSourceId: string | null;
    }
  >;
}): Promise<void> {
  return call("apply_repository_configuration", { request });
}

export function saveGlobalDefaults(
  request: SaveGlobalDefaultsRequest,
): Promise<ManagedSettingsSnapshot> {
  return call("save_global_defaults", { request });
}

export function upsertGlobalMcpServer(request: {
  expectedRevision: number;
  resourceId: string | null;
  label: string;
  server: ManagedMcpServer;
}): Promise<ManagedSettingsSnapshot> {
  return call("upsert_global_mcp_server", { request });
}

export interface DeleteGlobalMcpServerRequest {
  expectedRevision: number;
  resourceId: string;
}

export function deleteGlobalMcpServer(
  request: DeleteGlobalMcpServerRequest,
): Promise<ManagedSettingsSnapshot> {
  return call("delete_global_mcp_server", { request });
}

export function upsertGlobalProvider(request: {
  expectedRevision: number;
  resourceId: string | null;
  label: string;
  provider: ManagedProviderCatalogValue;
  presentation?: import("./types").ProviderPresentation;
}): Promise<ManagedSettingsSnapshot> {
  return call("upsert_global_provider", { request });
}

export interface DeleteGlobalCatalogEntryRequest {
  expectedRevision: number;
  resourceId: string;
}

export function deleteGlobalProvider(
  request: DeleteGlobalCatalogEntryRequest,
): Promise<ManagedSettingsSnapshot> {
  return call("delete_global_provider", { request });
}

export function deleteGlobalModel(
  request: DeleteGlobalCatalogEntryRequest,
): Promise<ManagedSettingsSnapshot> {
  return call("delete_global_model", { request });
}

export function upsertGlobalModel(request: {
  expectedRevision: number;
  resourceId: string | null;
  label: string;
  model: ManagedModelCatalogValue;
}): Promise<ManagedSettingsSnapshot> {
  return call("upsert_global_model", { request });
}

export function upsertGlobalSearchProvider(request: {
  expectedRevision: number;
  resourceId: string | null;
  label: string;
  search: ManagedSearchProvider;
}): Promise<ManagedSettingsSnapshot> {
  return call("upsert_global_search_provider", { request });
}

export function upsertGlobalTelemetryProfile(request: {
  expectedRevision: number;
  resourceId: string | null;
  label: string;
  telemetry: ManagedTelemetryProfile;
}): Promise<ManagedSettingsSnapshot> {
  return call("upsert_global_telemetry_profile", { request });
}

export function saveSpaceConfiguration(
  request: SaveSpaceConfigurationRequest,
): Promise<ManagedSettingsSnapshot> {
  return call("save_space_configuration", { request });
}

export function applySpaceConfiguration(
  spaceId: string,
): Promise<ManagedSettingsSnapshot> {
  return call("apply_space_configuration", { spaceId });
}

export function createManagedCredential(request: {
  expectedRevision: number;
  label: string;
  kind: ManagedCredentialKind;
  providerOrigin?: { kind: import("./types").ProviderKind; baseUrl: string };
}): Promise<ManagedSettingsSnapshot> {
  return call("create_managed_credential", {
    request,
    appearance: readNativeDialogAppearance(),
  });
}

export function rotateManagedCredential(request: {
  expectedRevision: number;
  credentialId: string;
}): Promise<ManagedSettingsSnapshot> {
  return call("rotate_managed_credential", {
    request,
    appearance: readNativeDialogAppearance(),
  });
}

export function deleteManagedCredential(request: {
  expectedRevision: number;
  credentialId: string;
}): Promise<ManagedSettingsSnapshot> {
  return call("delete_managed_credential", { request });
}

export function reenterManagedCredential(request: {
  expectedRevision: number;
  credentialId: string;
}): Promise<ManagedSettingsSnapshot> {
  return call("reenter_managed_credential", {
    request,
    appearance: readNativeDialogAppearance(),
  });
}

export function onSpaceStatusChanged(
  handler: (space: SpaceStatusEvent) => void,
): Promise<UnlistenFn> {
  return listen<SpaceStatusEvent>("space-status-changed", (event) =>
    handler(event.payload),
  );
}

export function onSpaceAttention(
  handler: (attention: SpaceAttentionEvent) => void,
): Promise<UnlistenFn> {
  return listen<SpaceAttentionEvent>("space-attention", (event) =>
    handler(event.payload),
  );
}

export interface StatusBarPin {
  runId: string;
  title: string;
}

export type StatusBarAction =
  { type: "new_work" } | { type: "open_run"; runId: string };

export type BackgroundNotificationKind =
  "needs_attention" | "work_completed" | "work_failed";

export function syncStatusBarPins(
  pins: readonly StatusBarPin[],
): Promise<void> {
  return call("sync_status_bar_pins", { pins });
}

export function onStatusBarAction(
  handler: (action: StatusBarAction) => void,
): Promise<UnlistenFn> {
  return listen<StatusBarAction>("status-bar-action", (event) =>
    handler(event.payload),
  );
}

export interface BackgroundNotificationContent {
  threadTitle: string;
  outputPreview: string;
}

export function notifyBackground(
  kind: BackgroundNotificationKind,
  runId: string,
  content: BackgroundNotificationContent,
): Promise<boolean> {
  return call("notify_background", { kind, runId, content });
}

export function listWorkspaceDirectory(
  workspaceId: string,
  path = "",
): Promise<WorkspaceDirectory> {
  return call("list_workspace_directory", {
    request: { workspaceId, path },
  });
}

export function readWorkspaceFile(
  workspaceId: string,
  path: string,
): Promise<WorkspaceFile> {
  return call("read_workspace_file", {
    request: { workspaceId, path },
  });
}

export function configureManagedRuntime(
  request: ConfigureManagedRuntimeRequest,
): Promise<DesktopStatus> {
  return call("configure_managed_runtime", {
    request,
    appearance: readNativeDialogAppearance(),
  });
}

export function applyManagedModelConfiguration(
  request: ApplyManagedModelConfigurationRequest,
): Promise<DesktopStatus> {
  return call("apply_managed_model_configuration", {
    request,
    appearance: readNativeDialogAppearance(),
  });
}

export function restartManagedRuntime(): Promise<DesktopStatus> {
  return call("restart_managed_runtime");
}

export function getThreadDelegate(
  parentRunId: string,
  jobId: string,
): Promise<ThreadDelegateInspection> {
  return call("get_thread_delegate", { parentRunId, jobId });
}

export function getSessionMap(
  sourceRunId: string,
  discoveryProof?: string,
): Promise<SessionMap> {
  return call("get_session_map", {
    sourceRunId,
    ...(discoveryProof ? { discoveryProof } : {}),
  });
}

export function setApprovalMode(
  approvalMode: ApprovalMode,
): Promise<DesktopStatus> {
  return call("set_approval_mode", { approvalMode });
}

export function runManagedSelfTest(): Promise<void> {
  return call("run_managed_self_test");
}

export function selectTarget(targetId: string): Promise<DesktopStatus> {
  return call("select_target", { targetId });
}

export function setTerminalEnabled(enabled: boolean): Promise<DesktopStatus> {
  return call("set_terminal_enabled", { enabled });
}

export function showTerminalWindow(
  kind: TerminalKind,
  planContext?: TerminalPlanContext,
): Promise<void> {
  return call("show_terminal_window", {
    request:
      planContext === undefined
        ? { kind }
        : {
            kind,
            sessionId: planContext.sessionId,
            planId: planContext.planId,
          },
  });
}

export function terminalContext(): Promise<TerminalContext> {
  return call("terminal_context");
}

export function createRun(
  targetId: string,
  request: CreateRunRequest,
): Promise<Run> {
  return call("create_run", { targetId, request });
}

export function chooseRunAttachment(
  targetId: string,
): Promise<ArtifactReference | null> {
  return call("choose_run_attachment", { targetId });
}

export function readArtifactContent(
  targetId: string,
  artifactId: string,
): Promise<ArtifactContent> {
  return call("read_artifact_content", { targetId, artifactId });
}

export function readImageArtifact(
  targetId: string,
  artifactId: string,
  thumbnail: boolean,
): Promise<string> {
  return call("read_image_artifact", { targetId, artifactId, thumbnail });
}

export function getRun(
  targetId: string,
  request: GetRunRequest,
): Promise<RunDetails> {
  return call("get_run", { targetId, request });
}

export function listRuns(
  targetId: string,
  request: ListRunsRequest,
): Promise<RunPage> {
  return call("list_runs", { targetId, request });
}

export function listThreads(
  targetId: string,
  request: Omit<ListRunsRequest, "sessionId">,
): Promise<RunPage> {
  return call("list_threads", { targetId, request });
}

export function getActivityStatistics(
  targetId: string,
  request: ActivityStatisticsRequest,
): Promise<ActivityStatistics> {
  return call("get_activity_statistics", { targetId, request });
}

export function listSessionActivity(
  targetId: string,
  request: ListSessionActivityRequest,
): Promise<SessionActivityPage> {
  return call("list_session_activity", { targetId, request });
}

export function listAsides(
  targetId: string,
  parentSessionId: string,
): Promise<Aside[]> {
  return call("list_asides", {
    targetId,
    request: { parentSessionId },
  });
}

// Large channel messages may still be in transit when the native command
// returns. Bound only that final delivery window, never a live run.
const WATCH_DELIVERY_TIMEOUT_MS = 10_000;

export async function watchRun(
  targetId: string,
  request: WatchRunRequest,
  handleEvent: (event: WatchEvent) => void,
): Promise<void> {
  const onEvent = new Channel<WatchEvent>();
  const delivered = new Promise<void>((resolve) => {
    onEvent.onmessage = (event) => {
      handleEvent(event);
      if (event.type === "complete" || event.type === "error") resolve();
    };
  });
  let timer: ReturnType<typeof setTimeout> | undefined;
  try {
    await call<void>("watch_run", { targetId, request, onEvent });
    await Promise.race([
      delivered,
      new Promise<never>((_, reject) => {
        timer = setTimeout(
          () =>
            reject(
              new CommandFailure({
                ...FALLBACK_ERROR,
                code: "watch_delivery_timeout",
                message:
                  "The run stream ended before all updates arrived. Resume to fetch the remaining updates.",
              }),
            ),
          WATCH_DELIVERY_TIMEOUT_MS,
        );
      }),
    ]);
  } finally {
    clearTimeout(timer);
    onEvent.onmessage = () => {};
  }
}

export function cancelRun(
  targetId: string,
  request: CancelRunRequest,
): Promise<Run> {
  return call("cancel_run", { targetId, request });
}

export function archiveThread(
  targetId: string,
  request: ThreadLifecycleRequest,
): Promise<ThreadLifecycle> {
  return call("archive_thread", { targetId, request });
}

export function restoreThread(
  targetId: string,
  request: ThreadLifecycleRequest,
): Promise<ThreadLifecycle> {
  return call("restore_thread", { targetId, request });
}

export function respondInteraction(
  targetId: string,
  request: RespondInteractionRequest,
): Promise<Interaction> {
  return call("respond_interaction", { targetId, request });
}

export async function openTerminal(
  workspaceId: string,
  contextGeneration: number,
  kind: TerminalKind,
  rows: number,
  cols: number,
  handleEvent: (event: TerminalEvent) => void,
): Promise<string> {
  const onEvent = new Channel<TerminalEvent>();
  onEvent.onmessage = handleEvent;
  const response = await call<OpenTerminalResponse>("open_terminal", {
    request: { workspaceId, contextGeneration, kind, rows, cols },
    onEvent,
  });
  return response.sessionId;
}

export function writeTerminal(
  sessionId: string,
  dataBase64: string,
): Promise<void> {
  return call("write_terminal", {
    request: { sessionId, dataBase64 },
  });
}

export function resizeTerminal(
  sessionId: string,
  rows: number,
  cols: number,
): Promise<void> {
  return call("resize_terminal", { request: { sessionId, rows, cols } });
}

export function signalTerminal(
  sessionId: string,
  signal: TerminalSignal,
): Promise<void> {
  return call("signal_terminal", { request: { sessionId, signal } });
}

export function closeTerminal(sessionId: string): Promise<void> {
  return call("close_terminal", { request: { sessionId } });
}

export function listShellSessions(
  targetId: string,
  after: string | null,
): Promise<import("./shellSessions").ShellPage> {
  return call("list_shell_sessions", { targetId, after });
}
export function readShellSession(
  targetId: string,
  sessionId: string,
  afterSequence: number,
): Promise<import("./shellSessions").ShellSnapshot> {
  return call("read_shell_session", { targetId, sessionId, afterSequence });
}
export function stopShellSession(
  targetId: string,
  sessionId: string,
): Promise<import("./shellSessions").ShellSnapshot> {
  return call("stop_shell_session", { targetId, sessionId });
}

export function listWorkflowRuns(
  targetId: string,
  selectionEpoch: number,
  workflowId: string,
  after: string | null,
): Promise<WorkflowPage<WorkflowRun>> {
  return call("list_workflow_runs", {
    targetId,
    selectionEpoch,
    workflowId,
    after,
  });
}
export function startWorkflowRun(
  targetId: string,
  selectionEpoch: number,
  request: StartWorkflowRunRequest,
): Promise<WorkflowRun> {
  return call("start_workflow_run", { targetId, selectionEpoch, request });
}

export function listAgentParticipants(
  targetId: string,
  rootRunId: string,
): Promise<import("@colossus/ui/agent-inbox").InboxParticipant[]> {
  return call("list_agent_participants", { targetId, rootRunId });
}
export function listAgentMessages(
  targetId: string,
  participantId: string,
  afterSequence: number,
): Promise<import("@colossus/ui/agent-inbox").InboxPage> {
  return call("list_agent_messages", {
    targetId,
    participantId,
    afterSequence,
  });
}
