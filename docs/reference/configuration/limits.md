---
title: Runtime limits configuration
description: Understand and tune agent turns, concurrency, token budgets, context thresholds, and resource ceilings.
audience: operator
type: reference
---

# Runtime limits configuration

## Browser access and limits

```yaml
browser:
  enabled: true
  publicWeb: true
  maxSessions: 4
  maxTabs: 8
  maxSnapshotNodes: 1024
```

These defaults preserve browser availability on hosts with a verified native
component. Set `browser.enabled: false` to disable browser startup, native browser
admission, model-visible `browser.*` tools, and the bundled `colossus/browser`
skill. Enabling it cannot install a component, bypass platform acceptance, or
override access policy. Each runtime enforces its own limits; native host limits
may narrow them further.

| Field | Default | Range |
| --- | --- | --- |
| `browser.enabled` | `true` | Boolean |
| `browser.publicWeb` | `true` | Boolean; subject to workspace network policy |
| `browser.maxSessions` | `4` | `1..=4` |
| `browser.maxTabs` | `8` | `1..=8`, aggregated across sessions |
| `browser.maxSnapshotNodes` | `1024` | `1..=1024` |

In Desktop, use **Settings → Global → Browser** for defaults and
**Settings → Workspace → Browser** for overrides. Save or apply the change.
Global reductions wait for active work to finish; enabling a previously disabled
browser or public browsing requires applying the pending update in Workspace settings. Applying a
configuration restarts the runtime and closes its temporary browser sessions.
The new-tab URL on the global Browser page is a separate device preference.

In VS Code, **Colossus Settings → Workspace → Runtime → Browser settings** opens
the `colossus.browser.*` settings. They support user defaults and workspace
overrides. Finish active work, disconnect, and start Managed Local again to apply
them. External workers (including those used by web clients) read `browser.*`
from their own YAML and must be restarted by their operator.

Browser settings do not select executables, transports, profiles, or certificate
material. Browser sessions remain temporary; this does not control ordinary web
search or HTTP tools.

Public browsing loads HTTPS pages, redirects, styles, scripts, and images across
public origins without a per-site asset list. It requires public wildcard or
acknowledged ambient network authority in the actual execution permit. A
restricted workspace narrows the session to its listed origins. Set
`browser.publicWeb: false` to require that exact-origin mode even in a workspace
with public network access. The proxy still rejects private and metadata
destinations unless an exact origin was independently admitted, pins validated
DNS results, and preserves TLS verification. Plain HTTP remains limited to exact
loopback origins. The model cannot enable public browsing through tool arguments.

## Windows computer access and limits

```yaml
computer:
  enabled: false
  maxWindows: 64
  maxSnapshotNodes: 512
  maxScreenshotBytes: 8388608
  maxScreenshotPixels: 8388608
  actionTimeoutMs: 5000
  sessionTimeoutMs: 300000
  observationMaxAgeMs: 10000
```

Computer use is disabled by default. It requires a verified Windows CLI or managed
sidecar and an unlocked ordinary-user desktop. It does not require administrator
privileges or request elevation. The model cannot enable it. Enabling exposes
permitted `computer.*` tools and the bundled `colossus/computer-use` skill;
ordinary access policy and per-effect authorization still apply.

| Field | Default | Range |
| --- | --- | --- |
| `computer.enabled` | `false` | Boolean |
| `computer.maxWindows` | `64` | `1..=128` |
| `computer.maxSnapshotNodes` | `512` | `1..=1024` |
| `computer.maxScreenshotBytes` | `8388608` | `1..=16777216` |
| `computer.maxScreenshotPixels` | `8388608` | `1..=16777216` |
| `computer.actionTimeoutMs` | `5000` | `1..=10000` |
| `computer.sessionTimeoutMs` | `300000` | `1..=900000`, nonrenewable |
| `computer.observationMaxAgeMs` | `10000` | `1..=30000` |

Desktop exposes defaults in **Settings → Global → Computer use** and overrides in
**Settings → Workspace → Computer use**. Enabling requires explicit **Apply** in
Workspace settings. Applying restarts the runtime and releases its automation;
the user's apps remain open. Disabling removes both tools and skill availability.

These tools can operate normal-user apps outside the workspace. Filesystem and
network sandbox rules do not confine effects performed through another app's
interface. Only one Colossus computer session can own physical input in the same
Windows user session. The native control card provides Pause/Resume and Stop.
Physical **Escape** stops computer control; **Ctrl+Alt+P** pauses it. The pause
shortcut never resumes control: use the card's **Resume** button. Pause blocks
native computer input without suspending the whole model run. Stop immediately
revokes computer input; the owning run is cancelled when the runtime receives
the native stop result. Moving the mouse alone leaves automation active. Human
clicks, scrolling, or typing pause automation. These shortcuts are
active only while a computer-control session owns its native card.
Protected input, elevated apps, UAC, and locked or
secure desktops require the human. Colossus's own controls are excluded targets.

## Other runtime limits

Colossus uses several independent limits rather than one global runtime budget. The
`agent` and `subagents` blocks configure model-loop and child-scheduler bounds. Model,
context, memory, research, sandbox, MCP, and storage limits live with their owning
configuration blocks.

The distinction matters:

| Limit type | What it controls | Example |
| --- | --- | --- |
| Termination bound | Number of model rounds before a run must stop | `agent.maxTurns` |
| Reservation | Space held for generated model output | `maxOutputTokens` |
| Threshold | When context compaction starts and where it aims | `compactAtPercent`, `targetPercent` |
| Scheduler concurrency | Number of jobs that may run together | `subagents.maxConcurrent` |
| Job-count bound | Total collection jobs attempted in one operation | `research.maxWorkers` |
| Effect ceiling | Wall time, bytes, processes, memory, or parallel effects | `sandbox.*` |
| Adapter timeout | One provider, MCP, search, or database operation | `timeoutMs`, `statementTimeoutMs` |

Limits are not permission grants. A run still needs tool visibility, policy
authorization, sandbox grants, credentials, and approvals. A policy decision or
adapter-specific declaration may narrow a configured ceiling but cannot use the
ceiling to authorize an otherwise denied effect.

## Choose a starting point

| Scenario | Starting guidance |
| --- | --- |
| General interactive use | Keep the defaults until observed runs show a specific bound is too tight |
| Predictable automation or CI | Lower `maxTurns` and child concurrency so failure and cost are tightly bounded |
| Long-running worker | Size subagent/effect concurrency and research job counts against provider quotas and host capacity |
| Long conversations | Declare the model's real context window first, then tune compaction percentages |
| Large tool output | Raise the relevant adapter cap only after raising and reviewing the sandbox byte ceiling |
| Slow database or tool | Change that operation's timeout; do not assume a larger agent turn count adds time |

The generated configuration omits the agent and child-scheduler blocks so defaults can
evolve without pinning old generated values. Omitting either block currently selects
`agent.maxTurns: 500` and `subagents.maxConcurrent: 10`.

`config show` states both limits even when the file omits them, so the resolved turn and
concurrency bounds stay inspectable.

Add the blocks only to override those defaults. For example, a small automation worker
might use:

```yaml
agent:
  maxTurns: 12
subagents:
  maxConcurrent: 2
```

These values are operational choices, not universal recommendations. Model latency,
provider quotas, workload shape, approval flow, and host resources should determine the
final settings.

## Agent turns

### `agent.maxTurns`

| Property | Value |
| --- | --- |
| Default | `500` |
| Valid range | `1..=500` |
| Scope | Model/provider rounds in one agent run |
| Exhaustion result | Terminal `agent.max_turns` error and durable `run.max_turns.v1` event |

A turn is one trip through the model loop. A model may return a final response before
the limit. When it requests tools, Colossus validates and executes authorized calls,
then another model continuation consumes another turn. Argument-repair and required
Plan Mode recovery can also consume turns.

Each provider request can include up to 1,512 messages. That leaves room for
512 messages of prior context plus an assistant call and a tool result per
round. Parallel calls can add several results in one round. The model context
window and request byte limits still apply.

`maxTurns` is a stopping bound, not a target. It does not directly cap:

- Tool calls that may appear in a model response.
- Generated tokens in each response.
- The wall-clock duration of a provider request or tool effect.
- Child-agent or sandbox concurrency, or the number of research collection jobs.

The CLI may explicitly override the configured default for one run:

```bash
colossus --config .colossus/config.yaml run --max-turns 8 \
  "Inspect the failure and return a bounded diagnosis"
```

The override can be higher or lower than the configured value within `1..=500`.
Durable child-agent jobs use the configured `agent.maxTurns` independently of a
parent's one-off CLI override.

The create-run API reserves zero as a transport sentinel for the configured positive
default. Web Chat uses that default for new runs and branches. Desktop uses it
when the override field is blank. YAML requires a positive `agent.maxTurns`.

The budget resets for each new run in the conversation. If a configuration
explicitly sets `maxTurns: 100`, that value still applies. Remove the setting to
inherit the current default or choose a positive limit up to 500.

Increasing this value can multiply provider usage because each turn may make another
generation request. Raise it when runs genuinely need more model/tool continuations,
not to compensate for an unrelated timeout or context-window problem.

## Child-agent concurrency

### `subagents.maxConcurrent`

| Property | Value |
| --- | --- |
| Default | `10` |
| Valid range | At least `1` |
| Scope | Durable child-agent jobs executing concurrently in one runtime |

Queued child jobs remain durable. When Colossus drains the queue, it starts at most
`maxConcurrent` jobs in a batch and waits for them to reach a terminal state before
starting more. Interrupted child work is not replayed automatically.

Each child is a complete bounded agent run: it selects the configured child model role,
uses `agent.maxTurns`, and remains subject to ordinary tools, policy, sandbox, context,
and audit controls. Recursive child delegation is denied.

This field is independent from:

| Field | Separate scope |
| --- | --- |
| `research.maxWorkers` | Query/lane collection jobs attempted inside one research run |
| `sandbox.maxConcurrency` | Concurrent effects for one actor/run |
| `sandbox.maxProcesses` | Process-tree size for one supported sandbox effect |
| Provider service limits | External request rate, concurrent-request, and token quotas |

A runtime with four concurrent children can still let each child issue effects up to
its own permitted sandbox concurrency. Tune the combined envelope, not each number in
isolation.

Use the queue status to observe the configured maximum, active jobs, and available
slots:

```bash
colossus --config .colossus/config.yaml agents status
```

See [Goals and subagents](../../use/goals-subagents.md) for queue, drain, cancellation,
and recovery workflows.

## Model and context budgets

Model limits are declared per profile. They describe the selected model; Colossus does
not discover or guess them from the provider:

| Field | Constraint |
| --- | --- |
| `models.profiles.*.contextWindowTokens` | At least `1024` |
| `models.profiles.*.maxOutputTokens` | Positive and small enough to leave a positive input budget |

Colossus reserves output and a safety margin before calculating model-visible input:

```text
safety margin = max(ceil(context window / 10), 512)
input budget  = context window - max output - safety margin
```

For a 128,000-token context window with 16,000 output tokens, the safety margin is
12,800 and the effective input budget is 99,200 tokens. A request may lower the output
limit, but it cannot raise it above the configured model maximum.

Context compaction percentages apply to that derived input budget, not to the provider's
advertised context window:

```yaml
context:
  autoCompaction: true
  compactAtPercent: 85
  targetPercent: 45
  preserveRecentMessages: 8
  modelAssisted: true
```

With the 99,200-token input budget above, automatic compaction begins around 69,440
estimated tokens and aims for about 44,640. Colossus uses conservative byte-based token
estimation, so these are planning thresholds rather than provider billing measurements.

| Context field | Constraint | Default |
| --- | --- | ---: |
| `targetPercent` | `1..99` and lower than `compactAtPercent` | `45` |
| `compactAtPercent` | `1..99` | `85` |
| `preserveRecentMessages` | `0..=1024` messages | `8` |

Increasing `maxOutputTokens` reduces the available input budget. Increasing
`compactAtPercent` delays compaction but does not enlarge the model window. A large
`preserveRecentMessages` value keeps more messages verbatim when the request fits.

Context preparation has a 896 KiB budget for its conservative byte estimate. This
leaves room inside the default 1 MiB pre-effect policy and non-image provider limits.
Image bytes have separate transport bounds. The estimate includes the serialized
logical model request and additional escaping for structured tool arguments. This byte
budget can trigger compaction before the configured token percentage on very
large-context models. Colossus can summarize older complete turns to stay under
the byte ceiling. If the newest turn and required context still exceed it, Colossus
reports a context budget error before the provider request. An Anthropic exchange
with committed tool results can use
[same-session recovery](../../use/sessions-context.md#continue-after-an-anthropic-context-limit)
when exact replay exceeds the budget.

See [Provider and model configuration](providers-models.md#model-profiles) for complete
profiles and [Context, memory, and research configuration](context-memory-research.md)
for compaction behavior.

## Memory and research bounds

These limits bound how much supporting material one operation may collect or compose:

```yaml
memory:
  indexEnabled: true
  indexPath: null
  retrievalLimit: 6
research:
  maxSources: 20
  maxWorkers: 4
```

| Field | Meaning | Constraint | Default |
| --- | --- | --- | ---: |
| `memory.retrievalLimit` | Maximum memories composed into one model turn | `1..=100` | `6` |
| `research.maxSources` | Maximum canonical evidence sources in one research run | `1..=100` | `20` |
| `research.maxWorkers` | Maximum query/lane collection jobs attempted in one research run | `1..=16` | `4` |

`maxSources` does not guarantee that many usable sources will be found. `maxWorkers`
caps total query/lane collection work, not the child-agent scheduler, and can increase
search traffic and pressure on external services.

## Sandbox resource ceilings

Sandbox limits bound individual effects and, under an isolating backend, their process
trees. On Unix direct backends, timeout and output bind the supervised request and
attached group, while process-count, memory, and cleanup are best-effort for
deliberately detached descendants. These are the default values; see
[Sandbox configuration](sandbox.md#resource-limits) for complete backend examples.

| Field | Meaning | Constraint | Default |
| --- | --- | --- | ---: |
| `sandbox.timeoutMs` | Supervised effect wall time, including attached-group cleanup; isolating backends confirm whole-tree cleanup | Positive, with backend minimums | `900000` |
| `sandbox.maxOutputBytes` | Request, result, and captured-output ceiling in bytes | At least `1024` | `4194304` |
| `sandbox.maxProcesses` | Process-tree count where supported | Positive | `16` |
| `sandbox.maxMemoryBytes` | Process-tree memory in bytes where supported | Positive | `1073741824` |
| `sandbox.maxConcurrency` | Concurrent effects per actor/run | Positive | `1` |

Backend-specific minimum timeouts are:

| Backend case | Minimum `timeoutMs` |
| --- | ---: |
| Native | No additional configured minimum |
| OCI without network | `5000` |
| OCI with network destinations | `10000` |
| Windows Job Object | `10000` |

A policy permit, MCP declaration, Agent Plugin overlay, or individual request may impose a
smaller timeout or output cap. It cannot widen the sandbox ceiling. For example, an MCP
server's `maxOutputBytes` must be at least 1,024 bytes and no greater than
`sandbox.maxOutputBytes`.

Output limits use bytes, while model limits use tokens. For a streaming provider turn,
the byte ceiling counts the complete raw SSE body, including event and JSON framing,
reasoning events, tool-call arguments, usage metadata, and visible text. Increasing a
model's `maxOutputTokens` does not widen that byte ceiling.

Process memory is not preallocated at startup. Native supervision measures the observed
process-tree resident memory, OCI passes the effective ceiling as the container memory
cap, and Windows applies process and job memory limits. V8 heaps, native runtime memory,
loaded modules, buffers, and child processes all contribute. Raising `maxConcurrency`
can multiply the effective process count, memory demand, network traffic, and output
volume, so size it together with host and worker capacity.

## Timeouts are local to an operation

There is no single configuration field that sets a deadline for an entire agent run.
Common timeout fields apply at different boundaries:

| Field | Scope | Default / constraint |
| --- | --- | --- |
| `providers.profiles.*.timeoutMs` | One catalog request, or connection/read inactivity during streaming generation | Optional positive override; defaults to `300000` remotely and `900000` on loopback |
| `providers.profiles.*.generationTimeoutMs` | Hard wall time for one streaming generation | At least `timeoutMs`; defaults to the larger of `timeoutMs` and `1200000` remotely or `3600000` on loopback |
| `sandbox.timeoutMs` | One permit-bearing effect and cleanup | `900000`; backend minimums apply |
| `mcp.servers.*.timeoutMs` | One MCP operation | When present, positive and no greater than sandbox timeout |
| Search `timeoutMs` | One adapter request | Positive; see the owning page |
| `storage.postgres.statementTimeoutMs` | One PostgreSQL statement and lock acquisition | `30000`; `100..=300000` |

`agent.maxTurns` counts model rounds and is not a timeout. A run can contain provider
requests, approvals, tool effects, and context work with separate time bounds. If one
operation is timing out, adjust that operation only after confirming the service and
cleanup behavior are healthy.

See [MCP server configuration](mcp.md#selection-and-bounds),
[Search configuration](search.md), and [Storage configuration](storage.md#postgresql-fields)
for adapter-specific limits.

## Consolidated numeric reference

| Field | Valid value | Default |
| --- | --- | ---: |
| `agent.maxTurns` | `1..=500` | `500` |
| `subagents.maxConcurrent` | At least `1` | `10` |
| `models.profiles.*.contextWindowTokens` | At least `1024` | Profile-specific |
| `models.profiles.*.maxOutputTokens` | Positive with remaining input budget | Profile-specific |
| `context.targetPercent` | `1..99`, below compaction threshold | `45` |
| `context.compactAtPercent` | `1..99` | `85` |
| `context.preserveRecentMessages` | `0..=1024` | `8` |
| `memory.retrievalLimit` | `1..=100` | `6` |
| `research.maxSources` | `1..=100` | `20` |
| `research.maxWorkers` | `1..=16` | `4` |
| `sandbox.timeoutMs` | Positive, plus backend minimum | `900000` |
| `sandbox.maxOutputBytes` | At least `1024` | `4194304` |
| `sandbox.maxProcesses` | Positive | `16` |
| `sandbox.maxMemoryBytes` | Positive | `1073741824` |
| `sandbox.maxConcurrency` | Positive | `1` |
| `storage.postgres.statementTimeoutMs` | `100..=300000` | `30000` |

Adapter protocols also impose non-configurable size, pagination, recursion, and retry
bounds. Raising a value in this table does not remove those hard limits.

## Common configuration mistakes

| Symptom | Check |
| --- | --- |
| A run stops with `agent.max_turns` | The model used every turn; narrow the task or deliberately raise the turn bound |
| A run still times out after increasing `maxTurns` | Change the provider or effect timeout that is actually expiring |
| Provider/model configuration is rejected | `maxOutputTokens` plus the safety margin must leave a positive input budget |
| Compaction happens earlier than expected | Percentages apply to the derived input budget, not the advertised context window |
| Context still cannot fit after compaction | Reduce preserved messages, retrieved material, tool output, or output reservation |
| Provider policy byte budget cannot fit the preserved turn | Tool-result observations are already bounded across the complete user turn; reduce other preserved messages, tool-call arguments, retrieved material, tool schemas, or instructions |
| Child work remains queued | Check `agents status`, worker readiness, and `subagents.maxConcurrent` |
| Increasing child concurrency does not increase tool parallelism | `sandbox.maxConcurrency` is a separate per-actor/run effect ceiling |
| Research creates too much external traffic | Lower `research.maxWorkers`; it is independent from child concurrency |
| MCP configuration exceeds policy | Its timeout and byte cap may only narrow the sandbox values |
| A sandbox timeout is rejected at startup | OCI, networked OCI, and Windows Job Object require cleanup-safe minimums |
| Output is truncated despite a larger token budget | Tool output is byte-bounded separately from model generation tokens |
| Setting a field to zero fails | Numeric limits are not feature toggles; use the owning feature's enable/disable setting |

## Validate the result

Parse the complete configuration and print its resolved defaults without resolving
credential values:

```bash
colossus --config .colossus/config.yaml config show
```

Then exercise only the affected boundary:

```bash
colossus --config .colossus/config.yaml models profiles
colossus --config .colossus/config.yaml models doctor MODEL_PROFILE
colossus --config .colossus/config.yaml agents status
colossus --config .colossus/config.yaml sandbox doctor
colossus --config .colossus/config.yaml state doctor
```

`config show` proves that relationships and numeric ranges are accepted. Doctor and
status commands test the provider, scheduler, sandbox, or storage boundary that will
actually enforce the value. A syntactically valid high limit does not prove that the
provider quota, database, or host can sustain it.

For fixed protocol and UI caps that are not part of YAML, see
[Output, environment, and limits](../output-environment-limits.md#important-hard-bounds).

Return to the [configuration overview](../configuration.md).
