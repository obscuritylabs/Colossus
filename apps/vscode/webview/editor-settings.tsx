import { Button } from "@colossus/ui";
import type { EditorPreferences, SettingsAction } from "../src/settings.js";

export const editorPages = {
  git: "Git",
  worktrees: "Worktrees",
  terminal: "Terminal",
  dictation: "Dictation",
  updates: "Updates & diagnostics",
} as const;
export type EditorPage = keyof typeof editorPages;
type Post = (action: SettingsAction) => void;
type Link = {
  label: string;
  description: string;
  action: Extract<SettingsAction, { type: "openEditorSetting" }>["name"];
  status?: string | undefined;
};
function toggle(value: boolean | undefined) {
  return value === undefined ? undefined : value ? "On" : "Off";
}
function links(p: EditorPreferences): Record<EditorPage, Link[]> {
  return {
    git: [
      {
        label: "Automatic refresh",
        description:
          "Refresh changes in VS Code Source Control when files change.",
        status: toggle(p.autoRefresh),
        action: "gitRefresh",
      },
      {
        label: "Git history",
        description:
          "Choose how the Source Control graph shows branches and commits.",
        action: "gitHistory",
      },
    ],
    worktrees: [
      {
        label: "Detect Git worktrees",
        description:
          "Show existing worktrees in VS Code’s repository list. Colossus binds each opened folder separately.",
        status: toggle(p.detectWorktrees),
        action: "worktrees",
      },
      {
        label: "Discovery limit",
        description: "Limit how many worktrees VS Code detects per repository.",
        action: "worktreeLimit",
      },
    ],
    terminal: [
      {
        label: "Default profile",
        description:
          "Choose the shell for your integrated terminal. The agent’s commands follow Workspace access and sandbox settings.",
        action: "terminalProfile",
      },
      {
        label: "Scrollback",
        description: "Choose how much output VS Code keeps in a terminal.",
        action: "terminalHistory",
      },
    ],
    dictation: [
      {
        label: "Speech language",
        description:
          "Configure VS Code’s speech provider for editor dictation. Colossus chat accepts typed or pasted text.",
        action: "speechLanguage",
      },
      {
        label: "Silence timeout",
        description: "Choose how long VS Code waits before ending voice input.",
        action: "speechTimeout",
      },
    ],
    updates: [
      {
        label: "Extension updates",
        description:
          "VS Code manages automatic updates. A local VSIX can be updated with Install from VSIX.",
        action: "updates",
        status: p.version ? "Colossus " + p.version : undefined,
      },
      {
        label: "Connection diagnostics",
        description:
          "Inspect connection stages in the Colossus output channel.",
        action: "diagnostics",
      },
    ],
  };
}
export function EditorSettings({
  section,
  preferences,
  post,
}: {
  section: EditorPage;
  preferences: EditorPreferences;
  post: Post;
}) {
  return (
    <section
      className="settings-page"
      data-section={section}
      data-scope="global"
      aria-label={editorPages[section] + " settings"}
    >
      <h2>{editorPages[section]}</h2>
      <p className="section-description">
        These controls open the corresponding VS Code settings and tools.
      </p>
      <div className="settings-card">
        {links(preferences)[section].map((item) => (
          <div
            key={item.action}
            className="setting-row"
            data-search={item.label}
          >
            <div>
              <strong>{item.label}</strong>
              {item.status && (
                <span className="setting-value"> · {item.status}</span>
              )}
              <p>{item.description}</p>
            </div>
            <Button
              variant="secondary"
              aria-label={"Open " + item.label}
              onClick={() =>
                post({ type: "openEditorSetting", name: item.action })
              }
            >
              {item.action === "diagnostics" ? "Show output" : "Open settings"}
            </Button>
          </div>
        ))}
      </div>
    </section>
  );
}
