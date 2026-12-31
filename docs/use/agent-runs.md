---
title: Agent runs
description: Run a single Colossus task from the CLI and choose how to receive its result.
audience: user
type: how-to
icon: lucide/play
---

# Agent runs

Use `colossus run` when you have a prompt to complete from the shell. Each invocation
returns a final response and saves the conversation as a session, so you can return to
it later.

## Run a task

From an initialized repository, run:

```bash
colossus -w /absolute/path/to/repository run \
  "Summarize this repository and identify its main components"
```

In a terminal, the response is readable text. When stdout is redirected or piped,
Colossus uses JSON by default. Set `--output human` or `--output json` before `run`
when you need a particular format.

Give the agent a concrete outcome and any limits that matter. For a bounded change:

```bash
colossus -w /absolute/path/to/repository run --max-turns 12 \
  "Fix the failing parser test, then run the focused test"
```

Each run can use up to 500 model rounds by default, including follow-ups after
tool calls. A new message can start another run in the same conversation.
`--max-turns` sets the budget for one run. It does not grant tools or override the
configured [access and approval rules](../admin/access-and-approvals.md). If a run
needs interactive approval, use the [Terminal UI](terminal-ui.md). Noninteractive
runs deny outstanding approval requests by default.

## Choose the tool interface for a run

Use `--tool-interface` to select how the model calls tools for one run.
Colossus resolves an explicit choice against the operator's permitted profiles.
Without an override it uses the role default, then the agent default. Existing
configurations use direct tools.

| Choice | Tools the model sees |
| --- | --- |
| `direct` | The eligible tools on this turn |
| `hybrid` | The eligible tools and a JavaScript evaluator named `code.exec` |
| `code-only` | One evaluator with discovery and calls inside the cell |
| `workspace-only` | One evaluator with the workspace operations allowed by the run's grants |

```bash
colossus run --tool-interface code-only "Read the changelog and list the three newest changes."
```

Each cell starts with a fresh JavaScript heap. The agent can search for a tool,
inspect its input schema, call it and return a small result. It can keep bounded
JSON values between successful cells in the same run. A child tool uses the
same workspace, role, policy and approval checks as an ordinary invocation.
Review the concrete operation when an approval appears. A completed write
remains effective if the cell later fails. Check its recorded outcome before
retrying the work.

A cell can define and call its own JavaScript functions. For example, when
`filesystem.read` is eligible, a cell can read an array of records, filter it
locally and return only the selected IDs.

```javascript
function activeIds(records) {
  return records.filter(record => record.active).map(record => record.id);
}

const result = await tools.call("filesystem.read", { path: "records.json" });
return activeIds(JSON.parse(result.output));
```

Use `return` to send a value to the model. A function lives for the duration of
its cell. When the workspace writer is available, the agent can save helper
source in a file. To make a named tool available to future runs, expose it
through a [configured MCP server](../extend/mcp.md). For a reusable sequence
of existing tools, [author and register a workflow](../extend/workflows/authoring.md).

In Code-only, a small catalog of built-in tools with simple arguments can fit
directly in the evaluator description. The agent can use a listed signature in
its first cell. For other catalogs, it can discover a name with `tools.search`
and inspect its schema with `tools.describe`. In regular agent runs,
`return await tools.describe("code.exec")` gives instructions for background
cells, images and scratch storage. If a cell reaches its compute budget, use a
smaller batch or a simpler calculation. Check completed child calls before
retrying a cell that performed a write.

In Code-only, a cell can finish and still have its result withheld by content
checks. This can happen without an approval prompt. For a single computation
or supported file read, Colossus can send one separately authorized notice per
run so the model can continue other work. The result and the cell's scratch
changes stay private. A repeated rejection or a cell that may have made
changes stops the run.

If `tool.denied` identifies an operation inside a cell, check the recorded
operations before continuing. Earlier work may have completed. Asking the
model to continue leaves the denied operation blocked. The model receives
guidance to proceed with other authorized work and avoid repeating the cell.

When a child operation requires approval, a person reviews it even if risk-auto
review is enabled. This keeps intermediate cell values out of the separate risk
assessment model's input.

In Research, the MCP selection cell proposes source calls. The collector checks
the entire selection before invoking its approved retrieval tools and releasing
evidence. Planning the search, extracting findings and synthesizing citations
use their existing tool-free routes.

The API and configuration spell these profiles `code_only` and `workspace_only`.
The following settings allow Workspace-only for individual runs and set Hybrid
as the primary role's default.

```yaml
agent:
  toolInterface: direct
  allowedToolInterfaces: [direct, hybrid, code_only, workspace_only]
  roleToolInterfaces:
    primary: hybrid
```

Clients discover the permitted choices for the selected role from the connected
runtime. Code execution requires a provider route with tool-call support and a
placement with a working restricted evaluator.
If your access profile pins individual actions, allow `code.output.release`
so the runtime can return the cell's result under its disclosure policy.

### Chain visual tools

In a regular JavaScript cell, Hybrid and Code-only can expose
`tools.browser` and `tools.computer` methods for eligible built-ins.
Use `tools.describe("browser.snapshot")` or the corresponding tool name to
look up its arguments. A method returns the ordinary tool result with parsed
`.data` when the operation succeeds and returns JSON. For example, use a
snapshot's current element reference for a click and take a fresh snapshot
before the next action.

Use the child results' `images` handles to select what the cell returns.
This example assumes the script has obtained the current argument objects
for the browser document and computer session.

```javascript
const page = await tools.browser.screenshot(browserDocument);
const app = await tools.computer.screenshot(computerSession);
return {
  colossus_image_handles: [page.images[0], app.images[0]],
  output: "Browser and application views for comparison",
};
```

Select handles from the current cell in the order you want to display them.
For a single image, `colossus_image_handle` also works. The model receives
selected images on the next turn and needs image input support. The existing
image count and byte limits apply.

### Use code with workspace operations only

```bash
colossus run --tool-interface workspace-only "Update the helper and run its tests."
```

In Workspace-only, the registered tool catalog is empty. The cell definition
lists the available `workspace` operations directly. File and process grants
authorize those operations through the runtime's policy, approval, and audit
checks. The model can batch workspace reads, edits, commands, and publication in
one cell. A placement without workspace access offers JavaScript computation and
bounded run-local values. Use another interface for Plan drafting and revision,
Research, and Goal runs, including when executing a Plan with the Goal strategy.
These modes depend on registered tools.

Use `/tool-interface` in the CLI or TUI to inspect the workspace. The Desktop,
VS Code and web tool selector shows the execution worker's reported support.
Older connections may omit this information. A compute-only target has no
project or process access. An isolated target can run explicitly permitted
programs. The Node.js and Python labels identify configured interpreter grants
on that target. They do not guarantee that a package or test runner will work.
See [install an optional interpreter](../reference/configuration/sandbox.md#optional-nodejs-and-python-for-isolated-workspaces).

### Run a helper without a JavaScript cell

The model can send one file action or one command per `code.exec` call. These
examples use the same isolated run on a worker with file grants and Node.js.
The first call writes literal source and creates missing scratch directories.

```json
{"op":"workspace","file":{"action":"writeText","path":"src/check.cjs","content":"require('node:fs').writeFileSync('answer.txt', String(6 * 7))"}}
```

On Linux or macOS, run the script with the granted executable.

```json
{"op":"workspace","argv":["node","src/check.cjs"],"justification":"Calculate the result in scratch."}
```

On Windows, use the [explicit Node path flags](../reference/configuration/sandbox.md#optional-nodejs-and-python-for-isolated-workspaces).
For a standalone Python helper the same form accepts the worker's Python
alias, `-I`, `-B` and the script path. Check the command's `exit_code` before
reading the result. A successful read returns an object with a `text` field.

```json
{"op":"workspace","file":{"action":"readText","path":"answer.txt"}}
```

After verifying the answer, create the project deliverable.

```json
{"op":"workspace","file":{"action":"exportFile","from":"answer.txt","to":"answer.txt"}}
```

To start from a project file, use `importFile` with `from` in the project
and `to` in scratch. Structured transfers require the isolated target and
both file grants. Each file call accepts up to 96 KiB of JSON. Literal
content is limited to 64 KiB of UTF-8. For `writeText`, choose `create`
(the default), `overwrite` or `append`. The policy and review checks for each
operation also apply when the agent combines several operations in JavaScript.

### Write a helper and run it again

The `code.exec` declaration advertises the `workspace` operation when the
execution owner can run commands with the caller's shell grant. A native
sandbox offers an isolated directory on the machine running the agent.
A single command can use `{op:"workspace", argv, justification}` directly.
Use a JavaScript cell for compound work, such as importing inputs, running
checks, and publishing verified changes before returning a short result.
Pass generated file text in the optional `inputs` array. For example, a cell
can write its first text input with
`await workspace.writeText("helper.js", workspace.inputs[0], "create")`.
The array accepts up to 16 strings totaling 64 KiB of UTF-8 text. A call with
text inputs can use up to 96 KiB of JSON for its complete arguments.
A host-only placement requires an explicit `"target":"host"` on every call.
The isolated directory's files survive foreground commands and
later cells in the same live run. Interpreters and external programs must be
available on that machine and permitted by its sandbox.

On Linux, the runtime checks native isolation before offering the workspace
operation. If the profile protects private paths, the helper must also be able
to mask those paths. Run `colossus sandbox doctor` with the same configuration
to check these prerequisites. After installing the
[Ubuntu AppArmor profile](../get-started/install-options.md#ubuntu-workspace-sandbox),
restart the runtime to refresh its workspace capabilities.

The scratch directory lives outside the project. On Windows, the process
runs in an AppContainer and retains the access Windows itself grants to
packaged applications. Files already shared with those applications remain
readable under their Windows permissions.

For example, with an eligible filesystem writer and Python interpreter, the
agent can send `{"op":"workspace","code":"..."}` with the following JavaScript
body. The helper can import other modules the agent writes in the same directory.

```javascript
await workspace.writeText("count.py", [
  "from pathlib import Path",
  "print(sum(1 for line in Path('records.txt').open() if line.strip()))"
].join("\n"));
await workspace.writeText("records.txt", "one\ntwo\n");
const result = await workspace.exec({argv: ["python3", "count.py"], justification: "Count the records."});
return result.stdout;
```

A later `code.exec` call can run the existing helper directly.

```json
{"op":"workspace","argv":["python3","count.py"],"justification":"Recount the updated records."}
```

Give the agent eligible `filesystem.read` and `filesystem.write` tools to use
`workspace.readText` and `workspace.writeText`. Inside a workspace cell the
agent can also create and edit files through its permitted shell or interpreter.
That requires only the shell grant. With both file grants, a cell can import
inputs and export selected deliverables as bytes. Each transfer returns a byte
count and SHA-256 digest. The runtime checks read and write permissions before
publishing the destination. A failure before publication preserves an existing
file. If publication succeeds and the runtime cannot release the receipt, the
outcome is unknown to the caller. Inspect the destination before retrying.
The transfer ceiling is 4 MiB and the configured limits can lower it. To
count the project's records with the helper above, replace its sample input
with an import. To save the helper for another run, export it to the project.
Transfers create the destination by default. For an existing project file,
import it, edit the same scratch copy and export back to the original path
with `"overwrite"`. A successful export also establishes the version for
the next edit in the same run. Project directories must exist. The runtime
checks the last confirmed file identity, permissions and content immediately
before replacement. A detected change or deletion stops publication. There
is still a short interval between that check and the filesystem rename.
On conflict, inspect both versions and reconcile the changes. Use a new
destination to keep a proposed edit without replacing the project file.

```javascript
await workspace.importFile("records.txt", "records.txt", "overwrite");
const result = await workspace.exec({argv: ["python3", "count.py"], justification: "Count the project records."});
if (result.exit_code !== 0) return {failed: true, stderr: result.stderr};
const saved = await workspace.exportFile("count.py", "count.py");
return {count: result.stdout, saved};
```

Large intermediate files can stay
in the directory while the model receives a count, a few rows or a path it
asked to save. A new run starts with fresh scratch. When a runtime with durable
storage reopens the same project and journal, it checks recorded directory
identities and removes scratch left by interrupted runs. Isolated commands run
offline by default. An explicit `network: true` on `workspace.exec` requests
the destinations permitted by the existing sandbox policy.

A failed cell discards its staged `store` values. Successful child effects
such as file writes and commands remain in effect. The failure summary can
show child numbers, command exits and publication receipts. An unknown
outcome requires inspection before another attempt. Scratch is temporary,
so preserve a proposed change before ending the run.

### Choose host execution

For an operation on the real project or host, the agent can request
`"target":"host"` on that workspace call. This requires the run's shell grant
and the session's acknowledged `danger_full_access` boundary. The process
runs with the execution owner's OS account permissions. The ordinary approval,
timeout, output and disclosure policies still apply. On a connected worker,
the host is that worker. Hosted Chat has no host shell. An isolated request
on a host-only configuration fails and can never switch itself to host access.
See [Sandbox configuration](../reference/configuration/sandbox.md).

## Watch progress or capture JSON

Add `--stream` to see released progress while the run is active:

```bash
colossus -w /absolute/path/to/repository run --stream \
  "Inspect the active tool surface"
```

Progress goes to stderr; the final result stays on stdout. You can save a clean JSON
result while watching progress in the terminal:

```bash
colossus -w /absolute/path/to/repository --output json \
  run --stream "Report repository status" > result.json
```

## Include files with the prompt

Use `--attach` for a supported workspace text file or image:

```bash
colossus -w /absolute/path/to/repository run \
  --attach design.md --attach src/lib.rs \
  "Review these files for inconsistent assumptions"
```

Attached files still follow the workspace's filesystem policy. Image input also
requires an image-capable model profile. See the [CLI reference](../reference/cli.md)
for accepted formats and limits.

## Continue a run later

Use `--resume` for the most recently updated session in this workspace, or
`--session SESSION_ID` to choose one exactly:

```bash
colossus -w /absolute/path/to/repository run --resume \
  "Continue with the next step"
```

See [Sessions](sessions.md) to list sessions, inspect messages, and resume the same
conversation in the terminal UI.

## What's next?

<div class="grid cards" markdown>

-   :lucide-terminal:{ .lg .middle } **Work interactively**

    ---

    Follow live output, answer questions, and review approvals in the terminal.

    [Open the Terminal UI guide :lucide-arrow-right:](terminal-ui.md)

-   :lucide-messages-square:{ .lg .middle } **Return to a session**

    ---

    Find a conversation and continue it from the CLI or terminal UI.

    [Explore sessions :lucide-arrow-right:](sessions.md)

-   :lucide-code:{ .lg .middle } **Work in an editor**

    ---

    Connect an ACP-compatible editor to the Colossus CLI.

    [Set up ACP :lucide-arrow-right:](../extend/acp.md)

</div>
