---
title: Workspaces
description: Add, switch, search, and archive Desktop workspaces without losing their threads.
audience: user
type: how-to
icon: lucide/folders
---

# Workspaces

A Desktop workspace is a folder selected through the native picker. Its name appears in the left sidebar, followed by its threads and runtime state. Managed Local gives each workspace its own configuration and private state partition. It can keep up to four folder-backed workspaces live at once; others may sleep until selected.

## Add and switch workspaces

Open **Workspaces → Add Workspace from folder** at the top of the sidebar, choose a folder you own, and complete its provider, model, and access setup. Use **Workspaces → Switch workspace** to jump straight to another folder. The menu shows paths so you can distinguish folders with the same name. Press **Esc** to close the menu. You can also select a folder in the list or expand its arrow to preview its threads without switching. **Connections** lists the folder-backed runtimes and their states if you want a wider view.

The selected workspace determines the working directory for tools, file browsing, Git inspection, and local terminal sessions. A folder alone does not limit every authorized effect to that path; choose the [execution boundary](settings.md#access-and-execution-boundaries) that fits the project. Desktop keeps CLI/TUI and Desktop state separate even if both use the same repository.

## Work on another branch

For an independent Git checkout, open **Settings → Global → Worktrees**. Create a
worktree from a local branch, tag or commit, then open it as a workspace. The original
checkout stays on its current branch. Desktop and CLI share this managed inventory;
their runtime state remains separate. See [Git worktrees](../use/worktrees.md) for
defaults, CLI commands, archive behavior and safe removal.

## Find and organize work

Press **Ctrl+K** (**⌘K** on macOS) or use **Search threads** in the sidebar to match indexed titles, modes, statuses, and workspace names. **This Workspace** narrows results to the selected folder; **All Workspaces** searches the saved index across your Desktop workspaces. With **All Workspaces** selected, enable **Include archived Workspaces and threads** when searching older work. Select a result to open it, or restore it if archived.

Search uses conversation metadata accumulated from authorized discovery. A workspace that has been offline, a refresh that has not finished, or an External runtime can have incomplete indexed history. To browse older available conversations in the selected runtime, clear the search and [scroll the thread list](work.md#return-to-a-conversation).

Choose **New thread** at the top of the sidebar to start work in the selected folder. Open **Workspaces** to rename or archive that folder. Select a group heading such as **Pinned** or **Recent** to fold or reopen that group. Folding **Recent** pauses automatic loading of older threads. **Clear search** returns to the grouped list and keeps focus in search.

Thread menus support rename, pin or unpin, and archive. Pinned threads are grouped for quick access. Archived items are kept in Desktop state and can be restored from search or workspace management; archiving is different from deleting the project folder.

Switching workspaces closes that workspace's open local terminal sessions and changes which managed runtime receives new Work actions. A run already in progress keeps the configuration revision it accepted when it started. If you apply settings during active work, Desktop waits for that work to drain before restarting the workspace.

## View lifetime activity

Select a ready Managed Local workspace, open **Workspaces**, and choose
**Workspace activity**. The totals cover sessions and runs recorded in that workspace,
including archived threads. The dialog shows provider-reported tokens and elapsed run
time for records with those measurements.

## Understand runtime states

The workspace row and **Connections** show states such as **Ready**, **Starting**, **Restarting**, **Stopping**, **Sleeping**, or **Failed**. **Ready** means its Managed Local worker is connected; the Work header also shows whether the agent is online. If a workspace fails to start, open [Settings and diagnostics](settings.md#desktop-preferences-and-support), check the provider or local runtime status, and retry after resolving the reported issue.

An installed worker already using the folder cannot be silently replaced by Managed Local. Connect that worker as an [External target](external-targets.md) instead.

## Next step

[Start a thread](work.md#start-a-task) in the selected workspace, then use [Session views](session-views.md) to inspect its durable records.
