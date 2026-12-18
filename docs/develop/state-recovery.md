---
title: State and recovery
description: Canonical journal, projections, indexes, checkpoints, worker lease, and unknown-outcome recovery invariants.
audience: developer
type: concept
---

# State and recovery

The journal is authoritative. Application aggregates reconstruct from immutable
events. Protected storage encrypts event payloads; keyless storage keeps canonical
plaintext while retaining payload hashes and the record chain. Projections, indexes,
and exported evidence can improve discovery or operations, but they never replace
canonical history.

## Canonical append

Each event has stream identity/version, global sequence, actor and lineage, payload
protection metadata, plaintext hash, previous chain hash, and current chain hash. Appends
optimistically validate stream versions. redb and SQLite commit events, chain head,
outbox work, and local metadata atomically. SQLite uses indexed tables for global
sequence, stream/version, pending outbox work, and projection keys. Both adapters use
the same event envelope and payload authentication. SQLite binds its signed
checkpoints and external anchor to its database identity.
PostgreSQL locks the chain-head row for one runtime namespace and commits
the equivalent records in one transaction. Every event, stream, outbox, projection and
metadata key carries that namespace; the default empty namespace preserves existing
standalone journals. A hosted execution fence checks its lease generation inside each
write transaction, so an expired or superseded owner cannot commit canonical state.

Protected journals use authenticated encryption, signed checkpoints, and a separately
protected secure anchor to detect record mutation and consistent tail truncation.
Keyless journals store plaintext payloads and disable signed checkpoints and the secure
anchor while retaining payload and record-chain verification. With protected storage,
startup defaults to incremental verification: a version-two anchor attests a previously
verified prefix, startup authenticates the checkpoint boundary, and then verifies only
the contiguous tail. A legacy, absent, quarantined, or incompatible anchor triggers one
complete bootstrap replay before a new attestation is trusted. Keyless incremental
startup instead checks bounded local head, hash, index, outbox, and projection
relationships without replaying historical payloads. Full startup mode and
`audit verify` replay every event. Corruption in a protected journal's anchored prefix is
detected when that record is decoded and verified and by every explicit full audit;
deterministic failures quarantine the anchor and make the runtime read-only. Startup
repairs only narrowly defined interrupted checkpoint metadata when the complete journal
still proves the advanced anchor safe.

Shared hosted runtimes receive explicit SQL storage, stable namespace identity and an
execution fence before opening. They derive journal/signing keys from separate external
masters and retain secure anchors in an independently administered HTTPS authority with
its own encrypted PostgreSQL database. Runtime SQL rollback cannot roll that authority
back. A stale owner cannot release effect output; unresolved started effects remain
unknown after takeover. The new owner rebuilds its local lexical cache from the durable
projection queue. Native local runtime composition retains its existing protected
storage and local ownership contract.

## Derived state

- Session discovery, work lists, and other projections are rebuildable read models.
- Session discovery reads ordered active and archived summaries from
  `session-catalog-v1`. The same projection maps message sequences to positions in
  canonical session streams. A transcript page reads a bounded range of positions
  and decrypts the messages it needs, including one lookahead at the page boundary.
- Public thread discovery reads `api-thread-catalog-v1`. It keeps one recent row
  per application and session, indexed by the latest run activity. A page reads
  an ordered range and fetches current title overrides in a batch. Protected
  journals encrypt the compact records and authenticate their identities.
  Opening a thread uses its membership index to find and verify the selected
  application's canonical run entries. The run feed supplies detailed history.
- Tantivy stores disposable memory candidate projections, not lifecycle truth.
- Audit exporters consume a durable outbox and expose ciphertext-free evidence.
- Each external-work consumer has an independent optimistic position and retry state.
- `effects-recovery-v1` is a disposable operational view of effects with a durable
  start and no terminal outcome. Its cursor or record set is not recovery authority.
  Startup instead enumerates the journal's indexed `effect:` streams, derives pending
  lifecycles from their canonical tails, and recovers at most 1,024 effects. It never
  scans unrelated global history to infer uncertain effects.

Rebuild replays canonical events. It never imports an unrelated store or turns a
projection into authority.

An upgraded worker can authenticate clients while the thread catalog is behind.
The worker advances it through its durable outbox. A listing can finish a small
tail immediately or schedule background catch-up and report
`thread_index_rebuilding`. The projection position advances atomically with its
rows, so a restart resumes at the last committed batch.

The terminal session catalog also builds from the durable outbox during background
maintenance. Until it is current, terminal discovery reads the existing session summaries
in pages and checks canonical lifecycle records for archive membership. It keeps
one page of summaries and the requested results in memory. A read uses one
summary watermark and retries if the projection advances or an archive record
is newer than that watermark. Unrelated journal appends can continue during
the read. A human preview is available once the ordered catalog has processed
every message for that session.
Reads can advance events committed since open. Writes also make bounded progress
on small pending tails in a populated catalog. Background maintenance handles the
older backlog. Opening a known conversation can use small reverse stream reads
while the catalog catches up. An older cursor may read past newer messages during
this transition.

Once the catalog is current, recent, archived, and latest queries seek directly
to bounded summary rows, and older pages seek to their cursors. Catalog rows
carry session titles and bounded scalar human-message previews. Multipart prompt
text is available from the canonical transcript.

### Interrupting a terminal turn

An attached terminal turn first requests cooperative cancellation. Escalation
interrupts provider HTTP waits after credential acquisition and supported HTTP
tool waits after the gateway records their durable start. These include HTTP
fetches, search, integration calls, and HTTP MCP calls using fixed credentials
without remote Tasks. Owned shell and stdio processes use their supervisor's
stop pipe and cleanup receipt. Credential rotation, remote Tasks, browser and
computer effects, and other bounded tool operations settle through their existing
owners. The terminal shows that settlement is still in progress.

Unconfirmed external effects record an unknown outcome. The agent preserves
terminal tool observations and settles the pending marker and any required
private replay in the same journal batch before the TUI starts another turn.

### Unfinished provider exchanges

Native Messages replay is required state for an unfinished tool exchange. After
provider output passes post-effect release, its private candidate and the pending
tool-turn marker commit together before tool effects begin. The complete assistant
and tool-observation messages, marker completion, and replay settlement then commit
in one journal batch. A failed provider request or cancellation preserves replay
required by committed history.

The private checkpoint retains the prepared request with image artifact references,
never resolved image bytes. Same-session continuation keeps that exact prefix and
appends human guidance without retrieving a new memory prefix or archiving its tool
observations. Route, tool, canonical-history and snapshot bindings remain checked.
A local operator's Execute turn may use the saved interface for that run when the
current route and effort match and the deployment and authorized tool catalog can
recreate the frozen projection. Switching into or out of Workspace-only requires
an explicit selection. The TUI checks the setup before admitting the draft and
displays changes when review is required. Run admission verifies canonical
history, snapshot bindings, and tool authority again.
Protected journals retain both admitted and settled candidates across restart;
keyless custody remains bounded process memory. When a keyless runtime has lost its
checkpoint, an ordinary Execute continuation with a valid committed transcript can
prepare a fresh response from saved evidence. Tool calls and results appear as
untrusted text in the recovery request. The request offers no tools, and recovery
context compaction is transient. Ordinary Execute and delegated jobs can use this
path when exact replay passes its binding checks but exceeds a tool-result, image,
or context budget. Delegated jobs retain their assigned interface and tool ceiling.
If the child has only peer input, bounded recovery keeps its assignment and inbox
updates together or returns a budget error.
The canonical transcript and any active snapshot retain their original authority. A pending tool
turn still requires reconciliation from effect evidence before provider dispatch.

Normal loads respect replay retirement. Recovery of an unfinished legacy exchange
may inspect the immediately preceding protected settled record and restore it only
after canonical and provider bindings validate. It never fabricates private blocks
or repeats tool execution.

### Operator recovery of a tool turn

The native runtime reserves the idle source session while recovery reads saved
evidence. Other sessions can start work during the assessment.
The operator inspects the current turn and confirms the validated session head.
In-place settlement requires the protected candidate admitted for that exact run
and recorded post-release results for every call after its admission. Recovery
validates the canonical prefix, call ordering, replay request, and snapshot before
committing the original assistant and tool observations with the settlement
receipt. The next dispatch applies the ordinary provider and tool authority
checks.

The runtime can create a linked continuation when the original provider exchange
cannot be resumed. The link, bounded conversational text, and effect-review
status commit in one batch against the assessed source revision. Recovery
preserves the source journal and makes no provider or tool calls.

Automatic tool access requires known tool outcomes for the exact admitted turn
and matching gateway records for the effects that started. Managed shell work
also needs a known outcome in the canonical process record. A restarted or
evicted process can still need review. Code Mode parent results and delegation
receipts leave child effects outside this proof. Missing evidence or evidence
beyond the bounded scan keeps the conversation on hold. To verify an existing
hold, the runtime reserves both conversations and rechecks the original linked
revision. Audit events distinguish automatic verification from operator review.

The terminal popup allows explicit review in the linked conversation. A user can
also send one turn with tools paused, including when another terminal records
review concurrently. The runtime applies the ordinary tool policy and approval
checks after verification or review.

### Terminal model cards

Local terminal model card overrides use a bounded canonical snapshot. Opening
the model picker or resolving an explicit saved card reads the newest record in
its indexed stream. Each card binds the configured connection and exact model
identity. Writes use optimistic revisions, and restored discoveries reuse
previously released catalog metadata without requesting the provider. A catalog
refresh supplies new defaults to the editor. Saving the card commits the latest
matching catalog entry alongside the overrides, so active selections use one
durable snapshot.

## Process ownership

File-backed redb and SQLite each permit one writer lease. The worker may own that lease and coordinate
projection, index, trigger, workflow, and child-job drains. Embedded operation is
available only when no valid worker endpoint owns the instance. Ephemeral redb has no
writer lease and intentionally provides no recovery across process exit; it is for
fresh one-shot runs, not durable workers or retryable effects.

### Managed shell sessions

`process-session:<id>` streams record safe ownership and lifecycle metadata. The latest
`process-session-catalog` event indexes at most 256 retained sessions; startup reads
that bounded index and individual canonical tails. Running or starting sessions become
`interrupted` on recovery, with no successful exit code, PID adoption, or automatic
command replay. Released logs are retained only in a bounded runtime buffer; the
session read API reports a gap after restart. Quarantined output never enters this
read model.

A runtime task owns the supervisor, isolated directory, and workspace lease through
cleanup. Run completion stops run-owned and unlaunched sessions; explicitly launched
workspace sessions remain supervised until their original deadline or runtime shutdown.

## Human terminals

Human PTYs are process-local, independently supervised resources, not durable agent
runs or managed `shell.run` sessions. Browser/connector disconnects detach their readers;
bounded host leases retain the same process. Output frames and resize events have
monotonic cursors and a bounded replay window. A fresh emulator cannot reconstruct a
screen from an arbitrary retained suffix; missing history is explicit. An input receipt
lost after dispatch is uncertain and must never trigger automatic command replay.
Worker restart ends sessions and changes the incarnation. Colossus never adopts a
stored PID. [ADR 0011](adr/0011-fleet-human-terminals.md) owns this contract.

## Recovery states

| Condition | Required behavior |
| --- | --- |
| Verification succeeds | Normal reads and effects |
| Chain, checkpoint, anchor, or decryption failure | Read-only recovery; effects blocked |
| Projection behind | Drain from canonical outbox |
| Disposable projection corrupt | Preserve journal, then explicit reset/rebuild |
| Consumer known retryable failure | Durable bounded backoff |
| Consumer unknown delivery | Block implicit retry pending operator reconciliation |
| Effect started without terminal event | Record unknown outcome |
| Workflow interrupted before effect | Reconstruct and resume from durable step state |
| Workflow uncertain after effect | Resume only with exact idempotency or explicit recovery |
| Running child found at startup | Mark interrupted; never silently rerun |

Recovery code must distinguish a known failure from uncertainty. “Try again” is not a
safe default after an external effect may have escaped.

## Test expectation

Port compatibility is executable. In-memory, redb, SQLite, and PostgreSQL implementations run
shared conformance suites for optimistic append, replay, reopening, outbox order, and
projection behavior. Fault tests terminate operations around commit and acknowledgement
boundaries to prove rollback, durable visibility, or explicit uncertainty.

`session_catalog_read_budget` counts reads of protected event payloads during session
discovery, latest selection, transcript paging, and catalog catch-up on both local
engines. `journal_workspace_smoke` starts native processes to cover workspace ownership
and two attached terminals. The `journal_startup_benchmark` CLI example measures the
prompt in a real terminal on fresh and resumed launches. The `journal_benchmark`
example in `colossus-journal-sql` measures the underlying storage operations
independently of terminal startup.

To reproduce the comparison on a local filesystem, set `SCRATCH` to an existing
owner-private temporary directory with space for both journals. The startup harness
seeds 900,000,000 bytes across 1,024 sessions per backend by default. It rotates the
backend order and emits a separate warm-up sample. The usable-prompt measurement
ends when the composer displays probe input. Resume also verifies the latest
session's transcript.

```bash
cargo build --locked --release -p colossus-cli --bin colossus --example journal_startup_benchmark
target/release/examples/journal_startup_benchmark measure target/release/colossus "$SCRATCH" --trials 20
cargo run --locked --release -p colossus-journal-sql --example journal_benchmark -- redb "$SCRATCH" 900000000 encrypted 512
cargo run --locked --release -p colossus-journal-sql --example journal_benchmark -- sqlite "$SCRATCH" 900000000 encrypted 512
```
