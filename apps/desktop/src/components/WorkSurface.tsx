import { AgentInboxesView } from "./AgentInboxesView";
import { type AgentInboxProps } from "@colossus/ui/agent-inbox";
import {
  IconArrowDown,
  IconFiles,
  IconBrowser,
  IconFolderOpen,
  IconTerminal2,
  IconGitCompare,
  IconLayoutSidebarRight,
  IconLayoutSidebarRightCollapse,
  IconLayoutSidebarRightExpand,
  IconMenu2,
  IconMessageCirclePlus,
  IconBooks,
  IconPlugConnected,
  IconRefresh,
  IconShieldLock,
} from "@tabler/icons-react";
import {
  lazy,
  Suspense,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import type { CSSProperties, ReactNode } from "react";

import { ActiveShells } from "./tools/ActiveShells";
import { useShellSessions, shellIsActive } from "../shellSessions";

import { WorkWelcome } from "@colossus/ui";
import { WorkSurfaceHeader } from "@colossus/ui/conversation";
import { WorkspacePaneHeader } from "@colossus/ui/components/WorkspacePaneHeader";
import { useWorkspaceComposerAlignment } from "@colossus/ui/hooks/useWorkspaceComposerAlignment";
import "@colossus/ui/styles/workspace-pane.css";
import {
  MIN_ASIDE_PANE_WIDTH,
  clampAsidePaneWidth,
  clearStoredAsidePaneWidth,
  defaultAsidePaneWidth,
  maximumAsidePaneWidth,
  readStoredAsidePaneWidth,
  storeAsidePaneWidth,
} from "../aside-pane-width";
import { isNearConversationLatest } from "../conversation-follow";
import { presentRunStatus, runModeLabel, shortDateLabel } from "../presenters";
import {
  canContinuePlanFromRun,
  selectPlanForAutomaticDetails,
  selectSessionPlans,
  selectSessionSources,
} from "../session-resources";
import type { SessionPlanReference } from "../session-resources";
import type { RunView } from "../state";
import { isTerminalStatus } from "../types";
import type {
  Aside,
  CommandError,
  ConnectionStatus,
  Interaction,
  InteractionAnswer,
  ListSessionActivityRequest,
  SessionMap,
  SessionMapResource,
  SessionActivityPage,
  ThreadDelegateInspection,
} from "../types";
import type { AsideDraft } from "./AsidePanel";
import { AsidePanel } from "./AsidePanel";
import type { AgentParticipant } from "./AgentFlow";
import type { ArtifactViewItem } from "./ArtifactWorkspace";
import { ArtifactWorkspace } from "./ArtifactWorkspace";
import { InteractionCard } from "./InteractionCard";
import { PlanDetailsPanel } from "./PlanDetailsPanel";
import { RunTimeline } from "./RunTimeline";
import type { ImagePreviewLoader } from "../viewed-images";
import { SessionActivityView } from "./SessionActivity";
import type { SessionStatisticsSource } from "./ActivityStatistics";
import { ResearchSourcesPanel } from "./ResearchSourcesPanel";
import { SessionMapDetailsPanel } from "./SessionMapDetailsPanel";
import {
  SessionPlansView,
  SessionResourcesView,
  SessionSnapshotsView,
  SessionSourcesView,
  SessionTopology,
} from "./SessionWorkspace";
import { SessionViewBar } from "./tools/SessionViewBar";
import type { SessionWorkspaceView } from "./SessionWorkspace";
import { ThreadDetailsPanel } from "./ThreadDetailsPanel";
import { GitIndicator, GitPane } from "./git/GitPane";
import { useGit } from "./git/useGit";
import {
  ToolSwitcher,
  type WorkTool,
  type ToolOption,
} from "./tools/ToolSwitcher";
import { TerminalDock, type TerminalDockRequest } from "./tools/TerminalDock";
import { useBrowser } from "./browser/useBrowser";
import { BrowserLinkContext } from "./browser/BrowserLink";
import { ConversationExport } from "./ConversationExport";
import type { ConversationExportHost } from "../transcript-export";

const BrowserPane = lazy(() =>
  import("./browser/BrowserPane").then((module) => ({
    default: module.BrowserPane,
  })),
);

interface WorkSurfaceProps {
  conversationExport?: ConversationExportHost;
  onLoadViewedImage?: ImagePreviewLoader | undefined;
  onInspectSchedule?:
    import("./ScheduleActivityCard").InspectSchedule | undefined;
  gitWorkspaceId?: string | null;
  gitAvailable?: boolean;
  browserScope?: string | null;
  browserConversationId?: string | undefined;
  onUseBrowserConversation?: ((sessionId: string) => void) | undefined;
  processSessionsAvailable?: boolean;
  browserFixture?: boolean;
  terminalSupported?: boolean;
  shellTerminalAvailable?: boolean;
  terminalReady?: boolean;
  terminalRequest?: TerminalDockRequest | null;
  onTerminalSettings?: () => void;
  onOpenGenericTerminal?: () => void;
  title: string;
  view: RunView | undefined;
  alwaysOnControl?: ReactNode;
  forkDraft?: boolean;
  inheritedViews?: readonly RunView[];
  conversationViews: readonly RunView[];
  connection: ConnectionStatus;
  connecting: boolean;
  runLoadError: string;
  actionError: CommandError | null;
  participants: readonly AgentParticipant[];
  sessionMap: SessionMap | null;
  sessionMapLoading: boolean;
  sessionMapError: string;
  selectedParticipantId: string | null;
  delegateView: RunView | undefined;
  delegateInspection: ThreadDelegateInspection | null;
  delegateLoading: boolean;
  delegateError: string;
  artifacts: readonly ArtifactViewItem[];
  selectedSpaceName: string;
  threadPinned: boolean;
  followRequestSequence: number;
  composer: (contextActions: ReactNode) => ReactNode;
  filesPanel: ReactNode;
  filesAvailable: boolean;
  onOpenWorkspaceFile: (
    path: string,
    diff?: import("../git").GitDiffSelection,
  ) => void;
  artifactsAvailable: boolean;
  asideView: RunView | undefined;
  asideConversationViews: readonly RunView[];
  asideHistory: readonly Aside[];
  asideBusy: boolean;
  asideError: CommandError | null;
  asideReadOnly: boolean;
  planContinuationAvailable: boolean;
  planWorkflowAvailable: boolean;
  activityComparisonEnabled?: boolean;
  initialSessionWorkspaceView?: SessionWorkspaceView;
  onSessionWorkspaceViewChange?: (view: SessionWorkspaceView) => void;
  agentInbox?: Omit<AgentInboxProps, "rootRunId">;
  sessionActivityAvailable?: boolean;
  sessionStatistics?: SessionStatisticsSource | undefined;
  loadSessionActivity?: (
    request: ListSessionActivityRequest,
  ) => Promise<SessionActivityPage>;
  workNavigationOpen: boolean;
  onConnect: () => void;
  onRespond: (
    interaction: Interaction,
    response: InteractionAnswer,
  ) => Promise<void>;
  onResume: () => void;
  providerRetry?: { description: string; onRetry: () => void } | undefined;
  onSuggestion: (suggestion: string) => void;
  onSelectParticipant: (participant: AgentParticipant) => void;
  onBackToThreadDetails: () => void;
  onSelectArtifact: (artifactId: string) => void;
  onOpenPlanWorkflow: (sessionId: string, planId: string) => void;
  onRevisePlan: (sourceRunId: string, planId: string, revision: number) => void;
  onExecutePlan: (
    sourceRunId: string,
    planId: string,
    revision: number,
    strategy: { type: "direct" } | { type: "goal"; maxIterations: number },
  ) => Promise<void>;
  onOpenWorkNavigation: () => void;
  onCloseWorkNavigation: () => void;
  onLoadAsides: (parentSessionId: string) => Promise<void>;
  onCreateAside: (prompt: string, draft: AsideDraft) => Promise<boolean>;
  onContinueAside: (prompt: string, view: RunView) => Promise<boolean>;
  onOpenAside: (aside: Aside) => Promise<void>;
  onNewAside: () => void;
  onRespondAside: (
    interaction: Interaction,
    response: InteractionAnswer,
  ) => Promise<void>;
  onCloseAside: (view: RunView | undefined) => Promise<boolean>;
}

const IGNORE_SESSION_WORKSPACE_VIEW = () => undefined;

export function WorkSurface({
  conversationExport,
  onInspectSchedule,
  onLoadViewedImage,
  gitWorkspaceId = null,
  gitAvailable = false,
  forkDraft = false,
  inheritedViews = [],
  title,
  view,
  alwaysOnControl,
  conversationViews,
  connection,
  connecting,
  runLoadError,
  actionError,
  participants,
  sessionMap: releasedSessionMap,
  sessionMapLoading: loadingSessionMap,
  sessionMapError,
  selectedParticipantId,
  delegateView,
  delegateInspection,
  delegateLoading,
  delegateError,
  artifacts,
  selectedSpaceName,
  threadPinned,
  followRequestSequence,
  composer,
  filesPanel,
  filesAvailable,
  browserScope = null,
  browserConversationId,
  onUseBrowserConversation,
  processSessionsAvailable = false,
  browserFixture = false,
  terminalSupported = false,
  shellTerminalAvailable = false,
  terminalReady = false,
  terminalRequest = null,
  onTerminalSettings = () => undefined,
  onOpenGenericTerminal = () => undefined,
  onOpenWorkspaceFile,
  artifactsAvailable,
  asideView,
  asideConversationViews,
  asideHistory,
  asideBusy,
  asideError,
  asideReadOnly,
  planContinuationAvailable,
  planWorkflowAvailable,
  activityComparisonEnabled = false,
  initialSessionWorkspaceView = "conversation",
  onSessionWorkspaceViewChange = IGNORE_SESSION_WORKSPACE_VIEW,
  agentInbox,
  sessionActivityAvailable = false,
  sessionStatistics,
  loadSessionActivity = async () => ({
    activities: [],
    nextPageToken: "",
    headSequence: 0,
    projectedThroughSequence: 0,
    caughtUp: true,
  }),
  workNavigationOpen,
  onConnect,
  onRespond,
  onResume,
  providerRetry,
  onSuggestion,
  onSelectParticipant,
  onBackToThreadDetails,
  onSelectArtifact,
  onOpenPlanWorkflow,
  onRevisePlan,
  onExecutePlan,
  onOpenWorkNavigation,
  onCloseWorkNavigation,
  onLoadAsides,
  onCreateAside,
  onContinueAside,
  onOpenAside,
  onNewAside,
  onRespondAside,
  onCloseAside,
}: WorkSurfaceProps) {
  // A previous session's map can be retained while the host loads a new selection.
  // Keep every session view and its counts bound to the currently selected session.
  const mapFromAnotherSession =
    releasedSessionMap !== null &&
    releasedSessionMap.sessionId !== view?.run.sessionId;
  const sessionMap = mapFromAnotherSession ? null : releasedSessionMap;
  const sessionMapLoading = loadingSessionMap || mapFromAnotherSession;
  const [sessionWorkspaceView, setSessionWorkspaceView] =
    useState<SessionWorkspaceView>(initialSessionWorkspaceView);
  const changeSessionWorkspaceView = useCallback(
    (next: SessionWorkspaceView) => {
      setSessionWorkspaceView(next);
      onSessionWorkspaceViewChange(next);
    },
    [onSessionWorkspaceViewChange],
  );
  const [selectedPlanId, setSelectedPlanId] = useState<string | null>(null);
  const [selectedSessionResource, setSelectedSessionResource] =
    useState<SessionMapResource | null>(null);
  const [followingLatest, setFollowingLatest] = useState(true);
  const followingLatestRef = useRef(true);
  const observedAutomaticPlanKeysRef = useRef<ReadonlySet<string>>(new Set());
  const [compactLayout, setCompactLayout] = useState(
    () => window.matchMedia("(max-width: 980px)").matches,
  );
  const [activeDrawer, setActiveDrawer] = useState<WorkTool | null>(() =>
    window.matchMedia("(min-width: 1200px)").matches ? "details" : null,
  );
  const [paneExpanded, setPaneExpanded] = useState(false);
  const [lastTool, setLastTool] = useState<WorkTool | null>(null);
  const [openedTools, setOpenedTools] = useState<readonly WorkTool[]>([]);
  useEffect(() => {
    if (activeDrawer !== null) {
      setLastTool(activeDrawer);
      setOpenedTools((current) =>
        current.includes(activeDrawer) ? current : [...current, activeDrawer],
      );
    } else {
      setPaneExpanded(false);
    }
  }, [activeDrawer]);
  const toolsTriggerRef = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (terminalRequest) setActiveDrawer("terminal");
  }, [terminalRequest]);
  const [asideDraft, setAsideDraft] = useState<AsideDraft | null>(null);
  const browser = useBrowser(
    browserScope,
    activeDrawer === "browser",
    browserFixture,
    view?.run.sessionId ?? browserConversationId,
    view?.run.runId,
  );
  const browserTriggerRef = useRef<HTMLButtonElement>(null);
  const revealedBrowserRun = useRef<string | null>(null);
  useEffect(() => {
    if (
      !browserScope ||
      !view ||
      isTerminalStatus(view.run.status) ||
      !browser.snapshot.available
    )
      return;
    const key = `${browserScope}:${view.run.runId}`;
    if (
      revealedBrowserRun.current !== key &&
      view.updates.some(
        ({ update }) =>
          update.type === "tool_activity" &&
          update.activity.toolName.startsWith("browser.") &&
          ["started", "completed"].includes(update.activity.state),
      )
    ) {
      revealedBrowserRun.current = key;
      setActiveDrawer("browser");
    }
  }, [browserScope, view, browser.snapshot.available]);
  const [selectionLauncher, setSelectionLauncher] = useState<
    (AsideDraft & { left: number; top: number }) | null
  >(null);
  const [filesDrawerMounted, setFilesDrawerMounted] = useState(false);
  const [savedAsideWidth, setSavedAsideWidth] = useState<number | null>(
    readStoredAsidePaneWidth,
  );
  const [terminalPaneWidth, setTerminalPaneWidth] = useState<number | null>(
    null,
  );
  const [browserPaneWidth, setBrowserPaneWidth] = useState<number | null>(null);
  const [asidePaneMaximum, setAsidePaneMaximum] =
    useState(MIN_ASIDE_PANE_WIDTH);
  const [filesPaneWidth, setFilesPaneWidth] = useState<number | null>(null);
  const [gitPaneWidth, setGitPaneWidth] = useState<number | null>(null);
  const asidePaneWidth =
    activeDrawer === "terminal"
      ? terminalPaneWidth
      : activeDrawer === "git"
        ? gitPaneWidth
        : activeDrawer === "files"
          ? filesPaneWidth
          : activeDrawer === "browser"
            ? browserPaneWidth
            : savedAsideWidth;
  const setAsidePaneWidth =
    activeDrawer === "terminal"
      ? setTerminalPaneWidth
      : activeDrawer === "git"
        ? setGitPaneWidth
        : activeDrawer === "files"
          ? setFilesPaneWidth
          : activeDrawer === "browser"
            ? setBrowserPaneWidth
            : setSavedAsideWidth;
  const workLayoutRef = useRef<HTMLDivElement>(null);
  useWorkspaceComposerAlignment(
    workLayoutRef,
    activeDrawer === "aside" && !compactLayout && !paneExpanded,
  );
  const feedScrollRef = useRef<HTMLDivElement>(null);
  const stableFeedPositionRef = useRef({ top: 0, left: 0 });
  const stableFeedPositionTimerRef = useRef<number | null>(null);
  const drawerRef = useRef<HTMLDivElement>(null);
  const drawerCloseRef = useRef<HTMLButtonElement>(null);
  const filesTriggerRef = useRef<HTMLButtonElement>(null);
  const lastDrawerTriggerRef = useRef<HTMLButtonElement | null>(null);
  const workNavigationTriggerRef = useRef<HTMLButtonElement>(null);
  const previousWorkNavigationOpen = useRef(workNavigationOpen);
  const asideResizeRef = useRef<{
    pointerId: number;
    startX: number;
    startWidth: number;
    width: number;
  } | null>(null);
  const run = view?.run;
  const git = useGit(
    gitWorkspaceId,
    gitAvailable,
    activeDrawer === "git",
    browserFixture,
    `${run?.runId ?? ""}:${run?.status ?? ""}`,
  );
  const gitTriggerRef = useRef<HTMLSpanElement>(null);
  const status = run === undefined ? null : presentRunStatus(run.status);
  const startedAt = run?.startedAt ?? run?.createdAt;
  const startedLabel =
    startedAt === undefined ? null : shortDateLabel(startedAt);
  const parentSessionId = run?.sessionId ?? null;
  const researchDrawerAvailable = run?.mode === "research";
  const researchOutput = view?.output ?? "";
  const shellScope = processSessionsAvailable ? browserScope : null;
  const shells = useShellSessions(shellScope, browserFixture);
  useEffect(() => {
    if (!shellScope)
      setActiveDrawer((current) => (current === "shells" ? null : current));
  }, [shellScope]);
  const resizableDrawer =
    activeDrawer === "shells" ||
    activeDrawer === "files" ||
    activeDrawer === "git" ||
    activeDrawer === "browser" ||
    activeDrawer === "terminal" ||
    activeDrawer === "aside" ||
    activeDrawer === "research" ||
    activeDrawer === "details";
  const selectedSessionId = run?.sessionId ?? null;

  function updateFollowingLatest(next: boolean) {
    followingLatestRef.current = next;
    setFollowingLatest(next);
  }

  function scrollToLatest(behavior: ScrollBehavior) {
    const feed = feedScrollRef.current;
    if (feed === null) {
      return;
    }
    updateFollowingLatest(true);
    feed.scrollTo({ top: feed.scrollHeight, behavior });
  }

  function scheduleStableFeedPosition(feed: HTMLDivElement) {
    if (stableFeedPositionTimerRef.current !== null) {
      window.clearTimeout(stableFeedPositionTimerRef.current);
    }
    stableFeedPositionTimerRef.current = window.setTimeout(() => {
      stableFeedPositionRef.current = {
        top: feed.scrollTop,
        left: feed.scrollLeft,
      };
      stableFeedPositionTimerRef.current = null;
    }, 100);
  }

  function restoreFeedPosition(position: { top: number; left: number }) {
    const restore = () => {
      feedScrollRef.current?.scrollTo(position);
      stableFeedPositionRef.current = position;
    };
    requestAnimationFrame(() => {
      restore();
      window.setTimeout(restore, 200);
    });
  }

  useEffect(() => {
    // Reflect host navigation without emitting another navigation event. Host
    // callbacks can change during live refresh and must not reset this view.
    setSessionWorkspaceView(initialSessionWorkspaceView);
    setSelectedPlanId(null);
    updateFollowingLatest(true);
  }, [initialSessionWorkspaceView, selectedSessionId]);

  useEffect(() => setAsideDraft(null), [selectedSessionId]);

  useEffect(() => {
    const frame = requestAnimationFrame(() => {
      const feed = feedScrollRef.current;
      if (feed === null) {
        return;
      }
      if (sessionWorkspaceView === "conversation") {
        if (followingLatestRef.current) {
          feed.scrollTo({ top: feed.scrollHeight, behavior: "auto" });
        }
        return;
      }
      const position = { top: 0, left: 0 };
      feed.scrollTo({ ...position, behavior: "auto" });
      stableFeedPositionRef.current = position;
    });
    return () => cancelAnimationFrame(frame);
  }, [sessionWorkspaceView]);

  useEffect(() => {
    const frame = requestAnimationFrame(() => scrollToLatest("auto"));
    return () => cancelAnimationFrame(frame);
  }, [followRequestSequence, selectedSessionId]);

  useEffect(() => {
    if (
      sessionWorkspaceView !== "conversation" ||
      !followingLatestRef.current
    ) {
      return;
    }
    const frame = requestAnimationFrame(() => {
      if (followingLatestRef.current) {
        scrollToLatest("auto");
      }
    });
    return () => cancelAnimationFrame(frame);
  }, [conversationViews, sessionWorkspaceView]);

  useEffect(
    () => () => {
      if (stableFeedPositionTimerRef.current !== null) {
        window.clearTimeout(stableFeedPositionTimerRef.current);
      }
    },
    [],
  );

  const sessionPlans = useMemo(
    () => selectSessionPlans(conversationViews),
    [conversationViews],
  );
  const selectedPlan = useMemo(
    () => sessionPlans.find((plan) => plan.planId === selectedPlanId) ?? null,
    [selectedPlanId, sessionPlans],
  );
  const sessionResourceCounts = useMemo(() => {
    const sourceCount = selectSessionSources(conversationViews).length;
    const durableMapCount =
      sessionMap === null
        ? 0
        : sessionMap.delegates.length +
          sessionMap.goals.length +
          sessionMap.tasks.length +
          sessionMap.decisions.length +
          sessionMap.memories.length +
          sessionMap.contextSnapshots.length +
          sessionMap.researchRuns.length;
    return {
      planCount: sessionPlans.length,
      resourceCount:
        sessionPlans.length + sourceCount + artifacts.length + durableMapCount,
      snapshotCount: sessionMap?.contextSnapshots.length ?? 0,
      sourceCount,
    };
  }, [artifacts.length, conversationViews, sessionMap, sessionPlans.length]);

  useEffect(() => {
    if (selectedSessionId === null) {
      return;
    }
    const selection = selectPlanForAutomaticDetails(
      selectedSessionId,
      sessionPlans,
      observedAutomaticPlanKeysRef.current,
    );
    observedAutomaticPlanKeysRef.current = selection.observedKeys;
    if (selection.plan === null) {
      return;
    }
    onCloseWorkNavigation();
    lastDrawerTriggerRef.current = toolsTriggerRef.current;
    onBackToThreadDetails();
    setSelectedPlanId(selection.plan.planId);
    setActiveDrawer("details");
  }, [
    onBackToThreadDetails,
    onCloseWorkNavigation,
    selectedSessionId,
    sessionPlans,
  ]);

  useEffect(() => {
    const media = window.matchMedia("(max-width: 980px)");
    const onChange = (event: MediaQueryListEvent) => {
      setCompactLayout(event.matches);
      if (!event.matches && !resizableDrawer) {
        setActiveDrawer(null);
        onCloseWorkNavigation();
      }
    };
    setCompactLayout(media.matches);
    media.addEventListener("change", onChange);
    return () => media.removeEventListener("change", onChange);
  }, [activeDrawer, onCloseWorkNavigation, resizableDrawer]);

  useEffect(() => {
    if (previousWorkNavigationOpen.current && !workNavigationOpen) {
      requestAnimationFrame(() => workNavigationTriggerRef.current?.focus());
    }
    previousWorkNavigationOpen.current = workNavigationOpen;
    if (workNavigationOpen) {
      if (resizableDrawer) {
        onCloseWorkNavigation();
        return;
      }
      setActiveDrawer(null);
    }
  }, [
    activeDrawer,
    onCloseWorkNavigation,
    resizableDrawer,
    workNavigationOpen,
  ]);

  useEffect(() => {
    if (!resizableDrawer || compactLayout) {
      return;
    }
    const layout = workLayoutRef.current;
    if (layout === null) {
      return;
    }
    const observedLayout = layout;
    function fitAsideToLayout() {
      const layoutWidth = observedLayout.getBoundingClientRect().width;
      if (layoutWidth <= 0) {
        return;
      }
      setAsidePaneMaximum(maximumAsidePaneWidth(layoutWidth));
      setAsidePaneWidth((current) =>
        clampAsidePaneWidth(
          current ??
            (activeDrawer === "git"
              ? 360
              : activeDrawer === "files"
                ? 740
                : activeDrawer === "details"
                  ? 320
                  : defaultAsidePaneWidth(layoutWidth)),
          layoutWidth,
        ),
      );
    }
    fitAsideToLayout();
    if (typeof ResizeObserver === "undefined") {
      return;
    }
    const observer = new ResizeObserver(fitAsideToLayout);
    observer.observe(observedLayout);
    return () => observer.disconnect();
  }, [activeDrawer, compactLayout, resizableDrawer, setAsidePaneWidth]);

  useEffect(() => {
    if (
      (activeDrawer === "git" && !git.available) ||
      (activeDrawer === "files" && !filesAvailable) ||
      (activeDrawer === "artifacts" && !artifactsAvailable) ||
      (activeDrawer === "research" && !researchDrawerAvailable) ||
      (activeDrawer === "details" && run === undefined)
    ) {
      // Do not close a new pane requested by another effect in this commit.
      setActiveDrawer((current) => (current === activeDrawer ? null : current));
    }
  }, [
    activeDrawer,
    artifactsAvailable,
    filesAvailable,
    git.available,
    researchDrawerAvailable,
    run,
  ]);

  useEffect(() => {
    if (activeDrawer === null || !compactLayout) {
      return;
    }
    const obscured = [
      document.querySelector<HTMLElement>("#work-navigation"),
      document.querySelector<HTMLElement>(".work-surface-header"),
      document.querySelector<HTMLElement>(".agent-flow"),
      document.querySelector<HTMLElement>(".work-thread"),
    ].flatMap((element) =>
      element === null
        ? []
        : [{ element, wasInert: element.hasAttribute("inert") }],
    );
    for (const { element } of obscured) {
      element.setAttribute("inert", "");
    }
    const focusTimer = window.setTimeout(() => {
      if (
        !drawerRef.current?.contains(document.activeElement) &&
        !document.activeElement?.closest('[role="menu"]')
      )
        drawerCloseRef.current?.focus();
    }, 180);
    function onDrawerKeyDown(event: globalThis.KeyboardEvent) {
      if (event.defaultPrevented) return;
      if (event.key === "Escape") {
        event.preventDefault();
        if (activeDrawer === "aside") {
          return;
        }
        const trigger = lastDrawerTriggerRef.current;
        setActiveDrawer(null);
        requestAnimationFrame(() => trigger?.focus());
        return;
      }
      if (event.key !== "Tab") {
        return;
      }
      const focusable = Array.from(
        drawerRef.current?.querySelectorAll<HTMLElement>(
          'button:not(:disabled):not([tabindex="-1"]), input:not(:disabled):not([tabindex="-1"]), select:not(:disabled):not([tabindex="-1"]), textarea:not(:disabled):not([tabindex="-1"]), a[href]:not([tabindex="-1"]), summary:not([tabindex="-1"]), [tabindex]:not([tabindex="-1"])',
        ) ?? [],
      ).filter(
        (element) =>
          element.getClientRects().length > 0 &&
          element.closest("[hidden]") === null,
      );
      const first = focusable[0];
      const last = focusable.at(-1);
      if (first === undefined || last === undefined) {
        return;
      }
      if (event.shiftKey && document.activeElement === first) {
        event.preventDefault();
        last.focus();
      } else if (!event.shiftKey && document.activeElement === last) {
        event.preventDefault();
        first.focus();
      }
    }
    window.addEventListener("keydown", onDrawerKeyDown);
    return () => {
      window.clearTimeout(focusTimer);
      window.removeEventListener("keydown", onDrawerKeyDown);
      for (const { element, wasInert } of obscured) {
        if (!wasInert) {
          element.removeAttribute("inert");
        }
      }
    };
  }, [activeDrawer, compactLayout]);

  useEffect(() => {
    function captureSelection() {
      const selection = window.getSelection();
      const raw = selection?.toString().trim() ?? "";
      if (selection === null || selection.rangeCount === 0 || raw === "") {
        setSelectionLauncher(null);
        return;
      }
      const node = selection.anchorNode;
      const element =
        node instanceof Element ? node : (node?.parentElement ?? null);
      const selectable = element?.closest<HTMLElement>(
        "[data-aside-selectable='true']",
      );
      const focusNode = selection.focusNode;
      const focusElement =
        focusNode instanceof Element
          ? focusNode
          : (focusNode?.parentElement ?? null);
      const focusSelectable = focusElement?.closest<HTMLElement>(
        "[data-aside-selectable='true']",
      );
      const context = selectable?.closest<HTMLElement>("[data-aside-context]");
      const sourceRunId = context?.dataset.asideSourceRunId;
      if (
        selectable === null ||
        focusSelectable !== selectable ||
        sourceRunId === undefined
      ) {
        setSelectionLauncher(null);
        return;
      }
      const quote = new TextEncoder().encode(raw).slice(0, 4096);
      const boundedQuote = new TextDecoder().decode(quote).trim();
      const rect = selection.getRangeAt(0).getBoundingClientRect();
      if (boundedQuote === "" || rect.width === 0 || rect.height === 0) {
        setSelectionLauncher(null);
        return;
      }
      setSelectionLauncher({
        sourceRunId,
        quote: boundedQuote,
        left: Math.min(
          window.innerWidth - 150,
          Math.max(12, rect.left + rect.width / 2 - 62),
        ),
        top: Math.max(12, rect.top - 42),
      });
    }
    document.addEventListener("mouseup", captureSelection);
    document.addEventListener("keyup", captureSelection);
    return () => {
      document.removeEventListener("mouseup", captureSelection);
      document.removeEventListener("keyup", captureSelection);
    };
  }, []);

  function closeDrawer() {
    const trigger = lastDrawerTriggerRef.current;
    setActiveDrawer(null);
    requestAnimationFrame(() => trigger?.focus());
  }

  function openSessionViewFromDetails(view: SessionWorkspaceView) {
    changeSessionWorkspaceView(view);
    closeDrawer();
  }

  function toggleDrawer(
    drawer: WorkTool,
    source: "shortcut" | "menu" | "tab" = "shortcut",
  ) {
    if (
      drawer === "terminal" &&
      source !== "tab" &&
      (source === "menu" || activeDrawer !== drawer)
    )
      onOpenGenericTerminal();
    const trigger =
      source === "shortcut" &&
      document.activeElement instanceof HTMLButtonElement
        ? document.activeElement
        : toolsTriggerRef.current;
    lastDrawerTriggerRef.current = trigger;
    if (activeDrawer === drawer) {
      if (source !== "shortcut") return;
      if (drawer === "aside") {
        return;
      }
      closeDrawer();
      return;
    }
    onCloseWorkNavigation();
    if (drawer === "files") {
      setFilesDrawerMounted(true);
    } else if (
      drawer === "artifacts" &&
      source !== "tab" &&
      artifacts[0] !== undefined
    ) {
      onSelectArtifact(artifacts[0].id);
    }
    if (drawer === "aside" && run !== undefined) {
      setAsideDraft(
        (current) =>
          current ?? {
            sourceRunId: run.runId,
            quote: "",
          },
      );
      void onLoadAsides(run.sessionId);
    }
    setActiveDrawer(drawer);
  }

  function openWorkspaceSource(
    path: string,
    diff?: import("../git").GitDiffSelection,
  ) {
    onCloseWorkNavigation();
    lastDrawerTriggerRef.current = filesTriggerRef.current;
    setFilesDrawerMounted(true);
    setActiveDrawer("files");
    if (diff) setPaneExpanded(true);
    onOpenWorkspaceFile(path, diff);
  }

  function openResearchDrawer() {
    onCloseWorkNavigation();
    lastDrawerTriggerRef.current = toolsTriggerRef.current;
    setActiveDrawer("research");
  }

  function openParticipantInDetails(participant: AgentParticipant) {
    const feedPosition = stableFeedPositionRef.current;
    onCloseWorkNavigation();
    lastDrawerTriggerRef.current = toolsTriggerRef.current;
    setSelectedPlanId(null);
    setSelectedSessionResource(null);
    setActiveDrawer("details");
    onSelectParticipant(participant);
    restoreFeedPosition(feedPosition);
  }

  function openPlanInDetails(plan: SessionPlanReference) {
    onCloseWorkNavigation();
    lastDrawerTriggerRef.current = toolsTriggerRef.current;
    onBackToThreadDetails();
    setSelectedSessionResource(null);
    setSelectedPlanId(plan.planId);
    setActiveDrawer("details");
  }

  function openConversationPlanInDetails(_sourceRunId: string, planId: string) {
    const plan = sessionPlans.find((candidate) => candidate.planId === planId);
    if (plan !== undefined) {
      openPlanInDetails(plan);
    }
  }

  function openArtifactFromResources(artifactId: string) {
    onCloseWorkNavigation();
    lastDrawerTriggerRef.current = toolsTriggerRef.current;
    onSelectArtifact(artifactId);
    setActiveDrawer("artifacts");
  }

  function openSessionResource(resource: SessionMapResource) {
    if (resource.family === "delegates") {
      const delegate = resource.value;
      const state: AgentParticipant["state"] =
        delegate.status === "running"
          ? "working"
          : delegate.status === "queued"
            ? "waiting"
            : delegate.status === "interrupted"
              ? "failed"
              : delegate.status;
      const participant: AgentParticipant = {
        id: delegate.jobId,
        name: "Delegated agent",
        role: delegate.task,
        state,
        icon: "builder",
        kind: "delegate",
        parentRunId: delegate.parentRunId,
        childSessionId: delegate.childSessionId,
        modelRole: delegate.role,
        task: delegate.task,
        finalOutput: delegate.finalOutput,
        error: delegate.error,
        createdAt: delegate.createdAt,
        updatedAt: delegate.updatedAt,
        ...(delegate.childRunId === undefined
          ? {}
          : { childRunId: delegate.childRunId }),
        ...(delegate.startedAt === undefined
          ? {}
          : { startedAt: delegate.startedAt }),
        ...(delegate.completedAt === undefined
          ? {}
          : { completedAt: delegate.completedAt }),
      };
      openParticipantInDetails(participant);
      return;
    }
    const feedPosition = stableFeedPositionRef.current;
    onCloseWorkNavigation();
    onBackToThreadDetails();
    lastDrawerTriggerRef.current = toolsTriggerRef.current;
    setSelectedPlanId(null);
    setSelectedSessionResource(resource);
    setActiveDrawer("details");
    restoreFeedPosition(feedPosition);
  }

  function previewAsideWidth(width: number): number {
    const layoutWidth = workLayoutRef.current?.getBoundingClientRect().width;
    if (layoutWidth === undefined || layoutWidth <= 0) {
      return Math.round(width);
    }
    const nextWidth = clampAsidePaneWidth(width, layoutWidth);
    setAsidePaneWidth(nextWidth);
    return nextWidth;
  }

  function commitAsideWidth(width: number) {
    const nextWidth = previewAsideWidth(width);
    if (
      activeDrawer !== "browser" &&
      activeDrawer !== "terminal" &&
      activeDrawer !== "git" &&
      activeDrawer !== "files"
    )
      storeAsidePaneWidth(nextWidth);
  }

  function finishAsideResize(pointerId: number, handle: HTMLElement) {
    const resize = asideResizeRef.current;
    if (resize === null || resize.pointerId !== pointerId) {
      return;
    }
    asideResizeRef.current = null;
    if (handle.hasPointerCapture(pointerId)) {
      handle.releasePointerCapture(pointerId);
    }
    commitAsideWidth(resize.width);
  }

  const composerVisible =
    view === undefined ||
    (sessionWorkspaceView !== "topology" &&
      sessionWorkspaceView !== "activity" &&
      sessionWorkspaceView !== "inboxes");
  const gitControl = git.available ? (
    <span className="composer-git-control" ref={gitTriggerRef}>
      <GitIndicator
        git={git}
        compact={composerVisible}
        open={activeDrawer === "git"}
        onClick={() => toggleDrawer("git")}
      />
    </span>
  ) : null;
  const toolOptions: ToolOption[] = [
    ...(filesAvailable
      ? [
          {
            id: "files" as const,
            label: "Files",
            description: "Browse workspace files and diffs",
            icon: IconFiles,
          },
        ]
      : []),
    {
      id: "browser",
      label: "Browser",
      description: browser.snapshot.available
        ? "Websites and local previews"
        : browser.loading
          ? "Checking browser availability…"
          : browser.error || "Browser preview is not enabled in this build",
      icon: IconBrowser,
      disabled: !browser.snapshot.available,
    },
    ...(shellScope
      ? [
          {
            id: "shells" as const,
            label: "Active shells",
            description: shells.error
              ? "Shell sessions unavailable"
              : shells.loading
                ? "Loading shell sessions…"
                : "Managed commands and background servers",
            icon: IconTerminal2,
            ...(shells.loading || shells.error
              ? {}
              : {
                  count: shells.sessions.filter((session) =>
                    shellIsActive(session.status),
                  ).length,
                }),
          },
        ]
      : []),
    ...(terminalSupported
      ? [
          {
            id: "terminal" as const,
            label: "Terminal",
            description: "Colossus TUI and local sessions",
            icon: IconTerminal2,
          },
        ]
      : []),
    ...(git.available
      ? [
          {
            id: "git" as const,
            label: "Changes",
            description: "Review workspace changes and history",
            icon: IconGitCompare,
          },
        ]
      : []),
    ...(artifactsAvailable
      ? [
          {
            id: "artifacts" as const,
            label: "Artifacts",
            description: "Outputs produced in this conversation",
            icon: IconFolderOpen,
            count: artifacts.length,
          },
        ]
      : []),
    ...(run
      ? [
          {
            id: "details" as const,
            label: "Thread details",
            description: "Run status, participants, and resources",
            icon: IconLayoutSidebarRight,
          },
          {
            id: "aside" as const,
            label: "Aside",
            description: "Explore a question beside this thread",
            icon: IconMessageCirclePlus,
          },
        ]
      : []),
    ...(researchDrawerAvailable
      ? [
          {
            id: "research" as const,
            label: "Research sources",
            description: "References used in this research",
            icon: IconBooks,
          },
        ]
      : []),
  ];
  const openedTabs = [
    ...openedTools,
    ...(activeDrawer === null ? [] : [activeDrawer]),
  ]
    .filter((tool, index, tools) => tools.indexOf(tool) === index)
    .flatMap((tool) => {
      const option = toolOptions.find((candidate) => candidate.id === tool);
      return option === undefined || option.disabled
        ? []
        : [
            {
              id: tool,
              icon: <option.icon size={16} aria-hidden />,
              label:
                tool === "details" && selectedPlan !== null
                  ? "Plan"
                  : option.label,
            },
          ];
    });

  const hiddenTab =
    openedTabs.find((tab) => tab.id === lastTool) ?? openedTabs.at(-1);

  function closeToolTab(tool: string) {
    const remaining = openedTabs.filter((tab) => tab.id !== tool);
    setOpenedTools(remaining.map((tab) => tab.id));
    if (activeDrawer === tool) {
      if (tool === "details") {
        setSelectedPlanId(null);
        setSelectedSessionResource(null);
        onBackToThreadDetails();
      }
      const index = openedTabs.findIndex((tab) => tab.id === tool);
      setActiveDrawer(remaining[index]?.id ?? remaining.at(-1)?.id ?? null);
      if (remaining.length === 0) {
        requestAnimationFrame(() => toolsTriggerRef.current?.focus());
      }
    }
  }
  const content = (
    <main
      className={`work-surface${view === undefined ? " is-new-work" : ""}`}
      id="primary-workspace"
      tabIndex={-1}
    >
      {selectionLauncher !== null ? (
        <button
          className="aside-selection-launcher"
          type="button"
          style={{ left: selectionLauncher.left, top: selectionLauncher.top }}
          onMouseDown={(event) => event.preventDefault()}
          onClick={() => {
            const { left: _left, top: _top, ...draft } = selectionLauncher;
            setAsideDraft(draft);
            setSelectionLauncher(null);
            window.getSelection()?.removeAllRanges();
            onCloseWorkNavigation();
            if (parentSessionId !== null) {
              void onLoadAsides(parentSessionId);
            }
            setActiveDrawer("aside");
          }}
        >
          Ask in Aside
        </button>
      ) : null}

      <WorkSurfaceHeader
        variant="compact"
        leading={
          <button
            ref={workNavigationTriggerRef}
            className="button secondary compact work-navigation-button"
            type="button"
            aria-label="Open work navigation"
            aria-controls="work-navigation"
            aria-expanded={workNavigationOpen}
            onClick={onOpenWorkNavigation}
          >
            <IconMenu2 size={16} stroke={1.8} aria-hidden="true" />
            <span className="compact-action-copy">Work</span>
          </button>
        }
        title={title}
        statusLabel={forkDraft ? "Fork draft" : (status?.label ?? "New work")}
        status={status ?? undefined}
        startedLabel={startedLabel}
        modeLabel={run ? `${runModeLabel(run.mode)} mode` : undefined}
        details={
          <span
            className={`connection-badge connection-${connection.state}`}
            title={connection.message}
            data-browser-occluded
          >
            <IconPlugConnected size={15} stroke={1.8} aria-hidden="true" />
            {connection.state === "connected" ? "Agent online" : "Disconnected"}
          </span>
        }
        actions={
          <>
            {!composerVisible ? gitControl : null}
            {alwaysOnControl}
            {view && conversationExport ? (
              <ConversationExport
                key={`${connection.targetId}:${view.run.sessionId}`}
                host={conversationExport}
                onOpen={() => setActiveDrawer(null)}
              />
            ) : null}
            {activeDrawer === null && hiddenTab ? (
              <button
                type="button"
                className="icon-button restore-tool-pane"
                aria-label={`Restore panel with ${hiddenTab.label}`}
                title={`Restore panel with ${hiddenTab.label}`}
                aria-controls="work-side-drawer"
                onClick={() => {
                  toggleDrawer(hiddenTab.id, "tab");
                  if (!compactLayout)
                    requestAnimationFrame(() =>
                      drawerRef.current
                        ?.querySelector<HTMLButtonElement>(
                          '[data-workspace-tab][aria-selected="true"]',
                        )
                        ?.focus(),
                    );
                }}
              >
                <IconLayoutSidebarRightExpand size={18} aria-hidden />
              </button>
            ) : null}
            <div
              className="work-tool-shortcuts"
              role="group"
              aria-label="Quick tools"
            >
              {filesAvailable ? (
                <button
                  ref={filesTriggerRef}
                  type="button"
                  className="icon-button"
                  title="Files"
                  aria-label={
                    activeDrawer === "files"
                      ? "Close files panel"
                      : "Open files panel"
                  }
                  aria-controls="work-side-drawer"
                  aria-expanded={activeDrawer === "files"}
                  onClick={() => toggleDrawer("files")}
                >
                  <IconFiles size={18} aria-hidden="true" />
                  <span className="shortcut-label">Files</span>
                </button>
              ) : null}
              {browser.snapshot.available ? (
                <button
                  ref={browserTriggerRef}
                  type="button"
                  className="icon-button"
                  title="Browser"
                  aria-label="Open browser"
                  aria-controls="work-side-drawer"
                  aria-expanded={activeDrawer === "browser"}
                  onClick={() => toggleDrawer("browser")}
                >
                  <IconBrowser size={18} aria-hidden="true" />
                  <span className="shortcut-label">Browser</span>
                </button>
              ) : null}
              {browserScope &&
              !shells.error &&
              !shells.loading &&
              shells.sessions.some((session) =>
                shellIsActive(session.status),
              ) ? (
                <button
                  type="button"
                  className="icon-button"
                  title="Active shells"
                  aria-label={`Open active shells (${shells.sessions.filter((session) => shellIsActive(session.status)).length})`}
                  aria-expanded={activeDrawer === "shells"}
                  aria-controls="work-side-drawer"
                  onClick={() => toggleDrawer("shells")}
                >
                  <IconTerminal2 size={16} aria-hidden="true" />
                  <span className="tool-count">
                    {
                      shells.sessions.filter((session) =>
                        shellIsActive(session.status),
                      ).length
                    }
                  </span>
                </button>
              ) : null}
              {terminalSupported ? (
                <button
                  type="button"
                  className="icon-button"
                  title="Terminal"
                  aria-label="Open terminal"
                  aria-controls="work-side-drawer"
                  aria-expanded={activeDrawer === "terminal"}
                  onClick={() => toggleDrawer("terminal")}
                >
                  <IconTerminal2 size={18} aria-hidden="true" />
                  <span className="shortcut-label">Terminal</span>
                </button>
              ) : null}
              <ToolSwitcher
                options={toolOptions}
                opened={openedTabs}
                active={activeDrawer}
                onSelect={(tool) => toggleDrawer(tool, "menu")}
                triggerRef={toolsTriggerRef}
              />
            </div>
          </>
        }
      />

      <div
        ref={workLayoutRef}
        className={`work-layout${activeDrawer !== null ? " is-work-drawer-open" : ""}${resizableDrawer ? " is-aside-open" : ""}${activeDrawer === "browser" ? " is-browser-open" : ""}${activeDrawer !== null && paneExpanded && !compactLayout ? " is-tool-expanded" : ""}`}
        style={
          asidePaneWidth === null
            ? undefined
            : ({
                "--aside-pane-width": `${asidePaneWidth}px`,
              } as CSSProperties)
        }
      >
        <section
          className={`work-thread${sessionWorkspaceView === "topology" ? " is-topology-view" : ""}${sessionWorkspaceView === "activity" ? " is-activity-view" : ""}${sessionWorkspaceView === "inboxes" ? " is-inboxes-view" : ""}`}
          aria-label="Work conversation"
        >
          {view === undefined ? null : (
            <SessionViewBar
              active={sessionWorkspaceView}
              onChange={changeSessionWorkspaceView}
            />
          )}

          <div className="work-feed-frame">
            <div
              ref={feedScrollRef}
              className="work-feed-scroll"
              onScroll={(event) => {
                updateFollowingLatest(
                  isNearConversationLatest(event.currentTarget),
                );
                scheduleStableFeedPosition(event.currentTarget);
              }}
            >
              {connection.state !== "connected" ? (
                <section className="connection-panel" aria-live="polite">
                  <span className="panel-icon" aria-hidden="true">
                    <IconShieldLock size={25} stroke={1.5} />
                  </span>
                  <div>
                    <p className="eyebrow">
                      {connection.state === "not_configured"
                        ? "One-time setup"
                        : "Connection needed"}
                    </p>
                    <h3>
                      {connection.state === "not_configured"
                        ? "Connect this desktop to an enrolled agent"
                        : "Reconnect the local Colossus agent"}
                    </h3>
                    <p>{connection.message}</p>
                    <p className="secure-note">
                      Credentials and privileged connection details stay in the
                      native process and are never exposed to this webview.
                    </p>
                    <button
                      className="button primary"
                      type="button"
                      disabled={connecting}
                      onClick={onConnect}
                    >
                      <IconRefresh size={16} stroke={1.8} aria-hidden="true" />
                      {connecting ? "Connecting…" : "Retry connection"}
                    </button>
                  </div>
                </section>
              ) : forkDraft ? (
                <div className="conversation-timeline" id="work-activity">
                  {conversationViews.map((contextView) => (
                    <RunTimeline
                      onLoadViewedImage={onLoadViewedImage}
                      key={contextView.run.runId}
                      view={contextView}
                    />
                  ))}
                </div>
              ) : view === undefined ? (
                <WorkWelcome onSuggestion={onSuggestion} />
              ) : sessionWorkspaceView === "topology" ? (
                <SessionTopology
                  views={conversationViews}
                  participants={participants}
                  sessionMap={sessionMap}
                  loading={sessionMapLoading}
                  error={sessionMapError}
                  artifacts={artifacts}
                  onSelectResource={openSessionResource}
                  onSelectArtifact={openArtifactFromResources}
                />
              ) : sessionWorkspaceView === "activity" ? (
                <SessionActivityView
                  onLoadViewedImage={onLoadViewedImage}
                  sourceRunId={view.run.runId}
                  available={sessionActivityAvailable}
                  statistics={sessionStatistics}
                  loadPage={loadSessionActivity}
                />
              ) : sessionWorkspaceView === "inboxes" ? (
                <AgentInboxesView
                  currentRunId={view.run.runId}
                  views={conversationViews}
                  inbox={agentInbox}
                />
              ) : sessionWorkspaceView === "plans" ? (
                <SessionPlansView
                  views={conversationViews}
                  continuationAvailable={planContinuationAvailable}
                  workflowAvailable={planWorkflowAvailable}
                  onInspectPlan={openPlanInDetails}
                  onOpenPlanWorkflow={onOpenPlanWorkflow}
                  onRevisePlan={onRevisePlan}
                />
              ) : sessionWorkspaceView === "snapshots" ? (
                <SessionSnapshotsView
                  sessionMap={sessionMap}
                  loading={sessionMapLoading}
                  error={sessionMapError}
                  onSelectResource={openSessionResource}
                />
              ) : sessionWorkspaceView === "sources" ? (
                <SessionSourcesView
                  views={conversationViews}
                  onOpenWorkspaceFile={openWorkspaceSource}
                />
              ) : sessionWorkspaceView === "resources" ? (
                <SessionResourcesView
                  views={conversationViews}
                  artifacts={artifacts}
                  sessionMap={sessionMap}
                  loading={sessionMapLoading}
                  error={sessionMapError}
                  onChangeView={changeSessionWorkspaceView}
                  onSelectArtifact={openArtifactFromResources}
                  onSelectResource={openSessionResource}
                />
              ) : (
                <>
                  <div className="conversation-timeline" id="work-activity">
                    {inheritedViews.map((contextView) => (
                      <RunTimeline
                        onLoadViewedImage={onLoadViewedImage}
                        key={`inherited-${contextView.run.runId}`}
                        view={contextView}
                      />
                    ))}
                    {conversationViews.map((conversationView) => (
                      <div
                        data-aside-context="true"
                        data-aside-source-run-id={conversationView.run.runId}
                        key={conversationView.run.runId}
                      >
                        <RunTimeline
                          onLoadViewedImage={onLoadViewedImage}
                          onInspectSchedule={onInspectSchedule}
                          view={conversationView}
                          showToolInterface={
                            conversationView.run.runId === view.run.runId
                          }
                          providerRetry={
                            conversationView.run.runId === view.run.runId
                              ? providerRetry
                              : undefined
                          }
                          activityComparison={activityComparisonEnabled}
                          planContinuationAvailable={canContinuePlanFromRun(
                            conversationView.run.runId,
                            sessionPlans,
                            planContinuationAvailable,
                          )}
                          planWorkflowAvailable={planWorkflowAvailable}
                          onInspectPlan={openConversationPlanInDetails}
                          onOpenPlanWorkflow={onOpenPlanWorkflow}
                          onRevisePlan={onRevisePlan}
                          onExecutePlan={onExecutePlan}
                          onOpenResearchSources={openResearchDrawer}
                        />
                      </div>
                    ))}
                  </div>
                  {view.streamState === "error" && view.streamError !== null ? (
                    <section className="stream-error" role="alert">
                      <div>
                        <strong>Live updates paused</strong>
                        <p>{view.streamError.message}</p>
                      </div>
                      <button
                        className="button secondary compact"
                        type="button"
                        onClick={onResume}
                      >
                        <IconRefresh
                          size={15}
                          stroke={1.8}
                          aria-hidden="true"
                        />
                        Resume
                      </button>
                    </section>
                  ) : null}
                </>
              )}

              {runLoadError !== "" ? (
                <p className="page-error" role="alert">
                  {runLoadError}
                </p>
              ) : null}
              {actionError !== null ? (
                <section className="page-error" role="alert">
                  <strong>{actionError.message}</strong>
                  {actionError.outcomeUnknown ? (
                    <span>
                      Verify the external outcome before trying again.
                    </span>
                  ) : null}
                </section>
              ) : null}
            </div>
            {!followingLatest &&
            view !== undefined &&
            sessionWorkspaceView === "conversation" ? (
              <button
                className="jump-to-latest"
                type="button"
                onClick={() => scrollToLatest("auto")}
              >
                <IconArrowDown size={15} stroke={2} aria-hidden="true" />
                Jump to latest
              </button>
            ) : null}
          </div>
          {!composerVisible ? null : (
            <div className="work-composer-dock">
              {view !== undefined && view.pendingInteractions.length > 0 ? (
                <div
                  className="pending-interaction-dock"
                  aria-label="Required response"
                >
                  {view.pendingInteractions.map((interaction) => (
                    <InteractionCard
                      key={interaction.interactionId}
                      interaction={interaction}
                      onRespond={onRespond}
                    />
                  ))}
                </div>
              ) : null}
              <div className="work-composer-input" data-workspace-composer-dock>
                {composer(gitControl)}
              </div>
            </div>
          )}
        </section>

        {resizableDrawer && !compactLayout ? (
          <div
            className="aside-resize-handle"
            role="separator"
            aria-label={
              activeDrawer === "shells"
                ? "Resize Active shells panel"
                : activeDrawer === "git"
                  ? "Resize Git panel"
                  : activeDrawer === "files"
                    ? "Resize files panel"
                    : activeDrawer === "browser"
                      ? "Resize browser pane"
                      : activeDrawer === "terminal"
                        ? "Resize terminal pane"
                        : activeDrawer === "aside"
                          ? "Resize Aside conversation"
                          : activeDrawer === "research"
                            ? "Resize Research sources"
                            : "Resize Thread details"
            }
            aria-orientation="vertical"
            aria-valuemin={MIN_ASIDE_PANE_WIDTH}
            aria-valuemax={asidePaneMaximum}
            aria-valuenow={asidePaneWidth ?? MIN_ASIDE_PANE_WIDTH}
            title="Drag to resize. Double-click to reset."
            tabIndex={0}
            onPointerDown={(event) => {
              if (event.button !== 0 || drawerRef.current === null) {
                return;
              }
              event.preventDefault();
              const startWidth =
                drawerRef.current.getBoundingClientRect().width;
              asideResizeRef.current = {
                pointerId: event.pointerId,
                startX: event.clientX,
                startWidth,
                width: startWidth,
              };
              event.currentTarget.setPointerCapture(event.pointerId);
            }}
            onPointerMove={(event) => {
              const resize = asideResizeRef.current;
              if (resize === null || resize.pointerId !== event.pointerId) {
                return;
              }
              resize.width = previewAsideWidth(
                resize.startWidth - (event.clientX - resize.startX),
              );
            }}
            onPointerUp={(event) =>
              finishAsideResize(event.pointerId, event.currentTarget)
            }
            onPointerCancel={(event) =>
              finishAsideResize(event.pointerId, event.currentTarget)
            }
            onKeyDown={(event) => {
              const layoutWidth =
                workLayoutRef.current?.getBoundingClientRect().width;
              if (layoutWidth === undefined || layoutWidth <= 0) {
                return;
              }
              const currentWidth =
                drawerRef.current?.getBoundingClientRect().width ??
                asidePaneWidth ??
                defaultAsidePaneWidth(layoutWidth);
              const increment = event.shiftKey ? 24 : 8;
              let nextWidth: number | null = null;
              if (event.key === "ArrowLeft") {
                nextWidth = currentWidth + increment;
              } else if (event.key === "ArrowRight") {
                nextWidth = currentWidth - increment;
              } else if (event.key === "Home") {
                nextWidth = MIN_ASIDE_PANE_WIDTH;
              } else if (event.key === "End") {
                nextWidth = maximumAsidePaneWidth(layoutWidth);
              }
              if (nextWidth !== null) {
                event.preventDefault();
                commitAsideWidth(nextWidth);
              }
            }}
            onDoubleClick={() => {
              const layoutWidth =
                workLayoutRef.current?.getBoundingClientRect().width;
              if (layoutWidth === undefined || layoutWidth <= 0) {
                return;
              }
              if (
                activeDrawer !== "browser" &&
                activeDrawer !== "terminal" &&
                activeDrawer !== "git" &&
                activeDrawer !== "files"
              )
                clearStoredAsidePaneWidth();
              setAsidePaneWidth(
                activeDrawer === "git"
                  ? clampAsidePaneWidth(360, layoutWidth)
                  : activeDrawer === "details"
                    ? clampAsidePaneWidth(320, layoutWidth)
                    : activeDrawer === "files"
                      ? clampAsidePaneWidth(740, layoutWidth)
                      : defaultAsidePaneWidth(layoutWidth),
              );
            }}
          />
        ) : null}

        {activeDrawer !== null && activeDrawer !== "aside" && compactLayout ? (
          <button
            className="workspace-drawer-backdrop artifact-drawer-backdrop"
            type="button"
            aria-label={`Close ${activeDrawer} drawer`}
            aria-hidden="true"
            tabIndex={-1}
            onClick={closeDrawer}
          />
        ) : null}
        {git.available ||
        browser.snapshot.available ||
        terminalSupported ||
        shellScope !== null ||
        filesAvailable ||
        artifactsAvailable ||
        run !== undefined ||
        researchDrawerAvailable ? (
          <div
            ref={drawerRef}
            className={`artifact-drawer work-side-drawer${activeDrawer !== null ? " is-drawer-open" : ""}${resizableDrawer ? " is-aside-open" : ""}`}
            id="work-side-drawer"
            role={activeDrawer !== null && compactLayout ? "dialog" : undefined}
            aria-modal={
              activeDrawer !== null && compactLayout ? true : undefined
            }
            aria-label={
              activeDrawer === "shells"
                ? "Active shells"
                : activeDrawer === "git"
                  ? "Git panel"
                  : activeDrawer === "browser"
                    ? "Browser pane"
                    : activeDrawer === "terminal"
                      ? "Terminal pane"
                      : activeDrawer === "files"
                        ? "Workspace files"
                        : activeDrawer === "artifacts"
                          ? "Artifact preview"
                          : activeDrawer === "aside"
                            ? "Aside conversation"
                            : activeDrawer === "research"
                              ? "Research sources"
                              : activeDrawer === "details"
                                ? "Thread details"
                                : undefined
            }
          >
            {activeDrawer !== null ? (
              <WorkspacePaneHeader
                tabs={openedTabs}
                activeTab={activeDrawer}
                onTabChange={(tool) => toggleDrawer(tool as WorkTool, "tab")}
                onTabClose={closeToolTab}
                title="Workspace tools"
                expandLabel="Expand tool pane"
                restoreLabel="Restore tool pane"
                closeLabel="Close tool pane"
                closeTitle="Hide panel and keep tabs open"
                closeIcon={
                  <IconLayoutSidebarRightCollapse size={18} aria-hidden />
                }
                actions={
                  <ToolSwitcher
                    pane
                    options={toolOptions}
                    opened={openedTabs}
                    active={activeDrawer}
                    onSelect={(tool) => toggleDrawer(tool, "menu")}
                  />
                }
                expanded={paneExpanded}
                onToggleExpanded={
                  compactLayout
                    ? undefined
                    : () => setPaneExpanded((value) => !value)
                }
                closeRef={drawerCloseRef}
                onClose={closeDrawer}
              />
            ) : null}
            {activeDrawer === "shells" && shellScope ? (
              <ActiveShells
                key={shellScope}
                scope={shellScope}
                sessions={shells.sessions}
                error={shells.error}
                loading={shells.loading}
                refresh={shells.refresh}
              />
            ) : null}
            {activeDrawer === "terminal" ? (
              <TerminalDock
                ready={terminalReady}
                shellAvailable={shellTerminalAvailable}
                fixture={browserFixture}
                scope={browserScope}
                request={terminalRequest}
                onSettings={onTerminalSettings}
              />
            ) : null}
            {activeDrawer === "git" ? (
              <GitPane
                key={gitWorkspaceId}
                git={git}
                closeRef={null}
                onClose={closeDrawer}
                onOpenFile={openWorkspaceSource}
                onOpenDiff={openWorkspaceSource}
              />
            ) : null}
            {activeDrawer === "browser" ? (
              <Suspense
                fallback={
                  <div className="browser-empty" role="status">
                    Opening browser…
                  </div>
                }
              >
                <BrowserPane
                  controller={browser}
                  run={
                    run
                      ? { runId: run.runId, sessionId: run.sessionId }
                      : undefined
                  }
                  onUseConversation={onUseBrowserConversation}
                  docked
                  expanded={paneExpanded}
                  onExpand={() => setPaneExpanded((expanded) => !expanded)}
                  onClose={closeDrawer}
                />
              </Suspense>
            ) : null}
            <div
              className="work-drawer-panel"
              hidden={activeDrawer !== "artifacts"}
            >
              <ArtifactWorkspace
                artifacts={artifacts}
                onSelect={onSelectArtifact}
              />
            </div>
            {filesAvailable && filesDrawerMounted ? (
              <div
                className="work-drawer-panel"
                hidden={activeDrawer !== "files"}
              >
                {filesPanel}
              </div>
            ) : null}
            <div
              className="work-drawer-panel"
              hidden={activeDrawer !== "research"}
            >
              <ResearchSourcesPanel
                output={researchOutput}
                onOpenWorkspaceFile={openWorkspaceSource}
                running={
                  run?.status === "queued" ||
                  run?.status === "running" ||
                  run?.status === "waiting" ||
                  run?.status === "cancelling"
                }
              />
            </div>
            {run !== undefined ? (
              <div
                className="work-drawer-panel"
                hidden={activeDrawer !== "details"}
              >
                {selectedSessionResource !== null ? (
                  <SessionMapDetailsPanel
                    resource={selectedSessionResource}
                    spaceName={selectedSpaceName}
                    onBack={() => setSelectedSessionResource(null)}
                  />
                ) : selectedPlan === null ? (
                  <ThreadDetailsPanel
                    run={run}
                    spaceName={selectedSpaceName}
                    pinned={threadPinned}
                    participants={participants}
                    files={artifacts}
                    selectedParticipantId={selectedParticipantId}
                    delegateView={delegateView}
                    delegateInspection={delegateInspection}
                    delegateLoading={delegateLoading}
                    delegateError={delegateError}
                    sessionRunCount={conversationViews.length}
                    sessionPlanCount={sessionResourceCounts.planCount}
                    sessionResourceCount={sessionResourceCounts.resourceCount}
                    sessionSnapshotCount={sessionResourceCounts.snapshotCount}
                    sessionSourceCount={sessionResourceCounts.sourceCount}
                    onSelectParticipant={onSelectParticipant}
                    onBackToThread={onBackToThreadDetails}
                    onOpenSessionView={openSessionViewFromDetails}
                  />
                ) : (
                  <PlanDetailsPanel
                    plan={selectedPlan}
                    sessionId={run.sessionId}
                    continuationAvailable={planContinuationAvailable}
                    workflowAvailable={planWorkflowAvailable}
                    onBack={() => setSelectedPlanId(null)}
                    onRevise={onRevisePlan}
                    onOpenWorkflow={onOpenPlanWorkflow}
                  />
                )}
              </div>
            ) : null}
            <div
              className="work-drawer-panel"
              hidden={activeDrawer !== "aside"}
            >
              <AsidePanel
                draft={asideDraft}
                view={asideView}
                conversationViews={asideConversationViews}
                history={asideHistory}
                busy={asideBusy}
                error={asideError}
                readOnly={asideReadOnly}
                onCreate={onCreateAside}
                onContinue={onContinueAside}
                onOpen={onOpenAside}
                onNew={() => {
                  if (run !== undefined) {
                    setAsideDraft({
                      sourceRunId: run.runId,
                      quote: "",
                    });
                  }
                  onNewAside();
                }}
                onRespond={onRespondAside}
                onClose={onCloseAside}
                onDismiss={closeDrawer}
              />
            </div>
          </div>
        ) : null}
      </div>
    </main>
  );
  return (
    <BrowserLinkContext
      value={
        browser.snapshot.available
          ? (url) => {
              setActiveDrawer("browser");
              void browser.command({ type: "new", url });
            }
          : null
      }
    >
      {content}
    </BrowserLinkContext>
  );
}
