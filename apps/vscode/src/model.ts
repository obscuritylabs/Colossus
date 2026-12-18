import type { ConversationUsage } from "@colossus/ui/lib/conversation-usage";
import type {
  ToolInterface,
  ToolInterfaceProfile,
} from "@colossus/ui/lib/tool-interface";

export interface MessageView {
  id: string;
  runId?: string;
  role: "user" | "assistant" | "notice";
  text: string;
  summary?: boolean;
  usage?: ConversationUsage | undefined;
}
export interface ToolView {
  parentCallId?: string;
  childOrdinal?: number;
  id: string;
  runId?: string;
  name: string;
  state: string;
  summary: string;
  sequence?: string;
  startedAt?: string;
  updatedAt?: string;
  input?: string;
  preview?: string;
  history?: { state: string; summary: string; at: string }[];
}
export interface SessionView {
  id: string;
  title: string;
  status?: string;
  updatedAt?: string;
}
export interface RunView {
  toolInterface?: string;
  id: string;
  sessionId: string;
  title: string;
  role: string;
  mode: string;
  status: string;
  createdAt: string;
  updatedAt: string;
  startedAt: string;
  finishedAt: string;
  sequence: string;
  pendingInteractions: number;
}
export interface PlanView {
  id: string;
  sourceRunId: string;
  sessionId: string;
  title: string;
  revision: string;
  status: string;
  goalId: string;
}
export interface CapabilityView {
  name: string;
  enabled: boolean;
  detail: string;
}
export const REASONING_EFFORTS = [
  "none",
  "minimal",
  "low",
  "medium",
  "high",
  "xhigh",
  "max",
  "ultra",
] as const;
export type ReasoningEffort = (typeof REASONING_EFFORTS)[number];
export interface ModelSelection {
  modelProfile?: string;
  reasoningEffort?: ReasoningEffort;
}
export interface ModelSelectionUpdate {
  context: string;
  sessionId: string;
  revision: number;
}
export interface ModelProfileView {
  profile: string;
  toolCalls?: boolean;
  model: string;
  provider: string;
  providerProfile: string;
  reasoningEffort?: ReasoningEffort;
  defaultRoles: string[];
}
export interface ActivityView {
  id: string;
  title: string;
  summary: string;
  kind: string;
  lane: string;
  status: string;
  startedAt: string;
  completedAt: string;
  result: string;
}
export interface InspectionView {
  agentInboxesAvailable?: boolean;
  run: RunView;
  plan?: PlanView | undefined;
  output: string;
  model: string;
  provider: string;
  activities: ActivityView[];
  activityState: string;
  activityHasMore: boolean;
  observedAt: string;
}
export interface InteractionView {
  id: string;
  title: string;
  kind: "approval" | "question";
  respondable: boolean;
}
export interface ContextView {
  label: string;
  text: string;
}
export interface WorkView {
  needsSetup?: boolean;
  reusableSetup?: boolean;
  external?: boolean;
  toolInterfaceProfile?: ToolInterfaceProfile;
  researchToolInterfaceProfile?: ToolInterfaceProfile;
  connected: boolean;
  connecting: boolean;
  workspace: string;
  version: string;
  sessionId: string;
  sessions: SessionView[];
  runs: RunView[];
  plans: PlanView[];
  capabilities: CapabilityView[];
  modelProfiles: ModelProfileView[];
  modelSelection: ModelSelection;
  modelSelectionContext: string;
  modelSelectionRevision: number;
  historyHasMore: boolean;
  historyLoading: boolean;
  inspection?: InspectionView | undefined;
  inspectionLoading: boolean;
  messages: MessageView[];
  tools: ToolView[];
  interactions: InteractionView[];
  context: ContextView[];
  busy: boolean;
  reconnectable?: boolean;
  watching: boolean;
  status: string;
  error: string;
  mode: WorkMode;
}
export type ViewAction =
  | {
      type:
        | "ready"
        | "connect"
        | "useGlobalSetup"
        | "disconnect"
        | "newSession"
        | "stop"
        | "resume"
        | "addSelection"
        | "addFile"
        | "clearContext"
        | "reviewChanges"
        | "refreshSessions"
        | "loadMoreSessions"
        | "openWorkspace"
        | "openWork";
    }
  | {
      type: "openSettings";
    }
  | {
      type: "send";
      text: string;
      mode: "plan" | "execute";
      toolInterface?: ToolInterface;
      modelSelection?: ModelSelection;
    }
  | {
      type: "send";
      text: string;
      mode: "goal";
      goalMaxIterations: number;
      toolInterface?: ToolInterface;
      modelSelection?: ModelSelection;
    }
  | ({
      type: "send";
      text: string;
      mode: "research";
      toolInterface?: ToolInterface;
    } & ResearchOptions)
  | ({
      type: "setModelSelection";
      selection: ModelSelection;
    } & ModelSelectionUpdate)
  | { type: "selectSession" | "inspectRun" | "inspectPlan"; id: string }
  | { type: "respond"; id: string };

export function parseAction(value: unknown): ViewAction | undefined {
  if (value === null || typeof value !== "object" || !("type" in value))
    return undefined;
  const input = value as Record<string, unknown>;
  if (
    input.type === "setModelSelection" &&
    Object.keys(input).length === 5 &&
    isModelSelection(input.selection) &&
    typeof input.context === "string" &&
    /^[A-Za-z0-9-]{1,64}$/u.test(input.context) &&
    typeof input.sessionId === "string" &&
    /^[A-Za-z0-9:_-]{0,256}$/u.test(input.sessionId) &&
    typeof input.revision === "number" &&
    Number.isSafeInteger(input.revision) &&
    input.revision > 0
  )
    return {
      type: "setModelSelection",
      selection: { ...input.selection },
      context: input.context,
      sessionId: input.sessionId,
      revision: input.revision,
    };
  const simple = [
    "ready",
    "connect",
    "useGlobalSetup",
    "disconnect",
    "newSession",
    "stop",
    "resume",
    "addSelection",
    "addFile",
    "clearContext",
    "reviewChanges",
    "refreshSessions",
    "openSettings",
    "loadMoreSessions",
    "openWorkspace",
    "openWork",
  ];
  if (
    typeof input.type === "string" &&
    simple.includes(input.type) &&
    Object.keys(input).length === 1
  )
    return input as ViewAction;
  if (
    input.type === "send" &&
    typeof input.text === "string" &&
    input.text.trim().length > 0 &&
    new TextEncoder().encode(input.text).length <= 64 * 1024 &&
    isWorkMode(input.mode)
  ) {
    const toolInterface = input.toolInterface;
    if (
      Object.hasOwn(input, "toolInterface") &&
      !isToolInterface(toolInterface)
    )
      return undefined;
    const profile = isToolInterface(toolInterface) ? { toolInterface } : {};
    if (
      input.mode === "goal" &&
      validIterations(input.goalMaxIterations) &&
      Object.keys(input).every((key) =>
        [
          "type",
          "text",
          "mode",
          "goalMaxIterations",
          "toolInterface",
          "modelSelection",
        ].includes(key),
      ) &&
      (!Object.hasOwn(input, "modelSelection") ||
        isModelSelection(input.modelSelection))
    ) {
      return {
        type: "send",
        text: input.text,
        mode: "goal",
        goalMaxIterations: input.goalMaxIterations,
        ...profile,
        ...(isModelSelection(input.modelSelection)
          ? { modelSelection: { ...input.modelSelection } }
          : {}),
      };
    }
    if (
      (input.mode === "plan" || input.mode === "execute") &&
      Object.keys(input).every((key) =>
        ["type", "text", "mode", "modelSelection", "toolInterface"].includes(
          key,
        ),
      ) &&
      (!Object.hasOwn(input, "modelSelection") ||
        isModelSelection(input.modelSelection))
    )
      return {
        type: "send",
        text: input.text,
        mode: input.mode,
        ...profile,
        ...(Object.hasOwn(input, "modelSelection")
          ? { modelSelection: { ...(input.modelSelection as ModelSelection) } }
          : {}),
      };
    if (
      input.mode === "research" &&
      Object.keys(input).every((key) =>
        [
          "type",
          "text",
          "mode",
          "researchDepth",
          "researchSources",
          "toolInterface",
        ].includes(key),
      ) &&
      isResearchOptions(input)
    )
      return {
        type: "send",
        text: input.text,
        mode: "research",
        ...profile,
        researchDepth: input.researchDepth,
        researchSources: [...input.researchSources],
      };
  }
  if (
    ["selectSession", "respond", "inspectRun", "inspectPlan"].includes(
      String(input.type),
    ) &&
    typeof input.id === "string" &&
    /^[A-Za-z0-9:_-]{1,256}$/u.test(input.id) &&
    Object.keys(input).length === 2
  )
    return { type: input.type, id: input.id } as ViewAction;
  return undefined;
}

export function initialView(workspace: string): WorkView {
  return {
    connected: false,
    connecting: false,
    workspace,
    version: "",
    sessionId: "",
    sessions: [],
    runs: [],
    plans: [],
    capabilities: [],
    modelProfiles: [],
    modelSelection: {},
    modelSelectionContext: "",
    modelSelectionRevision: 0,
    historyHasMore: false,
    historyLoading: false,
    inspectionLoading: false,
    messages: [],
    tools: [],
    interactions: [],
    context: [],
    busy: false,
    watching: false,
    status: "Start Colossus to work in this workspace.",
    error: "",
    mode: "plan",
  };
}
export function isReasoningEffort(value: unknown): value is ReasoningEffort {
  return (
    typeof value === "string" &&
    REASONING_EFFORTS.some((effort) => effort === value)
  );
}

export function isModelSelection(value: unknown): value is ModelSelection {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false;
  const input = value as Record<string, unknown>;
  return Object.keys(input).every((key) =>
    key === "modelProfile"
      ? typeof input[key] === "string" &&
        input[key].length > 0 &&
        new TextEncoder().encode(input[key]).length <= 128 &&
        !/[\u0000-\u001f\u007f]/u.test(input[key])
      : key === "reasoningEffort" && isReasoningEffort(input[key]),
  );
}

export function supportsModelSelection(
  capabilities: readonly CapabilityView[],
): boolean {
  return capabilities.some(
    (capability) =>
      capability.name === "agent_runs.model_selection" && capability.enabled,
  );
}
export type WorkMode = "plan" | "execute" | "goal" | "research";
export function isToolInterface(value: unknown): value is ToolInterface {
  return (
    value === "direct" ||
    value === "hybrid" ||
    value === "code_only" ||
    value === "workspace_only"
  );
}
export function supportsCapability(
  capabilities: readonly CapabilityView[],
  name: string,
) {
  return capabilities.some((entry) => entry.name === name && entry.enabled);
}
export function validIterations(value: unknown): value is number {
  return (
    typeof value === "number" &&
    Number.isInteger(value) &&
    value >= 1 &&
    value <= 50
  );
}
export type ResearchDepth = "quick" | "standard" | "deep";
export type ResearchSource = "repo" | "web" | "mcp";
export interface ResearchOptions {
  researchDepth: ResearchDepth;
  researchSources: ResearchSource[];
}

export function isWorkMode(value: unknown): value is WorkMode {
  return (
    value === "plan" ||
    value === "execute" ||
    value === "research" ||
    value === "goal"
  );
}

export function isResearchDepth(value: unknown): value is ResearchDepth {
  return value === "quick" || value === "standard" || value === "deep";
}

export function isResearchSources(value: unknown): value is ResearchSource[] {
  return (
    Array.isArray(value) &&
    value.length <= 3 &&
    [...value].every(
      (source) => source === "repo" || source === "web" || source === "mcp",
    ) &&
    new Set(value).size === value.length
  );
}

export function isResearchOptions(value: unknown): value is ResearchOptions {
  if (!value || typeof value !== "object") return false;
  const input = value as Record<string, unknown>;
  return (
    isResearchDepth(input.researchDepth) &&
    isResearchSources(input.researchSources) &&
    input.researchSources.length > 0
  );
}

export function supportsResearch(
  capabilities: readonly CapabilityView[],
): boolean {
  return capabilities.some(
    (capability) => capability.name === "research.create" && capability.enabled,
  );
}

export type InboxInspectionRequest = {
  type: "agentInbox";
  requestId: string;
  participantId: string | null;
  afterSequence: number;
};
export function parseInboxInspectionRequest(
  value: unknown,
): InboxInspectionRequest | undefined {
  if (!value || typeof value !== "object") return;
  const input = value as Record<string, unknown>;
  if (
    Object.keys(input).length !== 4 ||
    input.type !== "agentInbox" ||
    typeof input.requestId !== "string" ||
    !/^[A-Za-z0-9-]{1,64}$/u.test(input.requestId) ||
    !(
      input.participantId === null ||
      (typeof input.participantId === "string" &&
        /^[A-Za-z0-9._:-]{1,128}$/u.test(input.participantId))
    ) ||
    typeof input.afterSequence !== "number" ||
    !Number.isSafeInteger(input.afterSequence) ||
    input.afterSequence < 0 ||
    input.afterSequence > 4096
  )
    return;
  return input as InboxInspectionRequest;
}
