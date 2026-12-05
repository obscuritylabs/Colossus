import { DropdownSelect } from "./DropdownSelect";
import {
  isToolInterface,
  toolInterfaceLabel,
  type ToolInterface,
} from "../lib/tool-interface";

export function ToolInterfaceSelect({
  value,
  onChange,
  disabled = false,
  allowedInterfaces,
  defaultInterface,
  unavailableReason,
}: {
  value: ToolInterface | "";
  onChange: (value: ToolInterface | "") => void;
  disabled?: boolean;
  allowedInterfaces?: readonly ToolInterface[] | undefined;
  defaultInterface?: ToolInterface | undefined;
  unavailableReason?: string | undefined;
}) {
  return (
    <DropdownSelect
      aria-label="Tool interface"
      title={
        unavailableReason || "Choose which tools the model sees for this run"
      }
      value={value}
      disabled={disabled}
      onChange={({ target }) => {
        if (target.value === "" || isToolInterface(target.value))
          onChange(target.value);
      }}
    >
      <option value="">
        {defaultInterface
          ? `Agent default · ${toolInterfaceLabel(defaultInterface)}`
          : "Agent default"}
      </option>
      {(["direct", "hybrid", "code_only"] as const).map((profile) => (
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
  );
}
