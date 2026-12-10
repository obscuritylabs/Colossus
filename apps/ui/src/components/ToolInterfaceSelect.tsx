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

export function ToolInterfaceSelect({
  value,
  onChange,
  disabled = false,
  allowedInterfaces,
  defaultInterface,
  unavailableReason,
  compact = false,
}: {
  value: ToolInterface | "";
  onChange: (value: ToolInterface | "") => void;
  disabled?: boolean;
  allowedInterfaces?: readonly ToolInterface[] | undefined;
  defaultInterface?: ToolInterface | undefined;
  unavailableReason?: string | undefined;
  compact?: boolean;
}) {
  const descriptionId = useId();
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
        {...(compact ? { "aria-describedby": descriptionId } : {})}
        title={
          unavailableReason || "Choose which tools the model sees for this run"
        }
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
          </option>
        ))}
      </DropdownSelect>
      {compact ? (
        <span id={descriptionId} className="sr-only">
          {value ? toolInterfaceLabel(value) : defaultLabel}
          {unavailableReason ? `. ${unavailableReason}` : null}
        </span>
      ) : null}
    </>
  );
}
