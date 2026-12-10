import type { ToolInterface, ToolInterfaceProfile } from "./tool-interface.js";

export function canUseToolInterface(
  profile: ToolInterfaceProfile | undefined,
  selected?: ToolInterface | "",
): boolean;

export function effectiveToolInterfaceProfile(
  profile: ToolInterfaceProfile | undefined,
  modelToolCalls?: boolean,
  codeModeAvailable?: boolean,
  workspaceOnlyAvailable?: boolean,
): ToolInterfaceProfile | undefined;
