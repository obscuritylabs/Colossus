# Colossus for VS Code

Colossus opens in the sidebar and manages a bundled local runtime by default.
No separate Colossus installation, worker terminal, or application enrollment is needed.
Open a trusted folder and choose **Set up Colossus** in chat or run **Colossus: Configure Local Runtime**.

1. Pick a provider. Use an existing Codex sign-in, a hosted API or a local server such as Ollama or LM Studio.
2. Choose **Load models** and pick one, or enter a model ID. Enter any API key in VS Code’s private password prompt.
3. Select **Save and start**. You can chat when the sidebar says **Agent online**. Enable development tools if you want the agent to edit files and run commands.

To reuse one setup across folders, choose **Set up a reusable model** or open
**Global → Quick setup**, then **Save global setup**. In a new workspace, choose
**Use global settings and start** and review the destinations. VS Code copies
the provider, models, routing, optional services, settings and keys into that
workspace. Future changes are independent. Each folder starts with Minimal
access and Workspace isolated.

Once configured, the selected trusted workspace starts in the background when
the extension activates, even with the sidebar closed. You can type a draft
while the agent starts. Send becomes available when the connection is ready.
Turn automatic startup off under
**Global → Defaults → Start automatically** or set `colossus.runtime.autoStart`
to false. Reopening a view after Stop keeps the agent stopped until you start
it again. External workers still require an explicit connection.

The extension uses the public TypeScript SDK for Plan, Execute, Goal and Research chat, streamed responses, tool activity,
native approval and question dialogs, cancellation, recent conversations, and recovery
after disconnect or an extension reload. Explicit selection/file context captures the
current editor buffer, including unsaved text. **Review changes** opens VS Code's Source
Control view and its native file diffs.

Chat opens in VS Code's right secondary sidebar. **Colossus Workspace** opens in the
left activity bar with Sessions, Plans, and Runtime views. Selecting a session opens
it in chat; inspecting a run or plan opens saved state in an editor tab. Settings use
Desktop's Global/Workspace layout. Desktop and the webviews now consume the private `apps/ui` source package for design
tokens, branding, the settings frame, accessible dropdowns, and composer controls.
VS Code defaults to neutral Dark+ surfaces with Colossus accents. Light/dark theme
selection follows VS Code, with a native high contrast bridge. The composer grows automatically,
provides controls for the run mode, and retains a draft while a run is active. Replies support bounded Markdown
including scrollable tables; model HTML, links, and images remain inert. Drafts are sent only by the user.

For workers with Code Mode enabled, **Tool interface** shows the current role
default and permitted overrides. Choose **Code only** to give the model one
evaluator tool, or **Direct tools and code** to offer both. Expand a cell in
run activity to inspect its child operations. Approvals still identify the
individual operation. In Goal mode, set the iteration limit before sending.

The composer has a model picker for workers advertising
`agent_runs.model_selection`. Open it to search configured models and providers,
then adjust the reasoning slider. Changing models restores its saved reasoning
default; choosing the same model keeps an explicit level. Preferences stay with
the conversation for the current connection. Each submission captures its choices,
so changing the picker during a run affects the next turn. Role default restores
worker routing. Research keeps its own configured routes. Older workers retain
their existing composer without the picker.

Models, tools, plugins, policy, sandboxing, and canonical state remain in the runtime.
The extension owns its Managed Local instance through the same native Rust SDK and
verified sidecar lifecycle as Desktop. Its private state, provider credentials, and
writer lease are independent of Desktop and CLI instances. Closing a webview does
not stop the runtime; **Colossus: Stop or Disconnect**, extension unload, and VS Code
exit close the owned runtime. An unexpected restart never resends a task.

## Managed Local settings

Use **Colossus: Open Settings** to edit the current workspace or a reusable
Global setup. Save workspace changes after the active run finishes. The
extension restarts its managed agent with the new settings.

- **Providers**, **Models** and **Routing** control endpoints, model capabilities,
  context and output limits, reasoning and role defaults. Use HTTPS or loopback
  HTTP for Responses, Chat Completions and native Anthropic Messages endpoints.
  Codex uses the existing ChatGPT sign-in on the extension host. **Offline
  self-test** checks the bundled runtime by echoing text.
- **Credentials** replaces or clears provider keys in VS Code SecretStorage.
  Changing the endpoint or protocol requires a new key. Loading a model list
  does not send a chat message. A manual model ID works without discovery.
- **Runtime**, **Plugins**, **Browser**, **Research** and **Advanced** cover turn
  limits, plugin discovery, documentation guidance, browser budgets, research
  limits, memory and compaction. Browser settings require a verified browser
  component and runtime support for browser tools.
- **MCP** accepts Streamable HTTP servers, a named tool list and an optional bearer
  token. **Search** routes agent and research queries to SearXNG or SerpAPI.
  **Telemetry** configures OTLP traces and metrics. Review service destinations
  in VS Code before saving. **Effective settings** shows the saved configuration
  and browser defaults with keys and instance identities omitted.
- **Access** starts at Minimal. Development adds bounded filesystem, Git, patch,
  shell, question, plan and configured service tools after native confirmation.
  It enables Code Mode on compatible models. **Sandbox** selects Workspace isolated,
  Offline isolated or Full access. Existing setups keep their original boundary.
  Full access allows authorized commands to reach resources available to your
  OS account. Runtime policy and native approvals still govern individual effects.

For local-process MCP or other worker administration, configure a separate
worker and connect it explicitly.

macOS Managed Local is explicitly a Developer Preview. Its manifest-pinned native
host and sidecar are ad-hoc signed; the SDK checks their live code identity. This
preview does not assert an Apple publisher identity. Windows release packages include
Authenticode-signed native executables. Remote SSH and devcontainers run the native
runtime on the extension host, with that host's credential store.

**Colossus: Connect External Worker** retains the separately enrolled worker workflow
below. Use **Colossus: Start Managed Local** to return to the bundled runtime.

## Connect to private HTTPS services

Open **Colossus: Open Settings → Global → Certificates** in a trusted Managed
Local workspace. You can also expand **Manage global certificates for private
services** in Quick setup before loading models.

1. For a private certificate authority, select **Import PEM**. Pick a PEM bundle
   containing up to 256 CA certificates (4 MiB total). Review its SHA-256
   fingerprint before trusting it. The extension keeps a copy and adds these
   authorities to the runtime's built-in trust roots.
2. For mutual TLS, select **Import PEM pair**. Pick the client certificate chain
   with the leaf first, then its matching unencrypted PEM private key (64 KiB
   per file). Check the leaf fingerprint. VS Code stores the pair in SecretStorage.
3. Use **Load models** to check a private provider. **Replace PEM**, **Replace PEM
   pair**, **Remove bundle** and **Remove identity** let you rotate or remove
   either selection independently. Reimport renewed files.

One bundle and one client identity apply to model discovery and permitted managed
connections across workspaces on this VS Code host. Any permitted TLS service
that asks for a client certificate may receive your identity. A running agent
restarts after changes. Restart agents in other windows to apply changes there.
Desktop, external workers, browser identities, subprocesses and the operating
system trust store keep their own settings.

## Build and install

Complete [Source setup](../../docs/develop/setup-testing.md), including the pinned
SDK generation and native build toolchains, before running these commands from the
repository root.

Native development packaging uses the repository's `vscode` profile, which keeps
assertions and omits linker debug symbols. It stages only the runnable executables
reported by Cargo. macOS staging ad-hoc signs local native copies before hashing them.

The VSIX packager temporarily overrides Azure Identity's `@azure/msal-node` dependency
to 7.1.0 to address
[GHSA-xcx6-jx8p-x3h5](https://github.com/advisories/GHSA-xcx6-jx8p-x3h5).
Azure Identity 4.13.3 still requests MSAL 6; its calls do not use the interactive
`responseMode` option removed in MSAL 7. Remove this override when the packager's
Azure Identity dependency supports patched MSAL directly. This development dependency
is excluded from the VSIX.

```sh
cd sdk/typescript
npm ci --ignore-scripts
npm run build
cd ../../apps/vscode
npm ci --ignore-scripts
npm run package
```

The package command produces a platform-specific VSIX in `artifacts/`, including the
native OS-keyring binding, native lifecycle host, and runtime sidecar. Supported build targets are x64/ARM64 Linux, macOS, and
Windows. To cross-package after building, run `node scripts/package.mjs darwin-arm64`
(or another supported target), after staging that target's built native executables
with `node scripts/stage-native.mjs <target> <binary-directory>`. macOS runtime binaries
must be ad-hoc signed with `codesign --force --sign -` before staging. The package script fetches the target binding from the
locked registry URL and verifies its SHA-512 integrity before staging it. On Windows,
replace shell directory commands as appropriate; packaging needs `tar` on PATH.
VS Code 1.104 or newer is required for the secondary-sidebar contribution. Install the VSIX using **Extensions: Install from
VSIX…**, then run **Developer: Reload Window** after installing or updating so VS Code
registers the contributed views and settings. If **Appearance: Palette** is missing
from VS Code's standard Colossus settings, reload the window before choosing a palette.
For source development, open `apps/vscode` in VS Code and launch the
**Colossus Extension** debug configuration after installing dependencies and building
the SDK. The extension runs in the workspace extension host; with Remote SSH or a
devcontainer, the worker and credential store must be available on that remote host.

## Enroll and connect a worker

This is optional. Managed Local does not require these steps.

Install and configure Colossus for the same repository that VS Code opens. See
[application connection and enrollment](../../docs/develop/application-sdk.md#connection-and-enrollment)
for the canonical authentication contract and
[worker administration](../../docs/admin/storage-worker.md#first-application-enrollment)
for configuration, rotation, and revocation.

With the worker stopped, run this from that repository. Replace the absolute discovery
directory with an owner-private directory; these names are the extension's defaults:

```sh
colossus --workspace /absolute/path/to/repository worker \
  --public-api-dir /absolute/private/colossus-vscode-api \
  --enroll-application app:colossus-vscode \
  --scope runs:execute --scope runs:read --scope runs:control \
  --scope agent_messages:read \
  --scope prompts:respond --scope approvals:respond \
  --role primary \
  --tool filesystem.list --tool filesystem.read --tool filesystem.search \
  --tool git.status --tool git.diff --tool user.ask \
  --tool plan.create --tool plan.update --tool plan.show \
  --credential-keyring-service dev.obscuritylabs.colossus.vscode \
  --credential-keyring-account local
```

This grants the listed read tools, local Plan records, and questions. Add only the exact tools needed for
your workflow when enrolling; for implementation, that can include `patch.preview`,
`patch.apply`, and `shell.run`. Runtime policy and sandbox restrictions still apply.
Inspect the configured catalog with `colossus tools list` before choosing the ceiling.

Research with workspace evidence uses the example's `filesystem.search` grant. For
Web or MCP evidence, also enroll the application with `--tool web.search` or
`--tool mcp.call`, respectively. Configure the worker's research search route and
normal MCP allowed tools before selecting those sources. Research inherits `allowedTools`
and uses a tool-capable `research_worker` model to choose calls. Optional
[research projections](../../docs/reference/configuration/mcp.md#research-templates)
override that selection per server; selecting a source does not grant tool access.

Enrollment stores the bearer directly in the OS keyring and prints non-secret
`instance_id` and `certificate_sha256`. Keep those values independently of the discovery
directory. Start the worker with the same workspace, configuration, and public API
directory:

```sh
colossus --workspace /absolute/path/to/repository worker \
  --public-api-dir /absolute/private/colossus-vscode-api
```

Select **Colossus: Connect External Worker** from the Command Palette, or open
**Workspace → Connections** in Colossus settings and select **Connect external worker**. Choose the workspace
(if multiple folders are open), the discovery directory, the independent enrollment ID
and fingerprint, the OS-keyring service/account, and the enrolled model role. Review
the native confirmation. The extension stores the connection's trust anchors in VS
Code SecretStorage, separately from discovery metadata. It reads the bearer directly
from the native credential store. Tokens are never entered through the sidebar,
settings, files, arguments, or environment variables.

Linux requires an unlocked Secret Service store, matching the worker's persistent
keyring backend; the extension does not fall back to kernel-memory credentials. On
macOS, the keychain may ask whether VS Code can access a CLI-created entry. Generic
same-user credential stores retain the limitations described in the SDK guide.

## Work in the editor

Use the chat header's settings button or **Colossus: Open Settings** to open a full
editor tab. **Global → Defaults** controls auto-start, run mode and the send
shortcut. **Global → Appearance** controls text size, tool activity and the Editor,
Colossus blue, Black, Hacker and LimeWire palettes. Light and high contrast follow
VS Code. These preferences are stored in VS Code's user settings and update the
chat immediately. Under **Global**, Git, Worktrees, Terminal, Dictation and
Updates & diagnostics open the matching VS Code settings and output channel.
These pages use the editor’s own features. They do not enable a native voice
model or change agent command permissions. **Workspace → Connections** starts or stops the local runtime,
connects to an external worker and opens diagnostics.

Choose **Research** in the composer to expose **Research depth** (Quick, Standard, or
Deep) and **Evidence sources** (This Workspace, Web, or **MCP connections**). Research
starts with Standard depth and workspace evidence. Select MCP connections to collect
from the worker's enabled MCP tools or explicit research projections. At least one source is required;
depth and source choices survive webview reloads. The Research option is disabled
when the worker does not advertise support. Existing run history, interactions,
streaming, and cancellation also apply to research runs.

For existing installs, VS Code may retain a view's old location. Right-click its title,
choose **Move View**, and select **Secondary Side Bar**, or drag the Colossus view there.
Enable **View: Toggle Secondary Side Bar Visibility** if the right sidebar is hidden.
Keep **Work** in the secondary sidebar and **Workspace** in the primary sidebar.
Tool calls appear between the task and response in a compact, open progress thread.
Each call updates in place from the worker’s recorded lifecycle; expand a row to
inspect its states, timestamps, and policy-released input/output. Unknown outcomes
stay explicit. Progress follows the bottom of the conversation while you are
there and preserves your position when you scroll up. The tool-activity setting
hides these threads. Reopening a session reads recorded progress without replaying
actions; an unavailable or oversized historical feed shows a notice while keeping
the saved response. The extension retains up to 100 calls across the latest 20
turns, eight lifecycle entries per call, and bounded detail previews.

The chat history button focuses the left workspace view. **Colossus: Open Workspace**
also reveals it from the Command Palette, including when disconnected.

- Start with **Plan**, or choose **Execute** for runtime-authorized implementation.
- Use **Add selection** or **Add file** to attach explicit editor snapshots. Excerpts
  are limited to 64 KiB each, eight excerpts, and 96 KiB total. Nothing is attached
  automatically. Execute prompts to save dirty workspace documents or switch to Plan.
- Use **Review and respond** for pending interactions. Approval details preserve exact
  argument boundaries. **Allow once** and **Reject** are native host decisions bound to
  the current run, obligation, revision token, and request binding.
- **Stop** requests cancellation once; the run remains busy until terminal evidence
  arrives. While idle or after observation pauses, **Disconnect** stops observation and leaves the independent worker running.
- Connect again to recover the remembered conversation, or choose a recent conversation
  from the left Sessions view. **Load older history** reads another bounded page of
  caller-owned runs. Chat shows the latest 20 runs in that session
  with their released results and task summaries. Full prompts remain in canonical
  runtime state; the current public API exposes run titles rather than session message
  history. Prompts entered during this extension session remain visible in memory.
  **Reconnect worker** rereads the trusted worker’s discovery endpoint, restores the
  selected conversation and unanswered interactions, and resumes its durable feed.
  It can recover a paused active run after a worker restart changes the port; it
  does not create another run, cancel the run, or replay an interaction response.
- **Plans** lists canonical plan IDs, exact revisions, and lifecycle states from loaded
  terminal run metadata. It never infers a saved plan from assistant prose. Inspection
  shows the released plan output when a matching Plan run is in loaded history.
- **Inspect session** and individual run rows open a snapshot with durable identities,
  lifecycle, timestamps, feed sequence, pending interaction count, and released output.
  **Refresh state** explicitly reads the worker again. The **Session activity** tab uses
  the authenticated `sessions.activity` capability and shows the latest 25 released
  activities plus projection freshness. Unsupported workers show availability clearly.
- **Runtime** lists capabilities available to this enrollment. Goal management beyond creation and cancellation, memory,
  workflows, process supervision, plugin installation, session topology, and plan continuation
  controls are not implemented in the extension yet. Some require additional public
  worker API coverage. Settings do not configure Desktop's private sidecar.
- If creation or a response has an uncertain outcome, inspect/reconcile the worker's
  durable state before another task. Effectful requests are never replayed automatically.

**Colossus: Forget Connection** removes the protected local connection profile while
idle. Revoke the application's credential separately in worker administration; forgetting
the profile does not revoke it or delete canonical evidence.

## Connection troubleshooting

Start the worker separately from enrollment. Enrollment is a one-time offline operation;
`DestinationExists` means its keyring destination is already populated, not that a worker
is running. Keep `colossus worker --public-api-dir /absolute/private/colossus-vscode-api`
running while connecting. Select that exact discovery directory in the extension.
On macOS, use Cmd+Shift+G in the folder picker to open a hidden directory.

Connection failures identify the stage: discovery, certificate identity, keyring,
authenticated handshake, saved profile, or history. Use **Colossus: Show Connection
Diagnostics** (or the error notification's **Show diagnostics** button) to inspect fixed
stage/category records in the native Output panel. The records contain no tokens, raw
exceptions, metadata, connection paths, or enrollment anchors. A missing endpoint file
usually means the worker is stopped or the selected discovery folder is incorrect.
An identity mismatch requires checking the saved values against trusted enrollment output;
discovery files never authorize replacing a saved trust anchor.

`keyring: failed (credential-not-found)` means the native store returned no item at
the saved service/account. Store-access errors are reported separately; this is not a
worker TLS failure. Use **Colossus: Configure Credential Location** (or **Workspace →
Connections → Credential location**) to inspect and correct those two names in native
input dialogs. This retains the worker identity, certificate pin, role, and workspace
binding and does not read a credential or reconnect automatically. Cancel either dialog
to keep the saved profile intact.

On macOS, check item metadata without printing its password:

```sh
security find-generic-password -s dev.obscuritylabs.colossus.vscode -a local
```

If that item is absent, omit `-a local` to look for an enrollment under another account.
If the service has no item, stop the worker and repeat the enrollment command above with
the original configuration and grants, then start the worker separately and reconnect.
Starting a worker alone never creates a missing enrollment credential. If enrollment
reports `DestinationExists`, inspect the configured keychain/store and service/account
before replacing or deleting an entry.

To reset the extension's credential on macOS, stop the worker and revoke its credential
using the `credential_id` printed by enrollment. Run administration with the same workspace,
configuration, and discovery directory as that enrollment:

```sh
colossus --workspace /absolute/path/to/repository worker \
  --public-api-dir /absolute/private/colossus-vscode-api \
  --revoke-credential <credential_id_from_enrollment>
security delete-generic-password \
  -s dev.obscuritylabs.colossus.vscode -a local
```

Use **Colossus: Forget Connection**, then enroll again with the command above and
retain its newly printed ID and fingerprint. Start the worker separately and reconnect.
This resets only that extension enrollment and saved connection; the worker identity,
provider credentials, configuration, and run history are retained.

## Validation

```sh
npm run check
npm run build
npm exec -- playwright install chromium
npm run test:browser
npm run test:live
npm audit --audit-level=high
npm run package
npm run test:managed
```

The managed acceptance test uses the staged native runtime and an in-memory VS Code
host. It checks first setup, background restart, opt-out, model discovery against a
local fixture, native credentials, conversation recovery and workspace identity.
It uses OpenSSL (from Git for Windows or PATH) to create a temporary CA and a
mutual TLS provider for authenticated discovery, a chat turn and removal checks.

Build `cargo build --locked -p colossus-cli --example sdk_ephemeral_local` from the
repository root before `test:live`. This acceptance test uses the real worker and
offline echo provider with disposable state and an anonymous credential pipe. It
restores any existing generated TypeScript live runner after testing. It proves run
creation, streaming, released history, session recovery, and a follow-up in the same
conversation without touching an
enrolled OS-keyring entry.

On Unix, run the same acceptance flow in an installed Electron runtime with
`npm run test:live -- --electron /absolute/path/to/electron`. Its Node mode uses the
same credential pipe and disposable worker. CI repeats the flow in checksum-pinned
Electron 42.10.0, including the worker's CA=false certificate, because regular Node's
OpenSSL verifier alone does not establish compatibility with VS Code's BoringSSL.

The transport tests use real pinned TLS/gRPC with a deterministic application fixture.
They cover credential isolation, streaming, disconnect recovery, native-review requests,
one-use answers, cancellation, uncertain outcomes, and bounded retries of admission-limited
history reads. Browser tests check the sidebar and settings,
keyboard/accessibility basics, narrow widths, draft retention, and literal rendering of
model-authored content. They do not automate native credential access or VS Code's
on-device dialogs. Validate those with an enrolled worker on the intended platform.

## Review UI previews

After building and running the tests, run `npm run preview:capture` with the installed
Playwright Chromium browser. It writes a full screenshot gallery and standalone
renderer previews to `artifacts/review/`. These use explicit sample data; they are
browser captures of the actual extension renderers, not native VS Code screenshots
or evidence that the extension connected to a worker.
