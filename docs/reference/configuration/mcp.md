---
title: MCP server configuration
description: Configure local stdio and remote Streamable HTTP MCP servers, credentials, OAuth, tool selection, and research templates.
audience: operator
type: reference
---

# MCP server configuration

`mcp` connects Colossus to explicitly configured Model Context Protocol servers. A
server may be a local process using stdio or an exact remote endpoint using Streamable
HTTP. Remote servers automatically discover the current protocol and retain explicit
compatibility controls for older endpoints.

Colossus exposes only the MCP tool surface:

| MCP operation | Colossus action | Behavior |
| --- | --- | --- |
| `tools/list` | `mcp.tools` | Discovers and validates selected tool schemas |
| `tools/call` | `mcp.call` | Rediscovers the schema, validates arguments, and invokes one selected tool |
| `tasks/get`, `tasks/cancel` | `mcp.tasks.get`, `mcp.tasks.cancel` | Follow or request cancellation of a task inside its originating local run after opt-in |

Resources, prompts, sampling, and elicitation are not exposed. MCP configuration does
not bypass access selection, policy authorization, approval obligations, sandbox
grants, quarantine, redaction, or audit.

For a step-by-step connection workflow, see [MCP](../../extend/mcp.md).

## Choose a starting point

| Scenario | Transport and authentication | Tool selection |
| --- | --- | --- |
| Local executable or Python console script | `stdio` with environment references | Explicit names |
| Remote Splunk endpoint with an unattended token | `streamable_http` with `credentialHeaders` | Explicit names for production |
| Remote service requiring interactive authorization | `streamable_http` with OAuth | Explicit names for production |
| Trusted development server whose tools change frequently | Either transport | `allowedTools: ["*"]` after reviewing the broader trust |
| MCP server distributed inside an Agent Plugin | Plugin-provided stdio or Streamable HTTP | Explicit names only |

Prefer explicit tool names for stable deployments. Use the wildcard only when the
configured server itself is trusted to publish future callable tools.

## Supported MCP surface

Colossus uses `rmcp 3.9.0`. Remote Streamable HTTP supports stable MCP `2026-07-28`
through `server/discover`, per-request client metadata, standard MCP headers (including
schema-declared `Mcp-Param-*` headers), and bounded JSON or request-scoped SSE responses.
This protocol is sessionless and uses POST without GET streams or DELETE cleanup.
Invocation uses the schema already bound to the authorized request, including its
parameter-header declarations and output validation. It does not re-list tools during
the call, which preserves servers' discovery-scoped routing defaults.

`protocolVersion: auto` is the default. It tries 2026 discovery and falls back to
initialization for a legacy discovery rejection or an unanswered discovery probe.
Modern version errors do not silently fall back. Set `2026-07-28` to require discovery,
or `2025-11-25` to initialize directly and accept supported older negotiation:
`2024-11-05`, `2025-03-26`, `2025-06-18`, and `2025-11-25`.

The 2025 compatibility path requires a session ID by default, supports stateful GET
event streams, and closes sessions best-effort with DELETE. `allowStateless: true`
permits a reviewed legacy server to omit `Mcp-Session-Id`. This setting has no effect
on 2026 connections. Stdio continues to initialize with `2025-11-25` and accepts the
four supported legacy versions; it validates initialization before sending an operation.
Requests require a valid bounded response; empty successful acknowledgements apply
only to one-way frames.

The following modes are not enabled:

- The legacy HTTP+SSE transport with separate message and event endpoints.
- Automatic tool invocation retry or transparent expired-session reinitialization.
- Legacy experimental Tasks, client-input continuations, subscriptions, and durable background execution.

Each complete discovery uses one permit and one connection or subprocess, including
all pagination. Cursors never cross connections. Each call owns a separate transport.
Task-required tools are filtered from discovery outside an eligible Tasks run. Declared output schemas are bound
into the call permit and enforced against successful `structuredContent` before release.
Input and output schemas must be self-contained. References to embedded definitions
are supported; external file and network references are rejected.
If a remote call may have reached the server but completion cannot be confirmed, the
effect becomes `OutcomeUnknown` and is not automatically retried.

### Follow a remote Tasks tool

For an explicitly selected tool on a top-level server, set `enableTasks: true`
with `transport: streamable_http`, `protocolVersion: 2026-07-28`, and exact names
in `allowedTools`. The endpoint must advertise Tasks during `server/discover`.
Use configured credential headers when it needs authentication. OAuth, Agent
Plugin servers, stdio, and legacy negotiation are outside this placement.

In an ordinary local Execute run through the CLI or TUI with a file-backed
redb or SQLite store, a call can return its result immediately or return a task. Existing
tool activity shows the original call as active during follow-up and reports its
terminal outcome. Current access and release policy must authorize each
follow-up and the originating call. For a pinned access policy, grant
`mcp.invoke`, `mcp.tools`, `mcp.call`, and the required follow-up actions.
Use `mcp.tasks.get` to observe and `mcp.tasks.cancel` to request cancellation.
Both the initial call and follow-ups require post-effect release. Task results
pass the original output schema and normal release checks.

Stop requests remote cancellation when policy and time allow. Colossus reports
confirmed cancellation only after observing the terminal remote state. A lost
creation reply, unsupported input request, expired task, or interruption can
leave an unknown outcome. Colossus can retry a lost observation within its
budget. Each observation requires the same resolved credentials. The original
tool call is sent once. Only the active run holds the remote handle, and
restart records unresolved work as unknown.

## Top-level `mcp` fields

```yaml
mcp:
  oauthCredentialStore: auto
  servers: {}
```

| Field | Values | Default |
| --- | --- | --- |
| `oauthCredentialStore` | `auto`, `platform`, or `encrypted_state` | `auto` |
| `servers` | Map of stable server names to strict declarations; at most 64 | Empty map |

Server names use 1–128 ASCII letters, digits, dots, underscores, or hyphens. The OAuth
store setting has no effect when no server configures OAuth.

## Local stdio servers

Stdio is the default transport, so `transport: stdio` may be included for clarity or
omitted for compatibility with existing configuration:

```yaml
mcp:
  oauthCredentialStore: auto
  servers:
    local-docs:
      transport: stdio
      command: /absolute/path/to/venv/bin/docs-mcp-server
      args: [--stdio]
      workingDirectory: /absolute/path/to/repository
      environment:
        API_TOKEN: env:HOST_DOCS_API_TOKEN
      allowedTools: [search_docs, read_document]
      timeoutMs: 30000
      maxOutputBytes: 1048576
```

Under an isolating boundary, matching sandbox configuration must grant the executable,
working directory, and child environment name:

```yaml
sandbox:
  executables:
    - /absolute/path/to/venv/bin/docs-mcp-server
  filesystem:
    - root: /absolute/path/to/repository
      mode: read
  environment:
    - API_TOKEN
```

This sandbox block is an isolation-only fragment. Acknowledged full access supplies
ambient resources, and adding the fragment does not narrow them. In the environment
mapping, `API_TOKEN` is the name visible inside the child and
`HOST_DOCS_API_TOKEN` is the host variable Colossus reads. The sandbox grant names the
child variable, not the host variable. Using the same name for both is also valid.

### Stdio fields

| Field | Rule |
| --- | --- |
| `transport` | Omitted or `stdio` |
| `command` | Exact absolute executable; under isolation it must also be present in `sandbox.executables` |
| `args` | Literal arguments passed without a shell; at most 256 |
| `workingDirectory` | Existing workspace-relative or absolute directory; under isolation it must be inside a sandbox read/write grant |
| `environment` | At most 128 child variable names mapped to `env:HOST_VARIABLE` references |
| HTTP and OAuth fields | `url`, `headers`, `credentialHeaders`, `allowStateless`, and `oauth` must be absent; `protocolVersion` must be omitted or `auto` |

When `workingDirectory` is omitted, Colossus uses the selected workspace; under
isolation it still needs a containing filesystem grant. Arguments do not use shell
expansion, executable lookup, or command substitution. An isolating boundary supplies
only declared environment names; acknowledged full access supplies ambient environment
authority.

Stdio MCP is a process effect. The MCP child receives only permit-authorized process,
filesystem, environment, network, time, output, process-count, and memory obligations.
Colossus validates initialization before writing the authorized request and keeps stdin
open while following discovery pages. It closes stdin after the final response, an
initialization error, malformed or truncated output, child exit, or the effect timeout,
then supervises cleanup. Each complete discovery and tool call uses a fresh process.
The server owns its own TLS
implementation and does not inherit `network.caBundlePath`.

## Remote Streamable HTTP servers

Remote MCP uses one exact endpoint and is a network effect:

```yaml
mcp:
  oauthCredentialStore: auto
  servers:
    splunk:
      transport: streamable_http
      url: https://splunk.example.com/services/mcp
      credentialHeaders:
        Authorization:
          scheme: Bearer
          reference: env:SPLUNK_MCP_TOKEN
      allowStateless: true
      allowedTools:
        - splunk_run_search
        - splunk_get_indexes
      timeoutMs: 30000
      maxOutputBytes: 1048576
sandbox:
  environment:
    - SPLUNK_MCP_TOKEN
  networkDestinations:
    - https://splunk.example.com
```

Under isolation, merge the sandbox fields into the deployment's sandbox block. The
credential reference is stored in YAML; its value is resolved only inside the
permit-bearing MCP adapter. Under an isolating boundary, a remote credential header
requires the referenced host variable itself in `sandbox.environment` and the endpoint
requires the listed destination. Permit-bound discovery and calls under acknowledged
full access supply both resource authorities; keeping these entries does not narrow
that ambient boundary.

### Remote transport fields

| Field | Rule |
| --- | --- |
| `transport` | Must be `streamable_http` |
| `url` | Exact HTTP(S) endpoint with a host and path |
| `headers` | Optional non-secret literal headers; at most 64 |
| `credentialHeaders` | Optional secret headers backed by environment references; at most 16 |
| `protocolVersion` | Optional `auto` (default), `2026-07-28`, or `2025-11-25`; remote-only lifecycle selection |
| `enableTasks` | Optional boolean, default `false`. Requires pinned `2026-07-28`, a top-level HTTP server, and exact tool names. Takes effect in local Execute runs with file-backed redb or SQLite. |
| `allowStateless` | Optional boolean; default `false`; accepts missing session IDs in 2025 compatibility connections; ignored for 2026 |
| `oauth` | Optional OAuth 2.1 authorization-code configuration |
| Stdio fields | `command`, `args`, `workingDirectory`, and `environment` must be absent |

The URL must not contain a username, password, query, or fragment. Under an isolating
boundary, HTTPS is required except for exact `localhost` or IP-loopback development
endpoints. Acknowledged full access also accepts canonical non-loopback plaintext HTTP;
it has no TLS confidentiality or server authentication and can expose MCP request
content or credentials in transit. Every request remains bound to the exact configured
endpoint; the transport cannot redirect itself to a different path or origin.

Under an isolating boundary, the endpoint origin must match
`sandbox.networkDestinations`. Public `*` may match a public HTTPS origin, but loopback,
private, link-local, and metadata destinations require an exact origin. Acknowledged
full access supplies the endpoint resource without the duplicate grant; it does not
discover a server or widen `allowedTools`. Remote MCP uses Colossus's pinned-DNS,
redirect-free, ambient-proxy-free HTTP client and inherits additional roots from
[Network trust configuration](network.md).

## Static headers and credentials

Use `headers` only for non-secret routing metadata:

```yaml
headers:
  X-Tenant-ID: operations
```

Use `credentialHeaders` for authorization or API-key values:

```yaml
credentialHeaders:
  Authorization:
    scheme: Bearer
    reference: env:SPLUNK_MCP_TOKEN
  X-Api-Key:
    reference: env:SPLUNK_SECONDARY_KEY
```

`scheme` is optional. When present, Colossus sends `SCHEME secret`; when omitted, it
sends the secret value alone. A scheme contains only bounded ASCII letters, digits,
hyphens, or underscores.

Header names are case-insensitively unique. Colossus rejects transport-managed headers,
cookies, proxy credentials, `Mcp-*` names, and literal authorization-like headers.
Header values must be nonempty, bounded, and free of control characters. A resolved
credential that is empty or contains CR/LF is rejected.

Literal headers may accompany static credentials or OAuth. `credentialHeaders` and
`oauth` are mutually exclusive because both own the authentication identity.

Static credential headers are the simplest choice for unattended operation when the
server supports a long-lived or externally rotated token.

## OAuth 2.1 with PKCE

OAuth is an alternative to `credentialHeaders`:

```yaml
mcp:
  oauthCredentialStore: auto
  servers:
    splunk:
      transport: streamable_http
      url: https://splunk.example.com/services/mcp
      oauth:
        clientId: colossus
        clientSecretReference: env:SPLUNK_MCP_CLIENT_SECRET
        callbackPort: 8787
        scopes: [openid, offline_access]
      allowedTools: [splunk_run_search, splunk_get_indexes]
      timeoutMs: 30000
      maxOutputBytes: 1048576
sandbox:
  environment:
    - SPLUNK_MCP_CLIENT_SECRET
  networkDestinations:
    - https://splunk.example.com
    - https://identity.example.com
```

The identity origin is illustrative. Under isolation, authorize the actual
protected-resource, authorization, and token origins discovered for the deployment;
when `sandbox.backend` is `danger_full_access`, only globally configured
`sandbox.acknowledgeDangerFullAccess: true` supplies ambient authority for the
operator-run login ceremony. A session-only TUI acknowledgement applies to permit-bound
MCP turns and does not authorize `mcp auth login`. Without the global acknowledgement,
grant the client-secret environment name and every actual protected-resource,
authorization, and token origin exactly. OAuth discovery and token exchange use the
same declared-or-ambient network policy, TLS roots for HTTPS, DNS pinning, redirect
rejection, timeout, and response bounds as other Colossus-owned clients.

### OAuth fields

| Field | Rule |
| --- | --- |
| `clientId` | Required bounded, control-free registered client identifier |
| `clientSecretReference` | Optional `env:VARIABLE`; under isolation the variable needs a sandbox environment grant |
| `callbackPort` | Required nonzero loopback port registered for `http://127.0.0.1:PORT/callback` |
| `scopes` | At most 32 unique, nonempty, whitespace-free tokens; may be empty |

Colossus performs protected-resource and authorization-server discovery, PKCE-S256,
CSRF state validation, issuer validation, token exchange, expiry handling, and refresh
rotation. The configured client secret remains behind its environment reference and is
not persisted with OAuth credentials.

### Login, status, and logout

Normal interactive login binds the callback only on `127.0.0.1`, prints the
authorization URL, and waits up to five minutes for the bounded callback request:

```bash
colossus --config .colossus/config.yaml mcp auth login splunk
```

For a headless host or container, copy the authorization URL to a browser, complete the
flow, and paste the final redirected URL into stdin:

```bash
colossus --config .colossus/config.yaml mcp auth login splunk --manual
```

Inspect local token presence or remove the local record:

```bash
colossus --config .colossus/config.yaml mcp auth status splunk
colossus --config .colossus/config.yaml mcp auth logout splunk
```

`status` reports whether a local token record exists; it does not contact the remote
server to prove the token is still accepted. `logout` does not revoke the remote grant.
Agents and tool calls never start browser login. Missing credentials return an explicit
authorization-required error for an operator to resolve.

Before an MCP operation, Colossus obtains or refreshes the access token. It does not
refresh and retry a tool call whose outcome may already be unknown.

### OAuth credential storage

| `oauthCredentialStore` | Behavior |
| --- | --- |
| `auto` | Uses plaintext state with `storage.keys.kind: none`, platform storage with `platform`, and encrypted state with `environment` |
| `platform` | Stores the server-bound OAuth record in the operating-system credential store |
| `plaintext_state` | Stores the server-bound OAuth record in an owner-only plaintext redb sidecar |
| `encrypted_state` | Stores a domain-separated XChaCha20-Poly1305 record in a dedicated redb sidecar derived from `storage.path` |

Encrypted records are bound to repository, configured server name, endpoint, and active
storage key ID. They are re-encrypted after storage-key rotation when the historical key
remains available. Changing the workspace identity, server name, or endpoint therefore
requires a separate login instead of silently reusing another server's credentials.

Platform-store and encrypted-state failures do not fall back to another store.
Plaintext state is selected automatically only for keyless storage or when configured
explicitly, and its effective posture is reported by diagnostics and interactive UI.

## Selection and bounds

`allowedTools` is required for every server and accepts exact names, star patterns, or the sole selector `"*"`.

### Explicit tool names

```yaml
allowedTools:
  - splunk_run_search
  - splunk_get_indexes
```

Names must be unique and use 1–128 ASCII letters, digits, dots, underscores, or hyphens.
Tools published by the server but absent from this list are filtered out.

Explicit selection is recommended for production because a server update cannot make a
new tool callable until an operator reviews and adds its exact name.

### Tool name patterns

```yaml
allowedTools:
  - "get_*"
  - "*_search"
  - "echo"
```

`*` matches zero or more characters in the full server-published tool name. Matching is
case-sensitive, so `get_*` matches `get_user` but not `Get_user` or `forget_user`.
Patterns may be mixed with exact names. Entries must be unique and use 1–128 ASCII
letters, digits, dots, underscores, hyphens, or stars. Dots are literal; regex, `?`,
character classes, escaping, and consecutive stars are unsupported.

Patterns select current and future matching tools from this server. A pattern with no
matches is valid and exposes no tools by itself. It does not establish that matching
tools are safe or read-only. The same schema, metadata, policy, approval, resource,
and audit checks apply as for `"*"`.

Desktop accepts one selector per line under **Allowed tools**. Save and apply the
configuration, then use the workspace server's **Test** button and expand **Discovered
tools** to see the tools allowed by the saved selectors. A zero count means the
connection succeeded but none of the discovered tools matched.

### All discovered tools

```yaml
allowedTools: ["*"]
```

The wildcard must be the only entry. It cannot be mixed with names or patterns, and an empty list or
duplicate selectors is rejected.

Wildcard mode dynamically trusts every current and future valid tool published by that
configured server. Colossus still validates tool-name uniqueness, schema validity,
description and annotation bounds, pages, argument objects, policy decisions,
approvals, results, and audit records. If any wildcard-discovered tool violates the
validation bounds, discovery fails closed.

This wildcard selects server-published tools only. It does not widen
`access.tools.include`, authorize the endpoint in `sandbox.networkDestinations` when
using an isolating boundary, grant a
credential, or approve `mcp.call`. Those remain separate trust boundaries; see
[Access configuration](access.md#wildcard-boundary).

Agent Plugin MCP declarations still require an explicit operator-owned
`plugins.mcpServers["PLUGIN/SERVER"]` overlay. That overlay accepts the same selectors;
a portable plugin declaration alone cannot enable tools.

### Fresh schema binding

Every call performs live discovery again, finds the selected tool, validates its JSON
object schema, validates the supplied argument object, and binds the schema and its
SHA-256 hash, plus any declared output schema, into the effect request. A schema cached from an earlier `mcp tools` command
does not authorize a later call.

This protects both explicit and wildcard selection from silent schema drift. It also
means the MCP server must be available for discovery immediately before invocation.

### Risk-auto review

When policy requires approval, `--approval-mode risk-auto` may review a configured
top-level `mcp.call` made by a model or child agent outside workflow lineage. The
credential-free evaluator input contains the exact endpoint identity, transport,
configured server, tool, bounded description and annotations, fresh schema hash, and
validated arguments. Descriptions and annotations are server-provided advisory hints;
they are not authority or hard eligibility preconditions.

Exact names, patterns, and `allowedTools: ["*"]` use the same review rule because
the automatic proof binds one exact invocation. A change to the endpoint, server, tool,
schema hash, or arguments invalidates that authority. Stdio and Streamable HTTP calls
also share review eligibility, while retaining their separate process and network
obligations. Only a valid low-risk `allow` assessment avoids a dialog. Medium, high,
uncertain, unavailable, malformed, or unsupported reviews preserve explicit approval,
and an ineligible prompt explains why review was skipped.

### Server-specific resource limits

| Field | Rule | Inherited value when omitted |
| --- | --- | --- |
| `timeoutMs` | Positive and no greater than `sandbox.timeoutMs` | Sandbox timeout |
| `maxOutputBytes` | `1024..=sandbox.maxOutputBytes` | Sandbox output cap |

These values may narrow the deployment sandbox but cannot widen it. JSON bodies, SSE
streams, stdio output, parsed tool schemas, and released results remain bounded.

### Hard discovery bounds

| Bound | Maximum |
| --- | ---: |
| Configured servers | 64 |
| Discovered tools per server | 1,024 |
| Discovery pages per server | 32 |
| Research templates per server | 64 |
| Model-visible inherited research tools | 32 ranked tools |
| Inherited research tool definitions | 512 KiB, further bounded by the model input budget |
| One input or output schema | 256 KiB |
| Wildcard-discovered title | 8 KiB |
| Wildcard-discovered description | 32 KiB |

Duplicate tool names, invalid schemas, empty or cyclic cursors, and limit overruns fail
closed. `mcp servers` safely displays `allowed_tools: ["*"]` so operators can see that
dynamic trust is enabled.

## Research templates

Research uses each server's ordinary `allowedTools` selection by default, including
star patterns and wildcard mode. When `researchTools` is omitted or empty, the
collector discovers the live allowed catalog and gives a bounded ranked selection
of live argument schemas to the `research_worker` model. The model chooses relevant retrieval
calls and their arguments. Each call still passes fresh discovery, argument validation,
policy, approval, and post-effect release.

Provider declarations add `type: object` when the server omits the root type;
invocation validation and schema hashes retain the original discovered schema.

A nonempty `researchTools` list overrides inheritance for that server: only its
configured projections run, with `{query}` substituted into their arguments. Other
servers with empty projections continue to inherit their allowed tools. For example:

```yaml
researchTools:
  - tool: splunk_run_search
    title: Splunk security events
    arguments:
      query: "{query}"
      earliest_time: "-24h"
```

| Field | Rule |
| --- | --- |
| `tool` | Exact tool matching `allowedTools`, including star patterns or wildcard mode |
| `title` | Optional bounded source title |
| `arguments` | JSON object; `{query}` is replaced recursively in string values |

Automatic selection requires a configured `research_worker` model with tool-call
support; this role normally falls back to `primary`. If that model is unavailable or
returns an invalid selection, the lane records a limitation rather than guessing
arguments. Explicit projections work without a selection model. See
[Deep research](../../use/deep-research.md) for lane selection and evidence behavior.

Select this lane with `colossus research run "QUESTION" --source mcp`, or choose
**MCP connections** under the Research evidence sources in Desktop or VS Code.
Desktop edits these templates under **Global settings → MCP → Edit → Advanced
settings → Research tool projections**. VS Code uses its connected worker's
configuration and needs `mcp.call` in the application's enrolled tool ceiling.

## Configuration and invocation flow

Use the commands in this order:

1. Parse configuration without contacting the MCP server:

    ```bash
    colossus --config .colossus/config.yaml config show
    colossus --config .colossus/config.yaml mcp servers
    ```

2. For OAuth, bootstrap credentials as the operator:

    ```bash
    colossus --config .colossus/config.yaml mcp auth status splunk
    colossus --config .colossus/config.yaml mcp auth login splunk
    ```

    This direct control-plane operation cannot consume a TUI session acknowledgement.
    It needs either globally configured danger acknowledgement or exact environment and
    OAuth-origin grants.

3. Discover released live schemas:

    ```bash
    colossus --config .colossus/config.yaml mcp tools --server splunk
    ```

4. Invoke one exact tool with a JSON object:

    ```bash
    colossus --config .colossus/config.yaml --approval-mode ask \
      mcp call splunk splunk_get_indexes '{}'
    ```

Use `@path` in place of inline JSON to read arguments from a policy-readable file.
`mcp servers` is a safe configuration summary and does not launch or contact the
server. Discovery and invocation are separately authorized effects.

## Security behavior

| Boundary | Stdio | Streamable HTTP |
| --- | --- | --- |
| Effect type | Process | Network |
| Identity | Exact executable and working directory | Exact endpoint and authorized origin |
| Credentials | Cleared child environment populated from declared references | Permit-time static header or persisted OAuth token |
| TLS | Owned by the child process | Colossus-owned pinned client and shared CA bundle |
| Response | Bounded JSON-RPC on stdout | Bounded JSON or SSE |
| Session | One initialized process per complete operation | 2026 sessionless discovery; 2025 initialized compatibility session |

Configured credential values are hard-redacted from released schemas, results, errors,
policy input, diagnostics, and audit evidence. If discovery itself contains one of the
configured secret values, Colossus rejects the page rather than releasing it.

The remote client disables ambient proxies and automatic redirects, pins DNS resolution,
rejects an unexpected endpoint, and validates exact response media types. Every result
remains quarantined until post-effect policy permits release.

An MCP server is still an external authority. Tool descriptions, schemas, and results
are untrusted input. Explicit tool selection reduces the consequences of a compromised
or unexpectedly upgraded server; wildcard selection intentionally broadens that trust.

## Common configuration mistakes

| Symptom | Check |
| --- | --- |
| A stdio command is rejected at startup | Use an absolute configured executable; under isolation also add that exact path to `sandbox.executables` |
| The working directory is denied | Add a containing read/write filesystem grant; the selected workspace is used when the field is omitted |
| A stdio environment mapping is denied | Grant the child variable name and map it to a valid `env:HOST_VARIABLE` reference |
| A remote credential reference is denied under isolation | Grant the referenced host variable itself in `sandbox.environment` |
| A remote URL is rejected under isolation | Remove credentials, query, and fragment; use HTTPS outside exact loopback development |
| The endpoint is still denied under isolation | Add its exact origin to `sandbox.networkDestinations`; CA trust alone is not authorization |
| Enterprise TLS still fails | Configure `network.caBundlePath` and restart; stdio children need their own trust configuration |
| OAuth discovery is denied | Globally configure danger acknowledgement, or authorize every actual protected-resource, authorization, and token origin plus the client-secret environment name |
| `auth status` is true but calls return unauthorized | Status checks local token presence only; log in again or review remote revocation/scopes |
| OAuth login times out | Confirm the registered callback is the exact configured loopback URL, or use `--manual` |
| A tool is absent from discovery | Add the exact name or a matching star pattern; use `allowedTools: ["*"]` for all tools |
| Wildcard configuration is rejected | `"*"` must be the sole entry and is not accepted in Agent Plugin declarations |
| A call fails argument validation | Rediscover the live schema and send a JSON object matching it |
| Discovery fails after a server update | Inspect invalid names, duplicate tools, schemas, descriptions, pagination, or limit overruns |
| A server-specific bound is rejected | It may only narrow the sandbox timeout/output cap; output must remain at least 1,024 bytes |
| A 2025 remote server omits `Mcp-Session-Id` | Review the server and set `allowStateless: true`; 2026 never requires a session ID |
| A call reports `OutcomeUnknown` | Inspect the remote system before retrying; Colossus will not guess whether the tool executed |

Return to the [configuration overview](../configuration.md).
