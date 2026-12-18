import { useId } from "react";
import { DropdownSelect } from "./DropdownSelect";
import {
  isToolInterface,
  toolInterfaceLabel,
  type ToolInterface,
} from "../lib/tool-interface";

const compactLabels: Record<ToolInterface, string> = {
  direct: "Direct",
  hybrid: "Hybrid",
  code_only: "Code only",
  workspace_only: "Workspace only",
};

const interfaces = ["direct", "hybrid", "code_only", "workspace_only"] as const;

function workspaceLabel(capabilities: readonly string[] | undefined) {
  const has = (name: string) =>
    capabilities?.includes(`tools.workspace.${name}.v1`);
  if (has("compute")) return "JavaScript computation only";
  if (!has("isolated") && !has("host")) return "";
  return [
    has("isolated") ? "Isolated" : "Host approval required",
    has("node") && "Node.js",
    has("python") && "Python",
  ]
    .filter(Boolean)
    .join(" · ");
}

export function ToolInterfaceSelect({
  value,
  onChange,
  disabled = false,
  allowedInterfaces,
  defaultInterface,
  unavailableReason,
  workspaceCapabilities,
  compact = false,
}: {
  value: ToolInterface | "";
  onChange: (value: ToolInterface | "") => void;
  disabled?: boolean;
  allowedInterfaces?: readonly ToolInterface[] | undefined;
  defaultInterface?: ToolInterface | undefined;
  unavailableReason?: string | undefined;
  workspaceCapabilities?: readonly string[] | undefined;
  compact?: boolean;
}) {
  const descriptionId = useId();
  const workspace = workspaceLabel(workspaceCapabilities);
  const description =
    unavailableReason ||
    (workspace
      ? `Workspace support on this runtime · ${workspace}`
      : "Choose which tools the model sees for this run");
  const defaultLabel = defaultInterface
    ? `Agent default · ${toolInterfaceLabel(defaultInterface)}`
    : "Agent default";
  const compactLabel = value
    ? `Tools · ${compactLabels[value]}`
    : defaultInterface
      ? `Default · ${compactLabels[defaultInterface]}`
      : "Tools · Default";
  return (
    <>
      <DropdownSelect
        className={compact ? "tool-interface-select--compact" : ""}
        aria-label="Tool interface"
        aria-describedby={descriptionId}
        title={description}
        triggerLabel={compact ? compactLabel : undefined}
        value={value}
        disabled={disabled}
        onChange={({ target }) => {
          if (target.value === "" || isToolInterface(target.value))
            onChange(target.value);
        }}
      >
        <option value="">{defaultLabel}</option>
        {interfaces.map((profile) => (
          <option
            key={profile}
            value={profile}
            disabled={
              allowedInterfaces !== undefined &&
              !allowedInterfaces.includes(profile)
            }
          >
            {toolInterfaceLabel(profile)}
            {profile === "workspace_only" && workspace
              ? ` · ${workspace}`
              : null}
          </option>
        ))}
      </DropdownSelect>
      <span id={descriptionId} className="sr-only">
        {value ? toolInterfaceLabel(value) : defaultLabel}
        {unavailableReason || workspace ? `. ${description}` : null}
      </span>
    </>
  );
}
