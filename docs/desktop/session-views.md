---
title: Inspect a session
description: Read a Desktop conversation and inspect its plan, activity, sources, context, and resources.
audience: user
type: how-to
icon: lucide/panels-top-left
---

# Inspect a session

Open a thread from **Work**. Above the conversation, Desktop shows views for the different records associated with that session. You can move between them without starting another run. When the row is too narrow for every view, select **Views** to see the full list. The selected view stays visible beside the conversation as you resize the [tools panel](tools.md).

| View | What you will find |
| --- | --- |
| **Conversation** | Your prompts, Colossus responses, and controls for continuing the thread. |
| **Topology** | A session map of related agents and work, context, research, and outputs when those records exist. |
| **Plans** | Durable plans released in the session, with their revision and status. Open a plan to read it or request a revision. |
| **Snapshots** | Immutable context summaries created when model context is compacted. They do not replace canonical conversation history. |
| **Activity** | Session totals and the run timeline, including released tool activity and status changes. |
| **Sources** | Web and workspace citations released by research across the session. Workspace citations can open the referenced file. |
| **Resources** | A single place to open plans, sources, snapshots, artifacts, and related durable records. |

[![A completed live Desktop session with Conversation, Topology, Plans, Snapshots, Activity, Sources, and Resources tabs](../assets/screenshots/desktop-conversation.png)](../assets/screenshots/desktop-conversation.png)

The right-side **Thread details** tool shows the run type, status, duration, selected workspace, participants, and resource counts. Its resource links open the matching session view. Delegated agents appear when the runtime releases them for the thread.

In **Conversation**, one Colossus icon marks the progress updates and final answer
for each turn. Each update starts a new paragraph with its tool calls indented
below it. Expand a tool row to inspect its details. Reopening the conversation
preserves this order. **Copy** on the response copies only the answer.

## Read session totals

Open **Activity** to see the number of runs, reported input and output tokens, and
elapsed run time, including waits. The summary shows how many runs supplied usage
or timing data. Older records may have incomplete coverage. Desktop marks totals
as partial while the activity index catches up.

## Review image views

In the conversation's activity, **Viewed N images** records successful `image.view`
calls. Expand it to see thumbnails, then select an image for a larger preview. Use
Enter to expand or open it and Escape to close the preview. Filenames stay visible
if the preview is unavailable. Thumbnails are bounded to 256 px and larger previews
to 2048 px; the model receives the verified original image bytes. See
[Tools](../use/tools.md) for supported image formats and limits.
The **Activity** session view also shows image previews in the selected call's
**Result** inspector.

## Review a plan

Start in **Plan** mode from the Work composer. When the result is released, open **Plans** and choose **Read plan**. The plan view shows its current revision and status. Choose **Revise** to continue planning when that action is available, or **Open workflow** to work through its authenticated approval and execution controls. Those actions are separate from merely reading the plan text.

For the control loop behind long-running work, see [Planning](../use/planning.md). The CLI and TUI have their own plan commands, while Desktop presents plan actions in cards and session views.

## Follow sources and outputs

In **Sources**, web citations open in your browser and workspace citations open in Desktop's file preview when the file is available. **Resources** collects released artifacts and durable records without requiring you to scroll back through the full conversation. Use the [Artifacts tool](tools.md#artifacts) to preview outputs beside your thread, or the **Library** destination to see released artifacts across the current Desktop session.

If a view is empty, the session has no released record of that kind yet. An empty **Snapshots** view, for example, simply means no context compaction snapshot has been produced for that session.
