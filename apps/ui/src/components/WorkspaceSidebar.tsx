import {
  IconActivity,
  IconChevronDown,
  IconPencilPlus,
  IconX,
  IconFolder,
  IconSearch,
  IconWorld,
} from "@tabler/icons-react";
import { useRef, type ReactNode, type Ref } from "react";
import { Input } from "./ui/input.js";
import { Button } from "./ui/button.js";

/** Sidebar data, navigation, shortcuts, and workspace authority stay in the host. */
export function WorkspaceSidebarHeading({
  actions,
  heading,
  id,
  className = "",
}: {
  actions?: ReactNode;
  heading?: ReactNode;
  id?: string;
  className?: string;
}) {
  return (
    <div className={`shared-workspace-sidebar-heading ${className}`}>
      {heading ?? <span id={id}>Workspaces</span>}
      {actions}
    </div>
  );
}
export function WorkspaceSidebarCreate({
  label,
  title = label,
  disabled,
  onClick,
}: {
  label: string;
  title?: string;
  disabled: boolean;
  onClick: () => void;
}) {
  return (
    <Button
      className="shared-workspace-create"
      aria-label={title}
      title={title}
      disabled={disabled}
      onClick={onClick}
    >
      <IconPencilPlus size={16} stroke={1.8} aria-hidden="true" />
      {label}
    </Button>
  );
}
export function WorkspaceSidebarSearch({
  value,
  onChange,
  inputRef,
  shortcut,
  className = "",
  maxLength,
  label = "Search threads",
  placeholder,
}: {
  value: string;
  onChange: (value: string) => void;
  inputRef?: Ref<HTMLInputElement>;
  shortcut?: ReactNode;
  className?: string;
  maxLength?: number;
  label?: string;
  placeholder?: string;
}) {
  const container = useRef<HTMLDivElement>(null);
  return (
    <div ref={container} className={`shared-workspace-search ${className}`}>
      <IconSearch size={17} stroke={1.7} aria-hidden="true" />
      <Input
        ref={inputRef}
        type="search"
        aria-label={label}
        placeholder={placeholder ?? label}
        value={value}
        maxLength={maxLength}
        onChange={(event) => onChange(event.target.value)}
      />
      {value ? (
        <Button
          className="shared-workspace-clear"
          variant="ghost"
          size="icon"
          aria-label="Clear search"
          onClick={() => {
            container.current?.querySelector("input")?.focus();
            onChange("");
          }}
        >
          <IconX size={15} stroke={1.8} aria-hidden="true" />
        </Button>
      ) : shortcut ? (
        <kbd aria-hidden="true">
          {shortcut === true
            ? typeof navigator !== "undefined" &&
              navigator.platform?.toLowerCase().includes("mac")
              ? "⌘K"
              : "Ctrl K"
            : shortcut}
        </kbd>
      ) : null}
    </div>
  );
}
export type WorkspaceSidebarScopeValue = "all" | "workspace";
export function WorkspaceSidebarScope({
  value,
  onChange,
  workspaceDisabled = false,
  className = "",
}: {
  value: WorkspaceSidebarScopeValue;
  onChange: (value: WorkspaceSidebarScopeValue) => void;
  workspaceDisabled?: boolean;
  className?: string;
}) {
  return (
    <div
      className={`shared-workspace-scope ${className}`}
      role="group"
      aria-label="Thread search scope"
    >
      <Button
        variant="ghost"
        aria-pressed={value === "all"}
        onClick={() => onChange("all")}
      >
        <IconWorld size={13} stroke={1.8} aria-hidden="true" />
        All Workspaces
      </Button>
      <Button
        variant="ghost"
        aria-pressed={value === "workspace"}
        onClick={() => onChange("workspace")}
        disabled={workspaceDisabled}
      >
        <IconFolder size={13} stroke={1.8} aria-hidden="true" />
        This Workspace
      </Button>
    </div>
  );
}
export function WorkspaceSidebarWorkspace({
  identity,
  state,
  actions,
  className = "",
}: {
  identity: ReactNode;
  state?: ReactNode;
  actions?: ReactNode;
  className?: string;
}) {
  return (
    <div className={`shared-workspace-row ${className}`}>
      {identity}
      {state}
      {actions}
    </div>
  );
}
export function WorkspaceSidebarGroupHeading({
  label,
  count,
  className = "",
  icon = <IconActivity size={14} stroke={1.6} aria-hidden="true" />,
  headingLevel = 3,
  disclosure,
}: {
  label: string;
  count: number;
  className?: string;
  icon?: ReactNode;
  headingLevel?: 2 | 3;
  disclosure?: {
    expanded: boolean;
    label: string;
    onToggle: () => void;
  };
}) {
  const Heading = headingLevel === 2 ? "h2" : "h3";
  return (
    <div className={`shared-workspace-group-heading ${className}`}>
      {icon}
      <Heading>{label}</Heading>
      <span>{count}</span>
      {disclosure ? (
        <Button
          variant="ghost"
          aria-label={disclosure.label}
          aria-expanded={disclosure.expanded}
          onClick={disclosure.onToggle}
        >
          <IconChevronDown size={15} stroke={1.8} aria-hidden="true" />
        </Button>
      ) : null}
    </div>
  );
}
export function WorkspaceSidebarThreadContent({
  title,
  metadata,
  status,
  compact = false,
}: {
  title: string;
  metadata: ReactNode;
  status?: ReactNode;
  compact?: boolean;
}) {
  return (
    <>
      <span
        className={`shared-workspace-thread-copy${compact ? " is-compact" : ""}`}
      >
        <strong>{title}</strong>
        <span>{metadata}</span>
      </span>
      {status ? (
        <span className="shared-workspace-thread-state">{status}</span>
      ) : null}
    </>
  );
}
