export type ToolInterface = "direct" | "hybrid" | "code_only";

export interface ToolInterfaceProfile {
  role: string;
  defaultInterface: ToolInterface;
  allowedInterfaces: ToolInterface[];
  unavailableReason?: string;
}

export function isToolInterface(value: unknown): value is ToolInterface {
  return value === "direct" || value === "hybrid" || value === "code_only";
}

export const CODE_MODE_CAPABILITY = "tools.code_mode.v1";

export function toolInterfaceLabel(value: ToolInterface): string {
  return {
    direct: "Direct tools",
    hybrid: "Direct tools and code",
    code_only: "Code only",
  }[value];
}
