import { useEffect, useState } from "react";
import { projectPath, request, type FleetNode } from "./api";
import { configuredModels, type ConfiguredModel } from "./model-catalog";
export const DIRECT_INTERFACE_CAPABILITY = "tools.direct_interface.v1";
import {
  CODE_MODE_CAPABILITY,
  isToolInterface,
  type ToolInterfaceProfile,
} from "@colossus/ui/lib/tool-interface";

interface ResourceReply {
  connection_id?: string;
  kind: string;
  value?: {
    capabilities?: unknown;
    model_profiles?: unknown;
    model_tool_calls?: Record<string, unknown>;
    tool_interface_profiles?: unknown;
    model_override_interfaces?: Record<string, unknown>;
  };
}

function interfaceProfiles(
  value: unknown,
  overrides?: Record<string, unknown>,
): ToolInterfaceProfile[] {
  if (!Array.isArray(value)) return [];
  const roleOverrides = new Map(Object.entries(overrides ?? {}));
  return value.flatMap((entry) => {
    const conditional =
      roleOverrides.get(entry?.role) ?? entry?.model_override_interfaces;
    if (
      !entry ||
      typeof entry.role !== "string" ||
      !isToolInterface(entry.default_interface) ||
      !Array.isArray(entry.allowed_interfaces) ||
      !entry.allowed_interfaces.every(isToolInterface) ||
      (conditional != null &&
        (!Array.isArray(conditional) || !conditional.every(isToolInterface)))
    )
      return [];
    return [
      {
        role: entry.role,
        defaultInterface: entry.default_interface,
        allowedInterfaces: entry.allowed_interfaces,
        modelOverrideInterfaces: conditional ?? [],
        ...(typeof entry.unavailable_reason === "string"
          ? { unavailableReason: entry.unavailable_reason }
          : {}),
      },
    ];
  });
}

/** Capability facts stay in the host and belong to the exact authenticated connection. */
export function useRunModeCapabilities(
  target: FleetNode | undefined,
  disabled: boolean,
) {
  const scope = target?.presence
    ? JSON.stringify([
        target.node.project_id,
        target.node.node_id,
        target.presence.connection_id,
      ])
    : "";
  const ready = Boolean(target?.presence?.ready && !target.node.revoked);
  const advertisedResearch = Boolean(
    target?.presence?.capabilities.includes("research.create"),
  );
  const advertisedGoal = Boolean(
    target?.presence?.capabilities.includes("goal.create"),
  );
  const advertisedCode = Boolean(
    target?.presence?.capabilities.includes(CODE_MODE_CAPABILITY),
  );
  const advertisedDirect = Boolean(
    target?.presence?.capabilities.includes(DIRECT_INTERFACE_CAPABILITY),
  );
  const advertisedPlans = Boolean(
    target?.presence?.capabilities.includes("plans.continue"),
  );
  const advertisedModels = Boolean(
    target?.presence?.capabilities.includes("runtime.model_catalog.v1") &&
    target.presence.capabilities.includes("agent_runs.model_selection"),
  );
  const modelScope = JSON.stringify([
    scope,
    ready,
    !disabled,
    advertisedModels,
  ]);
  const [state, setState] = useState<{
    scope: string;
    modelScope: string;
    research: boolean;
    goal: boolean;
    plans: boolean;
    modelProfiles: ConfiguredModel[];
    modelLoading: boolean;
    interfaces: ToolInterfaceProfile[];
  }>({
    scope: "",
    modelScope: "",
    research: false,
    goal: false,
    plans: false,
    modelProfiles: [],
    modelLoading: false,
    interfaces: [],
  });
  useEffect(() => {
    const empty = {
      scope,
      modelScope,
      research: false,
      goal: false,
      plans: false,
      modelProfiles: [],
      modelLoading: false,
      interfaces: [],
    };
    setState(empty);
    if (
      !target ||
      !ready ||
      disabled ||
      (advertisedResearch &&
        advertisedGoal &&
        !advertisedModels &&
        !advertisedCode &&
        !advertisedDirect)
    )
      return;
    const abort = new AbortController();
    const connection = target.presence!.connection_id;
    const path = `${projectPath(target.node.project_id)}/nodes/${encodeURIComponent(target.node.node_id)}/resources`;
    setState({ ...empty, modelLoading: advertisedModels });
    void request<ResourceReply>(
      path,
      {
        connection_id: connection,
        operation: { operation: "context" },
      },
      abort.signal,
    )
      .then(async (reply) => {
        if (abort.signal.aborted) return;
        const capabilities = reply.value?.capabilities;
        const valid =
          reply.kind === "result" &&
          reply.connection_id === connection &&
          Array.isArray(capabilities);
        const modelsAvailable =
          advertisedModels &&
          valid &&
          capabilities.includes("runtime.model_catalog.v1") &&
          capabilities.includes("agent_runs.model_selection");
        const context = {
          ...empty,
          research: valid && capabilities.includes("research.create"),
          goal: valid && capabilities.includes("goal.create"),
          plans: valid && capabilities.includes("plans.continue"),
          modelLoading: modelsAvailable,
          interfaces: valid
            ? interfaceProfiles(
                reply.value?.tool_interface_profiles,
                reply.value?.model_override_interfaces,
              )
            : [],
        };
        setState(context);
        if (!modelsAvailable) return;
        try {
          const catalog = await request<ResourceReply>(
            path,
            {
              connection_id: connection,
              operation: { operation: "model_catalog" },
            },
            abort.signal,
          );
          if (!abort.signal.aborted)
            setState({
              ...context,
              modelProfiles:
                catalog.kind === "result" &&
                catalog.connection_id === connection
                  ? configuredModels(
                      catalog.value?.model_profiles,
                      catalog.value?.model_tool_calls,
                    )
                  : [],
              modelLoading: false,
            });
        } catch {
          if (!abort.signal.aborted)
            setState({ ...context, modelLoading: false });
        }
      })
      .catch(() => {
        if (!abort.signal.aborted) setState(empty);
      });
    return () => abort.abort();
  }, [
    scope,
    modelScope,
    ready,
    disabled,
    advertisedResearch,
    advertisedGoal,
    advertisedPlans,
    advertisedModels,
    advertisedCode,
    advertisedDirect,
  ]);
  const current = ready && !disabled;
  const resolved = state.scope === scope;
  return {
    interfaces: current && resolved ? state.interfaces : [],
    research: current && (advertisedResearch || (resolved && state.research)),
    goal: current && (advertisedGoal || (resolved && state.goal)),
    plans: current && (advertisedPlans || (resolved && state.plans)),
    modelScope,
    modelProfiles:
      current && state.modelScope === modelScope ? state.modelProfiles : [],
    modelLoading:
      current &&
      advertisedModels &&
      (state.modelScope !== modelScope || state.modelLoading),
  };
}
