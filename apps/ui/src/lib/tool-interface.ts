export type ToolInterface = "direct" | "hybrid" | "code_only";

export interface ToolInterfaceProfile {
  role: string;
  defaultInterface: ToolInterface;
  allowedInterfaces: readonly ToolInterface[];
  modelOverrideInterfaces?: readonly ToolInterface[];
  unavailableReason?: string;
}

export function isToolInterface(value: unknown): value is ToolInterface {
  return value === "direct" || value === "hybrid" || value === "code_only";
}

export const CODE_MODE_CAPABILITY = "tools.code_mode.v1";

export {
  effectiveToolInterfaceProfile,
  canUseToolInterface,
} from "./effective-tool-interface.mjs";

export function toolInterfaceLabel(value: ToolInterface): string {
  return {
    direct: "Direct tools",
    hybrid: "Direct tools and code",
    code_only: "Code only",
  }[value];
}
