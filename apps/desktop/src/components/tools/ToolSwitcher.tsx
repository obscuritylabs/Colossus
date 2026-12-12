import {
  IconCheck,
  IconChevronDown,
  IconLayoutGrid,
  IconPlus,
} from "@tabler/icons-react";
import { useRef, useState, type ComponentType, type RefObject } from "react";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuGroup,
  DropdownMenuTrigger,
} from "@colossus/ui/components/ui/dropdown-menu";
import "./tools.css";

export type WorkTool =
  | "files"
  | "artifacts"
  | "browser"
  | "terminal"
  | "shells"
  | "git"
  | "details"
  | "aside"
  | "research";
export interface ToolOption {
  id: WorkTool;
  label: string;
  description: string;
  icon: ComponentType<{ size?: number; "aria-hidden"?: boolean }>;
  count?: number;
  disabled?: boolean;
}

export function ToolSwitcher({
  options,
  opened,
  active,
  onSelect,
  pane = false,
  triggerRef,
}: {
  options: ToolOption[];
  opened: readonly { id: WorkTool }[];
  active: WorkTool | null;
  onSelect: (tool: WorkTool) => void;
  pane?: boolean;
  triggerRef?: RefObject<HTMLButtonElement | null>;
}) {
  const [open, setOpen] = useState(false);
  const localTrigger = useRef<HTMLButtonElement>(null);
  const trigger = triggerRef ?? localTrigger;
  const workspace = (option: ToolOption) =>
    ["files", "browser", "shells", "terminal", "git"].includes(option.id);
  const groups = [
    { name: "Workspace", tools: options.filter(workspace) },
    {
      name: "Conversation",
      tools: options.filter((option) => !workspace(option)),
    },
  ];
  if (options.length === 0) return null;
  return (
    <DropdownMenu open={open} onOpenChange={setOpen} modal={false}>
      <DropdownMenuTrigger asChild>
        <button
          ref={trigger}
          className="button secondary compact tool-switcher-trigger"
          type="button"
          title={pane ? "Open or switch tools" : "All tools"}
          aria-label={pane ? "Switch pane tool" : "Open tools"}
        >
          {pane ? (
            <IconPlus size={18} aria-hidden />
          ) : (
            <>
              <IconLayoutGrid size={17} aria-hidden />
              <span>Tools</span>
              <IconChevronDown size={14} aria-hidden />
            </>
          )}
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent
        className="tool-switcher-menu"
        aria-label="Workspace tools"
        aria-labelledby={undefined}
        align="end"
        sideOffset={7}
      >
        {groups.map(
          ({ name, tools }) =>
            tools.length > 0 && (
              <DropdownMenuGroup key={name} aria-label={name}>
                <DropdownMenuLabel>{name}</DropdownMenuLabel>
                {tools.map((option) => (
                  <DropdownMenuItem
                    key={option.id}
                    textValue={option.label}
                    className="tool-option"
                    role="menuitemradio"
                    aria-checked={active === option.id}
                    disabled={option.disabled === true}
                    onSelect={() => onSelect(option.id)}
                  >
                    <option.icon size={18} aria-hidden />
                    <span>
                      <strong>
                        {option.label}
                        {option.count === undefined ? null : (
                          <span className="tool-count">{option.count}</span>
                        )}
                      </strong>
                      <small>{option.description}</small>
                    </span>
                    {active === option.id ? (
                      <IconCheck size={16} aria-hidden />
                    ) : opened.some((tab) => tab.id === option.id) ? (
                      <small className="tool-open-label" aria-hidden>
                        Open
                      </small>
                    ) : null}
                  </DropdownMenuItem>
                ))}
              </DropdownMenuGroup>
            ),
        )}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
