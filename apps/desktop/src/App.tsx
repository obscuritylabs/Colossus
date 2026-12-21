import { listAgentParticipants, listAgentMessages } from "./api";
import {
  lazy,
  Suspense,
  useCallback,
  useDeferredValue,
  useEffect,
  useLayoutEffect,
  useMemo,
  useReducer,
  useRef,
  useState,
  useSyncExternalStore,
} from "react";
import type { CSSProperties, FormEvent, ReactNode } from "react";
import { DesktopStartup } from "./components/DesktopStartup";
import { refreshConversation } from "./conversation-refresh";
import { optionalNativeListeners } from "./native-listeners";
import { HistoryPager } from "./history-pager";
import {
  historyOperationProof,
  historyDiscoveryRequest,
} from "./history-discovery";
import {
  MAX_TRANSCRIPT_COPY_BYTES,
  copyPreparedTranscript,
} from "./transcript-export";
import { syncSavedSettings } from "./managed-settings-updates";
import { terminalRequestForScope } from "./components/tools/TerminalDock";

import {
  CommandFailure,
  addExternalTarget,
  alwaysOnStatus,
  applyManagedModelConfiguration,
  archiveThread,
  cancelRun,
  checkDesktopUpdate,
  chooseRunAttachment,
  chooseWorkspace,
  codexAuthLogin,
  codexAuthLogout,
  configureManagedRuntime,
  connectColossus,
  createSpace,
  createRun,
  desktopReleaseMetadata,
  desktopStatus,
  exportDiagnostics,
  exportConversation,
  cancelConversationExport,
  getActivityStatistics,
  getRun,
  getSessionMap,
  getThreadDelegate,
  importCaBundle,
  importClientIdentity,
  installDesktopUpdate,
  initializeDesktop,
  listAsides,
  listSessionActivity,
  listWorkspaceDirectory,
  searchWorkspaceFiles,
  getWorkspaceGitDiff,
  listRuns,
  listThreads,
  notifyBackground,
  onSpaceAttention,
  onStatusBarAction,
  onSpaceStatusChanged,
  readArtifactContent,
  readImageArtifact,
  readWorkspaceFile,
  renameSpace,
  restartManagedRuntime,
  restoreThread,
  restoreSpace,
  removeCaBundle,
  removeClientIdentity,
  removeExternalTarget,
  respondInteraction,
  resolvePluginSelection,
  runManagedSelfTest,
  searchSpaceThreads,
  selectSpace,
  selectTarget,
  setApprovalMode,
  setTerminalEnabled,
  syncStatusBarPins,
  archiveSpace,
  watchRun,
} from "./api";
import type { StatusBarAction } from "./api";
import type { ScheduleRunAttempt } from "./workflows";
import type { AgentParticipant } from "./components/AgentFlow";
import type {
  ArtifactPreviewLine,
  ArtifactViewItem,
} from "./components/ArtifactWorkspace";
import {
  ExecutionBoundaryBanner,
  executionBoundaryBannerVisible,
} from "./components/ExecutionBoundaryBanner";
import { pluginSelectionKey } from "./plugins";
import { usePluginSkills } from "./use-plugin-skills";
import type { AsideDraft } from "./components/AsidePanel";
import { ReleaseChannelBanner } from "./components/ReleaseChannelBanner";
import type { WorkspaceSurface } from "./components/ProductRail";
import { DraftComposer } from "./components/WorkComposer";
import { useDictation } from "./use-dictation";
import { invoke } from "@tauri-apps/api/core";
import { useNextPrompt } from "@colossus/ui/conversation";
import type { NextPromptPrediction } from "@colossus/ui/conversation";
import {
  effectiveToolInterfaceProfile,
  canUseToolInterface,
  type ToolInterface,
} from "@colossus/ui/lib/tool-interface";
import "@colossus/ui/styles/next-prompt.css";
import { useDesktopPreferences } from "./DesktopPreferencesProvider";
import { useAppshots } from "./useAppshots";
import { AppshotPreview } from "./components/AppshotPreview";
import { syncPetStatus } from "./desktop-extras";
import {
  composerDraft,
  createComposerDraftStore,
  editComposerDraft,
  expandComposerDraft,
  pasteIntoComposerDraft,
} from "./composer-paste";
import { WorkSidebar } from "./components/WorkSidebar";
import {
  canForkThread,
  createThreadForkDraft,
  defaultForkTitle,
  readThreadForkDrafts,
  storeThreadForkDrafts,
  threadForkBranch,
  threadForkDraftRun,
} from "./thread-fork";
import type { ThreadForkDraft } from "./thread-fork";
import { ToastRegion, useToastQueue } from "./components/ToastRegion";
import type {
  SpaceActionFeedback,
  SpaceSearchScope,
  SpaceStartup,
} from "./components/WorkSidebar";
import { WorkSurface } from "./components/WorkSurface";
import { AlwaysOnControl } from "./components/AlwaysOnControl";
import { useAlwaysOnInventory } from "./use-always-on-inventory";
import {
  sessionComposerVisible,
  type SessionWorkspaceView,
} from "./components/SessionWorkspace";
import type { WorkspaceFileOpenRequest } from "./components/WorkspaceFiles";
import { WorkspaceFiles } from "./components/WorkspaceFiles";
import { queueGitRead } from "./components/git/readQueue";
import {
  managedOnboardingRequired,
  managedSetupLaunchFailure,
} from "./onboarding";
import { useAppearance } from "./theme/AppearanceProvider";
import {
  parseDesktopSlashCommand,
  type DesktopSlashAction,
} from "./slash-commands";
import {
  enqueueMessage,
  messagesForThread,
  nextPendingMessage,
  removeQueuedMessage,
  updateQueuedMessage,
} from "./message-queue";
import {
  DEFAULT_GOAL_ITERATIONS,
  validGoalIterations,
} from "@colossus/ui/components/GoalControls";
import type { QueuePlacement, QueuedMessage } from "./message-queue";
import {
  REMOTE_PROVIDER_TIMEOUT_MS,
  automaticProviderTimeoutMs,
} from "./providerTimeout";
import { selectSessionParticipants } from "./participants";
import {
  agentRoleLabel,
  runModeLabel,
  safeDisplayLabel,
  selectReleasedArtifacts,
} from "./presenters";
import {
  MAX_CONVERSATION_RUNS,
  MAX_PROMPT_BYTES,
  MAX_TURNS,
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
  withBoundedEntry,
  withoutEntry,
} from "./state";
import type { IdempotentAttempt, RunView } from "./state";
import { compareTimestamps } from "./timestamps";
import {
  ProviderRetryRequests,
  selectedProviderRetryRun,
} from "./provider-retry";
import {
  clearStoredWorkSidebarWidth,
  readStoredWorkSidebarWidth,
  storeWorkSidebarWidth,
} from "./sidebar-width";
import { projectSpaceArchived, projectSpaceRestored } from "./space-lifecycle";
import {
  backgroundNotificationContent,
  backgroundRunNotifications,
  selectStatusBarPins,
} from "./status-bar";
import {
  pinnedThreadIdsForSpace,
  readStoredThreadPins,
  setThreadPinned,
  storeThreadPins,
} from "./thread-pins";
import {
  readStoredThreadNames,
  setThreadName,
  storeThreadNames,
  threadNameForWorkspace,
} from "./thread-names";
import {
  TargetRouteRegistry,
  selectedTargetRouteChanged,
  watchDurableRun,
} from "./target-routing";
import type { TargetRoute } from "./target-routing";
import type {
  ApplyManagedModelConfigurationRequest,
  Aside,
  ApprovalMode,
  ArtifactReference,
  CommandError,
  ConfigureManagedRuntimeRequest,
  ConnectionStatus,
  CreateRunRequest,
  DesktopReleaseMetadata,
  DesktopStatus,
  Interaction,
  InteractionAnswer,
  ResearchDepth,
  ResearchSourceKind,
  Run,
  RunDetails,
  RunMode,
  RunStatus,
  RunUpdate,
  SessionMap,
  SpaceSearchResult,
  TerminalKind,
  ThreadDelegateInspection,
} from "./types";
import {
  MAX_DRAFT_ATTACHMENTS,
  USE_CONFIGURED_MAX_TURNS,
  isTerminalStatus,
} from "./types";
import {
  canContinuePlanFromRun,
  selectSessionPlans,
} from "./session-resources";
import {
  listFixtureWorkspaceDirectory,
  readFixtureWorkspaceFile,
  searchFixtureWorkspaceFiles,
} from "./dev/workspace-files-fixture";

const OnboardingSurface = lazy(() =>
  import("./components/OnboardingSurface").then((module) => ({
    default: module.OnboardingSurface,
  })),
);

const OperationsSurface = lazy(() =>
  import("./components/OperationsSurface").then((module) => ({
    default: module.OperationsSurface,
  })),
);

const FIXTURE_QUERY = new URLSearchParams(window.location.search);

function fixtureImageSource() {
  if (FIXTURE_QUERY.get("codeImages") === "1") return "code";
  if (FIXTURE_QUERY.get("codeImages") === "text") return "code-text";
  if (FIXTURE_QUERY.get("computerScreenshot") === "1") return "computer";
  if (FIXTURE_QUERY.get("browserScreenshot") === "1") return "browser";
  return undefined;
}
const FIXTURE_SCENARIO = FIXTURE_QUERY.get("fixture");
const FIXTURE_MODE =
  import.meta.env.DEV &&
  (FIXTURE_SCENARIO === "provider-retry" ||
    FIXTURE_SCENARIO === "operations-studio" ||
    FIXTURE_SCENARIO === "command-approval" ||
    FIXTURE_SCENARIO === "activity-comparison" ||
    FIXTURE_SCENARIO === "transcript-order" ||
    FIXTURE_SCENARIO === "interaction-question" ||
    FIXTURE_SCENARIO === "thread-history" ||
    FIXTURE_SCENARIO === "plan-workflow");
const FIXTURE_TERMINAL_CONSENT_PENDING =
  FIXTURE_MODE && FIXTURE_QUERY.get("terminalConsentPending") === "1";
function readDesktopDiff(
  workspaceId: string,
  path: string,
  selection: import("./git").GitDiffSelection,
) {
  return queueGitRead(async () => {
    if (import.meta.env.DEV && FIXTURE_MODE)
      return (await import("./dev/file-diff-fixture")).readFixtureDiff(
        workspaceId,
        path,
        selection,
      );
    return getWorkspaceGitDiff(workspaceId, path, selection);
  });
}

const FIXTURE_ACTIVITY_LIVE =
  FIXTURE_MODE && FIXTURE_QUERY.get("activityLive") === "1";
const FIXTURE_SPACE_STARTUP =
  FIXTURE_MODE && FIXTURE_QUERY.get("spaceStartup") === "1";
const FIXTURE_CONNECTION_STARTUP =
  FIXTURE_MODE &&
  (FIXTURE_SPACE_STARTUP || FIXTURE_QUERY.get("connecting") === "1");
const DEVELOPMENT_FIXTURES = import.meta.env.DEV
  ? await import("./dev/operations-studio-fixture")
  : null;
const HISTORY_FIXTURE =
  import.meta.env.DEV && FIXTURE_SCENARIO === "thread-history"
    ? await import("./dev/thread-history-fixture")
    : null;

function developmentFixtures() {
  if (DEVELOPMENT_FIXTURES === null) {
    throw new Error("Development fixtures are unavailable in production.");
  }
  return DEVELOPMENT_FIXTURES;
}

const INITIAL_CONNECTION: ConnectionStatus = FIXTURE_MODE
  ? {
      state: "connected",
      message:
        "Development showcase connected to a deterministic local fixture.",
      targetId: "fixture-managed-local",
    }
  : {
      state: "disconnected",
      message: "Connecting to the local Colossus agent…",
      targetId: null,
    };

const INITIAL_DESKTOP: DesktopStatus = {
  releaseChannel: "development",
  connection: INITIAL_CONNECTION,
  targets: FIXTURE_MODE
    ? [
        {
          targetId: "fixture-managed-local",
          kind: "managed_local",
          label: "Managed Local",
          state: "ready",
          message: "Fixture runtime ready.",
          selected: true,
          terminalAvailable: true,
          workspace: {
            workspaceId: "fixture-workspace",
            displayName: "Colossus",
            displayPath: "~/tools/Colossus",
          },
          failureCode: null,
        },
      ]
    : [],
  selectedTargetId: FIXTURE_MODE ? "fixture-managed-local" : null,
  spaces: FIXTURE_MODE
    ? [
        {
          spaceId: "fixture-managed-local",
          targetId: "fixture-managed-local",
          displayName: "Colossus",
          displayPath: "~/tools/Colossus",
          archived: false,
          lastOpenedAtMs: Date.now(),
          lastActivityAt: null,
          state: "ready",
          message: "Fixture runtime ready.",
          selected: true,
          attentionCount: 1,
          providerConfigured: true,
        },
        {
          spaceId: "fixture-research",
          targetId: "fixture-research",
          displayName: "Research Lab",
          displayPath: "~/tools/research-lab",
          archived: false,
          lastOpenedAtMs: Date.now() - 1,
          lastActivityAt: "2026-07-20T14:20:00Z",
          state: "sleeping",
          message: "Starts when selected.",
          selected: false,
          attentionCount: 2,
          providerConfigured: true,
        },
        {
          spaceId: "fixture-proposal",
          targetId: "fixture-proposal",
          displayName: "Proposal Studio",
          displayPath: "~/tools/proposal-studio",
          archived: false,
          lastOpenedAtMs: Date.now() - 2,
          lastActivityAt: "2026-07-20T14:10:00Z",
          state: "sleeping",
          message: "Background work needs attention.",
          selected: false,
          attentionCount: 3,
          providerConfigured: true,
        },
        {
          spaceId: "fixture-personal",
          targetId: "fixture-personal",
          displayName: "Personal",
          displayPath: "~/personal",
          archived: false,
          lastOpenedAtMs: Date.now() - 3,
          lastActivityAt: null,
          state: "sleeping",
          message: "Starts when selected.",
          selected: false,
          attentionCount: 0,
          providerConfigured: true,
        },
      ]
    : [],
  selectedSpaceId: FIXTURE_MODE ? "fixture-managed-local" : null,
  managedState: FIXTURE_MODE ? "ready" : "starting",
  workspace: FIXTURE_MODE
    ? {
        workspaceId: "fixture-workspace",
        displayName: "Colossus",
        displayPath: "~/tools/Colossus",
      }
    : null,
  provider: FIXTURE_MODE
    ? {
        configured: true,
        kind: "openai_compatible",
        model: "fixture",
      }
    : { configured: false, kind: null, model: "" },
  codexAuth: {
    state: FIXTURE_MODE ? "signed_in" : "signed_out",
    message: FIXTURE_MODE
      ? "Fixture ChatGPT account connected."
      : "Sign in with ChatGPT to use the Codex subscription provider.",
  },
  managedModelConfiguration: {
    providers: FIXTURE_MODE
      ? [
          {
            profile: "primary-provider",
            providerKind: "openai_compatible",
            baseUrl: "https://openrouter.ai/api/v1",
            hasCredential: false,
            timeoutMs: null,
            effectiveTimeoutMs: REMOTE_PROVIDER_TIMEOUT_MS,
          },
        ]
      : [],
    models: FIXTURE_MODE
      ? [
          {
            profile: "primary",
            providerProfile: "primary-provider",
            model: "fixture",
            contextWindowTokens: 128_000,
            maxOutputTokens: 16_000,
            reasoningEffort: null,
            capabilities: {
              toolCalls: "on",
              streaming: "on",
              imageInputs: "off",
            },
          },
        ]
      : [],
    roles: FIXTURE_MODE ? { primary: "primary" } : {},
  },
  accessProfile: FIXTURE_MODE ? "allow_all" : "minimal",
  executionBoundary: FIXTURE_MODE ? "full_access" : "offline_isolated",
  approvalMode: "ask",
  terminalEnabled: FIXTURE_MODE && !FIXTURE_TERMINAL_CONSENT_PENDING,
  terminalConsentPending: FIXTURE_TERMINAL_CONSENT_PENDING,
  additionalCaBundle: {
    configured: false,
    certificateCount: 0,
    fingerprintsSha256: [],
  },
  clientIdentity: { configured: false, leafFingerprintSha256: null },
  capabilities: {
    research: true,
    goal: FIXTURE_MODE,
    delegation: false,
    plugins: false,
    pluginSkillSelection: FIXTURE_MODE,
    tui: FIXTURE_MODE,
    shellTerminal: FIXTURE_MODE,
    files: FIXTURE_MODE,
    artifacts: FIXTURE_MODE,
    planContinuation: FIXTURE_MODE,
    modelSelection: FIXTURE_MODE,
    codeMode: FIXTURE_MODE && FIXTURE_QUERY.has("codeMode"),
    sessionActivity: FIXTURE_MODE,
    sessionActivityStatistics:
      FIXTURE_MODE && FIXTURE_QUERY.get("activityStatistics") === "1",
    workspaceActivityStatistics:
      FIXTURE_MODE && FIXTURE_QUERY.get("activityStatistics") === "1",
    conversationExport:
      FIXTURE_MODE && FIXTURE_QUERY.get("exportUnsupported") !== "1",
    agentInboxes: FIXTURE_MODE && FIXTURE_QUERY.get("inboxUnavailable") !== "1",
    updateAvailable: false,
    agentWorkflows: false,
    attachments:
      FIXTURE_MODE && FIXTURE_QUERY.get("fixtureAttachments") === "1",
  },
  toolInterfaceProfiles:
    FIXTURE_MODE &&
    FIXTURE_QUERY.has("codeMode") &&
    FIXTURE_QUERY.get("codeMode") !== "missing-profiles"
      ? [
          {
            role: "primary",
            defaultInterface:
              FIXTURE_QUERY.get("codeMode") === "restricted"
                ? "hybrid"
                : FIXTURE_QUERY.get("codeMode") === "workspace-default"
                  ? "workspace_only"
                  : "direct",
            allowedInterfaces:
              FIXTURE_QUERY.get("codeMode") === "restricted"
                ? ["direct", "hybrid"]
                : ["direct", "hybrid", "code_only", "workspace_only"],
          },
        ]
      : [],
};

const INITIAL_RELEASE_METADATA: DesktopReleaseMetadata = {
  platform: "unsupported",
  architecture: "unknown",
  channel: INITIAL_DESKTOP.releaseChannel,
  bundleIntegrity: "failed",
  codeSigning: "unsupported",
};

const FIXTURE_SPACE_THREAD_PREVIEWS: ReadonlyMap<
  string,
  readonly SpaceSearchResult[]
> = new Map([
  [
    "fixture-research",
    [
      {
        spaceId: "fixture-research",
        spaceName: "Research Lab",
        targetId: "fixture-research",
        runId: "fixture-research-source-review",
        sessionId: "fixture-research-source-review",
        title: "Review source provenance",
        mode: "research",
        status: "waiting",
        updatedAt: "2026-07-20T14:20:00Z",
        archived: false,
        threadArchived: false,
        attention: true,
      },
      {
        spaceId: "fixture-research",
        spaceName: "Research Lab",
        targetId: "fixture-research",
        runId: "fixture-research-search-backends",
        sessionId: "fixture-research-search-backends",
        title: "Compare search backends",
        mode: "research",
        status: "running",
        updatedAt: "2026-07-20T14:16:00Z",
        archived: false,
        threadArchived: false,
        attention: false,
      },
    ],
  ],
  [
    "fixture-proposal",
    [
      {
        spaceId: "fixture-proposal",
        spaceName: "Proposal Studio",
        targetId: "fixture-proposal",
        runId: "fixture-proposal-compliance",
        sessionId: "fixture-proposal-compliance",
        title: "Resolve compliance findings",
        mode: "execute",
        status: "waiting",
        updatedAt: "2026-07-20T14:10:00Z",
        archived: false,
        threadArchived: false,
        attention: true,
      },
      {
        spaceId: "fixture-proposal",
        spaceName: "Proposal Studio",
        targetId: "fixture-proposal",
        runId: "fixture-proposal-pricing",
        sessionId: "fixture-proposal-pricing",
        title: "Polish pricing narrative",
        mode: "execute",
        status: "completed",
        updatedAt: "2026-07-20T13:48:00Z",
        archived: false,
        threadArchived: false,
        attention: false,
      },
    ],
  ],
  [
    "fixture-personal",
    [
      {
        spaceId: "fixture-personal",
        spaceName: "Personal",
        targetId: "fixture-personal",
        runId: "fixture-personal-weekly-plan",
        sessionId: "fixture-personal-weekly-plan",
        title: "Draft weekly plan",
        mode: "plan",
        status: "completed",
        updatedAt: "2026-07-19T18:30:00Z",
        archived: false,
        threadArchived: false,
        attention: false,
      },
    ],
  ],
]);

const FALLBACK_ACTION_ERROR: CommandError = {
  code: "desktop_request_failed",
  message:
    "The request could not be completed. Check the connection and retry.",
  retryable: true,
  outcomeUnknown: false,
  violations: [],
};

const DEMO_PARTICIPANTS: readonly AgentParticipant[] = [
  {
    id: "atlas",
    name: "Atlas",
    role: "Lead",
    state: "coordinating",
    icon: "lead",
    kind: "primary",
  },
  {
    id: "builder",
    name: "Builder",
    role: "Engineer",
    state: "working",
    icon: "builder",
    kind: "delegate",
    parentRunId: "fixture-run-desktop-release",
    childSessionId: "fixture-session-builder",
    childRunId: "fixture-run-builder",
    parentRunIndex: 1,
    parentRunTitle: "Harden desktop agent bootstrap",
    modelRole: "builder",
    task: "Implement the approved desktop changes.",
  },
  {
    id: "sentinel",
    name: "Sentinel",
    role: "Security",
    state: "reviewing",
    icon: "security",
    kind: "delegate",
    parentRunId: "fixture-run-desktop-release",
    childSessionId: "fixture-session-sentinel",
    childRunId: "fixture-run-sentinel",
    parentRunIndex: 1,
    parentRunTitle: "Harden desktop agent bootstrap",
    modelRole: "security_reviewer",
    task: "Conduct a read-only security review of process and session boundaries.",
  },
  {
    id: "scribe",
    name: "Scribe",
    role: "Writer",
    state: "waiting",
    icon: "writer",
    kind: "delegate",
    parentRunId: "fixture-run-desktop-release",
    childSessionId: "fixture-session-scribe",
    childRunId: "fixture-run-scribe",
    parentRunIndex: 1,
    parentRunTitle: "Harden desktop agent bootstrap",
    modelRole: "writer",
    task: "Summarize the released implementation and review findings.",
  },
];

function buildDelegateFixture(
  participant: AgentParticipant,
  parent: Run,
): { details: RunDetails; updates: readonly RunUpdate[] } {
  const runId = participant.childRunId ?? `fixture-run-${participant.id}`;
  const sessionId =
    participant.childSessionId ?? `fixture-session-${participant.id}`;
  const startedAt = "2026-07-20T14:35:10Z";
  const finishedAt = "2026-07-20T14:35:24Z";
  const output =
    "No cross-workspace control path was found. Session ownership remains bound to the selected Workspace, and the reviewed process boundary does not expose another Workspace's run authority.";
  const run: Run = {
    ...parent,
    runId,
    sessionId,
    title: participant.task ?? participant.role,
    role: participant.modelRole ?? "subagent_default",
    status: "completed",
    createdAt: startedAt,
    updatedAt: finishedAt,
    startedAt,
    finishedAt,
    lastSequence: 8,
    pendingInteractionCount: 0,
    terminal: {
      type: "result",
      result: {
        output,
        profile: "desktop",
        modelProfile: "delegated",
        providerProfile: "fixture-provider",
        model: "openrouter/auto",
        elapsedSeconds: 14,
      },
    },
    etag: `fixture-etag-${runId}`,
    archived: false,
  };
  const activities: Array<{
    sequence: number;
    createdAt: string;
    callId: string;
    toolName: string;
    state: "started" | "completed";
    input?: string;
    preview?: string;
  }> = [
    {
      sequence: 1,
      createdAt: "2026-07-20T14:35:11.000Z",
      callId: "delegate-policy",
      toolName: "filesystem.read",
      state: "started",
      input: '{"path":"docs/develop/security-architecture.md"}',
    },
    {
      sequence: 2,
      createdAt: "2026-07-20T14:35:12.100Z",
      callId: "delegate-policy",
      toolName: "filesystem.read",
      state: "completed",
      preview: "Released security-boundary documentation.",
    },
    {
      sequence: 3,
      createdAt: "2026-07-20T14:35:13.000Z",
      callId: "delegate-session",
      toolName: "repo.search",
      state: "started",
      input: '{"query":"selected Workspace session boundary"}',
    },
    {
      sequence: 4,
      createdAt: "2026-07-20T14:35:16.200Z",
      callId: "delegate-session",
      toolName: "repo.search",
      state: "completed",
      preview: "Matched selected-Workspace routing and ownership checks.",
    },
    {
      sequence: 5,
      createdAt: "2026-07-20T14:35:17.000Z",
      callId: "delegate-dependencies",
      toolName: "repo.file_summary",
      state: "started",
      input: '{"path":"apps/desktop/src-tauri/src/commands.rs"}',
    },
    {
      sequence: 6,
      createdAt: "2026-07-20T14:35:22.800Z",
      callId: "delegate-dependencies",
      toolName: "repo.file_summary",
      state: "completed",
      preview: "Renderer requests remain bound to the selected target.",
    },
  ];
  const updates: RunUpdate[] = activities.map((activity) => ({
    runId,
    sequence: activity.sequence,
    createdAt: activity.createdAt,
    update: {
      type: "tool_activity",
      activity: {
        callId: activity.callId,
        toolName: activity.toolName,
        state: activity.state,
        summary: `tool execution ${activity.state}`,
        ...(activity.input === undefined ? {} : { input: activity.input }),
        ...(activity.preview === undefined
          ? {}
          : { preview: activity.preview }),
      },
    },
  }));
  return { details: { run, pendingInteractions: [] }, updates };
}

const BOOTSTRAP_PREVIEW: readonly ArtifactPreviewLine[] = [
  { number: 74, kind: "context", text: "pub async fn connect_agent(" },
  { number: 75, kind: "context", text: "    config: &DesktopConfig," },
  { number: 76, kind: "context", text: ") -> Result<Client, DesktopError> {" },
  {
    number: 77,
    kind: "deletion",
    text: "    let credential = config.credential.clone();",
  },
  {
    number: 77,
    kind: "addition",
    text: "    let credential = native_keyring::load(",
  },
  { number: 78, kind: "addition", text: "        &config.credential_ref," },
  { number: 79, kind: "addition", text: "    )?;" },
  { number: 80, kind: "addition", text: "" },
  {
    number: 81,
    kind: "addition",
    text: "    let endpoint = config.validated_loopback_endpoint()?;",
  },
  {
    number: 82,
    kind: "addition",
    text: "    let channel = transport::connect(endpoint)",
  },
  { number: 83, kind: "addition", text: "        .await" },
  {
    number: 84,
    kind: "addition",
    text: "        .map_err(DesktopError::connect)?;",
  },
  { number: 85, kind: "context", text: "" },
  {
    number: 86,
    kind: "context",
    text: "    Client::authenticate(channel, credential)",
  },
  { number: 87, kind: "context", text: "        .await" },
  {
    number: 88,
    kind: "addition",
    text: "        .map_err(DesktopError::authenticate)",
  },
  { number: 89, kind: "context", text: "}" },
  { number: 90, kind: "context", text: "" },
  {
    number: 91,
    kind: "addition",
    text: "// Secrets never cross the native command boundary.",
  },
  {
    number: 92,
    kind: "addition",
    text: "// Connection failures remain typed and recoverable.",
  },
];

const TEST_PREVIEW: readonly ArtifactPreviewLine[] = [
  { number: 18, kind: "context", text: "#[tokio::test]" },
  {
    number: 19,
    kind: "addition",
    text: "async fn refuses_non_loopback_agent_endpoints() {",
  },
  {
    number: 20,
    kind: "addition",
    text: '    let error = connect_fixture("https://example.com").await.unwrap_err();',
  },
  {
    number: 21,
    kind: "addition",
    text: '    assert_eq!(error.code(), "desktop_endpoint_rejected");',
  },
  { number: 22, kind: "addition", text: "}" },
];

const NOTES_PREVIEW: readonly ArtifactPreviewLine[] = [
  { number: 1, kind: "context", text: "# Desktop bootstrap hardening" },
  { number: 2, kind: "context", text: "" },
  {
    number: 3,
    kind: "addition",
    text: "- Keep credentials in the native keyring adapter.",
  },
  {
    number: 4,
    kind: "addition",
    text: "- Reject non-loopback endpoints before client creation.",
  },
  {
    number: 5,
    kind: "addition",
    text: "- Return typed, recoverable setup failures to the renderer.",
  },
];

function commandError(error: unknown): CommandError {
  return error instanceof CommandFailure ? error.detail : FALLBACK_ACTION_ERROR;
}

function isCancelable(status: RunStatus): boolean {
  return status === "queued" || status === "running" || status === "waiting";
}

function previewFor(
  fileName: string,
): readonly ArtifactPreviewLine[] | undefined {
  if (!FIXTURE_MODE) {
    return undefined;
  }
  if (fileName === "bootstrap.rs") {
    return BOOTSTRAP_PREVIEW;
  }
  if (fileName === "bootstrap.spec.rs") {
    return TEST_PREVIEW;
  }
  if (fileName === "design-notes.md") {
    return NOTES_PREVIEW;
  }
  return undefined;
}

interface RoutedAttempt {
  targetId: string;
  attempt: IdempotentAttempt;
}

interface PlanRevisionTarget {
  sourceRunId: string;
  planId: string;
  revision: number;
}

interface RunSubmission {
  modelSelection?: import("./composer-model").ComposerModelSelection;
  toolInterface?: ToolInterface;
  prompt: string;
  executionPrompt?: string;
  pluginSkillIds?: readonly string[];
  attachments: readonly ArtifactReference[];
  role: string;
  mode: RunMode;
  goalMaxIterations?: number;
  researchDepth: ResearchDepth;
  researchSources: readonly ResearchSourceKind[];
  maxTurns: number;
  idempotencyKey: string;
  sessionId?: string;
  planRevision?: PlanRevisionTarget;
  branch?: CreateRunRequest["branch"];
  providerRetrySourceRunId?: string;
}

type RunSubmissionResult =
  | { type: "accepted"; run: Run }
  | { type: "failed"; error: CommandError }
  | { type: "stale"; dispatched: boolean };

export default function App() {
  const { showSecurityWarnings } = useAppearance();
  const [chat, dispatch] = useReducer(
    chatReducer,
    FIXTURE_MODE
      ? FIXTURE_SCENARIO === "thread-history"
        ? initialChatState
        : FIXTURE_SCENARIO === "provider-retry"
          ? developmentFixtures().buildProviderRetryFixture(
              FIXTURE_QUERY.get("retry"),
            )
          : FIXTURE_SCENARIO === "activity-comparison"
            ? FIXTURE_QUERY.get("imageViews") === "1"
              ? developmentFixtures().buildImageViewFixture(
                  fixtureImageSource(),
                )
              : developmentFixtures().buildActivityComparisonFixture()
            : FIXTURE_SCENARIO === "transcript-order"
              ? developmentFixtures().buildTranscriptOrderFixture(
                  FIXTURE_QUERY.get("reopened") === "1",
                )
              : FIXTURE_SCENARIO === "plan-workflow"
                ? developmentFixtures().buildPlanWorkflowFixture()
                : FIXTURE_QUERY.get("scheduleActivity") === "1"
                  ? developmentFixtures().buildWorkflowScheduleFixture()
                  : developmentFixtures().buildOperationsStudioFixture(
                      FIXTURE_SCENARIO === "interaction-question"
                        ? "user_prompt"
                        : "approval",
                      FIXTURE_SCENARIO === "command-approval",
                    )
      : initialChatState,
  );
  const chatRef = useRef(chat);
  const [asideChat, dispatchAside] = useReducer(chatReducer, initialChatState);
  const asideChatRef = useRef(asideChat);
  const [delegateChat, dispatchDelegate] = useReducer(
    chatReducer,
    initialChatState,
  );
  const [selectedDelegateId, setSelectedDelegateId] = useState<string | null>(
    null,
  );
  const [selectedDelegateRunId, setSelectedDelegateRunId] = useState<
    string | null
  >(null);
  const [delegateLoading, setDelegateLoading] = useState(false);
  const [delegateError, setDelegateError] = useState("");
  const [delegateInspection, setDelegateInspection] =
    useState<ThreadDelegateInspection | null>(null);
  const [sessionMap, setSessionMap] = useState<SessionMap | null>(() =>
    FIXTURE_MODE ? developmentFixtures().buildSessionMapFixture() : null,
  );
  const [sessionMapLoading, setSessionMapLoading] = useState(false);
  const [sessionMapError, setSessionMapError] = useState("");
  const sessionMapRequest = useRef<symbol | null>(null);
  const [activeSessionWorkspaceView, setActiveSessionWorkspaceView] =
    useState<SessionWorkspaceView>(
      FIXTURE_QUERY.get("view") === "activity" ? "activity" : "conversation",
    );
  const [asideHistory, setAsideHistory] = useState<readonly Aside[]>([]);
  const [asideBusy, setAsideBusy] = useState(false);
  const forkDraftFocus = useRef<string | null>(null);
  const [threadForkDrafts, setThreadForkDrafts] =
    useState(readThreadForkDrafts);
  const [forkPreviewViews, setForkPreviewViews] = useState<
    ReadonlyMap<string, readonly RunView[]>
  >(new Map());
  const [asideError, setAsideError] = useState<CommandError | null>(null);
  const [asideReadOnly, setAsideReadOnly] = useState(false);
  const appShellRef = useRef<HTMLDivElement>(null);
  const [initialWorkSidebarWidth] = useState(readStoredWorkSidebarWidth);
  const workSidebarWidthRef = useRef(initialWorkSidebarWidth);
  const [desktop, setDesktop] = useState<DesktopStatus>(INITIAL_DESKTOP);
  const activeForkDraft = threadForkDrafts.find(
    (draft) =>
      draft.id === chat.activeRunId &&
      draft.materializedSessionId === undefined &&
      draft.spaceId === desktop.selectedSpaceId,
  );
  const [conversationSkills, setConversationSkills] = useState<
    Record<string, readonly string[]>
  >({});
  const [browserConversation, setBrowserConversation] = useState<{
    targetId: string;
    sessionId: string;
  } | null>(null);
  const activeView =
    chat.activeRunId === null ? undefined : chat.views.get(chat.activeRunId);
  const activeRun = activeView?.run;
  const selectionSession =
    chat.activeRunId === null
      ? browserConversation?.targetId === desktop.selectedTargetId
        ? browserConversation.sessionId
        : undefined
      : activeRun?.sessionId;
  const selectionKey = pluginSelectionKey(
    desktop.selectedTargetId,
    selectionSession,
  );
  const pluginSelections = conversationSkills[selectionKey] ?? [];
  const [conversationModels, setConversationModels] = useState<
    Record<string, import("./composer-model").ComposerModelSelection>
  >({});
  const modelSelection = conversationModels[selectionKey] ?? {};
  const [toolInterfaceChoice, setToolInterfaceChoice] = useState<{
    key: string;
    role: string;
    value: ToolInterface;
  } | null>(null);
  const [storedThreadPins, setStoredThreadPins] = useState(() => {
    const fixtureSessionId = FIXTURE_MODE ? activeRun?.sessionId : undefined;
    const fixtureDefaults =
      desktop.selectedSpaceId !== null && fixtureSessionId !== undefined
        ? setThreadPinned([], desktop.selectedSpaceId, fixtureSessionId, true)
        : [];
    return readStoredThreadPins(fixtureDefaults);
  });
  const pinnedThreadSessionIds = useMemo(
    () =>
      new Set(
        pinnedThreadIdsForSpace(storedThreadPins, desktop.selectedSpaceId),
      ),
    [desktop.selectedSpaceId, storedThreadPins],
  );
  const [storedThreadNames, setStoredThreadNames] = useState(
    readStoredThreadNames,
  );
  const resolveThreadTitle = useCallback(
    (spaceId: string | null, sessionId: string, fallback: string) =>
      threadNameForWorkspace(storedThreadNames, spaceId, sessionId) ?? fallback,
    [storedThreadNames],
  );
  const statusBarPins = useMemo(
    () =>
      selectStatusBarPins(
        pinnedThreadIdsForSpace(storedThreadPins, desktop.selectedSpaceId),
        chat.recentRuns,
        (sessionId, fallback) =>
          resolveThreadTitle(desktop.selectedSpaceId, sessionId, fallback),
      ),
    [
      chat.recentRuns,
      desktop.selectedSpaceId,
      resolveThreadTitle,
      storedThreadPins,
    ],
  );
  const [releaseChannel, setReleaseChannel] = useState(
    INITIAL_DESKTOP.releaseChannel,
  );
  const [releaseMetadata, setReleaseMetadata] =
    useState<DesktopReleaseMetadata>(INITIAL_RELEASE_METADATA);
  const desktopRef = useRef(desktop);
  const [startup, setStartup] = useState<"loading" | "ready" | "failed">(
    FIXTURE_MODE ? "ready" : "loading",
  );
  const [startupAttempt, setStartupAttempt] = useState(0);
  const [showOnboarding, setShowOnboarding] = useState(false);
  const [surface, setSurface] = useState<WorkspaceSurface>("work");
  const [settingsStartTab, setSettingsStartTab] = useState<
    | "runtime"
    | "providers"
    | "models"
    | "plugins"
    | "terminal"
    | "dictation"
    | "cloud"
    | "control-plane"
  >("runtime");
  const [settingsSpaceId, setSettingsSpaceId] = useState<string | undefined>(
    undefined,
  );
  const [workNavigationOpen, setWorkNavigationOpen] = useState(false);
  const [workspaceFileOpenRequest, setWorkspaceFileOpenRequest] =
    useState<WorkspaceFileOpenRequest | null>(null);
  const workspaceFileOpenSequence = useRef(0);
  const fixtureActivityStartedAt = useRef<number | null>(null);
  const [spaceStartup, setSpaceStartup] = useState<SpaceStartup | null>(() =>
    FIXTURE_SPACE_STARTUP
      ? { spaceId: "fixture-research", displayName: "Research Lab" }
      : null,
  );
  const [workQuery, setWorkQuery] = useState("");
  const deferredWorkQuery = useDeferredValue(workQuery);
  const [searchScope, setSearchScope] = useState<SpaceSearchScope>("space");
  const [includeArchivedSearch, setIncludeArchivedSearch] = useState(false);
  const [spaceSearchResults, setSpaceSearchResults] = useState<
    readonly SpaceSearchResult[]
  >([]);
  const [spaceSearchCursor, setSpaceSearchCursor] = useState("");
  const [spaceSearchBusy, setSpaceSearchBusy] = useState(false);
  const [spaceSearchError, setSpaceSearchError] = useState("");
  const [spaceThreadPreviews, setSpaceThreadPreviews] = useState<
    ReadonlyMap<string, readonly SpaceSearchResult[]>
  >(new Map());
  const [spaceThreadPreviewBusyIds, setSpaceThreadPreviewBusyIds] = useState<
    ReadonlySet<string>
  >(new Set());
  const [spaceThreadPreviewErrors, setSpaceThreadPreviewErrors] = useState<
    ReadonlyMap<string, string>
  >(new Map());
  const spaceThreadPreviewRequests = useRef(new Set<string>());
  const connection = desktop.connection;
  const [connecting, setConnecting] = useState(
    !FIXTURE_MODE || FIXTURE_CONNECTION_STARTUP,
  );
  const [listError, setListError] = useState("");
  const [historyNotice, setHistoryNotice] = useState("");
  const [historyNeedsRefresh, setHistoryNeedsRefresh] = useState(false);
  const [runLoadError, setRunLoadError] = useState("");
  const [drafts] = useState(createComposerDraftStore);
  const draftKind = useSyncExternalStore(
    drafts.subscribe,
    drafts.kind,
    drafts.kind,
  );
  const dictation = useDictation(
    JSON.stringify([
      desktop.selectedSpaceId,
      desktop.selectedTargetId,
      surface,
      sessionComposerVisible(activeSessionWorkspaceView, activeView),
    ]),
    drafts.read,
    drafts.write,
  );
  const setPrompt = (value: string) => {
    if (!dictation?.controller.getSnapshot().sending)
      dictation?.controller.reset();
    drafts.write(composerDraft(value));
  };
  const completionSkills = usePluginSkills(
    desktop.selectedTargetId,
    desktop.capabilities.pluginSkillSelection === true,
    draftKind === "mention" || pluginSelections.length > 0,
  );
  const { nextPromptMode } = useDesktopPreferences();
  const [blankDraftEpoch, setBlankDraftEpoch] = useState(0);
  const [attachments, setAttachments] = useState<ArtifactReference[]>([]);
  const [attachmentBusy, setAttachmentBusy] = useState(false);
  const [artifactPreviews, setArtifactPreviews] = useState<
    ReadonlyMap<string, readonly ArtifactPreviewLine[]>
  >(new Map());
  const [artifactPreviewFailures, setArtifactPreviewFailures] = useState<
    ReadonlyMap<string, string>
  >(new Map());
  const [artifactPreviewsLoading, setArtifactPreviewsLoading] = useState<
    ReadonlySet<string>
  >(new Set());
  const [role, setRole] = useState("primary");
  const [mode, setMode] = useState<RunMode>("execute");
  const [goalMaxIterations, setGoalMaxIterations] = useState(
    DEFAULT_GOAL_ITERATIONS,
  );
  const [researchDepth, setResearchDepth] = useState<ResearchDepth>("standard");
  const [researchSources, setResearchSources] = useState<ResearchSourceKind[]>([
    "repo",
  ]);
  const [planRevision, setPlanRevision] = useState<PlanRevisionTarget | null>(
    null,
  );
  const toolInterfaceRole =
    mode === "research" && planRevision === null
      ? "research_worker"
      : role.trim();
  const toolInterfaceProfile = effectiveToolInterfaceProfile(
    desktop.toolInterfaceProfiles?.find(
      (profile) => profile.role === toolInterfaceRole,
    ),
    mode !== "research" && modelSelection.modelProfile
      ? desktop.modelToolCalls?.[modelSelection.modelProfile]
      : undefined,
    desktop.capabilities.codeMode === true,
    mode === "execute" && planRevision === null,
  );
  const toolInterface =
    toolInterfaceChoice?.key === selectionKey &&
    toolInterfaceChoice.role === toolInterfaceRole
      ? toolInterfaceChoice.value
      : undefined;
  const [maxTurns, setMaxTurns] = useState(USE_CONFIGURED_MAX_TURNS);
  const [submitting, setSubmitting] = useState(false);
  const [approvalModeChanging, setApprovalModeChanging] = useState(false);
  const [composerError, setComposerError] = useState<CommandError | null>(null);
  const { dismissToast, pushToast, toasts } = useToastQueue();
  const validationToast = useRef<number | null>(null);
  const dismissValidationToast = useCallback(() => {
    if (validationToast.current === null) return;
    dismissToast(validationToast.current);
    validationToast.current = null;
  }, [dismissToast]);
  useEffect(() => {
    if (!composerError?.outcomeUnknown) dismissValidationToast();
  }, [composerError?.outcomeUnknown, dismissValidationToast]);
  useEffect(() => {
    dismissValidationToast();
    setComposerError((current) =>
      current?.code === "invalid_tool_interface_selection" ? null : current,
    );
  }, [
    selectionKey,
    toolInterface,
    toolInterfaceRole,
    modelSelection.modelProfile,
    dismissValidationToast,
  ]);

  function reportToolInterfaceError(message: string) {
    dismissValidationToast();
    if (composerError?.outcomeUnknown) {
      validationToast.current = pushToast(message, "error");
      return;
    }
    setComposerError({
      ...FALLBACK_ACTION_ERROR,
      code: "invalid_tool_interface_selection",
      retryable: false,
      message,
    });
  }

  const [conversationFollowRequest, setConversationFollowRequest] = useState(0);
  const [queuedMessages, setQueuedMessages] = useState<
    readonly QueuedMessage[]
  >([]);
  const [actionError, setActionError] = useState<CommandError | null>(null);
  const [spaceActionFeedback, setSpaceActionFeedback] =
    useState<SpaceActionFeedback | null>(null);
  const [updateChecking, setUpdateChecking] = useState(false);
  const [updateMessage, setUpdateMessage] = useState("");
  const [cancelling, setCancelling] = useState(false);
  const [pausedQueues, setPausedQueues] = useState<ReadonlySet<string>>(
    new Set(),
  );
  const pausedQueuesRef = useRef<ReadonlySet<string>>(new Set());
  function setThreadQueuePaused(
    targetId: string,
    sessionId: string,
    paused: boolean,
  ) {
    const key = JSON.stringify([targetId, sessionId]);
    const next = new Set(
      [...pausedQueuesRef.current].filter((key) =>
        queuedMessagesRef.current.some(
          (message) =>
            JSON.stringify([message.targetId, message.sessionId]) === key,
        ),
      ),
    );
    if (paused) next.add(key);
    else next.delete(key);
    pausedQueuesRef.current = next;
    setPausedQueues(next);
  }
  const [threadLifecycleBusySessionId, setThreadLifecycleBusySessionId] =
    useState<string | null>(null);
  const openingThread = useRef<{ sessionId: string } | null>(null);
  const asideScope = useMemo(
    () => ({
      targetId: desktop.selectedTargetId,
      spaceId: desktop.selectedSpaceId,
      parent: selectionSession,
    }),
    [desktop.selectedTargetId, desktop.selectedSpaceId, selectionSession],
  );
  const currentAsideScope = useRef(asideScope);
  const watchedRuns = useRef(new Map<string, symbol>());
  const watchedAsides = useRef(new Map<string, symbol>());
  const delegateRequest = useRef<symbol | null>(null);
  const targetRoutes = useRef<TargetRouteRegistry | null>(null);
  if (targetRoutes.current === null) {
    targetRoutes.current = new TargetRouteRegistry();
    if (FIXTURE_MODE) {
      const route = targetRoutes.current.activate(
        "fixture-managed-local",
        "managed_local",
      );
      targetRoutes.current.bindRuns(chat.views.keys(), route);
      targetRoutes.current.bindRuns(
        chat.recentRuns.map((run) => run.runId),
        route,
      );
    }
  }
  const alwaysOnInventory = useAlwaysOnInventory(
    !FIXTURE_MODE &&
      startup === "ready" &&
      (surface === "always-on" ||
        (surface !== "settings" && desktop.selectedSpaceId !== null))
      ? JSON.stringify([
          targetRoutes.current.captureGeneration(),
          desktop.selectedTargetId,
          connection.state,
          desktop.spaces.map(({ spaceId, archived, state, displayName }) => [
            spaceId,
            archived,
            state,
            displayName,
          ]),
        ])
      : null,
  );
  const connectingRef = useRef(false);
  const submitInFlight = useRef(false);
  const queuedMessagesRef = useRef<readonly QueuedMessage[]>([]);
  const queueDeliveryRef = useRef<string | null>(null);
  const createAttempt = useRef<RoutedAttempt | null>(null);
  const providerRetryRequests = useRef(new ProviderRetryRequests());
  const scheduleRunAttempts = useRef(new Map<string, ScheduleRunAttempt>());
  const asideCreateAttempt = useRef<RoutedAttempt | null>(null);
  const cancelAttempts = useRef(new Map<string, IdempotentAttempt>());
  const responseAttempts = useRef(new Map<string, IdempotentAttempt>());
  const threadLifecycleAttempts = useRef(new Map<string, IdempotentAttempt>());
  const historyPager = useRef(new HistoryPager());
  const historyScope = useRef<TargetRoute | null>(null);
  const rebuildingHistory = useRef(false);
  const operationDiscoveryProof = useCallback(
    (targetId: string, runId: string) => {
      const scope = historyScope.current;
      const currentScope =
        scope?.targetId === targetId &&
        targetRoutes.current?.isCurrent(scope) === true;
      return historyOperationProof(
        runId,
        currentScope
          ? [
              ...chatRef.current.recentRuns,
              ...[...chatRef.current.views.values()].map((view) => view.run),
            ]
          : [],
      );
    },
    [],
  );
  const readDiscoveredRun = useCallback(
    (targetId: string, request: import("./types").GetRunRequest) => {
      const scope = historyScope.current;
      const currentScope =
        scope?.targetId === targetId &&
        targetRoutes.current?.isCurrent(scope) === true;
      const known = currentScope
        ? [
            ...chatRef.current.recentRuns,
            ...[...chatRef.current.views.values()].map((view) => view.run),
          ]
        : [];
      return getRun(targetId, historyDiscoveryRequest(request, known));
    },
    [],
  );
  const routeForKnownRun = useCallback((runId: string): TargetRoute | null => {
    const registry = targetRoutes.current;
    const bound = registry?.routeForRun(runId) ?? null;
    if (bound !== null && registry?.isCurrent(bound)) return bound;
    const scope = historyScope.current;
    if (scope === null || registry?.isCurrent(scope) !== true) return null;
    const known =
      chatRef.current.views.has(runId) ||
      chatRef.current.recentRuns.some((run) => run.runId === runId);
    if (!known) return null;
    registry.bindRun(runId, scope);
    return scope;
  }, []);
  targetRoutes.current?.retainRuns([
    ...(chat.activeRunId ? [chat.activeRunId] : []),
    ...(asideChat.activeRunId ? [asideChat.activeRunId] : []),
    ...[...chat.views.values()]
      .filter((view) => !isTerminalStatus(view.run.status))
      .map((view) => view.run.runId),
    ...chat.views.keys(),
    ...asideChat.views.keys(),
  ]);
  const cancelRequest = useRef<symbol | null>(null);
  const composerRef = useRef<HTMLTextAreaElement>(null);
  const composerFormRef = useRef<HTMLFormElement>(null);
  const statusBarPinsRef = useRef(statusBarPins);
  const statusBarActionRef = useRef<(action: StatusBarAction) => void>(
    () => {},
  );
  const lastStatusBarPinsRef = useRef("");
  const previousBackgroundRunsRef = useRef(chat.recentRuns);

  useEffect(() => {
    statusBarPinsRef.current = statusBarPins;
    if (FIXTURE_MODE) {
      return;
    }
    const serialized = JSON.stringify(statusBarPins);
    if (lastStatusBarPinsRef.current === serialized) {
      return;
    }
    lastStatusBarPinsRef.current = serialized;
    void syncStatusBarPins(statusBarPins).catch(() => {
      lastStatusBarPinsRef.current = "";
    });
  }, [statusBarPins]);

  useEffect(() => {
    const previous = previousBackgroundRunsRef.current;
    previousBackgroundRunsRef.current = chat.recentRuns;
    if (FIXTURE_MODE || previous === chat.recentRuns) {
      return;
    }
    for (const { kind, runId } of backgroundRunNotifications(
      previous,
      chat.recentRuns,
    )) {
      const run = chat.recentRuns.find(
        (candidate) => candidate.runId === runId,
      );
      if (run === undefined) continue;
      const targetId = desktop.selectedTargetId;
      void backgroundNotificationContent(
        run,
        resolveThreadTitle(desktop.selectedSpaceId, run.sessionId, run.title),
        chat.views.get(runId)?.output ?? "",
        () => readDiscoveredRun(targetId ?? "", { runId }),
      )
        .then((content) => notifyBackground(kind, runId, content))
        .catch(() => {
          // The run remains visible in Colossus if OS notifications are unavailable.
        });
    }
  }, [
    chat.recentRuns,
    chat.views,
    desktop.selectedSpaceId,
    desktop.selectedTargetId,
    resolveThreadTitle,
  ]);

  const commitQueuedMessages = useCallback(
    (messages: readonly QueuedMessage[]) => {
      queuedMessagesRef.current = messages;
      setQueuedMessages(messages);
    },
    [],
  );

  const previewWorkSidebarWidth = useCallback((width: number) => {
    workSidebarWidthRef.current = width;
    appShellRef.current?.style.setProperty(
      "--work-sidebar-width",
      `${width}px`,
    );
  }, []);

  const commitWorkSidebarWidth = useCallback(
    (width: number) => {
      previewWorkSidebarWidth(width);
      storeWorkSidebarWidth(width);
    },
    [previewWorkSidebarWidth],
  );

  const resetWorkSidebarWidth = useCallback(() => {
    workSidebarWidthRef.current = null;
    appShellRef.current?.style.removeProperty("--work-sidebar-width");
    clearStoredWorkSidebarWidth();
  }, []);

  const updateThreadPin = useCallback(
    (spaceId: string, sessionId: string, pinned: boolean) => {
      setStoredThreadPins((current) => {
        const next = setThreadPinned(current, spaceId, sessionId, pinned);
        storeThreadPins(next);
        return next;
      });
    },
    [],
  );

  function handleToggleThreadPinned(run: Run) {
    const spaceId = desktopRef.current.selectedSpaceId;
    if (spaceId === null) {
      return;
    }
    updateThreadPin(
      spaceId,
      run.sessionId,
      !pinnedThreadSessionIds.has(run.sessionId),
    );
  }

  function handleRenameThread(run: Run, name: string) {
    const spaceId = desktopRef.current.selectedSpaceId;
    if (spaceId === null) {
      return;
    }
    setStoredThreadNames((current) => {
      const next = setThreadName(current, spaceId, run.sessionId, name);
      storeThreadNames(next);
      return next;
    });
  }

  function updateForkDrafts(
    update: (drafts: readonly ThreadForkDraft[]) => readonly ThreadForkDraft[],
  ) {
    setThreadForkDrafts((current) => {
      const next = update(current);
      storeThreadForkDrafts(next);
      return next;
    });
  }

  async function beginThreadFork(run: Run) {
    const spaceId = desktopRef.current.selectedSpaceId;
    if (
      !canForkThread(run) ||
      spaceId === null ||
      submitInFlight.current ||
      connectingRef.current
    )
      return;
    try {
      const title = defaultForkTitle(
        resolveThreadTitle(spaceId, run.sessionId, run.title),
      );
      const draft = createThreadForkDraft(run, spaceId, title);
      updateForkDrafts((current) => [draft, ...current].slice(0, 64));
      dictation?.controller.reset();
      setPrompt("");
      setAttachments([]);
      setComposerError(null);
      await openForkDraft(draft);
    } catch (error: unknown) {
      setActionError(commandError(error));
    }
  }

  async function loadForkPreview(draft: ThreadForkDraft, route: TargetRoute) {
    try {
      let preview = chatRef.current;
      let sourceSessionId = draft.sourceSessionId;
      let sourceCreatedAt = draft.sourceCreatedAt;
      if (FIXTURE_MODE) {
        const source = preview.recentRuns.find(
          (run) => run.runId === draft.sourceRunId,
        );
        if (source !== undefined)
          preview = chatReducer(preview, { type: "upsert_run", run: source });
      } else {
        const details = await readDiscoveredRun(route.targetId, {
          runId: draft.sourceRunId,
        });
        if (targetRoutes.current?.isCurrent(route) !== true) return;
        sourceSessionId = details.run.sessionId;
        sourceCreatedAt = details.run.createdAt;
        preview = chatReducer(preview, { type: "hydrate_run", details });
        const history = await listRuns(route.targetId, {
          sessionId: sourceSessionId,
          pageToken: "",
        });
        for (const run of history.runs
          .filter(
            (run) =>
              run.runId !== draft.sourceRunId &&
              compareTimestamps(run.createdAt, sourceCreatedAt) <= 0,
          )
          .slice(0, MAX_CONVERSATION_RUNS - 1)) {
          if (targetRoutes.current?.isCurrent(route) !== true) return;
          const historical = await readDiscoveredRun(route.targetId, {
            runId: run.runId,
          });
          preview = chatReducer(preview, {
            type: "hydrate_run",
            details: historical,
          });
        }
      }
      if (targetRoutes.current?.isCurrent(route) !== true) return;
      const views = selectConversationViews(preview, sourceSessionId).filter(
        (view) => compareTimestamps(view.run.createdAt, sourceCreatedAt) <= 0,
      );
      setForkPreviewViews((current) => {
        const next = new Map(current);
        next.delete(draft.id);
        next.set(draft.id, views);
        while (next.size > 8) {
          const oldest = next.keys().next().value;
          if (oldest === undefined) break;
          next.delete(oldest);
        }
        return next;
      });
    } catch (error: unknown) {
      if (
        targetRoutes.current?.isCurrent(route) === true &&
        (chatRef.current.activeRunId === draft.id ||
          chatRef.current.views.get(chatRef.current.activeRunId ?? "")?.run
            .sessionId === draft.materializedSessionId)
      )
        setRunLoadError(commandError(error).message);
    }
  }

  async function openForkDraft(draft: ThreadForkDraft) {
    const route = targetRoutes.current?.capture() ?? null;
    if (
      route === null ||
      draft.spaceId !== desktopRef.current.selectedSpaceId ||
      submitInFlight.current ||
      connectingRef.current
    )
      return;
    setPlanRevision(null);
    setWorkNavigationOpen(false);
    setSurface("work");
    setRole(draft.role);
    setRunLoadError("");
    setActionError(null);
    openingThread.current = null;
    forkDraftFocus.current = draft.id;
    dispatch({ type: "select_run", runId: draft.id });
    await loadForkPreview(draft, route);
  }

  useLayoutEffect(() => {
    chatRef.current = chat;
    asideChatRef.current = asideChat;
  }, [chat, asideChat]);

  useEffect(() => {
    const draftId = forkDraftFocus.current;
    if (draftId === null) return;
    if (chat.activeRunId !== draftId || surface !== "work") {
      forkDraftFocus.current = null;
      return;
    }
    if (workNavigationOpen) return;
    // The compact drawer must release the workspace's inert state first.
    const frame = requestAnimationFrame(() => {
      if (chatRef.current.activeRunId === draftId) {
        composerRef.current?.focus();
        forkDraftFocus.current = null;
      }
    });
    return () => cancelAnimationFrame(frame);
  }, [chat.activeRunId, surface, workNavigationOpen]);

  useEffect(() => {
    desktopRef.current = desktop;
  }, [desktop]);

  useLayoutEffect(() => {
    currentAsideScope.current = asideScope;
    setAsideBusy(false);
    watchedAsides.current.clear();
    dispatchAside({ type: "reset" });
    setAsideHistory([]);
    setAsideError(null);
    setAsideReadOnly(false);
    asideCreateAttempt.current = null;
  }, [asideScope]);

  useEffect(() => {
    if (FIXTURE_MODE) {
      return;
    }
    let cancelled = false;
    // Native status polling still works when either event is unavailable.
    const unsubscribe = optionalNativeListeners(
      onSpaceStatusChanged((summary) => {
        if (cancelled) {
          return;
        }
        setDesktop((current) => ({
          ...current,
          spaces: current.spaces.map((space) =>
            space.spaceId === summary.spaceId
              ? {
                  ...space,
                  displayName: summary.displayName,
                  archived: summary.archived,
                  state: summary.state,
                  selected: summary.selected,
                  attentionCount: summary.attentionCount,
                  lastActivityAt: summary.lastActivityAt,
                }
              : space,
          ),
        }));
      }),
      onSpaceAttention((attention) => {
        if (cancelled) {
          return;
        }
        setDesktop((current) => ({
          ...current,
          spaces: current.spaces.map((space) =>
            space.spaceId === attention.spaceId
              ? { ...space, attentionCount: attention.attentionCount }
              : space,
          ),
        }));
      }),
    );
    return () => {
      cancelled = true;
      unsubscribe();
    };
  }, []);

  const markConnectionFailure = useCallback(
    (failure: CommandError, route?: TargetRoute) => {
      if (
        isConnectionError(failure) &&
        (route === undefined || targetRoutes.current?.isCurrent(route) === true)
      ) {
        setDesktop((current) => ({
          ...current,
          connection: {
            state: connectionStateForError(failure),
            message: failure.message,
            targetId: current.selectedTargetId,
          },
        }));
      }
    },
    [],
  );

  const invalidateTargetRoute = useCallback(() => {
    openingThread.current = null;
    targetRoutes.current?.invalidate();
    watchedRuns.current.clear();
    watchedAsides.current.clear();
    historyPager.current.reset();
    historyScope.current = null;
    rebuildingHistory.current = false;
    setListError("");
    setHistoryNotice("");
    setHistoryNeedsRefresh(false);
  }, []);

  useEffect(
    () => () => {
      historyPager.current.reset();
      targetRoutes.current?.invalidate();
    },
    [],
  );

  const watchConversation = useCallback(
    (
      runId: string,
      afterSequence: number,
      explicitRoute?: TargetRoute,
      aside = false,
      snapshot?: Run,
    ) => {
      const route = explicitRoute ?? routeForKnownRun(runId) ?? null;
      if (route === null || targetRoutes.current?.isCurrent(route) !== true) {
        return;
      }
      const watches = aside ? watchedAsides.current : watchedRuns.current;
      const send = aside ? dispatchAside : dispatch;
      if (FIXTURE_MODE || watches.has(runId)) return;
      const token = Symbol(runId);
      watches.set(runId, token);
      const isCurrent = () =>
        watches.get(runId) === token &&
        targetRoutes.current?.isCurrent(route) === true;
      send({ type: "watch_started", runId });

      void watchDurableRun({
        route,
        runId,
        afterSequence,
        isCurrent,
        watch: (targetId, watchedRunId, cursor, onEvent) =>
          watchRun(
            targetId,
            {
              runId: watchedRunId,
              afterSequence: cursor,
              ...operationDiscoveryProof(targetId, watchedRunId),
            },
            onEvent,
          ),
        getRun: (targetId, watchedRunId) =>
          readDiscoveredRun(targetId, { runId: watchedRunId }),
        normalizeError: commandError,
        canRecover: (failure, candidate) =>
          candidate.kind === "managed_local" &&
          failure.retryable &&
          (failure.code === "watch_delivery_timeout" ||
            isConnectionError(failure)),
        onUpdate: (update) => {
          send({ type: "ingest_update", update });
        },
        onHydrate: (details) => {
          targetRoutes.current?.bindRun(details.run.runId, route);
          send({ type: "hydrate_run", details });
        },
      })
        .then(async (result) => {
          if (result.type === "stale" || !isCurrent()) {
            return;
          }
          if (result.type === "complete") {
            send({ type: "watch_complete", runId });
            if (
              snapshot !== undefined &&
              isTerminalStatus(snapshot.status) &&
              snapshot.lastSequence === result.cursor
            )
              return;
            try {
              const details = await readDiscoveredRun(route.targetId, {
                runId,
              });
              if (isCurrent()) {
                send({ type: "hydrate_run", details });
              }
            } catch {
              // The next run-list refresh will reconcile the display title.
            }
            return;
          }
          if (!aside) markConnectionFailure(result.error, route);
          send({ type: "watch_error", runId, error: result.error });
        })
        .finally(() => {
          if (watches.get(runId) === token) {
            watches.delete(runId);
          }
        });
    },
    [
      markConnectionFailure,
      operationDiscoveryProof,
      readDiscoveredRun,
      routeForKnownRun,
    ],
  );

  const startWatch = useCallback(
    (runId: string, cursor: number, route?: TargetRoute) =>
      watchConversation(runId, cursor, route),
    [watchConversation],
  );

  const startAsideWatch = useCallback(
    (runId: string, cursor: number, route: TargetRoute) =>
      watchConversation(runId, cursor, route, true),
    [watchConversation],
  );

  const replayRun = useCallback(
    (run: Run, route: TargetRoute, hydrated: boolean, reset = false) => {
      const cursor = runReplayCursor(
        run,
        reset ? undefined : chatRef.current.views.get(run.runId),
      );
      if (cursor !== null)
        watchConversation(
          run.runId,
          cursor,
          route,
          false,
          hydrated ? run : undefined,
        );
    },
    [watchConversation],
  );

  const loadRuns = useCallback(
    async (
      pageToken: string,
      append: boolean,
      explicitRoute?: TargetRoute,
      automatic = false,
    ) => {
      if (FIXTURE_MODE && HISTORY_FIXTURE === null) {
        return true;
      }
      const route = explicitRoute ?? targetRoutes.current?.capture() ?? null;
      if (route === null || targetRoutes.current?.isCurrent(route) !== true) {
        setListError("Select a connected Colossus target first.");
        return false;
      }
      if (!automatic) historyPager.current.resume();
      const historyRequest = historyPager.current.begin(
        pageToken,
        !append,
        automatic,
      );
      if (!historyRequest) return false;
      setListError("");
      if (!rebuildingHistory.current) setHistoryNotice("");
      setHistoryNeedsRefresh(false);
      try {
        const page =
          HISTORY_FIXTURE !== null
            ? await HISTORY_FIXTURE.readThreadHistoryFixture(pageToken)
            : await listThreads(route.targetId, {
                pageToken,
                ...(!append ? { historyReplacement: true } : {}),
              });
        if (
          targetRoutes.current?.isCurrent(route) !== true ||
          !historyPager.current.isCurrent(historyRequest)
        ) {
          return false;
        }
        const firstPageOnRoute = historyScope.current === null;
        historyScope.current = route;
        // A reconnect can precede a usable thread index. Resume retained
        // views on the first successful read, even after a rebuild or retry.
        // Only same-scope connections rebind the old views before this page.
        if (firstPageOnRoute) {
          for (const [state, aside] of [
            [chatRef.current, false],
            [asideChatRef.current, true],
          ] as const) {
            const view = state.views.get(state.activeRunId ?? "");
            if (
              view &&
              targetRoutes.current.routeForRun(view.run.runId) === route
            ) {
              const cursor = runReplayCursor(view.run, view);
              if (cursor !== null)
                watchConversation(view.run.runId, cursor, route, aside);
            }
          }
        }
        targetRoutes.current.bindRuns(
          page.runs.map((run) => run.runId),
          route,
        );
        rebuildingHistory.current = false;
        const sessions = new Set(
          chatRef.current.recentRuns.map((run) => run.sessionId),
        );
        const notice = historyPager.current.accept(
          historyRequest,
          page.nextPageToken,
          page.runs.some((run) => !sessions.has(run.sessionId)),
        );
        setHistoryNotice(notice);
        setHistoryNeedsRefresh(notice.includes("Refresh threads"));
        dispatch({
          type: append ? "append_recent" : "replace_recent",
          runs: page.runs,
          nextPageToken: page.nextPageToken,
        });
        return true;
      } catch (error: unknown) {
        if (
          targetRoutes.current?.isCurrent(route) !== true ||
          !historyPager.current.isCurrent(historyRequest)
        ) {
          return false;
        }
        const failure = commandError(error);
        historyPager.current.fail(historyRequest);
        rebuildingHistory.current = failure.code === "thread_index_rebuilding";
        if (rebuildingHistory.current) {
          setHistoryNeedsRefresh(true);
          setHistoryNotice(
            "Updating the thread index. History will refresh automatically.",
          );
          return false;
        }
        markConnectionFailure(failure, route);
        setListError(failure.message);
        setHistoryNeedsRefresh(historyRequest.replace || !failure.retryable);
        return false;
      } finally {
        historyPager.current.finish(historyRequest);
      }
    },
    [markConnectionFailure, watchConversation],
  );

  const loadOlderHistory = useCallback(
    (automatic = false) => {
      if (automatic && historyNeedsRefresh) return;
      void loadRuns(
        historyNeedsRefresh ? "" : chatRef.current.nextPageToken,
        !historyNeedsRefresh,
        undefined,
        automatic,
      );
    },
    [historyNeedsRefresh, loadRuns],
  );
  const loadOlderHistoryAutomatically = useCallback(
    () => loadOlderHistory(true),
    [loadOlderHistory],
  );
  useEffect(() => {
    if (HISTORY_FIXTURE !== null) void loadRuns("", false);
  }, [loadRuns]);
  const resumeHistoryOnScroll = useCallback(() => {
    // Errors and no-progress pauses require an explicit action. Ordinary wheel
    // input renews only the finite successful automatic-loading budget.
    if (historyPager.current.pauseReason === "budget") {
      historyPager.current.resume();
      setHistoryNotice("");
    } else if (!listError && !historyNotice) historyPager.current.resume();
  }, [listError, historyNotice]);

  const acceptDesktopStatus = useCallback(
    async (status: DesktopStatus, resetWork: boolean) => {
      const previousStatus = desktopRef.current;
      const resetScope =
        resetWork ||
        previousStatus.selectedTargetId !== status.selectedTargetId ||
        previousStatus.selectedSpaceId !== status.selectedSpaceId;
      desktopRef.current = status;
      setDesktop(status);
      setReleaseChannel(status.releaseChannel);
      setReleaseMetadata((current) => ({
        ...current,
        channel: status.releaseChannel,
      }));
      const requiresOnboarding = managedOnboardingRequired(status);
      setShowOnboarding((current) => current || requiresOnboarding);
      if (
        status.connection.state !== "connected" ||
        status.selectedTargetId === null
      ) {
        invalidateTargetRoute();
        if (resetScope) {
          dispatch({ type: "reset" });
        }
        return;
      }
      const selectedTarget = status.targets.find(
        (target) => target.targetId === status.selectedTargetId,
      );
      if (
        selectedTarget === undefined ||
        selectedTarget.state !== "ready" ||
        status.connection.targetId !== status.selectedTargetId
      ) {
        invalidateTargetRoute();
        setListError("The selected Colossus target is unavailable.");
        if (resetScope) {
          dispatch({ type: "reset" });
        }
        return;
      }
      const currentRoute = targetRoutes.current?.capture() ?? null;
      if (
        !resetScope &&
        currentRoute !== null &&
        currentRoute.targetId === selectedTarget.targetId &&
        currentRoute.kind === selectedTarget.kind &&
        !selectedTargetRouteChanged(previousStatus, status)
      ) {
        return;
      }
      const route = targetRoutes.current?.activate(
        selectedTarget.targetId,
        selectedTarget.kind,
      );
      historyPager.current.reset();
      historyScope.current = null;
      rebuildingHistory.current = false;
      setListError("");
      setHistoryNotice("");
      setHistoryNeedsRefresh(false);
      watchedRuns.current.clear();
      watchedAsides.current.clear();
      if (route === undefined) {
        return;
      }
      if (resetScope) {
        dispatch({ type: "reset" });
        dispatchAside({ type: "reset" });
      } else {
        targetRoutes.current?.bindRuns(chatRef.current.views.keys(), route);
        targetRoutes.current?.bindRuns(
          asideChatRef.current.views.keys(),
          route,
        );
      }
      await loadRuns("", false, route);
    },
    [invalidateTargetRoute, loadRuns],
  );

  const connect = useCallback(
    async (targetId?: string) => {
      if (managedOnboardingRequired(desktopRef.current)) {
        setActionError(null);
        setShowOnboarding(true);
        return;
      }
      if (FIXTURE_MODE) {
        setDesktop(INITIAL_DESKTOP);
        setConnecting(false);
        return;
      }
      if (connectingRef.current || submitInFlight.current) {
        return;
      }
      connectingRef.current = true;
      invalidateTargetRoute();
      setConnecting(true);
      setActionError(null);
      try {
        await connectColossus(targetId);
        const status = await desktopStatus();
        await acceptDesktopStatus(status, false);
      } catch (error: unknown) {
        const failure = commandError(error);
        markConnectionFailure(failure);
        setActionError(failure);
        try {
          await acceptDesktopStatus(await desktopStatus(), false);
        } catch (statusError: unknown) {
          markConnectionFailure(commandError(statusError));
        }
      } finally {
        connectingRef.current = false;
        setConnecting(false);
      }
    },
    [acceptDesktopStatus, invalidateTargetRoute, markConnectionFailure],
  );

  useEffect(() => {
    if (FIXTURE_MODE) {
      setConnecting(FIXTURE_CONNECTION_STARTUP);
      return;
    }
    let cancelled = false;
    connectingRef.current = true;
    setConnecting(true);
    void desktopReleaseMetadata()
      .then((metadata) => {
        if (!cancelled) {
          setReleaseMetadata(metadata);
          setReleaseChannel(metadata.channel);
        }
      })
      .catch(() => {
        // initialize_desktop returns the same native channel when setup succeeds.
      });
    const initialize = async () => {
      const { initial, completed } = initializeDesktop();
      const status = await initial;
      if (cancelled) return;
      await acceptDesktopStatus(status, true);
      if (cancelled) return;
      setStartup("ready");
      if (
        status.selectedTargetId !== null &&
        status.selectedTargetId === status.selectedSpaceId &&
        status.connection.state !== "connected"
      ) {
        const result = await completed;
        if (!cancelled && result !== status) {
          await acceptDesktopStatus(result, false);
        }
      }
    };
    void initialize()
      .catch((error: unknown) => {
        if (!cancelled) {
          const failure = commandError(error);
          markConnectionFailure(failure);
          setActionError(failure);
          setStartup("failed");
        }
      })
      .finally(() => {
        if (!cancelled) {
          connectingRef.current = false;
          setConnecting(false);
        }
      });
    return () => {
      cancelled = true;
    };
  }, [acceptDesktopStatus, markConnectionFailure, startupAttempt]);

  useEffect(() => {
    if (FIXTURE_MODE || startup !== "ready") {
      return;
    }
    let cancelled = false;
    let polling = false;
    const refresh = async () => {
      if (
        cancelled ||
        polling ||
        connectingRef.current ||
        submitInFlight.current
      ) {
        return;
      }
      polling = true;
      try {
        // Native reconciliation waits for idle workspaces and never approves
        // permission increases. Keep it running after Settings is closed.
        await syncSavedSettings().catch(() => null);
        const status = await desktopStatus();
        if (!cancelled && !connectingRef.current && !submitInFlight.current) {
          await acceptDesktopStatus(status, false);
        }
      } catch {
        // Interactive commands and watches surface selected-target failures.
        // Periodic health refresh remains quiet and tries again on the next tick.
      } finally {
        polling = false;
      }
    };
    const timer = window.setInterval(() => void refresh(), 5_000);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [acceptDesktopStatus, startup]);

  useEffect(() => {
    if (FIXTURE_MODE || startup !== "ready") return;
    let cancelled = false,
      polling = false;
    const refresh = async () => {
      const route = targetRoutes.current?.capture();
      if (
        !route ||
        cancelled ||
        polling ||
        connectingRef.current ||
        submitInFlight.current ||
        historyPager.current.isBusy()
      )
        return;
      const selected = chatRef.current.views.get(
        chatRef.current.activeRunId ?? "",
      )?.run;
      const sessionId = selected?.sessionId ?? null;
      const generation = historyPager.current.generation;
      const current = () =>
        !cancelled &&
        historyPager.current.generation === generation &&
        targetRoutes.current?.isCurrent(route) === true &&
        (chatRef.current.views.get(chatRef.current.activeRunId ?? "")?.run
          .sessionId ?? null) === sessionId;
      polling = true;
      try {
        if (rebuildingHistory.current) {
          await loadRuns("", false, route);
          return;
        }
        await refreshConversation({
          sessionId,
          isCurrent: current,
          list: (sessionId) =>
            sessionId
              ? listRuns(route.targetId, { pageToken: "", sessionId })
              : listThreads(route.targetId, { pageToken: "" }),
          hydrate: (runId) => readDiscoveredRun(route.targetId, { runId }),
          changed: (run) => {
            const known = chatRef.current.views.get(run.runId);
            return (
              !known ||
              Math.max(known.lastSequence, known.run.lastSequence) <
                run.lastSequence ||
              known.run.etag !== run.etag
            );
          },
          onRecent: (page) => {
            targetRoutes.current?.bindRuns(
              page.runs.map((run) => run.runId),
              route,
            );
            dispatch({
              type: "reconcile_recent",
              runs: page.runs,
            });
          },
          onRun: (details) => {
            targetRoutes.current?.bindRun(details.run.runId, route);
            dispatch({ type: "hydrate_run", details });
            const selected = chatRef.current.views.get(
              chatRef.current.activeRunId ?? "",
            )?.run;
            if (
              planRevision === null &&
              selected?.sessionId === details.run.sessionId &&
              compareTimestamps(details.run.createdAt, selected.createdAt) > 0
            ) {
              dispatch({ type: "select_run", runId: details.run.runId });
            }
            replayRun(details.run, route, true);
          },
        });
      } catch (error: unknown) {
        if (
          current() &&
          commandError(error).code === "thread_index_rebuilding"
        ) {
          rebuildingHistory.current = true;
          setHistoryNeedsRefresh(true);
          setHistoryNotice(
            "Updating the thread index. History will refresh automatically.",
          );
        }
        /* Foreground reads show errors; periodic observation retries on the next tick. */
      } finally {
        polling = false;
      }
    };
    const timer = window.setInterval(() => void refresh(), 3_000);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [startup, replayRun, planRevision, loadRuns]);

  // The native index owns live search. A run delta or a status refresh must
  // not cancel its debounce, discard later pages or restart the same query.
  const searchingFixture = FIXTURE_MODE && deferredWorkQuery.trim() !== "";
  const fixtureRuns = searchingFixture ? chat.recentRuns : undefined;
  const fixtureSpaces = searchingFixture ? desktop.spaces : undefined;
  const searchGeneration = useRef(0);
  useEffect(() => {
    const generation = ++searchGeneration.current;
    const query = deferredWorkQuery.trim();
    if (query === "") {
      setSpaceSearchResults([]);
      setSpaceSearchCursor("");
      setSpaceSearchBusy(false);
      setSpaceSearchError("");
      return;
    }
    if (searchScope === "space" && desktop.selectedSpaceId === null) {
      setSpaceSearchResults([]);
      setSpaceSearchCursor("");
      setSpaceSearchBusy(false);
      setSpaceSearchError("Select a Workspace before searching it.");
      return;
    }

    setSpaceSearchResults([]);
    setSpaceSearchCursor("");
    setSpaceSearchBusy(true);
    setSpaceSearchError("");
    const timer = window.setTimeout(() => {
      if (fixtureRuns !== undefined && fixtureSpaces !== undefined) {
        const normalized = query.toLocaleLowerCase();
        const space = fixtureSpaces.find(
          (candidate) => candidate.spaceId === desktop.selectedSpaceId,
        );
        const results = fixtureRuns
          .filter((run) =>
            [run.title, run.mode, run.status]
              .join(" ")
              .toLocaleLowerCase()
              .includes(normalized),
          )
          .slice(0, 50)
          .map((run): SpaceSearchResult => ({
            spaceId: space?.spaceId ?? "fixture-managed-local",
            spaceName: space?.displayName ?? "Colossus",
            targetId: space?.targetId ?? "fixture-managed-local",
            runId: run.runId,
            sessionId: run.sessionId,
            title: run.title,
            mode: run.mode,
            status: run.status,
            updatedAt: run.updatedAt,
            archived: false,
            threadArchived: run.archived,
            attention:
              run.status === "waiting" ||
              run.status === "outcome_unknown" ||
              run.pendingInteractionCount > 0,
          }));
        if (generation === searchGeneration.current) {
          setSpaceSearchResults(results);
          setSpaceSearchCursor("");
          setSpaceSearchBusy(false);
        }
        return;
      }

      void searchSpaceThreads({
        query,
        ...(searchScope === "space" && desktop.selectedSpaceId !== null
          ? { spaceId: desktop.selectedSpaceId }
          : {}),
        includeArchived: searchScope === "all" && includeArchivedSearch,
        pageSize: 50,
      })
        .then((page) => {
          if (generation === searchGeneration.current) {
            setSpaceSearchResults(page.results);
            setSpaceSearchCursor(page.nextCursor);
          }
        })
        .catch((error: unknown) => {
          if (generation === searchGeneration.current) {
            setSpaceSearchResults([]);
            setSpaceSearchCursor("");
            setSpaceSearchError(commandError(error).message);
          }
        })
        .finally(() => {
          if (generation === searchGeneration.current) {
            setSpaceSearchBusy(false);
          }
        });
    }, 160);

    return () => {
      searchGeneration.current += 1;
      window.clearTimeout(timer);
    };
  }, [
    fixtureRuns,
    deferredWorkQuery,
    desktop.selectedSpaceId,
    fixtureSpaces,
    includeArchivedSearch,
    searchScope,
  ]);

  async function loadMoreSpaceSearch() {
    const query = deferredWorkQuery.trim();
    if (
      FIXTURE_MODE ||
      query === "" ||
      spaceSearchCursor === "" ||
      spaceSearchBusy
    ) {
      return;
    }
    const generation = searchGeneration.current;
    setSpaceSearchBusy(true);
    setSpaceSearchError("");
    try {
      const page = await searchSpaceThreads({
        query,
        ...(searchScope === "space" && desktop.selectedSpaceId !== null
          ? { spaceId: desktop.selectedSpaceId }
          : {}),
        includeArchived: searchScope === "all" && includeArchivedSearch,
        cursor: spaceSearchCursor,
        pageSize: 50,
      });
      if (generation !== searchGeneration.current) return;
      setSpaceSearchResults((current) => [...current, ...page.results]);
      setSpaceSearchCursor(page.nextCursor);
    } catch (error: unknown) {
      if (generation === searchGeneration.current)
        setSpaceSearchError(commandError(error).message);
    } finally {
      if (generation === searchGeneration.current) setSpaceSearchBusy(false);
    }
  }

  async function loadSpaceThreadPreview(spaceId: string) {
    if (
      spaceThreadPreviews.has(spaceId) ||
      spaceThreadPreviewRequests.current.has(spaceId)
    ) {
      return;
    }
    const space = desktopRef.current.spaces.find(
      (candidate) => candidate.spaceId === spaceId && !candidate.archived,
    );
    if (space === undefined) {
      return;
    }

    spaceThreadPreviewRequests.current.add(spaceId);
    setSpaceThreadPreviewBusyIds((current) => {
      const next = new Set(current);
      next.add(spaceId);
      return next;
    });
    setSpaceThreadPreviewErrors((current) => {
      const next = new Map(current);
      next.delete(spaceId);
      return next;
    });
    try {
      const results = FIXTURE_MODE
        ? (FIXTURE_SPACE_THREAD_PREVIEWS.get(spaceId) ??
          chatRef.current.recentRuns
            .slice(0, 8)
            .map((run): SpaceSearchResult => ({
              spaceId,
              spaceName: space.displayName,
              targetId: space.targetId,
              runId: run.runId,
              sessionId: run.sessionId,
              title: run.title,
              mode: run.mode,
              status: run.status,
              updatedAt: run.updatedAt,
              archived: false,
              threadArchived: run.archived,
              attention:
                run.status === "waiting" ||
                run.status === "outcome_unknown" ||
                run.pendingInteractionCount > 0,
            })))
        : (
            await searchSpaceThreads({
              query: "",
              spaceId,
              includeArchived: false,
              pageSize: 8,
            })
          ).results;
      setSpaceThreadPreviews((current) => {
        const next = new Map(current);
        next.set(spaceId, results);
        return next;
      });
    } catch (error: unknown) {
      setSpaceThreadPreviewErrors((current) => {
        const next = new Map(current);
        next.set(spaceId, commandError(error).message);
        return next;
      });
    } finally {
      spaceThreadPreviewRequests.current.delete(spaceId);
      setSpaceThreadPreviewBusyIds((current) => {
        const next = new Set(current);
        next.delete(spaceId);
        return next;
      });
    }
  }

  async function readConversation(
    source: Pick<Run, "runId" | "sessionId">,
    route: TargetRoute,
    options?: { select: true; reset: boolean },
  ): Promise<void> {
    const request = { sessionId: source.sessionId };
    openingThread.current = request;
    const current = () =>
      openingThread.current === request &&
      targetRoutes.current?.isCurrent(route) === true;
    let details: RunDetails;
    try {
      details = await readDiscoveredRun(route.targetId, {
        runId: source.runId,
      });
      if (!current()) return;
      if (
        details.run.runId !== source.runId ||
        details.run.sessionId !== source.sessionId
      ) {
        throw new CommandFailure({
          ...FALLBACK_ACTION_ERROR,
          code: "thread_changed",
          message:
            "This thread changed. Refresh the thread list and try again.",
        });
      }
    } catch (error: unknown) {
      if (!current()) return;
      throw error;
    }
    targetRoutes.current?.bindRun(details.run.runId, route);
    dispatch({ type: "hydrate_run", details });
    if (options?.select) {
      dictation?.controller.reset();
      dispatch({ type: "select_run", runId: details.run.runId });
      setPlanRevision(null);
      setWorkQuery("");
      setSurface("work");
      setWorkNavigationOpen(false);
    }
    const reset = options?.reset ?? false;
    replayRun(details.run, route, true, reset);
    try {
      const history = await listRuns(route.targetId, {
        sessionId: details.run.sessionId,
        pageToken: "",
      });
      if (!current()) return;
      const sessionRuns = history.runs
        .filter((candidate) => candidate.sessionId === details.run.sessionId)
        .slice(0, MAX_CONVERSATION_RUNS);
      targetRoutes.current?.bindRuns(
        sessionRuns.map((candidate) => candidate.runId),
        route,
      );
      dispatch({ type: "upsert_history", runs: sessionRuns });
      for (const historicalRun of sessionRuns) {
        if (historicalRun.runId === details.run.runId) {
          continue;
        }
        replayRun(historicalRun, route, false, reset);
      }
    } catch (historyError: unknown) {
      if (current()) {
        const failure = commandError(historyError);
        markConnectionFailure(failure, route);
        setRunLoadError(
          "This work opened, but its earlier turns could not be loaded.",
        );
      }
    }
  }

  async function openRun(run: Run) {
    dictation?.controller.reset();
    if (submitInFlight.current || connectingRef.current) {
      return;
    }
    const forkDraft = threadForkDrafts.find(
      (draft) =>
        draft.id === run.runId &&
        draft.spaceId === desktopRef.current.selectedSpaceId,
    );
    if (forkDraft !== undefined) {
      await openForkDraft(forkDraft);
      return;
    }
    if (FIXTURE_MODE) {
      setPlanRevision(null);
      setWorkNavigationOpen(false);
      setSurface("work");
      dispatch({ type: "upsert_run", run });
      dispatch({ type: "select_run", runId: run.runId });
      setRunLoadError("");
      setActionError(null);
      const origin = threadForkDrafts.find(
        (draft) =>
          draft.materializedSessionId === run.sessionId &&
          draft.spaceId === desktopRef.current.selectedSpaceId,
      );
      const route = targetRoutes.current?.capture() ?? null;
      if (origin !== undefined && route !== null)
        void loadForkPreview(origin, route);
      return;
    }
    const remembered = routeForKnownRun(run.runId) ?? null;
    const scope = historyScope.current;
    const discoveredHere =
      scope !== null &&
      targetRoutes.current?.isCurrent(scope) === true &&
      chatRef.current.recentRuns.some(
        (known) =>
          known.runId === run.runId && known.sessionId === run.sessionId,
      );
    const route = remembered ?? (discoveredHere ? scope : null);
    if (route === null || targetRoutes.current?.isCurrent(route) !== true) {
      setRunLoadError("Select a connected Colossus target first.");
      return;
    }
    targetRoutes.current.bindRun(run.runId, route);
    const origin = threadForkDrafts.find(
      (draft) =>
        draft.materializedSessionId === run.sessionId &&
        draft.spaceId === desktopRef.current.selectedSpaceId,
    );
    if (origin !== undefined) void loadForkPreview(origin, route);
    setPlanRevision(null);
    setWorkNavigationOpen(false);
    setSurface("work");
    dispatch({ type: "upsert_run", run });
    dispatch({ type: "select_run", runId: run.runId });
    setRunLoadError("");
    setActionError(null);
    try {
      await readConversation(run, route);
    } catch (error: unknown) {
      if (targetRoutes.current?.isCurrent(route) !== true) {
        return;
      }
      const failure = commandError(error);
      markConnectionFailure(failure, route);
      setRunLoadError(failure.message);
    }
  }

  function newWork() {
    dictation?.controller.reset();
    if (submitInFlight.current) {
      return;
    }
    openingThread.current = null;
    setBlankDraftEpoch((epoch) => epoch + 1);
    setWorkNavigationOpen(false);
    setBrowserConversation(null);
    setToolInterfaceChoice(null);
    setConversationSkills((current) => ({
      ...current,
      [pluginSelectionKey(desktop.selectedTargetId, undefined)]: [],
    }));
    setConversationModels((current) => {
      const next = { ...current };
      delete next[pluginSelectionKey(desktop.selectedTargetId, undefined)];
      return next;
    });
    setSurface("work");
    setActiveSessionWorkspaceView("conversation");
    dispatch({ type: "select_run", runId: null });
    setRunLoadError("");
    setActionError(null);
    setComposerError(null);
    setPlanRevision(null);
    setAttachments([]);
    requestAnimationFrame(() => composerRef.current?.focus());
  }

  statusBarActionRef.current = (action) => {
    if (action.type === "new_work") {
      newWork();
    } else if (action.type === "open_run") {
      if (!statusBarPinsRef.current.some((pin) => pin.runId === action.runId)) {
        return;
      }
      const run = chatRef.current.recentRuns.find(
        (candidate) => candidate.runId === action.runId,
      );
      if (run !== undefined) {
        void openRun(run);
      }
    }
  };

  useEffect(() => {
    if (FIXTURE_MODE) {
      return;
    }
    let cancelled = false;
    const unsubscribe = optionalNativeListeners(
      onStatusBarAction((action) => {
        if (!cancelled) {
          statusBarActionRef.current(action);
        }
      }),
    );
    return () => {
      cancelled = true;
      unsubscribe();
    };
  }, []);

  const performRunSubmission = useCallback(
    async (
      submission: RunSubmission,
      route: TargetRoute,
    ): Promise<RunSubmissionResult> => {
      if (
        submitInFlight.current ||
        connectingRef.current ||
        targetRoutes.current?.isCurrent(route) !== true
      ) {
        return { type: "stale", dispatched: false };
      }
      const request: CreateRunRequest = {
        prompt: submission.executionPrompt ?? submission.prompt,
        ...(submission.executionPrompt === undefined
          ? {}
          : { pluginMentionsResolved: true }),
        pluginSkillIds: [...(submission.pluginSkillIds ?? [])],
        artifactIds: submission.attachments.map(
          (attachment) => attachment.artifactId,
        ),
        ...(submission.mode === "research" ? {} : submission.modelSelection),
        ...(submission.toolInterface === undefined
          ? {}
          : { toolInterface: submission.toolInterface }),
        role: submission.role,
        mode: submission.mode,
        ...(submission.mode === "goal"
          ? {
              goalMaxIterations:
                submission.goalMaxIterations ?? DEFAULT_GOAL_ITERATIONS,
            }
          : {}),
        ...(submission.mode === "research"
          ? {
              researchDepth: submission.researchDepth,
              researchSources: [...submission.researchSources],
            }
          : {}),
        maxTurns: submission.maxTurns,
        idempotencyKey: submission.idempotencyKey,
        ...(submission.sessionId === undefined
          ? {}
          : { sessionId: submission.sessionId }),
        ...(submission.branch === undefined
          ? {}
          : { branch: submission.branch }),
        ...(submission.planRevision === undefined
          ? {}
          : {
              planAction: {
                type: "revise" as const,
                sourceRunId: submission.planRevision.sourceRunId,
                expectedRevision: submission.planRevision.revision,
              },
            }),
      };

      submitInFlight.current = true;
      setSubmitting(true);
      setActionError(null);
      try {
        let run: Run;
        if (FIXTURE_MODE) {
          const now = new Date().toISOString();
          const identity = crypto.randomUUID();
          const runId = `fixture-composed-${identity}`;
          run = {
            runId,
            sessionId: submission.sessionId ?? `fixture-session-${identity}`,
            title: safeDisplayLabel(submission.prompt, "Untitled work", 80),
            role: submission.role,
            mode: submission.mode,
            ...(request.toolInterface === undefined
              ? {}
              : { toolInterface: request.toolInterface }),
            status: "completed",
            createdAt: now,
            updatedAt: now,
            startedAt: now,
            finishedAt: now,
            lastSequence: 0,
            pendingInteractionCount: 0,
            terminal: {
              type: "result",
              result: {
                output:
                  submission.planRevision === undefined
                    ? "Showcase response: the request was accepted by the local Operations Studio fixture. Live builds send this through the scoped native command boundary."
                    : "The selected Plan was revised in this chat and saved as a new durable draft revision.",
                ...(submission.planRevision === undefined
                  ? {}
                  : {
                      planId: submission.planRevision.planId,
                      planRevision: submission.planRevision.revision + 1,
                      planStatus: "draft" as const,
                    }),
                profile: "desktop-showcase",
                modelProfile: "desktop-showcase",
                providerProfile: "fixture-provider",
                model: "fixture",
                elapsedSeconds: 0.2,
              },
            },
            etag: `fixture-etag-${runId}`,
            archived: false,
          };
        } else {
          run = await createRun(route.targetId, request);
        }
        if (targetRoutes.current?.isCurrent(route) !== true) {
          return { type: "stale", dispatched: true };
        }
        if (
          submission.providerRetrySourceRunId !== undefined &&
          (run.sessionId !== submission.sessionId ||
            run.runId === submission.providerRetrySourceRunId)
        ) {
          return {
            type: "failed",
            error: {
              ...FALLBACK_ACTION_ERROR,
              message: "Could not confirm which run accepted the continuation.",
              outcomeUnknown: true,
            },
          };
        }
        targetRoutes.current.bindRun(run.runId, route);
        if (submission.mode === "execute") {
          const retryToolInterface =
            desktopRef.current.capabilities.codeMode === true ||
            run.toolInterface === "hybrid" ||
            run.toolInterface === "code_only" ||
            run.toolInterface === "workspace_only"
              ? (run.toolInterface ?? request.toolInterface)
              : request.toolInterface;
          providerRetryRequests.current.rememberAccepted(
            route.targetId,
            run.runId,
            {
              modelSelection: submission.modelSelection ?? {},
              ...(retryToolInterface === undefined
                ? {}
                : { toolInterface: retryToolInterface }),
              // Queue submissions already include resolved mentions. CreateRun
              // returns no receipt for mentions it resolves inside the command.
              pluginSkillIds: request.pluginSkillIds ?? [],
            },
          );
        }
        if (submission.sessionId === undefined) {
          setConversationModels((current) => {
            const next = { ...current };
            delete next[pluginSelectionKey(route.targetId, undefined)];
            next[pluginSelectionKey(route.targetId, run.sessionId)] =
              submission.modelSelection ?? {};
            return next;
          });
          setConversationSkills((current) => ({
            ...current,
            [pluginSelectionKey(route.targetId, run.sessionId)]:
              submission.pluginSkillIds ?? [],
          }));
        }
        dispatch({ type: "upsert_run", run });
        if (submission.planRevision !== undefined) {
          dispatch({
            type: "record_plan_continuation",
            runId: run.runId,
            planId: submission.planRevision.planId,
            revision: submission.planRevision.revision,
          });
        }
        dispatch({
          type: "record_local_prompt",
          runId: run.runId,
          prompt: submission.prompt,
        });
        if (
          submission.providerRetrySourceRunId === undefined ||
          chatRef.current.activeRunId === submission.providerRetrySourceRunId
        ) {
          dispatch({ type: "select_run", runId: run.runId });
        }
        if (!FIXTURE_MODE) {
          startWatch(run.runId, 0, route);
        }
        return { type: "accepted", run };
      } catch (error: unknown) {
        if (targetRoutes.current?.isCurrent(route) !== true) {
          return { type: "stale", dispatched: true };
        }
        const failure = commandError(error);
        markConnectionFailure(failure, route);
        return { type: "failed", error: failure };
      } finally {
        submitInFlight.current = false;
        setSubmitting(false);
      }
    },
    [markConnectionFailure, startWatch],
  );

  async function retryProviderFailure(sourceRunId: string, route: TargetRoute) {
    const source = selectedProviderRetryRun(chatRef.current);
    if (
      source?.runId !== sourceRunId ||
      surface !== "work" ||
      activeForkDraft !== undefined ||
      planRevision !== null ||
      composerError?.outcomeUnknown === true ||
      dictation?.state.sending === true ||
      submitInFlight.current ||
      connectingRef.current ||
      approvalModeChanging ||
      cancelRequest.current !== null ||
      queueDeliveryRef.current !== null ||
      desktopRef.current.connection.state !== "connected" ||
      desktopRef.current.selectedTargetId !== route.targetId ||
      targetRoutes.current?.isCurrent(route) !== true ||
      messagesForThread(
        queuedMessagesRef.current,
        route.targetId,
        source.sessionId,
      ).length > 0
    ) {
      return;
    }

    const selection = pluginSelectionKey(route.targetId, source.sessionId);
    const retryToolInterface =
      desktopRef.current.capabilities.codeMode === true ||
      source.toolInterface === "hybrid" ||
      source.toolInterface === "code_only" ||
      source.toolInterface === "workspace_only"
        ? source.toolInterface
        : undefined;
    const request = providerRetryRequests.current.prepare(
      route.targetId,
      source,
      {
        modelSelection: conversationModels[selection] ?? {},
        ...(retryToolInterface === undefined
          ? {}
          : { toolInterface: retryToolInterface }),
        pluginSkillIds: conversationSkills[selection] ?? [],
      },
    );
    if (request === null) {
      setActionError({
        ...FALLBACK_ACTION_ERROR,
        code: "retry_admission_limit",
        message:
          "Too many Retry requests are pending. Reopen a conversation with a pending Retry and use its original request before starting another.",
      });
      return;
    }
    setConversationFollowRequest((current) => current + 1);
    const result = await performRunSubmission(
      {
        ...request,
        prompt: "Continue",
        attachments: [],
        mode: "execute",
        researchDepth: "standard",
        researchSources: [],
        maxTurns: USE_CONFIGURED_MAX_TURNS,
        providerRetrySourceRunId: sourceRunId,
      },
      route,
    );
    providerRetryRequests.current.settle(route.targetId, sourceRunId, result);
    if (
      result.type === "failed" &&
      targetRoutes.current?.isCurrent(route) === true &&
      chatRef.current.activeRunId === sourceRunId
    ) {
      setActionError(result.error);
    }
  }

  async function createAutomationWithAgent(fullPrompt: string) {
    if (
      submitInFlight.current ||
      connectingRef.current ||
      connection.state !== "connected"
    )
      return;
    const route = targetRoutes.current?.capture() ?? null;
    if (!route || targetRoutes.current?.isCurrent(route) !== true) return;
    newWork();
    setPrompt(fullPrompt);
    setRole("primary");
    setMode("execute");
    const fingerprint = operationFingerprint([
      fullPrompt.trim(),
      route.targetId,
      "",
      "primary",
      "execute",
      maxTurns,
      "",
      "",
      "",
      "",
      0,
    ]);
    const previous = createAttempt.current;
    const attempt = stableIdempotentAttempt(
      previous?.targetId === route.targetId ? previous.attempt : null,
      fingerprint,
    );
    createAttempt.current = { targetId: route.targetId, attempt };
    const result = await performRunSubmission(
      {
        prompt: fullPrompt.trim(),
        pluginSkillIds: [],
        attachments: [],
        role: "primary",
        mode: "execute",
        researchDepth,
        researchSources,
        maxTurns,
        idempotencyKey: attempt.key,
      },
      route,
    );
    if (result.type === "accepted") {
      createAttempt.current = null;
      setPrompt("");
    } else if (result.type === "failed") {
      setComposerError(result.error);
    }
  }

  async function enqueueCurrentMessage(
    currentView: NonNullable<ReturnType<typeof chat.views.get>>,
    route: TargetRoute,
    placement: QueuePlacement,
  ): Promise<QueuedMessage | null> {
    const expandedPrompt = expandComposerDraft(drafts.read());
    const cleanPrompt = expandedPrompt.trim();
    const cleanRole = role.trim();
    if (
      cleanPrompt.length === 0 ||
      cleanRole.length === 0 ||
      !canUseToolInterface(toolInterfaceProfile, toolInterface) ||
      !isPromptWithinByteLimit(expandedPrompt) ||
      (mode === "research" && researchSources.length === 0) ||
      (mode === "goal" &&
        (!desktop.capabilities.goal ||
          !validGoalIterations(goalMaxIterations) ||
          attachments.length > 0))
    ) {
      return null;
    }
    let resolved: { prompt: string; pluginSkillIds: string[] } | undefined;
    if (!FIXTURE_MODE && cleanPrompt.startsWith("@")) {
      if (submitInFlight.current) return null;
      submitInFlight.current = true;
      setSubmitting(true);
      try {
        resolved = await resolvePluginSelection(
          route.targetId,
          cleanPrompt,
          pluginSelections,
        );
        if (targetRoutes.current?.isCurrent(route) !== true) return null;
      } catch (error: unknown) {
        setComposerError(commandError(error));
        return null;
      } finally {
        submitInFlight.current = false;
        setSubmitting(false);
      }
    }
    const message: QueuedMessage = {
      id: crypto.randomUUID(),
      idempotencyKey: crypto.randomUUID(),
      targetId: route.targetId,
      sessionId: currentView.run.sessionId,
      prompt: cleanPrompt,
      ...(resolved === undefined ? {} : { executionPrompt: resolved.prompt }),
      pluginSkillIds: resolved?.pluginSkillIds ?? [...pluginSelections],
      conversationSkillIds: [...pluginSelections],
      modelSelection: { ...modelSelection },
      ...(toolInterface === undefined ? {} : { toolInterface }),
      role: cleanRole,
      mode,
      researchDepth,
      researchSources: [...researchSources],
      ...(mode === "goal" ? { goalMaxIterations } : {}),
      maxTurns,
      attachments: [...attachments],
      createdAt: new Date().toISOString(),
      state: "pending",
      error: null,
    };
    const result = enqueueMessage(
      queuedMessagesRef.current,
      message,
      placement,
    );
    if (!result.accepted) {
      setComposerError({
        ...FALLBACK_ACTION_ERROR,
        code: "message_queue_full",
        message:
          result.reason === "thread_full"
            ? "Next up is full for this thread. Edit or delete a queued message first."
            : "The Desktop message queue is full. Send or remove another queued message first.",
        retryable: false,
      });
      return null;
    }
    commitQueuedMessages(result.messages);
    setToolInterfaceChoice(null);
    setPrompt("");
    setAttachments([]);
    setComposerError(null);
    return message;
  }

  function setSlashCommandError(message: string) {
    setComposerError({
      code: "invalid_slash_command",
      message,
      retryable: false,
      outcomeUnknown: false,
      violations: [],
    });
  }

  async function handleDesktopSlashAction(
    action: DesktopSlashAction,
  ): Promise<"clear" | "preserve"> {
    setComposerError(null);
    switch (action.type) {
      case "show_help":
        setPrompt("/");
        pushToast("Choose a supported Desktop command.", "info");
        requestAnimationFrame(() => composerRef.current?.focus());
        return "preserve";
      case "new_work":
        newWork();
        pushToast("New work is ready.", "info");
        return "clear";
      case "open_work_navigation":
        setSurface("work");
        setWorkNavigationOpen(true);
        return "clear";
      case "set_mode":
        if (action.mode === "research" && !desktop.capabilities.research) {
          setSlashCommandError("Research is unavailable for this target.");
          return "preserve";
        }
        if (action.mode === "goal" && !desktop.capabilities.goal) {
          setSlashCommandError("Goal is unavailable for this target.");
          return "preserve";
        }
        if (action.resetPlanRevision) {
          setPlanRevision(null);
        }
        setMode(action.mode);
        pushToast(`${runModeLabel(action.mode)} mode enabled.`, "info");
        return "clear";
      case "toggle_mode": {
        const nextMode: RunMode =
          mode === action.mode ? "execute" : action.mode;
        if (nextMode === "research" && !desktop.capabilities.research) {
          setSlashCommandError("Research is unavailable for this target.");
          return "preserve";
        }
        if (nextMode === "goal" && !desktop.capabilities.goal) {
          setSlashCommandError("Goal is unavailable for this target.");
          return "preserve";
        }
        if (nextMode !== "plan") {
          setPlanRevision(null);
        }
        setMode(nextMode);
        pushToast(`${runModeLabel(nextMode)} mode enabled.`, "info");
        return "clear";
      }
      case "show_mode_status":
        pushToast(
          action.mode === "plan"
            ? mode === "plan"
              ? planRevision === null
                ? "Plan mode is active. The next prompt creates a new durable draft."
                : `Plan mode is revising revision ${planRevision.revision}.`
              : "Plan mode is off."
            : mode === action.mode
              ? `${runModeLabel(action.mode)} mode is active.`
              : `${runModeLabel(action.mode)} mode is off.`,
          "info",
        );
        return "clear";
      case "show_approval_mode":
        pushToast(
          `Desktop permission mode is ${desktop.approvalMode.replace("_", " ")}.`,
          "info",
        );
        return "clear";
      case "set_approval_mode": {
        const selected = desktop.targets.find(
          (target) => target.targetId === desktop.selectedTargetId,
        );
        if (selected?.kind !== "managed_local") {
          setSlashCommandError(
            "Desktop permission commands require a selected Managed Local target.",
          );
          return "preserve";
        }
        const changed = await handleSetApprovalMode(action.mode);
        if (!changed) {
          return "preserve";
        }
        pushToast(
          `Desktop permission mode changed to ${action.mode.replace("_", " ")}.`,
          "success",
        );
        return "clear";
      }
      case "select_surface":
        if (action.surface === "library" && !desktop.capabilities.artifacts) {
          setSlashCommandError("Artifacts are unavailable for this target.");
          return "preserve";
        }
        setWorkNavigationOpen(false);
        if (action.surface === "library") {
          setSurface("work");
          setActiveSessionWorkspaceView("resources");
          return "clear";
        }
        setSurface(action.surface);
        return "clear";
      case "select_session_view":
        setWorkNavigationOpen(false);
        setSurface("work");
        setActiveSessionWorkspaceView(action.view);
        return "clear";
      case "open_tui": {
        const selected = desktop.targets.find(
          (target) => target.targetId === desktop.selectedTargetId,
        );
        if (
          !desktop.capabilities.tui ||
          (!desktop.terminalEnabled && !desktop.terminalConsentPending) ||
          selected?.terminalAvailable !== true
        ) {
          setSlashCommandError(
            "Enable the authenticated local TUI for a ready Managed Local target in Settings.",
          );
          return "preserve";
        }
        await handleOpenTerminal("colossus_tui");
        return "clear";
      }
    }
  }

  async function submitRun(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    await withDictationSend(submitSettledRun);
  }

  async function withDictationSend(action: () => Promise<void>) {
    if (!dictation) {
      await action();
      return;
    }
    if (
      submitInFlight.current ||
      connectingRef.current ||
      dictation.controller.getSnapshot().sending
    )
      return;
    const allowed = await dictation.controller.beginSend();
    try {
      if (allowed) await action();
    } finally {
      dictation.controller.endSend();
    }
  }

  async function submitSettledRun() {
    const expandedPrompt = expandComposerDraft(drafts.read());
    const cleanPrompt = expandedPrompt.trim();
    const slashCommand = parseDesktopSlashCommand(cleanPrompt);
    if (slashCommand.type === "invalid") {
      setSlashCommandError(slashCommand.message);
      return;
    }
    if (slashCommand.type === "action") {
      const disposition = await handleDesktopSlashAction(slashCommand.action);
      if (disposition === "clear") {
        setPrompt("");
      }
      return;
    }
    if (submitInFlight.current || connectingRef.current) {
      return;
    }
    const cleanRole = role.trim();
    if (!canUseToolInterface(toolInterfaceProfile, toolInterface)) {
      reportToolInterfaceError(
        toolInterfaceProfile?.unavailableReason ||
          "Choose an available tool interface for the selected model.",
      );
      return;
    }
    if (
      cleanPrompt.length === 0 ||
      cleanRole.length === 0 ||
      connection.state !== "connected" ||
      !isPromptWithinByteLimit(expandedPrompt)
    ) {
      return;
    }

    const continuationView =
      planRevision === null
        ? activeView
        : chat.views.get(planRevision.sourceRunId);
    const route =
      continuationView === undefined
        ? (targetRoutes.current?.capture() ?? null)
        : (routeForKnownRun(continuationView.run.runId) ?? null);
    if (route === null || targetRoutes.current?.isCurrent(route) !== true) {
      setComposerError({
        ...FALLBACK_ACTION_ERROR,
        code: "disconnected",
        message: "Select a connected Colossus target first.",
      });
      return;
    }
    setConversationFollowRequest((current) => current + 1);
    const continuationQueueLength =
      continuationView === undefined
        ? 0
        : messagesForThread(
            queuedMessagesRef.current,
            route.targetId,
            continuationView.run.sessionId,
          ).length;
    if (
      planRevision === null &&
      continuationView !== undefined &&
      (!isTerminalStatus(continuationView.run.status) ||
        continuationQueueLength > 0)
    ) {
      await enqueueCurrentMessage(continuationView, route, "last");
      return;
    }

    const sessionId =
      activeForkDraft === undefined
        ? (continuationView?.run.sessionId ??
          (browserConversation?.targetId === route.targetId
            ? browserConversation.sessionId
            : undefined))
        : undefined;
    if (sessionId) setThreadQueuePaused(route.targetId, sessionId, false);
    const effectiveMode: RunMode = planRevision === null ? mode : "plan";
    if (effectiveMode === "research" && researchSources.length === 0) {
      setComposerError({
        ...FALLBACK_ACTION_ERROR,
        code: "invalid_argument",
        message: "Select at least one evidence source for Research.",
      });
      return;
    }
    if (
      effectiveMode === "goal" &&
      (!desktop.capabilities.goal ||
        !validGoalIterations(goalMaxIterations) ||
        attachments.length > 0 ||
        activeForkDraft !== undefined)
    ) {
      setComposerError({
        ...FALLBACK_ACTION_ERROR,
        code: "invalid_argument",
        message:
          "Goal mode requires a supported target, 1–50 iterations, and text in the selected conversation. Remove attachments or finish the Aside first.",
      });
      return;
    }
    const fingerprint = operationFingerprint([
      cleanPrompt,
      ...pluginSelections,
      route.targetId,
      sessionId ?? "",
      cleanRole,
      modelSelection.modelProfile ?? "",
      modelSelection.reasoningEffort ?? "",
      toolInterface ?? "",
      effectiveMode,
      ...(effectiveMode === "goal" ? [goalMaxIterations] : []),
      ...(effectiveMode === "research"
        ? [researchDepth, ...researchSources]
        : []),
      maxTurns,
      activeForkDraft?.sourceRunId ?? "",
      activeForkDraft?.id ?? "",
      planRevision?.sourceRunId ?? "",
      planRevision?.planId ?? "",
      planRevision?.revision ?? 0,
      ...attachments.map((attachment) => attachment.artifactId),
    ]);
    const previousRoutedAttempt = createAttempt.current;
    const previousAttempt =
      previousRoutedAttempt !== null &&
      previousRoutedAttempt.targetId === route.targetId
        ? previousRoutedAttempt.attempt
        : null;
    const attempt = stableIdempotentAttempt(previousAttempt, fingerprint);
    createAttempt.current = { targetId: route.targetId, attempt };
    setComposerError(null);
    const result = await performRunSubmission(
      {
        prompt: cleanPrompt,
        pluginSkillIds: [...pluginSelections],
        attachments: [...attachments],
        modelSelection: { ...modelSelection },
        ...(toolInterface === undefined ? {} : { toolInterface }),
        role: cleanRole,
        mode: effectiveMode,
        ...(effectiveMode === "goal" ? { goalMaxIterations } : {}),
        researchDepth,
        researchSources,
        maxTurns,
        idempotencyKey: attempt.key,
        ...(sessionId === undefined ? {} : { sessionId }),
        ...(activeForkDraft === undefined
          ? {}
          : { branch: threadForkBranch(activeForkDraft) }),
        ...(planRevision === null ? {} : { planRevision }),
      },
      route,
    );
    if (result.type === "accepted") {
      if (activeForkDraft !== undefined) {
        const forkTitle = resolveThreadTitle(
          activeForkDraft.spaceId,
          activeForkDraft.id,
          activeForkDraft.title,
        );
        setStoredThreadNames((current) => {
          const next = setThreadName(
            current,
            activeForkDraft.spaceId,
            result.run.sessionId,
            forkTitle,
          );
          storeThreadNames(next);
          return next;
        });
        if (pinnedThreadSessionIds.has(activeForkDraft.id)) {
          updateThreadPin(activeForkDraft.spaceId, activeForkDraft.id, false);
          updateThreadPin(activeForkDraft.spaceId, result.run.sessionId, true);
        }
        updateForkDrafts((current) =>
          current.map((draft) =>
            draft.id === activeForkDraft.id
              ? { ...draft, materializedSessionId: result.run.sessionId }
              : draft,
          ),
        );
      }
      createAttempt.current = null;
      setPrompt("");
      setPlanRevision(null);
      setToolInterfaceChoice(null);
      setAttachments([]);
    } else if (result.type === "failed") {
      if (result.error.code === "tool_interface_unavailable")
        setToolInterfaceChoice(null);
      setComposerError(result.error);
    }
  }

  const deliverQueuedMessage = useCallback(
    async (message: QueuedMessage, route: TargetRoute) => {
      if (queueDeliveryRef.current !== null) {
        return;
      }
      queueDeliveryRef.current = message.id;
      commitQueuedMessages(
        updateQueuedMessage(
          queuedMessagesRef.current,
          message.id,
          (current) => ({ ...current, state: "sending", error: null }),
        ),
      );
      try {
        const result = await performRunSubmission(
          {
            prompt: message.prompt,
            ...(message.executionPrompt === undefined
              ? {}
              : { executionPrompt: message.executionPrompt }),
            pluginSkillIds: message.pluginSkillIds ?? [],
            attachments: message.attachments,
            modelSelection: message.modelSelection ?? {},
            ...(message.toolInterface === undefined
              ? {}
              : { toolInterface: message.toolInterface }),
            role: message.role,
            mode: message.mode,
            ...(message.mode === "goal"
              ? {
                  goalMaxIterations:
                    message.goalMaxIterations ?? DEFAULT_GOAL_ITERATIONS,
                }
              : {}),
            researchDepth: message.researchDepth,
            researchSources: message.researchSources,
            maxTurns: message.maxTurns,
            idempotencyKey: message.idempotencyKey,
            sessionId: message.sessionId,
          },
          route,
        );
        if (result.type === "accepted") {
          commitQueuedMessages(
            removeQueuedMessage(queuedMessagesRef.current, message.id),
          );
          return;
        }
        if (result.type === "failed") {
          commitQueuedMessages(
            updateQueuedMessage(
              queuedMessagesRef.current,
              message.id,
              (current) => ({
                ...current,
                state: "failed",
                error: result.error,
              }),
            ),
          );
          return;
        }
        commitQueuedMessages(
          updateQueuedMessage(
            queuedMessagesRef.current,
            message.id,
            (current) => ({ ...current, state: "pending", error: null }),
          ),
        );
      } finally {
        queueDeliveryRef.current = null;
      }
    },
    [commitQueuedMessages, performRunSubmission],
  );

  async function editQueuedMessage(messageId: string, nextPrompt: string) {
    if (submitInFlight.current || connectingRef.current) return;
    if (!isPromptWithinByteLimit(nextPrompt)) {
      setComposerError({
        ...FALLBACK_ACTION_ERROR,
        code: "prompt_too_large",
        message: `Queued messages must be ${MAX_PROMPT_BYTES.toLocaleString()} UTF-8 bytes or fewer.`,
        retryable: false,
      });
      return;
    }
    const original = queuedMessagesRef.current.find(
      (message) => message.id === messageId,
    );
    const route = targetRoutes.current?.capture() ?? null;
    if (
      original === undefined ||
      route === null ||
      original.targetId !== route.targetId ||
      original.state === "sending" ||
      original.error?.outcomeUnknown === true
    )
      return;
    const sticky =
      original.conversationSkillIds ?? original.pluginSkillIds ?? [];
    let resolved = { prompt: nextPrompt.trim(), pluginSkillIds: [...sticky] };
    if (!FIXTURE_MODE && nextPrompt.trim().startsWith("@")) {
      submitInFlight.current = true;
      setSubmitting(true);
      try {
        resolved = await resolvePluginSelection(
          route.targetId,
          nextPrompt.trim(),
          sticky,
        );
        if (targetRoutes.current?.isCurrent(route) !== true) return;
      } catch (error: unknown) {
        setComposerError(commandError(error));
        return;
      } finally {
        submitInFlight.current = false;
        setSubmitting(false);
      }
    }
    commitQueuedMessages(
      updateQueuedMessage(queuedMessagesRef.current, messageId, (message) =>
        message.state === "sending" || message.error?.outcomeUnknown === true
          ? message
          : {
              ...message,
              prompt: nextPrompt.trim(),
              executionPrompt: resolved.prompt,
              pluginSkillIds: resolved.pluginSkillIds,
              idempotencyKey: crypto.randomUUID(),
              state: "pending",
              error: null,
            },
      ),
    );
    setComposerError(null);
  }

  function deleteQueuedMessage(messageId: string) {
    const message = queuedMessagesRef.current.find(
      (candidate) => candidate.id === messageId,
    );
    if (message?.state === "sending") {
      return;
    }
    commitQueuedMessages(
      removeQueuedMessage(queuedMessagesRef.current, messageId),
    );
  }

  function retryQueuedMessage(messageId: string) {
    commitQueuedMessages(
      updateQueuedMessage(queuedMessagesRef.current, messageId, (message) =>
        message.state === "failed"
          ? { ...message, state: "pending", error: null }
          : message,
      ),
    );
  }

  async function redirectCurrentResponse() {
    if (!canUseToolInterface(toolInterfaceProfile, toolInterface)) return;
    if (submitInFlight.current || connectingRef.current) {
      return;
    }
    const activeView =
      chatRef.current.activeRunId === null
        ? undefined
        : chatRef.current.views.get(chatRef.current.activeRunId);
    if (
      activeView === undefined ||
      isTerminalStatus(activeView.run.status) ||
      !isCancelable(activeView.run.status)
    ) {
      return;
    }
    const route = routeForKnownRun(activeView.run.runId) ?? null;
    if (route === null || targetRoutes.current?.isCurrent(route) !== true) {
      setComposerError({
        ...FALLBACK_ACTION_ERROR,
        code: "disconnected",
        message: "The active response is no longer bound to this target.",
      });
      return;
    }
    const queued = await enqueueCurrentMessage(activeView, route, "next");
    if (queued === null) {
      return;
    }
    setConversationFollowRequest((current) => current + 1);
    if (!(await cancelActiveRun(true))) {
      setComposerError({
        ...FALLBACK_ACTION_ERROR,
        code: "redirect_not_started",
        message:
          "Your guidance is saved in Next up, but the current response could not be stopped. Retry Stop or let it finish.",
      });
    }
  }

  function beginPlanRevision(
    sourceRunId: string,
    planId: string,
    revision: number,
  ) {
    if (submitInFlight.current || connectingRef.current) {
      return;
    }
    const source = chatRef.current.views.get(sourceRunId);
    if (
      source === undefined ||
      !isTerminalStatus(source.run.status) ||
      !canContinuePlanFromRun(
        sourceRunId,
        selectSessionPlans([...chatRef.current.views.values()]),
        true,
      )
    ) {
      setActionError({
        ...FALLBACK_ACTION_ERROR,
        code: "plan_source_unavailable",
        message: "Reload this work before revising its Plan.",
      });
      return;
    }
    setPlanRevision({ sourceRunId, planId, revision });
    setMode("plan");
    setPrompt("");
    setComposerError(null);
    setActionError(null);
    requestAnimationFrame(() => composerRef.current?.focus());
  }

  async function executePlan(
    sourceRunId: string,
    planId: string,
    revision: number,
    strategy: { type: "direct" } | { type: "goal"; maxIterations: number },
  ) {
    if (submitInFlight.current || connectingRef.current) {
      return;
    }
    const source = chatRef.current.views.get(sourceRunId);
    const route = routeForKnownRun(sourceRunId) ?? null;
    if (
      source === undefined ||
      !isTerminalStatus(source.run.status) ||
      !canContinuePlanFromRun(
        sourceRunId,
        selectSessionPlans([...chatRef.current.views.values()]),
        true,
      ) ||
      route === null ||
      targetRoutes.current?.isCurrent(route) !== true
    ) {
      setActionError({
        ...FALLBACK_ACTION_ERROR,
        code: "plan_source_unavailable",
        message: "Reload this work before executing its Plan.",
      });
      return;
    }
    const actionPrompt =
      strategy.type === "direct"
        ? `Approve and execute Plan revision ${revision} once.`
        : `Approve and run Plan revision ${revision} as a bounded Goal with ${strategy.maxIterations} iterations.`;
    const toolInterface =
      toolInterfaceChoice?.key === selectionKey &&
      toolInterfaceChoice.role === source.run.role
        ? toolInterfaceChoice.value
        : undefined;
    const executionProfile = effectiveToolInterfaceProfile(
      desktop.toolInterfaceProfiles?.find(
        (profile) => profile.role === source.run.role,
      ),
      modelSelection.modelProfile
        ? desktop.modelToolCalls?.[modelSelection.modelProfile]
        : undefined,
      desktop.capabilities.codeMode === true,
      strategy.type === "direct",
    );
    if (!canUseToolInterface(executionProfile, toolInterface)) {
      reportToolInterfaceError(
        executionProfile?.unavailableReason ||
          "Choose an available tool interface before executing this Plan.",
      );
      return;
    }
    const fingerprint = operationFingerprint([
      actionPrompt,
      modelSelection.modelProfile ?? "",
      modelSelection.reasoningEffort ?? "",
      toolInterface ?? "",
      route.targetId,
      sourceRunId,
      planId,
      revision,
      strategy.type,
      strategy.type === "goal" ? strategy.maxIterations : 0,
      source.run.role,
      maxTurns,
      ...pluginSelections,
    ]);
    const previousRoutedAttempt = createAttempt.current;
    const previousAttempt =
      previousRoutedAttempt !== null &&
      previousRoutedAttempt.targetId === route.targetId
        ? previousRoutedAttempt.attempt
        : null;
    const attempt = stableIdempotentAttempt(previousAttempt, fingerprint);
    createAttempt.current = {
      targetId: route.targetId,
      attempt,
    };
    const request: CreateRunRequest = {
      ...modelSelection,
      ...(toolInterface === undefined ? {} : { toolInterface }),
      prompt: actionPrompt,
      pluginSkillIds: [...pluginSelections],
      sessionId: source.run.sessionId,
      role: source.run.role,
      mode: "execute",
      planAction: {
        type: "execute",
        sourceRunId,
        expectedRevision: revision,
        strategy,
      },
      maxTurns,
      idempotencyKey: attempt.key,
    };

    submitInFlight.current = true;
    setSubmitting(true);
    setActionError(null);
    setComposerError(null);
    try {
      let run: Run;
      if (FIXTURE_MODE) {
        const now = new Date().toISOString();
        const runId = `fixture-plan-execution-${Date.now()}`;
        run = {
          runId,
          sessionId: source.run.sessionId,
          title: actionPrompt,
          role: source.run.role,
          mode: "execute",
          ...(toolInterface === undefined ? {} : { toolInterface }),
          status: "completed",
          createdAt: now,
          updatedAt: now,
          startedAt: now,
          finishedAt: now,
          lastSequence: 0,
          pendingInteractionCount: 0,
          terminal: {
            type: "result",
            result: {
              output:
                strategy.type === "direct"
                  ? "The selected Plan completed as one policy-bound run."
                  : "The selected Plan was consumed into bounded Goal Mode.",
              planId,
              planRevision: revision + 2,
              planStatus: "executed",
              ...(strategy.type === "goal"
                ? { goalId: `goal-fixture-${Date.now()}` }
                : {}),
              profile: "desktop-showcase",
              modelProfile: "desktop-showcase",
              providerProfile: "fixture-provider",
              model: "fixture",
              elapsedSeconds: 0.2,
            },
          },
          etag: `fixture-etag-${runId}`,
          archived: false,
        };
        const acceptedStatus = FIXTURE_QUERY.get("planExecutionStatus");
        if (acceptedStatus === "queued" || acceptedStatus === "waiting") {
          run = {
            ...run,
            status: acceptedStatus,
            startedAt: null,
            finishedAt: null,
            terminal: null,
          };
        }
      } else {
        run = await createRun(route.targetId, request);
      }
      if (targetRoutes.current?.isCurrent(route) !== true) {
        return;
      }
      createAttempt.current = null;
      setPlanRevision(null);
      setToolInterfaceChoice(null);
      setMode("execute");
      targetRoutes.current.bindRun(run.runId, route);
      dispatch({ type: "upsert_run", run });
      dispatch({
        type: "record_plan_continuation",
        runId: run.runId,
        planId,
        revision,
      });
      dispatch({
        type: "record_local_prompt",
        runId: run.runId,
        prompt: actionPrompt,
      });
      dispatch({ type: "select_run", runId: run.runId });
      if (!FIXTURE_MODE) {
        startWatch(run.runId, 0, route);
      }
    } catch (error: unknown) {
      if (targetRoutes.current?.isCurrent(route) !== true) {
        return;
      }
      const failure = commandError(error);
      markConnectionFailure(failure, route);
      setActionError(failure);
    } finally {
      submitInFlight.current = false;
      setSubmitting(false);
    }
  }

  async function chooseAttachment() {
    const route = targetRoutes.current?.capture() ?? null;
    if (
      route === null ||
      targetRoutes.current?.isCurrent(route) !== true ||
      attachmentBusy ||
      appshots.busy
    ) {
      return;
    }
    setAttachmentBusy(true);
    setComposerError(null);
    try {
      const attachment = await chooseRunAttachment(route.targetId);
      if (
        attachment !== null &&
        targetRoutes.current?.isCurrent(route) === true
      ) {
        setAttachments((current) =>
          current.some((item) => item.artifactId === attachment.artifactId)
            ? current
            : [...current, attachment].slice(0, MAX_DRAFT_ATTACHMENTS),
        );
      }
    } catch (error: unknown) {
      setComposerError(commandError(error));
    } finally {
      setAttachmentBusy(false);
    }
  }

  const loadViewedImage = useCallback(
    async (artifactId: string, thumbnail: boolean) => {
      if (FIXTURE_MODE && FIXTURE_QUERY.get("imageViews") === "1") {
        if (FIXTURE_QUERY.get("imagePreviewError") === "1")
          throw new Error("Image preview unavailable.");
        return developmentFixtures().readFixtureImagePreview(
          artifactId,
          thumbnail,
        );
      }
      const route = targetRoutes.current?.capture() ?? null;
      if (
        route === null ||
        route.targetId !== desktop.selectedTargetId ||
        targetRoutes.current?.isCurrent(route) !== true
      ) {
        throw new Error("Image preview unavailable.");
      }
      const source = await readImageArtifact(
        route.targetId,
        artifactId,
        thumbnail,
      );
      if (targetRoutes.current?.isCurrent(route) !== true)
        throw new Error("Image preview unavailable.");
      return source;
    },
    [desktop.selectedTargetId],
  );

  async function loadArtifactPreview(artifactId: string) {
    if (
      FIXTURE_MODE ||
      artifactId.length === 0 ||
      artifactPreviews.has(artifactId) ||
      artifactPreviewsLoading.has(artifactId)
    ) {
      return;
    }
    const route = targetRoutes.current?.capture() ?? null;
    if (route === null || targetRoutes.current?.isCurrent(route) !== true) {
      return;
    }
    setArtifactPreviewsLoading((current) => {
      const next = new Set(current);
      next.add(artifactId);
      return next;
    });
    setArtifactPreviewFailures((current) => {
      const next = new Map(current);
      next.delete(artifactId);
      return next;
    });
    try {
      const content = await readArtifactContent(route.targetId, artifactId);
      if (targetRoutes.current?.isCurrent(route) !== true) {
        return;
      }
      const lines = content.text.split(/\r?\n/).map((text, index) => ({
        number: index + 1,
        kind: "context" as const,
        text,
      }));
      setArtifactPreviews((current) => {
        const next = new Map(current);
        next.set(artifactId, lines);
        return next;
      });
    } catch (error: unknown) {
      if (targetRoutes.current?.isCurrent(route) === true) {
        const failure = commandError(error);
        setArtifactPreviewFailures((current) => {
          const next = new Map(current);
          next.set(artifactId, failure.message);
          return next;
        });
      }
    } finally {
      setArtifactPreviewsLoading((current) => {
        const next = new Set(current);
        next.delete(artifactId);
        return next;
      });
    }
  }

  async function cancelActiveRun(keepQueueRunning = false): Promise<boolean> {
    if (connectingRef.current || cancelRequest.current !== null) {
      return false;
    }
    const activeView =
      chatRef.current.activeRunId === null
        ? undefined
        : chatRef.current.views.get(chatRef.current.activeRunId);
    if (
      activeView === undefined ||
      activeView.run.controllable === false ||
      !isCancelable(activeView.run.status)
    ) {
      return false;
    }
    const runId = activeView.run.runId;
    const route = routeForKnownRun(runId) ?? null;
    if (route === null || targetRoutes.current?.isCurrent(route) !== true) {
      setActionError({
        ...FALLBACK_ACTION_ERROR,
        code: "disconnected",
        message: "The active run is no longer bound to this target.",
      });
      return false;
    }
    // Pause synchronously before cancellation can publish a terminal event.
    setThreadQueuePaused(
      route.targetId,
      activeView.run.sessionId,
      !keepQueueRunning,
    );
    if (FIXTURE_MODE) {
      const now = new Date().toISOString();
      dispatch({
        type: "upsert_run",
        run: {
          ...activeView.run,
          status: "cancelled",
          updatedAt: now,
          finishedAt: now,
          pendingInteractionCount: 0,
          terminal: {
            type: "cancellation",
            cancellation: { turn: 1, message: "Stopped in the UI showcase." },
          },
        },
      });
      return true;
    }

    const attemptKey = `${route.targetId}:${runId}`;
    const fingerprint = operationFingerprint([route.targetId, runId, "cancel"]);
    const attempt = stableIdempotentAttempt(
      cancelAttempts.current.get(attemptKey) ?? null,
      fingerprint,
    );
    cancelAttempts.current = withBoundedEntry(
      cancelAttempts.current,
      attemptKey,
      attempt,
    );
    const requestToken = Symbol("cancel-run");
    cancelRequest.current = requestToken;
    setCancelling(true);
    setActionError(null);
    try {
      const run = await cancelRun(route.targetId, {
        runId,
        idempotencyKey: attempt.key,
        ...operationDiscoveryProof(route.targetId, runId),
      });
      if (targetRoutes.current?.isCurrent(route) !== true) {
        return false;
      }
      dispatch({ type: "upsert_run", run });
      startWatch(runId, activeView.lastSequence, route);
      return true;
    } catch (error: unknown) {
      if (targetRoutes.current?.isCurrent(route) !== true) {
        return false;
      }
      const failure = commandError(error);
      markConnectionFailure(failure, route);
      setActionError(failure);
      return false;
    } finally {
      if (cancelRequest.current === requestToken) {
        cancelRequest.current = null;
        setCancelling(false);
      }
    }
  }

  const handleInteraction = useCallback(
    async (interaction: Interaction, response: InteractionAnswer) => {
      if (FIXTURE_MODE) {
        void response;
        dispatch({
          type: "interaction_resolved",
          interaction: { ...interaction, status: "answered" },
        });
        return;
      }
      if (connectingRef.current) {
        throw new CommandFailure({
          ...FALLBACK_ACTION_ERROR,
          code: "busy",
          message: "Wait for the current connection operation to finish.",
        });
      }
      const route = routeForKnownRun(interaction.runId) ?? null;
      if (route === null || targetRoutes.current?.isCurrent(route) !== true) {
        throw new CommandFailure({
          ...FALLBACK_ACTION_ERROR,
          code: "disconnected",
          message: "The interaction is no longer bound to this target.",
        });
      }
      const fingerprint = operationFingerprint([
        route.targetId,
        interaction.runId,
        interaction.interactionId,
        interaction.etag,
        response,
      ]);
      const attemptKey = `${route.targetId}:${interaction.interactionId}`;
      const attempt = stableIdempotentAttempt(
        responseAttempts.current.get(attemptKey) ?? null,
        fingerprint,
      );
      responseAttempts.current = withBoundedEntry(
        responseAttempts.current,
        attemptKey,
        attempt,
      );

      try {
        const resolved = await respondInteraction(route.targetId, {
          runId: interaction.runId,
          interactionId: interaction.interactionId,
          etag: interaction.etag,
          idempotencyKey: attempt.key,
          response,
          ...operationDiscoveryProof(route.targetId, interaction.runId),
        });
        if (targetRoutes.current?.isCurrent(route) !== true) {
          return;
        }
        responseAttempts.current.delete(attemptKey);
        dispatch({ type: "interaction_resolved", interaction: resolved });
        const cursor =
          chatRef.current.views.get(interaction.runId)?.lastSequence ?? 0;
        startWatch(interaction.runId, cursor, route);
      } catch (error: unknown) {
        if (targetRoutes.current?.isCurrent(route) !== true) {
          return;
        }
        const failure = commandError(error);
        markConnectionFailure(failure, route);
        throw error instanceof CommandFailure
          ? error
          : new CommandFailure(failure);
      }
    },
    [markConnectionFailure, startWatch],
  );

  function asideIsCurrent(route: TargetRoute): boolean {
    return (
      currentAsideScope.current === asideScope &&
      targetRoutes.current?.isCurrent(route) === true
    );
  }

  async function loadAsides(parentSessionId: string) {
    const route = targetRoutes.current?.capture() ?? null;
    if (
      route === null ||
      parentSessionId !== asideScope.parent ||
      !asideIsCurrent(route)
    ) {
      return;
    }
    setAsideError(null);
    if (FIXTURE_MODE) {
      return;
    }
    try {
      const history = await listAsides(route.targetId, parentSessionId);
      if (asideIsCurrent(route))
        setAsideHistory(
          history.filter((aside) => aside.parentSessionId === parentSessionId),
        );
    } catch (error: unknown) {
      if (asideIsCurrent(route)) setAsideError(commandError(error));
    }
  }

  async function createAsideRun(
    promptText: string,
    draft: AsideDraft,
  ): Promise<boolean> {
    const route = targetRoutes.current?.capture() ?? null;
    const sourceView = chatRef.current.views.get(draft.sourceRunId);
    if (
      route === null ||
      sourceView === undefined ||
      sourceView.run.sessionId !== asideScope.parent ||
      !asideIsCurrent(route) ||
      asideBusy
    ) {
      return false;
    }
    const visiblePrompt =
      draft.quote === ""
        ? promptText
        : `Regarding this excerpt:\n\n${draft.quote}\n\n${promptText}`;
    if (!isPromptWithinByteLimit(visiblePrompt)) {
      setAsideError({
        ...FALLBACK_ACTION_ERROR,
        code: "prompt_too_large",
        message: `Aside messages must be ${MAX_PROMPT_BYTES.toLocaleString()} UTF-8 bytes or fewer, including selected text.`,
        retryable: false,
      });
      return false;
    }
    const fingerprint = operationFingerprint([
      route.targetId,
      draft.sourceRunId,
      visiblePrompt,
      modelSelection.modelProfile ?? "",
      modelSelection.reasoningEffort ?? "",
    ]);
    const previous =
      asideCreateAttempt.current?.targetId === route.targetId
        ? asideCreateAttempt.current.attempt
        : null;
    const attempt = stableIdempotentAttempt(previous, fingerprint);
    asideCreateAttempt.current = { targetId: route.targetId, attempt };
    setAsideBusy(true);
    setAsideError(null);
    try {
      let run: Run;
      if (FIXTURE_MODE) {
        const now = new Date().toISOString();
        const identity = crypto.randomUUID();
        run = {
          ...sourceView.run,
          runId: `fixture-aside-${identity}`,
          sessionId: `fixture-aside-session-${identity}`,
          title: safeDisplayLabel(promptText, "Untitled Aside", 80),
          status: "completed",
          createdAt: now,
          updatedAt: now,
          startedAt: now,
          finishedAt: now,
          lastSequence: 0,
          pendingInteractionCount: 0,
          terminal: {
            type: "result",
            result: {
              output:
                "This is a separate Aside response. The main thread remains unchanged.",
              profile: "desktop-showcase",
              modelProfile: "desktop-showcase",
              providerProfile: "fixture-provider",
              model: "fixture",
              elapsedSeconds: 0.1,
            },
          },
          etag: `fixture-etag-${identity}`,
          archived: false,
        };
      } else {
        run = await createRun(route.targetId, {
          prompt: visiblePrompt,
          ...modelSelection,
          role: sourceView.run.role,
          mode: "execute",
          maxTurns: USE_CONFIGURED_MAX_TURNS,
          idempotencyKey: attempt.key,
          branch: {
            sourceRunId: draft.sourceRunId,
          },
        });
      }
      if (!asideIsCurrent(route)) {
        return false;
      }
      targetRoutes.current?.bindRun(run.runId, route);
      dispatchAside({ type: "upsert_run", run });
      setConversationModels((current) => ({
        ...current,
        [pluginSelectionKey(route.targetId, run.sessionId)]: {
          ...modelSelection,
        },
      }));
      dispatchAside({
        type: "record_local_prompt",
        runId: run.runId,
        prompt: visiblePrompt,
      });
      dispatchAside({ type: "select_run", runId: run.runId });
      setAsideReadOnly(false);
      asideCreateAttempt.current = null;
      startAsideWatch(run.runId, 0, route);
      return true;
    } catch (error: unknown) {
      if (asideIsCurrent(route)) setAsideError(commandError(error));
      return false;
    } finally {
      if (currentAsideScope.current === asideScope) setAsideBusy(false);
    }
  }

  async function continueAsideRun(
    promptText: string,
    current: RunView,
  ): Promise<boolean> {
    const route = routeForKnownRun(current.run.runId) ?? null;
    if (
      route === null ||
      !asideIsCurrent(route) ||
      asideBusy ||
      !isTerminalStatus(current.run.status)
    ) {
      return false;
    }
    if (!isPromptWithinByteLimit(promptText)) {
      setAsideError({
        ...FALLBACK_ACTION_ERROR,
        code: "prompt_too_large",
        message: `Aside messages must be ${MAX_PROMPT_BYTES.toLocaleString()} UTF-8 bytes or fewer.`,
        retryable: false,
      });
      return false;
    }
    setAsideBusy(true);
    setAsideError(null);
    const asideModelSelection =
      conversationModels[
        pluginSelectionKey(route.targetId, current.run.sessionId)
      ] ?? {};
    const fingerprint = operationFingerprint([
      route.targetId,
      current.run.sessionId,
      promptText,
      asideModelSelection.modelProfile ?? "",
      asideModelSelection.reasoningEffort ?? "",
    ]);
    const previous =
      asideCreateAttempt.current?.targetId === route.targetId
        ? asideCreateAttempt.current.attempt
        : null;
    const attempt = stableIdempotentAttempt(previous, fingerprint);
    asideCreateAttempt.current = { targetId: route.targetId, attempt };
    try {
      const run = FIXTURE_MODE
        ? {
            ...current.run,
            runId: `fixture-aside-${crypto.randomUUID()}`,
            title: safeDisplayLabel(promptText, "Untitled Aside", 80),
            createdAt: new Date().toISOString(),
            updatedAt: new Date().toISOString(),
          }
        : await createRun(route.targetId, {
            ...asideModelSelection,
            prompt: promptText,
            sessionId: current.run.sessionId,
            role: current.run.role,
            mode: "execute",
            maxTurns: USE_CONFIGURED_MAX_TURNS,
            idempotencyKey: attempt.key,
          });
      if (!asideIsCurrent(route)) {
        return false;
      }
      targetRoutes.current?.bindRun(run.runId, route);
      dispatchAside({ type: "upsert_run", run });
      dispatchAside({
        type: "record_local_prompt",
        runId: run.runId,
        prompt: promptText,
      });
      dispatchAside({ type: "select_run", runId: run.runId });
      setAsideReadOnly(false);
      asideCreateAttempt.current = null;
      startAsideWatch(run.runId, 0, route);
      return true;
    } catch (error: unknown) {
      if (asideIsCurrent(route)) setAsideError(commandError(error));
      return false;
    } finally {
      if (currentAsideScope.current === asideScope) setAsideBusy(false);
    }
  }

  async function openAside(aside: Aside) {
    if (aside.parentSessionId !== asideScope.parent) return;
    const route = targetRoutes.current?.capture() ?? null;
    if (route === null || !asideIsCurrent(route)) {
      return;
    }
    setAsideBusy(true);
    setAsideError(null);
    try {
      const details = FIXTURE_MODE
        ? { run: aside.run, pendingInteractions: [] }
        : await readDiscoveredRun(route.targetId, { runId: aside.run.runId });
      if (!asideIsCurrent(route)) {
        return;
      }
      targetRoutes.current?.bindRun(details.run.runId, route);
      watchedAsides.current.clear();
      dispatchAside({ type: "reset" });
      dispatchAside({ type: "hydrate_run", details });
      dispatchAside({ type: "select_run", runId: details.run.runId });
      setAsideReadOnly(aside.closed || details.run.archived);
      watchConversation(details.run.runId, 0, route, true, details.run);
    } catch (error: unknown) {
      if (asideIsCurrent(route)) setAsideError(commandError(error));
    } finally {
      if (currentAsideScope.current === asideScope) setAsideBusy(false);
    }
  }

  async function closeAside(current: RunView | undefined): Promise<boolean> {
    if (current === undefined) {
      watchedAsides.current.clear();
      dispatchAside({ type: "reset" });
      setAsideReadOnly(false);
      return true;
    }
    const route = routeForKnownRun(current.run.runId) ?? null;
    if (route === null || !asideIsCurrent(route)) {
      return false;
    }
    setAsideBusy(true);
    setAsideError(null);
    try {
      let run = current.run;
      if (!isTerminalStatus(run.status) && !FIXTURE_MODE) {
        const sourceRun = run;
        const cancelled = await cancelRun(route.targetId, {
          runId: sourceRun.runId,
          idempotencyKey: crypto.randomUUID(),
          ...historyOperationProof(sourceRun.runId, [sourceRun]),
        });
        if (!asideIsCurrent(route)) return false;
        run = cancelled;
        for (
          let attempt = 0;
          attempt < 40 && !isTerminalStatus(run.status);
          attempt += 1
        ) {
          await new Promise((resolve) => window.setTimeout(resolve, 250));
          if (!asideIsCurrent(route)) return false;
          run = (await readDiscoveredRun(route.targetId, { runId: run.runId }))
            .run;
        }
      }
      if (!asideIsCurrent(route)) return false;
      if (!isTerminalStatus(run.status) && !FIXTURE_MODE) {
        throw new Error(
          "The Aside is still stopping. Try closing it again shortly.",
        );
      }
      if (!FIXTURE_MODE) {
        const sourceRun = run;
        await archiveThread(route.targetId, {
          runId: sourceRun.runId,
          idempotencyKey: crypto.randomUUID(),
          ...historyOperationProof(sourceRun.runId, [sourceRun, current.run]),
        });
        if (!asideIsCurrent(route)) return false;
      }
      watchedAsides.current.clear();
      dispatchAside({ type: "reset" });
      setAsideReadOnly(false);
      if (activeRun !== undefined) {
        await loadAsides(activeRun.sessionId);
      }
      return asideIsCurrent(route);
    } catch (error: unknown) {
      if (asideIsCurrent(route)) setAsideError(commandError(error));
      return false;
    } finally {
      if (currentAsideScope.current === asideScope) setAsideBusy(false);
    }
  }

  async function respondAside(
    interaction: Interaction,
    response: InteractionAnswer,
  ) {
    if (FIXTURE_MODE) {
      dispatchAside({
        type: "interaction_resolved",
        interaction: { ...interaction, status: "answered" },
      });
      return;
    }
    const route = routeForKnownRun(interaction.runId) ?? null;
    if (route === null || !asideIsCurrent(route)) {
      return;
    }
    const resolved = await respondInteraction(route.targetId, {
      runId: interaction.runId,
      interactionId: interaction.interactionId,
      etag: interaction.etag,
      idempotencyKey: crypto.randomUUID(),
      response,
      ...historyOperationProof(
        interaction.runId,
        [...asideChat.views.values()].map((view) => view.run),
      ),
    });
    if (!asideIsCurrent(route)) return;
    dispatchAside({ type: "interaction_resolved", interaction: resolved });
    const cursor = asideChat.views.get(interaction.runId)?.lastSequence ?? 0;
    startAsideWatch(interaction.runId, cursor, route);
  }

  async function handleChooseWorkspace() {
    if (connectingRef.current || submitInFlight.current) {
      return;
    }
    const generation = targetRoutes.current?.captureGeneration() ?? 0;
    connectingRef.current = true;
    setConnecting(true);
    setActionError(null);
    try {
      if (FIXTURE_MODE) {
        setShowOnboarding(true);
        return;
      }
      const workspace = await chooseWorkspace();
      if (
        workspace === null ||
        targetRoutes.current?.isGenerationCurrent(generation) !== true
      ) {
        return;
      }
      invalidateTargetRoute();
      const status = await desktopStatus();
      const next =
        status.workspace === null
          ? {
              ...status,
              workspace,
              managedState: "needs_provider" as const,
            }
          : status;
      await acceptDesktopStatus(next, true);
      setShowOnboarding(true);
    } catch (error: unknown) {
      const failure = commandError(error);
      setActionError(failure);
    } finally {
      connectingRef.current = false;
      setConnecting(false);
    }
  }

  async function resyncDesktopAfterFailedMutation() {
    if (FIXTURE_MODE) {
      return;
    }
    try {
      await acceptDesktopStatus(await desktopStatus(), false);
    } catch (error: unknown) {
      markConnectionFailure(commandError(error));
    }
  }

  async function handleConfigureManaged(
    request: ConfigureManagedRuntimeRequest,
  ): Promise<boolean> {
    if (connectingRef.current || submitInFlight.current) {
      return false;
    }
    connectingRef.current = true;
    if (!FIXTURE_MODE) {
      invalidateTargetRoute();
    }
    setConnecting(true);
    setActionError(null);
    try {
      if (FIXTURE_MODE) {
        setDesktop((current) => ({
          ...current,
          terminalEnabled: true,
          provider: {
            configured: true,
            kind: request.providerKind,
            model: request.model,
          },
          accessProfile: request.accessProfile,
          executionBoundary: request.executionBoundary,
        }));
        setShowOnboarding(false);
        return true;
      }
      const status = await configureManagedRuntime(request);
      await acceptDesktopStatus(status, true);
      const failure = managedSetupLaunchFailure(status);
      setShowOnboarding(failure !== null);
      setActionError(failure);
      return failure === null;
    } catch (error: unknown) {
      const failure = commandError(error);
      markConnectionFailure(failure);
      setActionError(failure);
      await resyncDesktopAfterFailedMutation();
      return false;
    } finally {
      connectingRef.current = false;
      setConnecting(false);
    }
  }

  async function handleApplyManagedModelConfiguration(
    request: ApplyManagedModelConfigurationRequest,
  ): Promise<boolean> {
    if (connectingRef.current || submitInFlight.current) {
      return false;
    }
    connectingRef.current = true;
    if (!FIXTURE_MODE) {
      invalidateTargetRoute();
    }
    setConnecting(true);
    setActionError(null);
    try {
      if (FIXTURE_MODE) {
        const primaryProfile = request.roles.primary;
        const primaryModel = request.models.find(
          (model) => model.profile === primaryProfile,
        );
        const primaryProvider = request.providers.find(
          (provider) => provider.profile === primaryModel?.providerProfile,
        );
        setDesktop((current) => ({
          ...current,
          provider: {
            configured:
              primaryModel !== undefined && primaryProvider !== undefined,
            kind: primaryProvider?.providerKind ?? null,
            model: primaryModel?.model ?? "",
          },
          managedModelConfiguration: {
            providers: request.providers.map((provider) => ({
              profile: provider.profile,
              providerKind: provider.providerKind,
              baseUrl: provider.baseUrl,
              hasCredential: provider.credentialAction !== "none",
              timeoutMs: provider.timeoutMs,
              effectiveTimeoutMs:
                provider.timeoutMs ??
                automaticProviderTimeoutMs(provider.baseUrl),
            })),
            models: request.models,
            roles: request.roles,
          },
          accessProfile: request.accessProfile,
          executionBoundary: request.executionBoundary,
        }));
        setShowOnboarding(false);
        return true;
      }
      const status = await applyManagedModelConfiguration(request);
      await acceptDesktopStatus(status, true);
      const failure = managedSetupLaunchFailure(status);
      setShowOnboarding(failure !== null);
      setActionError(failure);
      return failure === null;
    } catch (error: unknown) {
      const failure = commandError(error);
      markConnectionFailure(failure);
      setActionError(failure);
      await resyncDesktopAfterFailedMutation();
      return false;
    } finally {
      connectingRef.current = false;
      setConnecting(false);
    }
  }

  useEffect(() => {
    const refreshSetup = () => {
      void desktopStatus()
        .then((status) => acceptDesktopStatus(status, true))
        .catch((error: unknown) => setActionError(commandError(error)));
    };
    window.addEventListener("colossus-setup-refresh", refreshSetup);
    return () =>
      window.removeEventListener("colossus-setup-refresh", refreshSetup);
  });

  async function handleCodexLogin() {
    if (connectingRef.current || submitInFlight.current) {
      return;
    }
    connectingRef.current = true;
    setConnecting(true);
    setActionError(null);
    try {
      const codexAuth = FIXTURE_MODE
        ? {
            state: "signed_in" as const,
            message: "Fixture ChatGPT account connected.",
          }
        : await codexAuthLogin();
      const status = { ...desktopRef.current, codexAuth };
      desktopRef.current = status;
      setDesktop(status);
    } catch (error: unknown) {
      setActionError(commandError(error));
      await resyncDesktopAfterFailedMutation();
    } finally {
      connectingRef.current = false;
      setConnecting(false);
    }
  }

  async function handleCodexLogout() {
    if (connectingRef.current || submitInFlight.current) {
      return;
    }
    connectingRef.current = true;
    setConnecting(true);
    setActionError(null);
    try {
      const codexAuth = FIXTURE_MODE
        ? {
            state: "signed_out" as const,
            message:
              "Sign in with ChatGPT to use the Codex subscription provider.",
          }
        : await codexAuthLogout();
      const status = { ...desktopRef.current, codexAuth };
      desktopRef.current = status;
      setDesktop(status);
    } catch (error: unknown) {
      setActionError(commandError(error));
      await resyncDesktopAfterFailedMutation();
    } finally {
      connectingRef.current = false;
      setConnecting(false);
    }
  }

  async function handleManagedSelfTest() {
    if (FIXTURE_MODE) {
      return;
    }
    if (connectingRef.current || submitInFlight.current) {
      throw new Error("Another desktop operation is already in progress.");
    }
    connectingRef.current = true;
    setConnecting(true);
    setActionError(null);
    try {
      await runManagedSelfTest();
    } catch (error: unknown) {
      const failure = commandError(error);
      setActionError(failure);
      throw new Error(failure.message);
    } finally {
      connectingRef.current = false;
      setConnecting(false);
    }
  }

  async function handleCheckDesktopUpdate() {
    if (FIXTURE_MODE) {
      setUpdateMessage(
        "Development fixtures do not advertise an update channel.",
      );
      return;
    }
    setUpdateChecking(true);
    setUpdateMessage("");
    setActionError(null);
    try {
      const result = await checkDesktopUpdate();
      setDesktop((current) => ({
        ...current,
        capabilities: {
          ...current.capabilities,
          updateAvailable: result.available,
        },
      }));
      setUpdateMessage(
        !result.configured
          ? "This build does not advertise an update channel."
          : result.available && result.version !== null
            ? `Colossus Desktop ${result.version} is available.`
            : `Colossus Desktop ${result.currentVersion} is up to date.`,
      );
    } catch (error: unknown) {
      const failure = commandError(error);
      setActionError(failure);
      setUpdateMessage("The signed update channel could not be checked.");
    } finally {
      setUpdateChecking(false);
    }
  }

  async function handleInstallDesktopUpdate() {
    if (FIXTURE_MODE) {
      return;
    }
    setUpdateChecking(true);
    setActionError(null);
    try {
      const installed = await installDesktopUpdate();
      setUpdateMessage(
        installed
          ? "The verified update was installed. Restart Colossus Desktop to use it."
          : "The update was not installed.",
      );
    } catch (error: unknown) {
      const failure = commandError(error);
      setActionError(failure);
      setUpdateMessage("The update could not be verified or installed.");
    } finally {
      setUpdateChecking(false);
    }
  }

  async function handleSelectTarget(targetId: string) {
    setConversationSkills({});
    if (
      targetId === desktop.selectedTargetId ||
      connectingRef.current ||
      submitInFlight.current
    ) {
      return;
    }
    connectingRef.current = true;
    if (!FIXTURE_MODE) {
      invalidateTargetRoute();
    }
    setConnecting(true);
    setActionError(null);
    try {
      const status = FIXTURE_MODE ? desktop : await selectTarget(targetId);
      await acceptDesktopStatus(status, true);
      setSurface("work");
    } catch (error: unknown) {
      const failure = commandError(error);
      markConnectionFailure(failure);
      setActionError(failure);
      await resyncDesktopAfterFailedMutation();
    } finally {
      connectingRef.current = false;
      setConnecting(false);
    }
  }

  async function handleSelectSpace(spaceId: string) {
    if (
      spaceId === desktop.selectedSpaceId ||
      connectingRef.current ||
      submitInFlight.current
    ) {
      setWorkNavigationOpen(false);
      return;
    }
    const requestedSpace = desktopRef.current.spaces.find(
      (space) => space.spaceId === spaceId,
    );
    setSpaceStartup({
      spaceId,
      displayName: requestedSpace?.displayName ?? "Workspace",
    });
    connectingRef.current = true;
    if (!FIXTURE_MODE) {
      invalidateTargetRoute();
    }
    setConnecting(true);
    setActionError(null);
    try {
      if (FIXTURE_MODE) {
        if (requestedSpace === undefined) {
          return;
        }
        const status: DesktopStatus = {
          ...desktopRef.current,
          selectedSpaceId: spaceId,
          selectedTargetId: requestedSpace.targetId,
          connection: {
            ...desktopRef.current.connection,
            targetId: requestedSpace.targetId,
          },
          workspace: {
            workspaceId:
              desktopRef.current.targets.find(
                (target) => target.targetId === requestedSpace.targetId,
              )?.workspace?.workspaceId ?? requestedSpace.spaceId,
            displayName: requestedSpace.displayName,
            displayPath: requestedSpace.displayPath,
          },
          spaces: desktopRef.current.spaces.map((space) => ({
            ...space,
            selected: space.spaceId === spaceId,
          })),
        };
        desktopRef.current = status;
        setDesktop(status);
        setSurface("work");
        setWorkNavigationOpen(false);
        return;
      }
      const status = await selectSpace(spaceId);
      await acceptDesktopStatus(status, true);
      setShowOnboarding(managedOnboardingRequired(status));
      setSurface("work");
      setWorkNavigationOpen(false);
    } catch (error: unknown) {
      const failure = commandError(error);
      markConnectionFailure(failure);
      setActionError(failure);
      await resyncDesktopAfterFailedMutation();
    } finally {
      connectingRef.current = false;
      setConnecting(false);
      setSpaceStartup(null);
    }
  }

  async function handleCreateSpace() {
    if (connectingRef.current || submitInFlight.current) {
      return;
    }
    setSpaceStartup({ spaceId: null, displayName: "New Workspace" });
    connectingRef.current = true;
    setConnecting(true);
    setActionError(null);
    try {
      if (FIXTURE_MODE) {
        return;
      }
      const status = await createSpace();
      if (status === null) {
        return;
      }
      invalidateTargetRoute();
      await acceptDesktopStatus(status, true);
      setShowOnboarding(managedOnboardingRequired(status));
      setSurface("work");
    } catch (error: unknown) {
      const failure = commandError(error);
      setActionError(failure);
      await resyncDesktopAfterFailedMutation();
    } finally {
      connectingRef.current = false;
      setConnecting(false);
      setSpaceStartup(null);
    }
  }

  async function handleRenameSpace(spaceId: string, displayName: string) {
    if (connectingRef.current || submitInFlight.current) {
      return;
    }
    connectingRef.current = true;
    setConnecting(true);
    setActionError(null);
    try {
      if (!FIXTURE_MODE) {
        await acceptDesktopStatus(
          await renameSpace(spaceId, displayName),
          false,
        );
      }
    } catch (error: unknown) {
      setActionError(commandError(error));
      await resyncDesktopAfterFailedMutation();
    } finally {
      connectingRef.current = false;
      setConnecting(false);
    }
  }

  async function handleArchiveSpace(spaceId: string) {
    if (connectingRef.current || submitInFlight.current) {
      return;
    }
    connectingRef.current = true;
    setConnecting(true);
    setActionError(null);
    const displayName =
      desktopRef.current.spaces.find((space) => space.spaceId === spaceId)
        ?.displayName ?? "Workspace";
    setSpaceActionFeedback({
      tone: "progress",
      message: `Archiving ${displayName}…`,
    });
    try {
      if (FIXTURE_MODE) {
        const wasSelected = desktopRef.current.selectedSpaceId === spaceId;
        const status = projectSpaceArchived(desktopRef.current, spaceId);
        desktopRef.current = status;
        setDesktop(status);
        if (wasSelected) {
          invalidateTargetRoute();
          dispatch({ type: "reset" });
        }
        setSpaceActionFeedback({
          tone: "success",
          message: `Archived ${displayName}.`,
        });
        return;
      }
      const wasSelected = desktopRef.current.selectedSpaceId === spaceId;
      if (wasSelected) {
        invalidateTargetRoute();
      }
      const status = await archiveSpace(spaceId);
      await acceptDesktopStatus(status, wasSelected);
      setShowOnboarding(managedOnboardingRequired(status));
      setSpaceActionFeedback({
        tone: "success",
        message: `Archived ${displayName}.`,
      });
    } catch (error: unknown) {
      const failure = commandError(error);
      setActionError(failure);
      setSpaceActionFeedback({ tone: "error", message: failure.message });
      await resyncDesktopAfterFailedMutation();
    } finally {
      connectingRef.current = false;
      setConnecting(false);
    }
  }

  async function handleRestoreSpace(spaceId: string) {
    if (connectingRef.current || submitInFlight.current) {
      return;
    }
    connectingRef.current = true;
    setConnecting(true);
    setActionError(null);
    const displayName =
      desktopRef.current.spaces.find((space) => space.spaceId === spaceId)
        ?.displayName ?? "Workspace";
    setSpaceActionFeedback({
      tone: "progress",
      message: `Restoring ${displayName}…`,
    });
    try {
      if (FIXTURE_MODE) {
        const status = projectSpaceRestored(desktopRef.current, spaceId);
        desktopRef.current = status;
        setDesktop(status);
      } else {
        await acceptDesktopStatus(await restoreSpace(spaceId), false);
      }
      setSpaceActionFeedback({
        tone: "success",
        message: `Restored ${displayName}. Select it when you’re ready.`,
      });
    } catch (error: unknown) {
      const failure = commandError(error);
      setActionError(failure);
      setSpaceActionFeedback({ tone: "error", message: failure.message });
      await resyncDesktopAfterFailedMutation();
    } finally {
      connectingRef.current = false;
      setConnecting(false);
    }
  }

  async function handleSelectSearchResult(result: SpaceSearchResult) {
    if (connectingRef.current || submitInFlight.current) {
      return;
    }
    if (FIXTURE_MODE) {
      if (desktopRef.current.selectedSpaceId !== result.spaceId) {
        await handleSelectSpace(result.spaceId);
      }
      const run = chatRef.current.recentRuns.find(
        (candidate) => candidate.runId === result.runId,
      );
      if (run !== undefined) {
        await openRun(run);
      }
      return;
    }

    const startsAnotherSpace =
      result.archived || desktopRef.current.selectedSpaceId !== result.spaceId;
    if (startsAnotherSpace) {
      setSpaceStartup({
        spaceId: result.spaceId,
        displayName: result.spaceName,
      });
    }
    connectingRef.current = true;
    setConnecting(true);
    setActionError(null);
    setRunLoadError("");
    try {
      let status = desktopRef.current;
      if (result.archived) {
        status = await restoreSpace(result.spaceId);
      }
      if (status.selectedSpaceId !== result.spaceId) {
        invalidateTargetRoute();
        status = await selectSpace(result.spaceId);
        await acceptDesktopStatus(status, true);
      } else if (result.archived) {
        await acceptDesktopStatus(status, false);
      }

      const route = targetRoutes.current?.capture() ?? null;
      if (
        route === null ||
        route.targetId !== result.targetId ||
        targetRoutes.current?.isCurrent(route) !== true
      ) {
        throw new CommandFailure({
          ...FALLBACK_ACTION_ERROR,
          code: "target_changed",
          message: "The Workspace changed before the thread could be opened.",
        });
      }
      await readConversation(result, route, {
        select: true,
        reset: startsAnotherSpace,
      });
    } catch (error: unknown) {
      const failure = commandError(error);
      markConnectionFailure(failure);
      setRunLoadError(failure.message);
      await resyncDesktopAfterFailedMutation();
    } finally {
      connectingRef.current = false;
      setConnecting(false);
      if (startsAnotherSpace) {
        setSpaceStartup(null);
      }
    }
  }

  function removeArchivedSession(sessionId: string) {
    const { activeRunId, views } = chatRef.current;
    if (
      activeRunId !== null &&
      views.get(activeRunId)?.run.sessionId === sessionId
    ) {
      dictation?.controller.reset();
      setActiveSessionWorkspaceView("conversation");
    }
    dispatch({ type: "remove_session", sessionId });
  }

  async function handleArchiveThread(run: Run) {
    const forkDraft = threadForkDrafts.find(
      (draft) =>
        draft.id === run.runId &&
        draft.spaceId === desktopRef.current.selectedSpaceId,
    );
    if (forkDraft !== undefined) {
      if (connectingRef.current || submitInFlight.current) return;
      updateForkDrafts((current) =>
        current.filter((draft) => draft.id !== forkDraft.id),
      );
      setForkPreviewViews((current) => {
        const next = new Map(current);
        next.delete(forkDraft.id);
        return next;
      });
      if (chatRef.current.activeRunId === forkDraft.id) newWork();
      updateThreadPin(forkDraft.spaceId, forkDraft.id, false);
      return;
    }
    if (
      connectingRef.current ||
      submitInFlight.current ||
      threadLifecycleBusySessionId !== null
    ) {
      return;
    }
    if (!isTerminalStatus(run.status)) {
      setActionError({
        ...FALLBACK_ACTION_ERROR,
        code: "invalid_state",
        message: "Finish or cancel this thread before archiving it.",
      });
      return;
    }
    if (
      queuedMessagesRef.current.some(
        (message) => message.sessionId === run.sessionId,
      )
    ) {
      setActionError({
        ...FALLBACK_ACTION_ERROR,
        code: "thread_has_queued_messages",
        message:
          "Let Next up finish, or delete its queued messages, before archiving this thread.",
        retryable: false,
      });
      return;
    }
    const spaceId = desktopRef.current.selectedSpaceId;
    if (FIXTURE_MODE) {
      if (spaceId !== null) {
        updateThreadPin(spaceId, run.sessionId, false);
      }
      removeArchivedSession(run.sessionId);
      return;
    }
    const route = routeForKnownRun(run.runId) ?? null;
    if (route === null || targetRoutes.current?.isCurrent(route) !== true) {
      setActionError({
        ...FALLBACK_ACTION_ERROR,
        code: "target_changed",
        message: "The thread is no longer bound to the selected Workspace.",
      });
      return;
    }
    const attemptKey = `${route.targetId}:${run.sessionId}:archive`;
    const attempt = stableIdempotentAttempt(
      threadLifecycleAttempts.current.get(attemptKey) ?? null,
      operationFingerprint([route.targetId, run.sessionId, "archive"]),
    );
    threadLifecycleAttempts.current = withBoundedEntry(
      threadLifecycleAttempts.current,
      attemptKey,
      attempt,
    );
    setThreadLifecycleBusySessionId(run.sessionId);
    setActionError(null);
    try {
      await archiveThread(route.targetId, {
        runId: run.runId,
        idempotencyKey: attempt.key,
        ...operationDiscoveryProof(route.targetId, run.runId),
      });
      threadLifecycleAttempts.current = withoutEntry(
        threadLifecycleAttempts.current,
        attemptKey,
      );
      if (targetRoutes.current?.isCurrent(route) !== true) {
        return;
      }
      if (openingThread.current?.sessionId === run.sessionId)
        openingThread.current = null;
      const { views, recentRuns } = chatRef.current;
      watchedRuns.current.delete(run.runId);
      for (const runId of watchedRuns.current.keys()) {
        const watched =
          views.get(runId)?.run ??
          recentRuns.find((candidate) => candidate.runId === runId);
        if (watched?.sessionId === run.sessionId)
          watchedRuns.current.delete(runId);
      }
      if (spaceId !== null) {
        updateThreadPin(spaceId, run.sessionId, false);
      }
      removeArchivedSession(run.sessionId);
      historyPager.current.reset();
      await loadRuns("", false, route);
    } catch (error: unknown) {
      const failure = commandError(error);
      markConnectionFailure(failure, route);
      setActionError(failure);
    } finally {
      setThreadLifecycleBusySessionId(null);
    }
  }

  async function handleRestoreThread(result: SpaceSearchResult) {
    if (
      connectingRef.current ||
      submitInFlight.current ||
      threadLifecycleBusySessionId !== null
    ) {
      return;
    }
    if (FIXTURE_MODE) {
      return;
    }
    const startsAnotherSpace =
      result.archived || desktopRef.current.selectedSpaceId !== result.spaceId;
    if (startsAnotherSpace) {
      setSpaceStartup({
        spaceId: result.spaceId,
        displayName: result.spaceName,
      });
    }
    connectingRef.current = true;
    setConnecting(true);
    setThreadLifecycleBusySessionId(result.sessionId);
    setActionError(null);
    try {
      let status = desktopRef.current;
      if (result.archived) {
        status = await restoreSpace(result.spaceId);
      }
      if (status.selectedSpaceId !== result.spaceId) {
        invalidateTargetRoute();
        status = await selectSpace(result.spaceId);
        await acceptDesktopStatus(status, true);
      } else if (result.archived) {
        await acceptDesktopStatus(status, false);
      }
      const route = targetRoutes.current?.capture() ?? null;
      if (
        route === null ||
        route.targetId !== result.targetId ||
        targetRoutes.current?.isCurrent(route) !== true
      ) {
        throw new CommandFailure({
          ...FALLBACK_ACTION_ERROR,
          code: "target_changed",
          message: "The Workspace changed before the thread could be restored.",
        });
      }
      const before = await readDiscoveredRun(route.targetId, {
        runId: result.runId,
      });
      if (targetRoutes.current?.isCurrent(route) !== true) return;
      targetRoutes.current.bindRun(before.run.runId, route);
      const attemptKey = `${route.targetId}:${result.sessionId}:restore`;
      const attempt = stableIdempotentAttempt(
        threadLifecycleAttempts.current.get(attemptKey) ?? null,
        operationFingerprint([route.targetId, result.sessionId, "restore"]),
      );
      threadLifecycleAttempts.current = withBoundedEntry(
        threadLifecycleAttempts.current,
        attemptKey,
        attempt,
      );
      await restoreThread(route.targetId, {
        runId: result.runId,
        idempotencyKey: attempt.key,
        ...operationDiscoveryProof(route.targetId, result.runId),
      });
      threadLifecycleAttempts.current = withoutEntry(
        threadLifecycleAttempts.current,
        attemptKey,
      );
      if (targetRoutes.current?.isCurrent(route) !== true) {
        return;
      }
      historyPager.current.reset();
      await Promise.all([
        readConversation(result, route, {
          select: true,
          reset: startsAnotherSpace,
        }),
        loadRuns("", false, route),
      ]);
    } catch (error: unknown) {
      const failure = commandError(error);
      markConnectionFailure(failure);
      setActionError(failure);
      await resyncDesktopAfterFailedMutation();
    } finally {
      connectingRef.current = false;
      setConnecting(false);
      setThreadLifecycleBusySessionId(null);
      if (startsAnotherSpace) {
        setSpaceStartup(null);
      }
    }
  }

  async function handleAddExternalTarget(): Promise<boolean> {
    if (connectingRef.current || submitInFlight.current) {
      return false;
    }
    connectingRef.current = true;
    if (!FIXTURE_MODE) {
      invalidateTargetRoute();
    }
    setConnecting(true);
    setActionError(null);
    try {
      if (FIXTURE_MODE) {
        return false;
      }
      const imported = await addExternalTarget();
      if (imported === null || imported.selectedTargetId === null) {
        await resyncDesktopAfterFailedMutation();
        return false;
      }
      await acceptDesktopStatus(imported, true);
      if (imported.connection.state === "connected") {
        setShowOnboarding(false);
        return true;
      }
      return false;
    } catch (error: unknown) {
      const failure = commandError(error);
      markConnectionFailure(failure);
      setActionError(failure);
      await resyncDesktopAfterFailedMutation();
      return false;
    } finally {
      connectingRef.current = false;
      setConnecting(false);
    }
  }

  async function handleRemoveExternalTarget(targetId: string) {
    const target = desktopRef.current.targets.find(
      (candidate) => candidate.targetId === targetId,
    );
    if (target?.kind !== "external_daemon" || connectingRef.current) {
      return;
    }
    connectingRef.current = true;
    if (!FIXTURE_MODE) {
      invalidateTargetRoute();
    }
    setConnecting(true);
    setActionError(null);
    try {
      const status = FIXTURE_MODE
        ? desktopRef.current
        : await removeExternalTarget(targetId);
      await acceptDesktopStatus(status, true);
    } catch (error: unknown) {
      const failure = commandError(error);
      markConnectionFailure(failure);
      setActionError(failure);
      await resyncDesktopAfterFailedMutation();
    } finally {
      connectingRef.current = false;
      setConnecting(false);
    }
  }

  async function handleRestartManaged() {
    if (connectingRef.current) {
      return;
    }
    connectingRef.current = true;
    if (!FIXTURE_MODE) {
      invalidateTargetRoute();
    }
    setConnecting(true);
    setActionError(null);
    try {
      if (!FIXTURE_MODE) {
        const status = await restartManagedRuntime();
        await acceptDesktopStatus(status, true);
      }
    } catch (error: unknown) {
      const failure = commandError(error);
      markConnectionFailure(failure);
      setActionError(failure);
      await resyncDesktopAfterFailedMutation();
    } finally {
      connectingRef.current = false;
      setConnecting(false);
    }
  }

  async function handleSetApprovalMode(
    approvalMode: ApprovalMode,
  ): Promise<boolean> {
    if (approvalModeChanging || submitting || connectingRef.current) {
      return false;
    }
    setApprovalModeChanging(true);
    setActionError(null);
    try {
      const status = FIXTURE_MODE
        ? { ...desktopRef.current, approvalMode }
        : await setApprovalMode(approvalMode);
      desktopRef.current = status;
      setDesktop(status);
      return true;
    } catch (error: unknown) {
      setActionError(commandError(error));
      await resyncDesktopAfterFailedMutation();
      return false;
    } finally {
      setApprovalModeChanging(false);
    }
  }

  async function handleImportCaBundle() {
    if (connectingRef.current || submitInFlight.current) {
      return;
    }
    connectingRef.current = true;
    setConnecting(true);
    setActionError(null);
    try {
      if (FIXTURE_MODE) {
        return;
      }
      invalidateTargetRoute();
      const status = await importCaBundle();
      if (status !== null) {
        await acceptDesktopStatus(status, true);
      }
    } catch (error: unknown) {
      const failure = commandError(error);
      markConnectionFailure(failure);
      setActionError(failure);
      await resyncDesktopAfterFailedMutation();
    } finally {
      connectingRef.current = false;
      setConnecting(false);
    }
  }

  async function handleRemoveCaBundle() {
    if (connectingRef.current || submitInFlight.current) {
      return;
    }
    connectingRef.current = true;
    setConnecting(true);
    setActionError(null);
    try {
      if (FIXTURE_MODE) {
        return;
      }
      invalidateTargetRoute();
      await acceptDesktopStatus(await removeCaBundle(), true);
    } catch (error: unknown) {
      const failure = commandError(error);
      markConnectionFailure(failure);
      setActionError(failure);
      await resyncDesktopAfterFailedMutation();
    } finally {
      connectingRef.current = false;
      setConnecting(false);
    }
  }

  async function handleImportClientIdentity() {
    if (connectingRef.current || submitInFlight.current) return;
    connectingRef.current = true;
    setConnecting(true);
    setActionError(null);
    try {
      if (FIXTURE_MODE) return;
      invalidateTargetRoute();
      const status = await importClientIdentity();
      if (status !== null) await acceptDesktopStatus(status, true);
    } catch (error: unknown) {
      const failure = commandError(error);
      markConnectionFailure(failure);
      setActionError(failure);
      await resyncDesktopAfterFailedMutation();
    } finally {
      connectingRef.current = false;
      setConnecting(false);
    }
  }

  async function handleRemoveClientIdentity() {
    if (connectingRef.current || submitInFlight.current) return;
    connectingRef.current = true;
    setConnecting(true);
    setActionError(null);
    try {
      if (FIXTURE_MODE) return;
      invalidateTargetRoute();
      await acceptDesktopStatus(await removeClientIdentity(), true);
    } catch (error: unknown) {
      const failure = commandError(error);
      markConnectionFailure(failure);
      setActionError(failure);
      await resyncDesktopAfterFailedMutation();
    } finally {
      connectingRef.current = false;
      setConnecting(false);
    }
  }

  async function handleSetTerminalEnabled(
    enabled: boolean,
  ): Promise<DesktopStatus | null> {
    const status = desktopRef.current;
    const selectedTarget = status.targets.find(
      (target) => target.targetId === status.selectedTargetId,
    );
    if (
      enabled &&
      selectedTarget?.terminalAvailable !== true &&
      !status.capabilities.shellTerminal
    ) {
      setSurface("settings");
      return null;
    }
    try {
      const status = FIXTURE_MODE
        ? {
            ...desktopRef.current,
            terminalEnabled: enabled,
            terminalConsentPending: false,
          }
        : await setTerminalEnabled(enabled);
      desktopRef.current = status;
      setDesktop(status);
      return status;
    } catch (error: unknown) {
      setActionError(commandError(error));
      return null;
    }
  }

  const [terminalDockRequest, setTerminalDockRequest] = useState<
    import("./components/tools/TerminalDock").TerminalDockRequest | null
  >(null);
  const terminalRequestSequence = useRef(0);

  useEffect(() => setTerminalDockRequest(null), [desktop.selectedTargetId]);
  const currentTerminalRequest = terminalRequestForScope(
    terminalDockRequest,
    desktop.selectedTargetId,
  );

  async function handleOpenTerminal(
    kind: TerminalKind,
    planContext?: { sessionId: string; planId: string },
  ) {
    let status = desktopRef.current;
    const selectedTarget = status.targets.find(
      (target) => target.targetId === status.selectedTargetId,
    );
    const terminalAvailable =
      kind === "shell"
        ? status.capabilities.shellTerminal
        : selectedTarget?.terminalAvailable === true;
    if (!terminalAvailable) {
      setSurface("settings");
      return;
    }
    if (status.terminalConsentPending) {
      const confirmed = await handleSetTerminalEnabled(true);
      if (confirmed?.terminalEnabled !== true) return;
      status = confirmed;
    }
    if (!status.terminalEnabled) {
      setSettingsStartTab("terminal");
      setSurface("settings");
      return;
    }
    terminalRequestSequence.current = Math.max(
      Date.now(),
      terminalRequestSequence.current + 1,
    );
    setTerminalDockRequest({
      scope: status.selectedTargetId,
      kind,
      planContext,
      sequence: terminalRequestSequence.current,
    });
    setSurface("work");
  }

  const appshots = useAppshots(
    JSON.stringify([
      desktop.selectedTargetId,
      targetRoutes.current?.captureGeneration(),
      chat.activeRunId,
      blankDraftEpoch,
      surface,
    ]),
    desktop.selectedTargetId,
    (parts) =>
      setAttachments((current) => [
        ...current,
        ...parts.filter(
          (part) =>
            !current.some(
              (existing) => existing.artifactId === part.artifactId,
            ),
        ),
      ]),
  );
  const petStatus =
    (activeView?.pendingInteractions.length ?? 0) > 0
      ? "attention"
      : activeRun && !isTerminalStatus(activeRun.status)
        ? "working"
        : activeRun?.status === "completed"
          ? "complete"
          : "idle";
  useEffect(() => {
    if ("__TAURI_INTERNALS__" in window)
      void syncPetStatus(petStatus).catch(() => {});
  }, [petStatus]);
  const completedOutput =
    activeRun?.status === "completed" && activeRun.terminal?.type === "result"
      ? activeView?.output || activeRun.terminal.result.output
      : null;
  const predictionSource =
    completedOutput === null || activeRun === undefined
      ? null
      : {
          key: JSON.stringify([
            desktop.selectedTargetId,
            targetRoutes.current?.captureGeneration(),
            activeRun.runId,
          ]),
          output: completedOutput,
        };
  const loadPrediction = useCallback(
    async (signal: AbortSignal): Promise<NextPromptPrediction | null> => {
      const route = targetRoutes.current?.capture();
      if (
        FIXTURE_MODE ||
        !route ||
        !activeRun ||
        signal.aborted ||
        !("__TAURI_INTERNALS__" in window)
      )
        return null;
      const value = await invoke<NextPromptPrediction>("predict_next_prompt", {
        targetId: route.targetId,
        sourceRunId: activeRun.runId,
      });
      return !signal.aborted && targetRoutes.current?.isCurrent(route)
        ? value
        : null;
    },
    [activeRun?.runId, desktop.selectedTargetId],
  );
  const nextPrompt = useNextPrompt({
    source: predictionSource,
    mode: nextPromptMode,
    draft: draftKind === "empty" ? "" : drafts.read().display,
    busy:
      submitting ||
      connecting ||
      planRevision !== null ||
      attachments.length > 0,
    load: loadPrediction,
  });
  function acceptNextPrompt() {
    if (
      nextPrompt.text &&
      drafts.read().display === "" &&
      !submitInFlight.current
    ) {
      setPrompt(nextPrompt.text);
      nextPrompt.dismiss();
      requestAnimationFrame(() => composerRef.current?.focus());
    }
  }
  const activeForkOrigin = threadForkDrafts.find(
    (draft) =>
      draft.spaceId === desktop.selectedSpaceId &&
      draft.materializedSessionId !== undefined &&
      draft.materializedSessionId === activeRun?.sessionId,
  );
  useEffect(() => {
    delegateRequest.current = null;
    dispatchDelegate({ type: "reset" });
    setSelectedDelegateId(null);
    setSelectedDelegateRunId(null);
    setDelegateLoading(false);
    setDelegateError("");
    setDelegateInspection(null);
  }, [activeRun?.sessionId, desktop.selectedSpaceId]);
  const activeRoute =
    activeRun === undefined
      ? null
      : (routeForKnownRun(activeRun.runId) ?? null);
  const requestSessionMap = useCallback(
    async (runId: string, sessionId: string, showLoading: boolean) => {
      const route = routeForKnownRun(runId);
      if (route === null || targetRoutes.current?.isCurrent(route) !== true)
        return;
      if (sessionMapRequest.current !== null) {
        return;
      }
      const request = Symbol(runId);
      sessionMapRequest.current = request;
      if (showLoading) {
        setSessionMapLoading(true);
      }
      setSessionMapError("");
      try {
        const next = await getSessionMap(
          runId,
          operationDiscoveryProof(route.targetId, runId).discoveryProof,
        );
        if (
          targetRoutes.current?.isCurrent(route) === true &&
          sessionMapRequest.current === request &&
          next.sessionId === sessionId
        ) {
          setSessionMap(next);
        }
      } catch (error: unknown) {
        if (
          targetRoutes.current?.isCurrent(route) === true &&
          sessionMapRequest.current === request
        ) {
          if (showLoading) {
            setSessionMap(null);
          }
          setSessionMapError(commandError(error).message);
        }
      } finally {
        if (
          targetRoutes.current?.isCurrent(route) === true &&
          sessionMapRequest.current === request
        ) {
          sessionMapRequest.current = null;
          setSessionMapLoading(false);
        }
      }
    },
    [],
  );
  useEffect(() => {
    const run = activeRun;
    if (run === undefined) {
      sessionMapRequest.current = null;
      setSessionMap(null);
      setSessionMapLoading(false);
      setSessionMapError("");
      return;
    }
    if (FIXTURE_MODE) {
      setSessionMap(developmentFixtures().buildSessionMapFixture());
      setSessionMapLoading(false);
      setSessionMapError("");
      return;
    }
    if (activeRoute?.kind !== "managed_local") {
      sessionMapRequest.current = null;
      setSessionMap(null);
      setSessionMapLoading(false);
      setSessionMapError(
        "Session resources are available for Managed Local Workspaces.",
      );
      return;
    }
    void requestSessionMap(run.runId, run.sessionId, true);
    return () => {
      sessionMapRequest.current = null;
    };
  }, [
    activeRoute?.generation,
    activeRoute?.kind,
    activeRun?.runId,
    activeRun?.sessionId,
    requestSessionMap,
  ]);
  useEffect(() => {
    const run = activeRun;
    if (
      !["topology", "snapshots", "resources"].includes(
        activeSessionWorkspaceView,
      ) ||
      run === undefined ||
      FIXTURE_MODE ||
      activeRoute?.kind !== "managed_local"
    ) {
      return undefined;
    }
    void requestSessionMap(run.runId, run.sessionId, false);
    const timer = window.setInterval(
      () => void requestSessionMap(run.runId, run.sessionId, false),
      3_000,
    );
    return () => window.clearInterval(timer);
  }, [
    activeRoute?.generation,
    activeRoute?.kind,
    activeRun?.runId,
    activeRun?.sessionId,
    activeSessionWorkspaceView,
    requestSessionMap,
  ]);
  const activeQueuedMessages = useMemo(
    () =>
      activeRun === undefined || activeRoute === null
        ? []
        : messagesForThread(
            queuedMessages,
            activeRoute.targetId,
            activeRun.sessionId,
          ),
    [activeRoute, activeRun, queuedMessages],
  );
  useEffect(() => {
    if (
      activeRun === undefined ||
      activeRoute === null ||
      !isTerminalStatus(activeRun.status) ||
      connecting ||
      submitting ||
      queueDeliveryRef.current !== null ||
      pausedQueuesRef.current.has(
        JSON.stringify([activeRoute.targetId, activeRun.sessionId]),
      ) ||
      targetRoutes.current?.isCurrent(activeRoute) !== true
    ) {
      return;
    }
    const next = nextPendingMessage(
      queuedMessagesRef.current,
      activeRoute.targetId,
      activeRun.sessionId,
    );
    if (next !== undefined) {
      void deliverQueuedMessage(next, activeRoute);
    }
  }, [
    activeRoute,
    activeRun,
    connecting,
    deliverQueuedMessage,
    queuedMessages,
    pausedQueues,
    submitting,
  ]);
  const sidebarRuns = useMemo(() => {
    const drafts = threadForkDrafts
      .filter(
        (draft) =>
          draft.spaceId === desktop.selectedSpaceId &&
          draft.materializedSessionId === undefined,
      )
      .map(threadForkDraftRun);
    return drafts.length === 0
      ? chat.recentRuns
      : [...drafts, ...chat.recentRuns];
  }, [threadForkDrafts, desktop.selectedSpaceId, chat.recentRuns]);
  const conversationViews = useMemo(
    () =>
      activeForkDraft === undefined
        ? selectConversationViews(chat, activeRun?.sessionId ?? null)
        : (forkPreviewViews.get(activeForkDraft.id) ?? []),
    [activeRun?.sessionId, activeForkDraft, forkPreviewViews, chat.views],
  );
  const asideView =
    asideChat.activeRunId === null
      ? undefined
      : asideChat.views.get(asideChat.activeRunId);
  const asideConversationViews = useMemo(
    () => selectConversationViews(asideChat, asideView?.run.sessionId ?? null),
    [asideChat.views, asideView?.run.sessionId],
  );
  const openingRun = useMemo(() => {
    if (activeRun === undefined) {
      return undefined;
    }
    return chat.recentRuns
      .filter((run) => run.sessionId === activeRun.sessionId)
      .reduce<Run | undefined>(
        (opening, run) =>
          opening === undefined ||
          compareTimestamps(run.createdAt, opening.createdAt) < 0
            ? run
            : opening,
        undefined,
      );
  }, [activeRun, chat.recentRuns]);
  const canCompose =
    connection.state === "connected" &&
    !connecting &&
    !submitting &&
    !approvalModeChanging &&
    activeRun?.continuable !== false;
  const providerRetryRun =
    canCompose &&
    activeRoute !== null &&
    activeForkDraft === undefined &&
    planRevision === null &&
    composerError?.outcomeUnknown !== true &&
    dictation?.state.sending !== true &&
    !cancelling &&
    activeQueuedMessages.length === 0
      ? selectedProviderRetryRun(chat)
      : null;
  const continuation =
    activeRun !== undefined && isTerminalStatus(activeRun.status);
  const views = useMemo(() => Array.from(chat.views.values()), [chat.views]);
  const selectedArtifacts = useMemo(
    () => selectReleasedArtifacts(conversationViews),
    [conversationViews],
  );
  const allArtifacts = useMemo(() => selectReleasedArtifacts(views), [views]);
  const artifactItems = useMemo<ArtifactViewItem[]>(
    () =>
      selectedArtifacts.map((artifact) => {
        const artifactId = artifact.artifactId || artifact.key;
        const previewLines =
          previewFor(artifact.fileName) ?? artifactPreviews.get(artifactId);
        const previewError = artifactPreviewFailures.get(artifactId);
        return {
          id: artifactId,
          fileName: artifact.fileName,
          mediaType: artifact.mediaType,
          sizeLabel: artifact.sizeLabel,
          stateLabel: artifact.stateLabel,
          createdLabel: artifact.createdLabel,
          ...(previewLines === undefined ? {} : { previewLines }),
          previewStatus: artifactPreviewsLoading.has(artifactId)
            ? ("loading" as const)
            : previewError === undefined
              ? ("idle" as const)
              : ("error" as const),
          ...(previewError === undefined ? {} : { previewError }),
        };
      }),
    [
      artifactPreviewFailures,
      artifactPreviews,
      artifactPreviewsLoading,
      selectedArtifacts,
    ],
  );
  const participants = useMemo<readonly AgentParticipant[]>(() => {
    if (FIXTURE_MODE && activeView !== undefined) {
      return DEMO_PARTICIPANTS;
    }
    return selectSessionParticipants(conversationViews);
  }, [activeView, conversationViews]);
  const delegateView =
    selectedDelegateRunId === null
      ? undefined
      : delegateChat.views.get(selectedDelegateRunId);

  async function openDelegateParticipant(participant: AgentParticipant) {
    if (participant.kind !== "delegate" || activeRun === undefined) {
      return;
    }
    const parentRunId = participant.parentRunId ?? activeRun.runId;
    const parentView = chat.views.get(parentRunId);
    if (
      parentView === undefined ||
      parentView.run.sessionId !== activeRun.sessionId
    ) {
      setDelegateError(
        "This delegated run is not available in the selected session.",
      );
      setDelegateLoading(false);
      return;
    }
    const request = Symbol(`${parentRunId}:${participant.id}`);
    delegateRequest.current = request;
    dispatchDelegate({ type: "reset" });
    setSelectedDelegateId(participant.id);
    setSelectedDelegateRunId(null);
    setDelegateLoading(true);
    setDelegateError("");
    setDelegateInspection(null);

    if (FIXTURE_MODE) {
      const fixture = buildDelegateFixture(participant, parentView.run);
      dispatchDelegate({ type: "hydrate_run", details: fixture.details });
      for (const update of fixture.updates) {
        dispatchDelegate({ type: "ingest_update", update });
      }
      dispatchDelegate({
        type: "watch_complete",
        runId: fixture.details.run.runId,
      });
      setSelectedDelegateRunId(fixture.details.run.runId);
      setDelegateLoading(false);
      return;
    }

    const route = routeForKnownRun(parentRunId) ?? null;
    if (
      route === null ||
      targetRoutes.current?.isCurrent(route) !== true ||
      (participant.parentRunId !== undefined &&
        participant.parentRunId !== parentRunId)
    ) {
      setDelegateError(
        "This delegated run is not available in the selected Workspace.",
      );
      setDelegateLoading(false);
      return;
    }

    try {
      const inspection = await getThreadDelegate(parentRunId, participant.id);
      if (
        delegateRequest.current !== request ||
        targetRoutes.current?.isCurrent(route) !== true ||
        inspection.jobId !== participant.id ||
        inspection.parentRunId !== parentRunId
      ) {
        return;
      }
      setDelegateInspection(inspection);
    } catch (error: unknown) {
      if (delegateRequest.current === request) {
        setDelegateError(commandError(error).message);
      }
    } finally {
      if (delegateRequest.current === request) {
        setDelegateLoading(false);
      }
    }
  }

  function closeDelegateInspector() {
    delegateRequest.current = null;
    setSelectedDelegateId(null);
    setSelectedDelegateRunId(null);
    setDelegateLoading(false);
    setDelegateError("");
    setDelegateInspection(null);
  }
  const selectedTarget = desktop.targets.find(
    (target) => target.targetId === desktop.selectedTargetId,
  );
  const activityRoute = targetRoutes.current?.capture() ?? null;
  const connectedActivityTarget =
    connection.state === "connected" &&
    connection.targetId === desktop.selectedTargetId
      ? desktop.selectedTargetId
      : null;
  const sessionStatistics =
    desktop.capabilities.sessionActivityStatistics === true &&
    connectedActivityTarget !== null &&
    activityRoute?.targetId === connectedActivityTarget
      ? {
          scope: `${activityRoute.targetId}:${activityRoute.generation}`,
          load: async (sourceRunId: string) => {
            if (FIXTURE_MODE) {
              const statistics =
                developmentFixtures().buildActivityStatisticsFixture(
                  "session",
                  connectedActivityTarget,
                );
              if (FIXTURE_QUERY.get("activityStatisticsIndexLag") !== "1") {
                return statistics;
              }
              const now = Date.now();
              fixtureActivityStartedAt.current ??= now;
              return {
                ...statistics,
                caughtUp: now - fixtureActivityStartedAt.current >= 10_000,
              };
            }
            const route = routeForKnownRun(sourceRunId);
            if (
              route === null ||
              route.targetId !== activityRoute.targetId ||
              targetRoutes.current?.isCurrent(route) !== true
            ) {
              throw new Error("Open this session from the selected runtime.");
            }
            return getActivityStatistics(route.targetId, {
              sourceRunId,
              ...operationDiscoveryProof(route.targetId, sourceRunId),
            });
          },
        }
      : undefined;
  const workspaceStatistics =
    desktop.capabilities.workspaceActivityStatistics === true &&
    connectedActivityTarget !== null &&
    connectedActivityTarget === desktop.selectedSpaceId &&
    desktop.workspace !== null &&
    (FIXTURE_MODE ||
      (activityRoute?.kind === "managed_local" &&
        activityRoute.targetId === connectedActivityTarget))
      ? {
          scope: `${connectedActivityTarget}:${activityRoute?.generation ?? 0}`,
          load: async () => {
            if (FIXTURE_MODE) {
              return developmentFixtures().buildActivityStatisticsFixture(
                "workspace",
                connectedActivityTarget,
              );
            }
            if (
              activityRoute === null ||
              targetRoutes.current?.isCurrent(activityRoute) !== true
            ) {
              throw new Error(
                "Select this workspace before loading its totals.",
              );
            }
            return getActivityStatistics(connectedActivityTarget, {});
          },
        }
      : undefined;
  const alwaysOnWorkspace = alwaysOnInventory.rows?.find(
    (row) => row.spaceId === desktop.selectedSpaceId,
  );
  const selectedAlwaysOnRoute = targetRoutes.current?.capture();
  const showAlwaysOnEnrollment =
    selectedAlwaysOnRoute?.kind === "managed_local" &&
    selectedAlwaysOnRoute.targetId === selectedTarget?.targetId &&
    selectedTarget.state === "ready" &&
    connection.state === "connected" &&
    connection.targetId === selectedAlwaysOnRoute.targetId &&
    desktop.spaces.some(
      (space) =>
        space.spaceId === desktop.selectedSpaceId &&
        !space.archived &&
        space.state === "ready",
    );

  async function openAlwaysOnSession(route: TargetRoute, sessionId: string) {
    const available = () =>
      targetRoutes.current?.isCurrent(route) === true &&
      !submitInFlight.current &&
      !connectingRef.current;
    if (!available()) return false;
    const status = await alwaysOnStatus(route.targetId).catch(() => null);
    if (!available() || status?.profile?.session_id !== sessionId) return false;
    const page = await listRuns(route.targetId, {
      pageToken: "",
      sessionId,
    }).catch(() => null);
    const run = page?.runs.find(
      (candidate) => candidate.sessionId === sessionId && !candidate.archived,
    );
    if (
      !run ||
      !available() ||
      !targetRoutes.current?.bindRun(run.runId, route)
    ) {
      return false;
    }
    await openRun(run);
    return true;
  }

  async function openWorkspaceAlwaysOnConversation(
    spaceId: string,
    sessionId: string,
  ) {
    if (submitInFlight.current || connectingRef.current) return false;
    const space = desktopRef.current.spaces.find(
      (candidate) => candidate.spaceId === spaceId && !candidate.archived,
    );
    if (space === undefined) return false;
    if (desktopRef.current.selectedSpaceId !== spaceId) {
      await handleSelectSpace(spaceId);
    }
    const route = targetRoutes.current?.capture() ?? null;
    if (route?.kind !== "managed_local" || route.targetId !== space.targetId) {
      return false;
    }
    const opened = await openAlwaysOnSession(route, sessionId);
    if (!opened && targetRoutes.current?.isCurrent(route) === true) {
      setRunLoadError("The enrolled conversation is unavailable.");
    }
    return opened;
  }

  const alwaysOnRoute =
    activeRun === undefined
      ? (targetRoutes.current?.capture() ?? null)
      : activeRoute;
  const alwaysOnRouteIsCurrent = useCallback(
    () =>
      alwaysOnRoute !== null &&
      targetRoutes.current?.isCurrent(alwaysOnRoute) === true,
    [alwaysOnRoute],
  );
  const alwaysOnControl =
    !FIXTURE_MODE &&
    alwaysOnRoute?.kind === "managed_local" &&
    selectedTarget?.targetId === alwaysOnRoute.targetId &&
    selectedTarget.state === "ready" &&
    connection.state === "connected" &&
    connection.targetId === alwaysOnRoute.targetId ? (
      <AlwaysOnControl
        key={JSON.stringify([alwaysOnRoute.generation, activeRun?.sessionId])}
        targetId={alwaysOnRoute.targetId}
        sessionId={activeRun?.sessionId ?? null}
        canEnroll={
          activeForkDraft === undefined &&
          activeRun?.mode === "execute" &&
          activeRun.status === "completed" &&
          !activeRun.archived
        }
        isCurrent={alwaysOnRouteIsCurrent}
        onOpenConversation={(sessionId) =>
          openAlwaysOnSession(alwaysOnRoute, sessionId)
        }
        onProfileChanged={() => void alwaysOnInventory.refresh(true)}
      />
    ) : null;
  const terminalAvailable = selectedTarget?.terminalAvailable === true;
  const workspaceFilesAvailable = desktop.capabilities.files;
  const generatedTitle =
    openingRun?.title ?? conversationViews[0]?.run.title ?? activeRun?.title;
  const title =
    activeForkDraft !== undefined
      ? resolveThreadTitle(
          activeForkDraft.spaceId,
          activeForkDraft.id,
          activeForkDraft.title,
        )
      : activeRun === undefined || generatedTitle === undefined
        ? "New work"
        : safeDisplayLabel(
            resolveThreadTitle(
              desktop.selectedSpaceId,
              activeRun.sessionId,
              generatedTitle,
            ),
            agentRoleLabel(activeRun.role),
            160,
          );
  const closeWorkNavigation = useCallback(
    () => setWorkNavigationOpen(false),
    [],
  );
  const openWorkNavigation = useCallback(() => setWorkNavigationOpen(true), []);
  const [scheduleInspection, setScheduleInspection] = useState<{
    targetId: string;
    scheduleId: string;
    showRun: boolean;
  } | null>(null);

  const selectSurface = useCallback((nextSurface: WorkspaceSurface) => {
    setWorkNavigationOpen(false);
    if (nextSurface === "settings") {
      setSettingsStartTab("runtime");
      setSettingsSpaceId(undefined);
    }
    setSurface(nextSurface);
  }, []);

  const composer = (contextActions: ReactNode) => (
    <DraftComposer
      drafts={drafts}
      nextPrompt={nextPrompt.text}
      predictionTokens={nextPrompt.auxiliaryTokens}
      onAcceptNextPrompt={acceptNextPrompt}
      onDismissNextPrompt={nextPrompt.dismiss}
      dictation={dictation ?? undefined}
      onOpenDictationSettings={() => {
        setSettingsStartTab("dictation");
        setSurface("settings");
      }}
      contextActions={contextActions}
      pluginSkills={completionSkills}
      pluginSelections={pluginSelections}
      onRemovePluginSkill={(id) =>
        setConversationSkills((current) => ({
          ...current,
          [selectionKey]: (current[selectionKey] ?? []).filter(
            (selected) => selected !== id,
          ),
        }))
      }
      formRef={composerFormRef}
      textareaRef={composerRef}
      promptByteLimit={MAX_PROMPT_BYTES}
      role={role}
      maxTurns={maxTurns}
      maxTurnsLimit={MAX_TURNS}
      mode={mode}
      researchDepth={researchDepth}
      researchSources={researchSources}
      researchAvailable={desktop.capabilities.research === true}
      goalAvailable={desktop.capabilities.goal === true}
      goalMaxIterations={goalMaxIterations}
      onGoalMaxIterationsChange={setGoalMaxIterations}
      approvalMode={desktop.approvalMode}
      approvalModeVisible={selectedTarget?.kind === "managed_local"}
      approvalModeAvailable={
        selectedTarget?.kind === "managed_local" &&
        connection.state === "connected" &&
        (activeRun === undefined || isTerminalStatus(activeRun.status))
      }
      approvalModeChanging={approvalModeChanging}
      modelContext={{
        targetKind: selectedTarget?.kind ?? null,
        configuration: desktop.managedModelConfiguration,
      }}
      modelSelection={modelSelection}
      toolInterface={toolInterface}
      toolInterfaceProfile={toolInterfaceProfile}
      workspaceCapabilities={
        mode === "execute"
          ? desktop.capabilities.workspaceCapabilities
          : undefined
      }
      onToolInterfaceChange={
        desktop.capabilities.codeMode === true ||
        toolInterfaceProfile !== undefined
          ? (value) =>
              setToolInterfaceChoice(
                value === ""
                  ? null
                  : { key: selectionKey, role: toolInterfaceRole, value },
              )
          : undefined
      }
      onModelSelectionChange={
        desktop.capabilities.modelSelection === true
          ? (selection) =>
              setConversationModels((current) => ({
                ...current,
                [selectionKey]: selection,
              }))
          : undefined
      }
      onOpenModelSettings={() => {
        setSettingsStartTab("models");
        setWorkNavigationOpen(false);
        setSurface("settings");
      }}
      canCompose={canCompose}
      submitting={submitting || dictation?.state.sending === true}
      continuation={continuation}
      planRevision={
        planRevision === null
          ? null
          : {
              planId: planRevision.planId,
              revision: planRevision.revision,
            }
      }
      queueing={
        (activeRun !== undefined && !isTerminalStatus(activeRun.status)) ||
        activeQueuedMessages.length > 0
      }
      activeWorkRunning={
        activeRun !== undefined && !isTerminalStatus(activeRun.status)
      }
      activeWorkNeedsInput={(activeView?.pendingInteractions.length ?? 0) > 0}
      activeWorkRedirectable={
        activeRun !== undefined &&
        activeRun.controllable !== false &&
        isCancelable(activeRun.status) &&
        !cancelling
      }
      stopping={cancelling || activeRun?.status === "cancelling"}
      queuePaused={
        activeRun !== undefined &&
        activeRoute !== null &&
        pausedQueues.has(
          JSON.stringify([activeRoute.targetId, activeRun.sessionId]),
        )
      }
      onStop={() => void cancelActiveRun()}
      onResumeQueue={() => {
        if (
          activeRun &&
          activeRoute &&
          !cancelling &&
          isTerminalStatus(activeRun.status) &&
          targetRoutes.current?.isCurrent(activeRoute)
        ) {
          setThreadQueuePaused(
            activeRoute.targetId,
            activeRun.sessionId,
            false,
          );
        }
      }}
      queuedMessages={activeQueuedMessages}
      attachmentsAvailable={desktop.capabilities.attachments && mode !== "goal"}
      attachments={attachments}
      attachmentBusy={attachmentBusy || appshots.busy}
      error={composerError}
      onPromptChange={(nextPrompt, intent) => {
        drafts.write(editComposerDraft(drafts.read(), nextPrompt, intent));
        if (composerError !== null) setComposerError(null);
      }}
      onPromptPaste={(text, start, end) => {
        const next = pasteIntoComposerDraft(drafts.read(), text, start, end);
        drafts.write(next.draft);
        setComposerError(null);
        return next.cursor;
      }}
      onRoleChange={setRole}
      onMaxTurnsChange={(turns) => setMaxTurns(clampMaxTurns(turns))}
      onModeChange={(nextMode) => {
        if (planRevision === null) {
          setMode(nextMode);
        }
      }}
      onResearchDepthChange={setResearchDepth}
      onResearchSourcesChange={setResearchSources}
      onApprovalModeChange={(nextMode) => void handleSetApprovalMode(nextMode)}
      onCancelPlanRevision={() => {
        setPlanRevision(null);
        setComposerError(null);
      }}
      onChooseAttachment={() => void chooseAttachment()}
      onRemoveAttachment={(artifactId) =>
        setAttachments((current) =>
          current.filter((attachment) => attachment.artifactId !== artifactId),
        )
      }
      onEditQueuedMessage={editQueuedMessage}
      onDeleteQueuedMessage={deleteQueuedMessage}
      onRetryQueuedMessage={retryQueuedMessage}
      onRedirect={() => void withDictationSend(redirectCurrentResponse)}
      onSubmit={(event) => void submitRun(event)}
    />
  );
  const onboardingRequired = managedOnboardingRequired(desktop);
  const onboardingActive = showOnboarding || onboardingRequired;
  const developerPreview =
    showSecurityWarnings && releaseChannel === "developer_preview";
  const unsafeExecutionBannerVisible =
    showSecurityWarnings &&
    executionBoundaryBannerVisible(
      desktop.managedState,
      desktop.executionBoundary,
    );

  // Placeholder settings are not evidence that this is a first-time install.
  // Keep the neutral surface until initialization and the first work list settle.
  if (startup !== "ready") {
    return (
      <DesktopStartup
        error={
          startup === "failed"
            ? actionError?.message || "Your saved settings could not be loaded."
            : undefined
        }
        onRetry={() => {
          setActionError(null);
          setStartup("loading");
          setStartupAttempt((attempt) => attempt + 1);
        }}
      />
    );
  }

  return (
    <div
      ref={appShellRef}
      className={`app-shell${surface === "settings" && !onboardingActive ? " app-shell--settings" : ""}${developerPreview ? " app-shell--developer-preview" : ""}${unsafeExecutionBannerVisible ? " app-shell--unsafe-execution" : ""}`}
      style={
        workSidebarWidthRef.current === null
          ? undefined
          : ({
              "--work-sidebar-width": `${workSidebarWidthRef.current}px`,
            } as CSSProperties)
      }
    >
      <a className="skip-link" href="#primary-workspace">
        Skip to workspace
      </a>
      {showSecurityWarnings && (
        <ReleaseChannelBanner
          releaseChannel={releaseChannel}
          releaseMetadata={releaseMetadata}
        />
      )}
      <ExecutionBoundaryBanner
        active={unsafeExecutionBannerVisible}
        boundary={desktop.executionBoundary}
      />
      <ToastRegion toasts={toasts} onDismiss={dismissToast} />
      {appshots.preview !== null && (
        <AppshotPreview
          key={appshots.preview.captureId}
          capture={appshots.preview}
          busy={appshots.busy}
          uploadTarget={selectedTarget}
          remainingAttachmentSlots={MAX_DRAFT_ATTACHMENTS - attachments.length}
          canAttach={
            canCompose &&
            desktop.capabilities.attachments &&
            mode !== "goal" &&
            !attachmentBusy &&
            !submitting
          }
          error={appshots.error}
          onAttach={(includeText) => void appshots.attach(includeText)}
          onDiscard={appshots.discard}
        />
      )}
      {appshots.error && appshots.preview === null && (
        <p role="alert" className="appshot-error">
          {appshots.error}
        </p>
      )}
      {!onboardingActive && workNavigationOpen ? (
        <button
          className="workspace-drawer-backdrop work-navigation-backdrop"
          type="button"
          aria-label="Close work navigation"
          aria-hidden="true"
          tabIndex={-1}
          onClick={closeWorkNavigation}
        />
      ) : null}

      {onboardingActive || surface === "settings" ? null : (
        <WorkSidebar
          key={`${desktop.selectedSpaceId ?? "external"}:${targetRoutes.current?.captureGeneration() ?? 0}`}
          runs={sidebarRuns}
          spaces={desktop.spaces}
          selectedSpaceId={desktop.selectedSpaceId}
          surface={surface}
          connectionState={connection.state}
          capabilities={desktop.capabilities}
          workspaceStatistics={workspaceStatistics}
          terminalEnabled={desktop.terminalEnabled}
          terminalConsentPending={desktop.terminalConsentPending === true}
          terminalAvailable={terminalAvailable}
          activeSessionId={activeForkDraft?.id ?? activeRun?.sessionId ?? null}
          alwaysOnProfile={
            showAlwaysOnEnrollment && alwaysOnWorkspace?.state === "enrolled"
              ? alwaysOnWorkspace.profile
              : undefined
          }
          onOpenAlwaysOnConversation={(sessionId) => {
            if (desktop.selectedSpaceId !== null) {
              void openWorkspaceAlwaysOnConversation(
                desktop.selectedSpaceId,
                sessionId,
              );
            }
          }}
          pinnedSessionIds={pinnedThreadSessionIds}
          resolveThreadTitle={resolveThreadTitle}
          query={workQuery}
          searchScope={searchScope}
          includeArchived={includeArchivedSearch}
          searchResults={spaceSearchResults}
          searchBusy={spaceSearchBusy}
          searchError={spaceSearchError}
          searchHasMore={spaceSearchCursor !== ""}
          spaceThreadPreviews={spaceThreadPreviews}
          spaceThreadPreviewBusyIds={spaceThreadPreviewBusyIds}
          spaceThreadPreviewErrors={spaceThreadPreviewErrors}
          history={historyPager.current}
          error={listError}
          spaceActionFeedback={spaceActionFeedback}
          hasMore={chat.nextPageToken !== ""}
          disabled={submitting || (connecting && spaceStartup === null)}
          spaceStartup={spaceStartup}
          threadLifecycleBusySessionId={threadLifecycleBusySessionId}
          sidebarWidth={initialWorkSidebarWidth}
          drawerOpen={workNavigationOpen}
          onQueryChange={setWorkQuery}
          onSearchScopeChange={setSearchScope}
          onIncludeArchivedChange={setIncludeArchivedSearch}
          onNewWork={newWork}
          onSelect={(run) => void openRun(run)}
          onSelectSearchResult={(result) =>
            void handleSelectSearchResult(result)
          }
          historyNotice={historyNotice}
          historyAction={
            historyNeedsRefresh
              ? "Refresh threads"
              : listError
                ? "Retry"
                : "Load older threads"
          }
          onLoadMore={() => loadOlderHistory()}
          onAutoLoadMore={loadOlderHistoryAutomatically}
          onHistoryScroll={resumeHistoryOnScroll}
          onLoadMoreSearch={() => void loadMoreSpaceSearch()}
          onLoadSpaceThreadPreview={(spaceId) =>
            void loadSpaceThreadPreview(spaceId)
          }
          onSelectSpace={(spaceId) => {
            void handleSelectSpace(spaceId).then(() => {
              // Switching replaces the keyed sidebar. Restore only lost focus.
              requestAnimationFrame(() => {
                if (document.activeElement !== document.body) return;
                const selector = window.matchMedia("(max-width: 980px)").matches
                  ? 'button[aria-controls="work-navigation"]'
                  : "#workspace-menu-trigger";
                document.querySelector<HTMLElement>(selector)?.focus();
              });
            });
          }}
          onCreateSpace={() => void handleCreateSpace()}
          onRenameSpace={(spaceId, displayName) =>
            void handleRenameSpace(spaceId, displayName)
          }
          onArchiveSpace={(spaceId) => void handleArchiveSpace(spaceId)}
          onRestoreSpace={(spaceId) => void handleRestoreSpace(spaceId)}
          onArchiveThread={(run) => void handleArchiveThread(run)}
          onRenameThread={handleRenameThread}
          onForkThread={
            desktop.selectedSpaceId === null ? undefined : beginThreadFork
          }
          onToggleThreadPinned={handleToggleThreadPinned}
          onRestoreThread={(result) => void handleRestoreThread(result)}
          onSelectSurface={selectSurface}
          onOpenTerminal={() => void handleOpenTerminal("colossus_tui")}
          onOpenShell={() => void handleOpenTerminal("shell")}
          onSidebarWidthPreview={previewWorkSidebarWidth}
          onSidebarWidthCommit={commitWorkSidebarWidth}
          onSidebarWidthReset={resetWorkSidebarWidth}
          onDrawerOpen={openWorkNavigation}
          onDrawerClose={closeWorkNavigation}
        />
      )}

      {onboardingActive ? (
        <Suspense
          fallback={
            <main className="onboarding-surface" aria-busy="true">
              <p role="status">Loading setup…</p>
            </main>
          }
        >
          <OnboardingSurface
            desktop={desktop}
            busy={connecting}
            error={[
              actionError?.message,
              ...(actionError?.violations.map(
                (violation) => violation.description,
              ) ?? []),
            ]
              .filter(Boolean)
              .join(" ")}
            onChooseWorkspace={handleChooseWorkspace}
            onImportCaBundle={handleImportCaBundle}
            onImportClientIdentity={handleImportClientIdentity}
            onConfigure={handleConfigureManaged}
            onApplyConfiguration={handleApplyManagedModelConfiguration}
            onSetupStatus={async (status) => {
              await acceptDesktopStatus(status, true);
            }}
            onCodexLogin={handleCodexLogin}
            onCodexLogout={handleCodexLogout}
            onRunSelfTest={handleManagedSelfTest}
            onUseExternal={async () => {
              await handleAddExternalTarget();
            }}
            dismissible={showOnboarding && !onboardingRequired}
            onCancel={() => {
              setActionError(null);
              setShowOnboarding(false);
            }}
          />
        </Suspense>
      ) : surface === "work" ? (
        <WorkSurface
          conversationExport={{
            scopeKey: JSON.stringify([
              activeRoute?.targetId,
              activeRoute?.generation,
              activeRun?.runId,
              activeRun?.sessionId,
              desktop.capabilities.conversationExport,
              connection.state,
            ]),
            available:
              desktop.capabilities.conversationExport === true &&
              connection.state === "connected" &&
              activeRun !== undefined,
            start: async (options) => {
              const route = activeRoute;
              const run = activeRun;
              if (
                !route ||
                !run ||
                targetRoutes.current?.isCurrent(route) !== true
              )
                throw new Error(
                  "Reopen this conversation from its current runtime before exporting.",
                );
              const result = await exportConversation(
                route.targetId,
                run.runId,
                historyOperationProof(run.runId, chatRef.current.recentRuns)
                  .discoveryProof ?? run.discoveryProof,
                options,
              );
              if (result.status !== "copy") return result;
              if (options.signal.aborted)
                return { status: "cancelled", messages: 0 };
              const selected = chatRef.current.views.get(
                chatRef.current.activeRunId ?? "",
              )?.run;
              if (
                targetRoutes.current?.isCurrent(route) !== true ||
                selected?.sessionId !== run.sessionId
              )
                throw new Error(
                  "The selected conversation changed. Nothing was copied.",
                );
              if (
                typeof result.text !== "string" ||
                new TextEncoder().encode(result.text).byteLength >
                  MAX_TRANSCRIPT_COPY_BYTES
              )
                throw new Error(
                  "The transcript exceeds the copy limit. Choose Save instead.",
                );
              return result;
            },
            copy: (text, signal) => {
              const route = activeRoute;
              const run = activeRun;
              return copyPreparedTranscript(
                text,
                signal,
                () => {
                  const selected = chatRef.current.views.get(
                    chatRef.current.activeRunId ?? "",
                  )?.run;
                  return (
                    route !== null &&
                    run !== undefined &&
                    targetRoutes.current?.isCurrent(route) === true &&
                    selected?.runId === run.runId &&
                    selected.sessionId === run.sessionId &&
                    desktopRef.current.selectedTargetId === route.targetId &&
                    desktopRef.current.connection.state === "connected" &&
                    desktopRef.current.capabilities.conversationExport === true
                  );
                },
                (value) => navigator.clipboard.writeText(value),
              ).catch(() => {
                throw new Error(
                  "The clipboard could not be written. Choose Save instead.",
                );
              });
            },
            cancel: (operationId) =>
              cancelConversationExport(
                desktop.selectedTargetId ?? "",
                operationId,
              ),
          }}
          onLoadViewedImage={loadViewedImage}
          onInspectSchedule={(scheduleId, showRun) => {
            if (desktop.selectedTargetId) {
              setScheduleInspection({
                targetId: desktop.selectedTargetId,
                scheduleId,
                showRun,
              });
              selectSurface("schedules");
            }
          }}
          gitWorkspaceId={desktop.workspace?.workspaceId ?? null}
          gitAvailable={desktop.capabilities.files}
          browserScope={desktop.selectedTargetId}
          browserConversationId={
            browserConversation?.targetId === desktop.selectedTargetId
              ? browserConversation.sessionId
              : undefined
          }
          onUseBrowserConversation={(sessionId) => {
            if (!desktop.selectedTargetId || submitInFlight.current) return;
            newWork();
            setBrowserConversation({
              targetId: desktop.selectedTargetId,
              sessionId,
            });
          }}
          processSessionsAvailable={
            desktop.capabilities.processSessions === true
          }
          browserFixture={FIXTURE_MODE}
          terminalSupported={
            desktop.capabilities.tui || desktop.capabilities.shellTerminal
          }
          shellTerminalAvailable={desktop.capabilities.shellTerminal}
          terminalReady={
            desktop.terminalEnabled &&
            (currentTerminalRequest?.kind === "shell"
              ? desktop.capabilities.shellTerminal
              : currentTerminalRequest?.kind === "colossus_tui"
                ? terminalAvailable
                : terminalAvailable || desktop.capabilities.shellTerminal)
          }
          terminalRequest={currentTerminalRequest}
          onOpenGenericTerminal={() => {
            setTerminalDockRequest(null);
            if (desktopRef.current.terminalConsentPending)
              void handleSetTerminalEnabled(true);
          }}
          onTerminalSettings={() => {
            setSettingsStartTab("terminal");
            setSurface("settings");
          }}
          title={title}
          view={activeView}
          providerRetry={
            providerRetryRun !== null && activeRoute !== null
              ? {
                  description: providerRetryRequests.current.description(
                    activeRoute.targetId,
                    providerRetryRun.runId,
                  ),
                  onRetry: () =>
                    void retryProviderFailure(
                      providerRetryRun.runId,
                      activeRoute,
                    ),
                }
              : undefined
          }
          alwaysOnControl={alwaysOnControl}
          forkDraft={activeForkDraft !== undefined}
          inheritedViews={
            activeForkOrigin === undefined
              ? []
              : (forkPreviewViews.get(activeForkOrigin.id) ?? [])
          }
          conversationViews={conversationViews}
          connection={connection}
          connecting={connecting}
          runLoadError={runLoadError}
          actionError={actionError}
          participants={participants}
          sessionMap={sessionMap}
          sessionMapLoading={sessionMapLoading}
          sessionMapError={sessionMapError}
          selectedParticipantId={selectedDelegateId}
          delegateView={delegateView}
          delegateInspection={delegateInspection}
          delegateLoading={delegateLoading}
          delegateError={delegateError}
          artifacts={artifactItems}
          selectedSpaceName={
            desktop.spaces.find(
              (space) => space.spaceId === desktop.selectedSpaceId,
            )?.displayName ?? "Current Workspace"
          }
          threadPinned={
            activeRun !== undefined &&
            pinnedThreadSessionIds.has(activeRun.sessionId)
          }
          followRequestSequence={conversationFollowRequest}
          composer={composer}
          filesAvailable={desktop.capabilities.files}
          onOpenWorkspaceFile={(path, diff) => {
            if (desktop.workspace === null) {
              return;
            }
            workspaceFileOpenSequence.current += 1;
            setWorkspaceFileOpenRequest({
              workspaceId: desktop.workspace.workspaceId,
              path,
              requestId: workspaceFileOpenSequence.current,
              diff,
            });
          }}
          artifactsAvailable={desktop.capabilities.artifacts}
          asideView={asideView}
          asideConversationViews={asideConversationViews}
          asideHistory={asideHistory}
          asideBusy={asideBusy}
          asideError={asideError}
          asideReadOnly={asideReadOnly}
          planContinuationAvailable={desktop.capabilities.planContinuation}
          initialSessionWorkspaceView={activeSessionWorkspaceView}
          onSessionWorkspaceViewChange={setActiveSessionWorkspaceView}
          agentInbox={{
            available: desktop.capabilities.agentInboxes === true,
            loadParticipants: async (rootRunId) =>
              FIXTURE_MODE
                ? developmentFixtures().buildAgentInboxParticipants(rootRunId)
                : listAgentParticipants(
                    desktop.selectedTargetId ?? "",
                    rootRunId,
                  ),
            loadMessages: async (participantId, afterSequence) =>
              FIXTURE_MODE
                ? developmentFixtures().buildAgentInboxMessages(
                    participantId,
                    afterSequence,
                  )
                : listAgentMessages(
                    desktop.selectedTargetId ?? "",
                    participantId,
                    afterSequence,
                  ),
          }}
          sessionActivityAvailable={
            desktop.capabilities.sessionActivity === true
          }
          sessionStatistics={sessionStatistics}
          loadSessionActivity={(request) => {
            if (FIXTURE_MODE) {
              if (FIXTURE_QUERY.get("imageViews") === "1")
                return Promise.resolve(
                  developmentFixtures().buildImageViewActivityFixture(
                    request,
                    fixtureImageSource(),
                  ),
                );
              let liveActivityCount = 0;
              if (FIXTURE_ACTIVITY_LIVE && request.pageToken === "") {
                const now = Date.now();
                fixtureActivityStartedAt.current ??= now;
                const elapsed = now - fixtureActivityStartedAt.current;
                liveActivityCount =
                  elapsed >= 5_000 ? 2 : elapsed >= 2_000 ? 1 : 0;
              }
              return Promise.resolve(
                developmentFixtures().buildSessionActivityFixture(request, {
                  liveActivityCount,
                }),
              );
            }
            const targetId = desktop.selectedTargetId;
            if (targetId === null) {
              return Promise.reject(
                new Error(
                  "Select a connected Colossus target to inspect activity.",
                ),
              );
            }
            return listSessionActivity(targetId, {
              ...request,
              ...operationDiscoveryProof(targetId, request.sourceRunId),
            });
          }}
          activityComparisonEnabled={FIXTURE_SCENARIO === "activity-comparison"}
          planWorkflowAvailable={
            desktop.terminalEnabled &&
            terminalAvailable &&
            desktop.capabilities.tui
          }
          filesPanel={
            <WorkspaceFiles
              workspace={desktop.workspace}
              available={workspaceFilesAvailable}
              listDirectory={
                FIXTURE_MODE
                  ? listFixtureWorkspaceDirectory
                  : listWorkspaceDirectory
              }
              readFile={
                FIXTURE_MODE ? readFixtureWorkspaceFile : readWorkspaceFile
              }
              readDiff={readDesktopDiff}
              searchFiles={
                FIXTURE_MODE
                  ? searchFixtureWorkspaceFiles
                  : searchWorkspaceFiles
              }
              onOpenSettings={() => setSurface("settings")}
              openRequest={workspaceFileOpenRequest}
            />
          }
          workNavigationOpen={workNavigationOpen}
          onConnect={() => void connect(desktop.selectedTargetId ?? undefined)}
          onRespond={handleInteraction}
          onResume={() => {
            if (activeView !== undefined) {
              startWatch(activeView.run.runId, activeView.lastSequence);
            }
          }}
          onSuggestion={(suggestion) => {
            setPrompt(suggestion);
            requestAnimationFrame(() => composerRef.current?.focus());
          }}
          onSelectParticipant={(participant) =>
            void openDelegateParticipant(participant)
          }
          onBackToThreadDetails={closeDelegateInspector}
          onSelectArtifact={(artifactId) =>
            void loadArtifactPreview(artifactId)
          }
          onOpenPlanWorkflow={(sessionId, planId) =>
            void handleOpenTerminal("colossus_tui", { sessionId, planId })
          }
          onRevisePlan={beginPlanRevision}
          onExecutePlan={executePlan}
          onOpenWorkNavigation={openWorkNavigation}
          onCloseWorkNavigation={closeWorkNavigation}
          onLoadAsides={loadAsides}
          onCreateAside={createAsideRun}
          onContinueAside={continueAsideRun}
          onOpenAside={openAside}
          onNewAside={() => {
            watchedAsides.current.clear();
            dispatchAside({ type: "reset" });
            setAsideError(null);
            setAsideReadOnly(false);
          }}
          onRespondAside={respondAside}
          onCloseAside={closeAside}
        />
      ) : (
        <Suspense
          fallback={
            <main className="overview-surface">
              <p role="status">Loading page…</p>
            </main>
          }
        >
          <OperationsSurface
            alwaysOn={{
              rows: FIXTURE_MODE ? [] : alwaysOnInventory.rows,
              failed: alwaysOnInventory.failed,
              disabled: connecting || submitting,
              onRefresh: () => void alwaysOnInventory.refresh(),
              onOpenConversation: openWorkspaceAlwaysOnConversation,
              onSelectWorkspace: (spaceId) => {
                if (spaceId !== desktop.selectedSpaceId) {
                  void handleSelectSpace(spaceId);
                } else if (desktop.selectedTargetId !== null) {
                  void connect(desktop.selectedTargetId);
                }
              },
            }}
            scheduleRunAttempts={scheduleRunAttempts.current}
            onCreateWithAgent={(prompt) =>
              void createAutomationWithAgent(prompt)
            }
            agentStarting={submitting || connecting}
            scheduleInspection={
              scheduleInspection?.targetId === desktop.selectedTargetId
                ? scheduleInspection
                : null
            }
            initialSettingsTab={settingsStartTab}
            initialSettingsSpaceId={settingsSpaceId}
            onManageControlPlaneWorkspace={(spaceId) => {
              if (
                !desktopRef.current.spaces.some(
                  (space) => space.spaceId === spaceId,
                )
              )
                return;
              setSettingsSpaceId(spaceId);
              setSettingsStartTab("cloud");
              setSurface("settings");
            }}
            onManageControlPlaneProfiles={() => {
              setSettingsSpaceId(undefined);
              setSettingsStartTab("control-plane");
              setSurface("settings");
            }}
            onConfigurePluginConnection={() => {
              setSettingsStartTab("plugins");
              setSurface("settings");
            }}
            onReturnToWork={() => selectSurface("work")}
            pluginSelections={pluginSelections}
            onUsePluginSkill={(id) => {
              setConversationSkills((current) => ({
                ...current,
                [selectionKey]: [
                  ...new Set([...(current[selectionKey] ?? []), id]),
                ],
              }));
              setSurface("work");
              requestAnimationFrame(() => composerRef.current?.focus());
            }}
            surface={surface}
            connection={connection}
            desktop={desktop}
            connecting={connecting}
            updateChecking={updateChecking}
            updateMessage={updateMessage}
            runs={chat.recentRuns}
            artifacts={allArtifacts}
            demoParticipants={FIXTURE_MODE ? DEMO_PARTICIPANTS : null}
            workNavigationOpen={workNavigationOpen}
            onOpenWorkNavigation={openWorkNavigation}
            onConnect={() =>
              void connect(desktop.selectedTargetId ?? undefined)
            }
            onOpenRun={(run) => void openRun(run)}
            onSelectTarget={(targetId) => void handleSelectTarget(targetId)}
            onAddExternalTarget={() => void handleAddExternalTarget()}
            onRemoveExternalTarget={(targetId) =>
              void handleRemoveExternalTarget(targetId)
            }
            onChooseWorkspace={() => void handleChooseWorkspace()}
            onWorkspaceOpened={(status) => {
              void acceptDesktopStatus(status, true)
                .then(() => setSurface("work"))
                .catch((error) => setActionError(commandError(error)));
            }}
            onConfigureManaged={() => setShowOnboarding(true)}
            onRestartManaged={() => void handleRestartManaged()}
            onSetTerminalEnabled={(enabled) =>
              void handleSetTerminalEnabled(enabled)
            }
            onOpenTerminal={(kind) => void handleOpenTerminal(kind)}
            onExportDiagnostics={() => {
              void exportDiagnostics().catch((error: unknown) => {
                setActionError(
                  error instanceof CommandFailure
                    ? error.detail
                    : FALLBACK_ACTION_ERROR,
                );
              });
            }}
            onCheckForUpdates={() => void handleCheckDesktopUpdate()}
            onInstallUpdate={() => void handleInstallDesktopUpdate()}
            onImportCaBundle={() => void handleImportCaBundle()}
            onRemoveCaBundle={() => void handleRemoveCaBundle()}
            onImportClientIdentity={() => void handleImportClientIdentity()}
            onRemoveClientIdentity={() => void handleRemoveClientIdentity()}
          />
        </Suspense>
      )}
    </div>
  );
}
