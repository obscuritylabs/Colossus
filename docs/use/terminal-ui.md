---
title: Terminal UI
description: Work interactively with Colossus in a terminal, including sessions, approvals, and live output.
audience: user
type: how-to
icon: lucide/terminal
---

# Terminal UI

The Terminal UI is the place to work with Colossus in a conversation. You can send
prompts, watch tools run, answer questions, and approve individual actions without
leaving the terminal.

## Start in a workspace

```bash
colossus -w /absolute/path/to/repository
```

`colossus tui` opens the same interface. The first screen of a fresh conversation
shows the composer along with your workspace, model route, approval mode, and
readiness state. Type a task and press Enter to start. For example:

> Explain how this repository handles configuration. Show me the relevant files.

A new conversation appears in History once you start work in it. See
[Start a clean conversation](sessions.md#start-a-clean-conversation) for when
the TUI saves a draft. If your sandbox configuration requires a session
acknowledgement, the TUI asks when you first submit work in a new conversation.
See [Direct-execution acknowledgements](../reference/configuration/sandbox.md#direct-execution-acknowledgements).

The transcript appears above the composer as work progresses. The TUI fills the
alternate screen by default; use the mouse wheel or PageUp/PageDown to read older
output and End to return to live output. Exiting restores your prior terminal view.

The top bar shows your workspace, session, and installed version. When space
allows, it includes the conversation title and flags pending decisions in other
open sessions. Click **F2 Sessions** or press F2 to switch conversations.
The composer has a neutral background that separates your
draft from the conversation. A single status row below it highlights the mode and
security warnings, alongside readiness, approval handling, the model route, and
context budget when available. When you open a saved conversation, use
`/context status` or `/status` to fetch exact context or run usage. Smaller widths
shorten or omit runtime details to keep status
and warnings readable. Compact terminals omit the top bar.

On wider terminals, a right sidebar shows subagents and workspace status,
including open tasks, goals, plans, retained memory, and configured MCP servers.
It scrolls independently from the conversation and hides when the terminal is narrow.
Click a subagent to follow its recorded activity. Esc returns to its parent.
Press F1 to give the conversation the full width. Press it again to restore
the sidebar, including any pinned conversation. This choice lasts for the
current conversation in this terminal. You can also click the panel control
in the top bar.
MCP indicators distinguish configured availability from successful use in this session.
Workspace sessions stay at the bottom of the sidebar; click a row once to switch.
The sidebar grows to 36 columns when there is room and preserves at least 64
columns for the conversation. F6 terminal-native text selection releases mouse
capture; press F6 or Esc to return before clicking a session.

Use `--no-alt-screen` for an inline interface that leaves completed output in your
terminal's normal scrollback:

```bash
colossus -w /absolute/path/to/repository --no-alt-screen tui
```

To return to the latest conversation, start with `tui --resume`. Use
`tui --session SESSION_ID` when you know the exact session. Inside the TUI,
F2 or `/sessions` opens the Sessions browser on Open; `/resume` opens History in
the same browser. Its right pane previews recent messages and work. Switch
sessions there while other conversations continue running, or use Archived to
restore a conversation you previously archived. Click the search field or
press `/` to filter the session list. Ctrl+U clears the filter while you type.
Esc leaves the filter in place and returns keyboard control to the list.

From Open, press Shift-Tab to see direct child jobs and pending decisions across
this terminal's open conversations. [Inspect subagents across sessions](sessions.md#inspect-subagents-across-sessions)

## Find your way around

Enter a slash command in the composer. These are useful starting points:

| Command | What it opens |
| --- | --- |
| `/help` | The command list for your running version |
| `/session show` | The current session |
| `/resume` | Searchable past sessions |
| `/model` | Browse and select configured, saved, and discovered models |
| `/tool-interface` | Show the effective profile and allowed choices for this conversation. Select a configured mode with `/tool-interface direct`, `/tool-interface hybrid`, `/tool-interface code-only`, or `/tool-interface workspace-only`. Use `/tool-interface default` to restore the configured default. |
| `/effort` | Choose the next turn's reasoning effort |
| `/context status` | Current context budget and snapshot |
| `/tools` | Preview the tools the selected interface exposes to the model for Execute |
| `/work` | Current work records |
| `/permissions` | Choose approval handling |
| `/theme` | Theme previews and selection |

When an Anthropic Messages tool exchange is still open, Colossus can continue
with its saved tool interface if the provider setup and current permissions
verify it. The next independent turn uses the interface selected for the
conversation. If the saved and selected interfaces differ and either is
Workspace-only, select the saved interface to finish the exchange or start a
new conversation. The Recovery popup shows which settings differ. Enter or Esc
returns the message and attachments to the draft.

Type `/` to complete commands. Type `@` at a skill token to choose an active plugin
skill. The line runner also accepts `/tool-interface` when input is piped,
including through an authenticated worker. Its selection follows the active
conversation for the lifetime of the terminal.
In a worker-backed terminal, the composer can open while skill suggestions load.
Use Up/Down to browse suggestions and Tab to accept one. For every command
and key, see [TUI commands and keys](../reference/tui.md).
See [Context and snapshots](sessions-context.md) to read the budget and manage
long-session history.

### Enable Workspace-only for Execute

Run `/tool-interface` to see the allowed choices. If `workspace_only` is
missing, run `colossus config effective` with the same workspace and
`--config` options to identify the [active file](../reference/cli.md#global-options).
If you manage that deployment, add `workspace_only` to its
`agent.allowedToolInterfaces` list. Keep any existing restrictions.
The default list with Workspace-only enabled looks like this.

```yaml
agent:
  allowedToolInterfaces: [direct, hybrid, code_only, workspace_only]
```

Restart any worker that serves this workspace. Reopen the terminal with
`colossus tui --tool-interface workspace-only` and check `/tool-interface`
before sending your first prompt. If the mode is still unavailable, check the
[model and evaluator requirements](agent-runs.md#choose-the-tool-interface-for-a-run).
If only an alternate model supports tools, select it with `/model` before
sending. Piped input requires a compatible default model.

### Check what the model can call

Run `/tools` in the conversation. Workspace-only shows one entry, `code.exec`.
It runs JavaScript and exposes only the workspace operations the runtime
allows. A compute-only workspace has no file or process access. Registered
tools, including MCP and plugin tools, are unavailable even from JavaScript.

Code-only also shows `code.exec`, but JavaScript can call permitted registered
tools. Direct lists registered tools for the selected model, and Hybrid adds
the evaluator alongside them. The preview excludes Goal-only tools. The run's
permissions and recovery state can narrow these choices.
Use `colossus tools list` outside the conversation to inspect the full active
registry.

## Read tool activity

The default `/events compact` view shows one human-readable row per completed
call, with its target, available counts, and outcome. The same shared summaries
appear in Desktop and VS Code. Large file contents and tables stay out of the
transcript until requested. At comfortable density, consecutive tool calls sit
under the same Colossus heading as the surrounding reply. You can still inspect
each call separately.

Press F3 to toggle between compact summaries and expanded results in the same
conversation. Expanded results show status, timing, readable fields, tables, and
short code snippets. The composer and sidebar stay visible, and your draft and
reading position are preserved. `/events compact` and `/events verbose` select
these same modes. Use `/prefs save` to save the current preference.

Click a tool row in the full-screen view for a longer, scrollable detail preview.
Use Left/Right to move between events and PageUp/PageDown to scroll. Esc closes
the inspector; F3 closes it and toggles the conversation mode. Dragging still
selects text.

Details are bounded (up to 64 KiB and 160 logical lines; tables show up to 20 rows
and 8 columns). Inline code snippets show up to 20 opening and 8 closing lines.
A truncation notice identifies omitted content; the retained result is unchanged.
With `--no-alt-screen`, F3 changes live and future output; previously committed
native scrollback keeps its original formatting. `/events off` suppresses
successful live tool rows while keeping failures visible. Restored results say **recorded** because saved model messages
do not include an authoritative exit status.

## Read token usage

The footer shows provider-reported tokens for the current run and keeps the latest
run's counts when it ends. The **Run usage** summary shows input, output, and total
tokens, plus cached input and reasoning output when reported. Cached input is
already included in input; reasoning is already included in output. Colossus keeps
the provider's total rather than recalculating it. Missing counts stay unknown
instead of becoming zero.

Counts cover one run, not a session total or a price estimate. Goal counts refer
to the latest iteration. Reported counts remain available after failure or
cancellation when the run can be identified; reopening a session restores the
latest recorded counts when available. The separate `ctx` value estimates the
prepared context against the input budget. Human CLI run output also includes a
summary; [JSON output](../reference/cli.md#json-output-contracts) keeps its documented
format.

## Write and review a turn

Open `/model` to switch models in the current conversation. Configured profiles
and saved models appear above the provider catalogs. Move to a provider and press
Enter to load its catalog. Type to filter by model name or ID. Provider requests
run while you browse. Reopening a provider uses its cached catalog when available.
Press Ctrl-R on a provider or one of its models to refresh that catalog.

Enter applies a configured or saved model. For a new discovery, Enter opens its
model card. To edit any model card, highlight it and press Ctrl-E. Use Tab to move
between fields, type token counts, and use Left/Right to change capability or
reasoning settings. Delete restores the highlighted field’s default. Ctrl-R
restores all defaults in the editor.

Choose **Save and use** to keep the overrides in the runtime’s journal and use
them on the next turn. Saved discoveries appear in `/model` after restarting,
before you open a provider catalog. You can choose the same saved model in
another conversation using that runtime. The active choice applies to the
current TUI conversation.

Enter `/model PROFILE` to select a configured profile directly, or
`/model default` to restore the configured role. Use `/effort` to choose a
reasoning level, `/effort high` to set one directly, or `/effort default` to
restore the selected model's saved reasoning setting. Changing models resets the
reasoning override. Choices stay with this session for the current TUI process.
Research keeps its independently configured model roles. Use `/reasoning` to
control the display of safe reasoning summaries.

Enter sends the current prompt. Shift-Enter adds a new line when your terminal
reports that key combination. Ctrl-J also adds a new line, including in terminals
that send Shift-Enter as plain Enter. Use `/multiline` to choose Enter behavior:
Enter can add lines while Ctrl-D sends the prompt. Direct shortcuts such as
`/multiline on` and `/multiline off` remain available.

Press Ctrl-Z to undo an edit in your draft and Ctrl-Y to redo it. Use F7 and F8
if your terminal intercepts those chords. See the [composer keys](../reference/tui.md#compose-and-navigate)
for edit history, large pastes, and submitted prompt recall.

Start a draft with `!` to run a shell command directly, such as `!git status`.
It uses the existing approval, sandbox, cancellation, and audit path without asking
the model. Each command starts in the workspace; directory and environment changes
last only for that invocation.

Drag across rendered text to select it, then press Ctrl-C or Ctrl-Insert to copy.
The selected view stays still while work continues. Esc clears the selection and
shows new output. See [TUI commands and keys](../reference/tui.md) for terminal-native
selection and independent sidebar scrolling.

`/permissions` opens an approval-mode chooser with the current mode highlighted.
Up/Down moves the selection, Enter applies it, and Esc returns without changing
anything. This changes approval handling for subsequent operations in this TUI
process; policy, tool authority, and sandbox boundaries still apply. `/stream`,
`/events`, `/reasoning`, `/transcript`, and `/provider diagnostics` use the same
chooser. Slash completion shows each setting once; type the setting followed by a
space to see direct argument shortcuts. `/theme list` and other theme tools remain
available alongside the theme picker.

If the TUI asks for sandbox acknowledgement while saving a terminal setting in an
unsaved draft, your choice applies to that save. The conversation stays out of
**History** until you start work.

You can continue typing while a run is active. Colossus queues up to eight future
turns. Queued work stays in this terminal's prompt history until the host starts
it. After a failure or cancellation, Colossus pauses the queue for your decision.

After a known provider failure, an inline **Retry** and **Dismiss** notice appears
above the composer. Tab selects an action and Enter activates it; ordinary slash
completion keeps priority. Retry sends **Continue** in the same session and keeps
your draft. You can also type your own continuation with additional guidance.
Completed tools keep their recorded results. A retry does not repeat their effects.
Uncertain tool outcomes require reconciliation and do not offer this action.

If a provider stream breaks after returning text, the TUI can show **Provider
outcome unknown** with **Continue** and **Dismiss**. Review the last completed
tools first. **Continue** starts a new request in the same session and keeps your
draft. The provider may charge for both requests. Colossus keeps the partial
reply visible when streaming is on and excludes it from the next request.
It never runs a tool from the interrupted reply.

Use Ctrl-R to open full-screen prompt history. Type to filter, use Up/Down to
choose, and press Enter to place a prompt in your draft. Esc keeps the draft you
had before opening history. When danger full access still needs acknowledgement,
display and settings commands in a draft stay in prompt history until you exit.
The TUI saves the first work input after you acknowledge the boundary for that
conversation.

To include a supported image, use `/attach PATH`, inspect the queue with
`/attachments`, and remove one with `/detach INDEX`.

When an action needs approval, a decision dock opens above the preserved draft.
Read the summary, inspect the exact request and protections if needed, then select
a decision and press Enter. There is no preselected approval: dismissing the dock,
disconnecting, or waiting until it times out denies the request. `/permissions`
shows the current mode; the [access and approvals guide](../admin/access-and-approvals.md)
explains the modes and their limits.

For a multi-step change, `/plan new` starts a plan you can review before execution.
The [Planning guide](planning.md) covers approving it and choosing Direct or Goal
Mode. For source-backed questions, see [Research](research.md).

## Suggest the next prompt

After a completed turn, the empty editor can offer an explicit next action from the
assistant's answer. Press **Tab** to insert it as an editable draft, or **Esc** to
dismiss it. Sending the draft remains a separate action.

The default `/suggestions local` extracts explicit next steps on your computer and
uses no additional provider tokens. Choose `/suggestions model` for a short
conversation-aware prediction: it sends bounded recent user and assistant text to
the model used by the completed turn, makes at most one auxiliary request per source
turn, and may use additional tokens. Its reported tokens appear separately as
**Prediction**. If no prediction is available, an explicit local next step may still
appear. `/suggestions off` hides suggestions. Enter `/suggestions` to choose a mode;
the preference is saved with your terminal settings.
Within one TUI workspace, applying a theme or saving an older settings snapshot
cannot turn Model suggestions back on. Choose `/suggestions model` explicitly to
enable them again.

Suggestions leave existing drafts untouched and disappear while another turn runs.

## Leave and come back

Press Ctrl-C while idle, or enter `/exit`, to leave the TUI. With an empty composer
during an active turn, Ctrl-C requests cancellation. Press Ctrl-C again while
cancellation is pending to interrupt the turn. To reopen the latest saved session,
run the following command.

```bash
colossus -w /absolute/path/to/repository tui --resume
```

If you cannot find earlier work, check that you are using the same workspace and
configuration. [Sessions](sessions.md) shows how to list and resume a specific ID.

### Restore in Herdr

When an interactive TUI starts inside a [Herdr](https://herdr.dev/docs/add-herdr-support/) pane,
Colossus reports its current session and whether it is idle, working, or waiting for a
decision. Herdr 0.9.2 or later can reopen that session after a server restart with the
same workspace, configuration, approval mode, and screen mode. Switching sessions
updates the restore command, and exiting Colossus releases the pane. Check the
integration with `herdr pane get "$HERDR_PANE_ID"` or `herdr agent list`.

If the TUI is connected to an active worker, `--approval-mode` sets the mode for that
TUI client without changing the worker default for other clients.

## Save a support report

To capture local diagnostics while the TUI is open, enter the following in
the composer.

```text
/support-report "support report.json"
```

Open the saved file to review it before sharing. If you cannot start the TUI,
save the report from your shell. See [troubleshooting](../admin/troubleshooting.md#save-a-local-support-report)
and the [TUI command reference](../reference/tui.md#save-a-support-report).

## What's next?

<div class="grid cards" markdown>

-   :lucide-messages-square:{ .lg .middle } **Sessions**

    ---

    Browse conversations and continue one from the CLI or terminal UI.

    [Resume a session :lucide-arrow-right:](sessions.md)

-   :lucide-list-checks:{ .lg .middle } **Planning**

    ---

    Review a durable plan, then run it once or through a bounded goal loop.

    [Plan a task :lucide-arrow-right:](planning.md)

-   :lucide-keyboard:{ .lg .middle } **Commands and keys**

    ---

    Look up shortcuts, slash commands, and their arguments.

    [Open the TUI reference :lucide-arrow-right:](../reference/tui.md)

</div>
