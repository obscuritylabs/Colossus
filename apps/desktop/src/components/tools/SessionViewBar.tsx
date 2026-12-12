import {
  IconActivity,
  IconBooks,
  IconCamera,
  IconCheck,
  IconChevronDown,
  IconFolders,
  IconInbox,
  IconListCheck,
  IconMessages,
  IconSitemap,
} from "@tabler/icons-react";
import { useLayoutEffect, useRef, useState } from "react";
import {
  SESSION_WORKSPACE_VIEWS,
  SessionWorkspaceTabs,
  type SessionWorkspaceView,
} from "@colossus/ui/conversation";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "@colossus/ui/components/ui/dropdown-menu";

const icons = {
  conversation: <IconMessages size={16} aria-hidden />,
  topology: <IconSitemap size={16} aria-hidden />,
  plans: <IconListCheck size={16} aria-hidden />,
  snapshots: <IconCamera size={16} aria-hidden />,
  activity: <IconActivity size={16} aria-hidden />,
  inboxes: <IconInbox size={16} aria-hidden />,
  sources: <IconBooks size={16} aria-hidden />,
  resources: <IconFolders size={16} aria-hidden />,
} satisfies Record<SessionWorkspaceView, React.ReactNode>;

export function SessionViewBar({
  active,
  onChange,
}: {
  active: SessionWorkspaceView;
  onChange: (view: SessionWorkspaceView) => void;
}) {
  const row = useRef<HTMLDivElement>(null);
  const nav = useRef<HTMLElement>(null);
  const [limit, setLimit] = useState(SESSION_WORKSPACE_VIEWS.length);
  const overflow = limit < SESSION_WORKSPACE_VIEWS.length;
  useLayoutEffect(() => {
    const bar = row.current;
    const strip = nav.current;
    if (!bar || !strip) return;
    const measure = () => {
      if (!bar.clientWidth) return;
      // The overflow buttons stay measurable, outside the focus and flex flows.
      // Always reserve space for the selected view, even when it comes last.
      const widths = Array.from(
        strip.children,
        (button) => button.getBoundingClientRect().width,
      );
      const total = widths.reduce((sum, width) => sum + width, 0);
      if (
        total <=
        bar.clientWidth -
          parseFloat(getComputedStyle(bar).paddingInlineStart) -
          parseFloat(getComputedStyle(bar).paddingInlineEnd)
      ) {
        setLimit(widths.length);
        return;
      }
      const selected = SESSION_WORKSPACE_VIEWS.findIndex(
        (view) => view.id === active,
      );
      let room = strip.clientWidth - (widths[selected] ?? 0);
      const cutoff = widths.findIndex((width, index) => {
        if (index !== selected) room -= width;
        return room < 0;
      });
      // During the first measurement the picker is not mounted yet.
      setLimit(cutoff < 0 ? 0 : cutoff);
    };
    measure();
    const resize = new ResizeObserver(measure);
    resize.observe(bar);
    resize.observe(strip);
    for (const button of strip.children) resize.observe(button);
    return () => resize.disconnect();
  }, [active, overflow]);
  return (
    <div className="session-view-bar" ref={row}>
      <SessionWorkspaceTabs
        navRef={nav}
        active={active}
        onChange={onChange}
        icons={icons}
        inlineLimit={limit}
      />
      {overflow ? (
        <DropdownMenu modal={false}>
          <DropdownMenuTrigger asChild>
            <button
              type="button"
              className="session-view-picker"
              aria-label="All session views"
              title="All session views"
            >
              Views <IconChevronDown size={15} aria-hidden />
            </button>
          </DropdownMenuTrigger>
          <DropdownMenuContent
            align="end"
            className="session-view-menu"
            aria-label="Session views"
            aria-labelledby={undefined}
          >
            {SESSION_WORKSPACE_VIEWS.map(({ id, label }) => (
              <DropdownMenuItem
                key={id}
                role="menuitemradio"
                aria-checked={active === id}
                onSelect={() => onChange(id)}
              >
                {icons[id]}
                {label}
                {active === id && <IconCheck size={15} aria-hidden />}
              </DropdownMenuItem>
            ))}
          </DropdownMenuContent>
        </DropdownMenu>
      ) : null}
    </div>
  );
}
