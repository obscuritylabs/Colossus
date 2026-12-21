import { beforeEach, describe, expect, it, vi } from "vitest";

const tauri = vi.hoisted(() => ({
  invoke: vi.fn(),
  channels: [] as Array<{ onmessage: ((message: unknown) => void) | null }>,
}));

vi.mock("@tauri-apps/api/core", () => ({
  invoke: tauri.invoke,
  Channel: class {
    onmessage: ((message: unknown) => void) | null = null;

    constructor() {
      tauri.channels.push(this);
    }
  },
}));

import {
  addExternalTarget,
  alwaysOnStatus,
  applyRepositoryConfiguration,
  applySpaceConfiguration,
  applyManagedModelConfiguration,
  beginManagedMcpOAuth,
  archiveThread,
  cancelRun,
  cancelConversationExport,
  exportConversation,
  checkDesktopUpdate,
  closeTerminal,
  codexAuthLogin,
  codexAuthLogout,
  codexAuthStatus,
  configureManagedRuntime,
  completeManagedMcpOAuth,
  connectColossus,
  createManagedCredential,
  createRun,
  desktopReleaseChannel,
  deleteManagedCredential,
  deleteGlobalMcpServer,
  deleteGlobalModel,
  deleteGlobalProvider,
  diagnoseManagedMcpServer,
  diagnoseManagedModel,
  diagnoseManagedProvider,
  diagnoseManagedSearch,
  diagnoseManagedTelemetry,
  enableAlwaysOn,
  getManagedExtensionInventory,
  getManagedConfiguration,
  getWorkspaceGitDiff,
  searchWorkspaceFiles,
  getSessionMap,
  getThreadDelegate,
  getRun,
  installDesktopUpdate,
  inspectRepositoryConfiguration,
  logoutManagedMcpOAuth,
  managedMcpOAuthStatus,
  listWorkspaceDirectory,
  listRuns,
  listSetupPackages,
  listThreads,
  getActivityStatistics,
  listSessionActivity,
  notifyBackground,
  openTerminal,
  pauseAlwaysOn,
  resizeTerminal,
  reenterManagedCredential,
  rotateManagedCredential,
  restoreThread,
  removeExternalTarget,
  readWorkspaceFile,
  respondInteraction,
  resolvePluginSelection,
  runManagedSelfTest,
  selectTarget,
  setApprovalMode,
  setTerminalEnabled,
  saveGlobalDefaults,
  saveSpaceConfiguration,
  showTerminalWindow,
  signalTerminal,
  upsertGlobalMcpServer,
  upsertGlobalModel,
  upsertGlobalProvider,
  upsertGlobalSearchProvider,
  upsertGlobalTelemetryProfile,
  watchRun,
  wakeAlwaysOn,
  writeTerminal,
} from "./api";
import type {
  ApplyManagedModelConfigurationRequest,
  CancelRunRequest,
  ConfigureManagedRuntimeRequest,
  CreateRunRequest,
  GetRunRequest,
  ListRunsRequest,
  RespondInteractionRequest,
  ThreadLifecycleRequest,
  WatchRunRequest,
} from "./types";

describe("desktop API target routing", () => {
  beforeEach(() => {
    tauri.invoke.mockReset();
    tauri.invoke.mockResolvedValue(undefined);
    tauri.channels.length = 0;
  });

  it("shares a setup read until dispatch but never reuses a pending reply", async () => {
    let release!: () => void;
    const pending = new Promise<never[]>((resolve) => {
      release = () => resolve([]);
    });
    tauri.invoke.mockReturnValueOnce(pending).mockResolvedValueOnce([]);
    const first = listSetupPackages();
    expect(listSetupPackages()).toBe(first);
    await Promise.resolve();

    const recent = listSetupPackages();
    expect(recent).not.toBe(first);
    await expect(recent).resolves.toEqual([]);
    release();
    await expect(first).resolves.toEqual([]);
    expect(tauri.invoke).toHaveBeenCalledTimes(2);
  });

  it("keeps Always On writes bound to the reviewed target, epoch and revision", async () => {
    const dto = {
      session_id: "session-1",
      enabled: true,
      revision: 5,
      next_wake_at: "2026-11-16T12:30:00Z",
      pending: {
        id: "wake-1",
        requested_at: "2026-11-16T12:01:00Z",
        trigger: "manual",
      },
      last_wake: {
        id: "wake-0",
        completed_at: "2026-11-16T12:00:00Z",
        status: "outcome_unknown",
      },
    };
    tauri.invoke.mockResolvedValueOnce({ selectionEpoch: 3, profile: dto });
    await expect(alwaysOnStatus("space-1")).resolves.toEqual({
      selectionEpoch: 3,
      profile: dto,
    });
    expect(tauri.invoke).toHaveBeenLastCalledWith("desktop_always_on_status", {
      targetId: "space-1",
    });

    tauri.invoke.mockResolvedValue(dto);
    await enableAlwaysOn("space-1", 3, "session-1", 0);
    expect(tauri.invoke).toHaveBeenLastCalledWith("desktop_always_on_enable", {
      targetId: "space-1",
      selectionEpoch: 3,
      sessionId: "session-1",
      expectedRevision: 0,
    });
    await enableAlwaysOn("space-1", 3, "session-2", 5);
    expect(tauri.invoke).toHaveBeenLastCalledWith("desktop_always_on_enable", {
      targetId: "space-1",
      selectionEpoch: 3,
      sessionId: "session-2",
      expectedRevision: 5,
    });
    await pauseAlwaysOn("space-1", 3, 5);
    expect(tauri.invoke).toHaveBeenLastCalledWith("desktop_always_on_pause", {
      targetId: "space-1",
      selectionEpoch: 3,
      expectedRevision: 5,
    });
    await wakeAlwaysOn("space-1", 3, 5);
    expect(tauri.invoke).toHaveBeenLastCalledWith("desktop_always_on_wake", {
      targetId: "space-1",
      selectionEpoch: 3,
      expectedRevision: 5,
    });
  });

  it("passes bounded notification content to the native notification command", async () => {
    const content = {
      threadTitle: "Deploy service",
      outputPreview: "Deployment checks passed.",
    };
    await notifyBackground("work_completed", "run-1", content);
    expect(tauri.invoke).toHaveBeenCalledWith("notify_background", {
      kind: "work_completed",
      runId: "run-1",
      content,
    });
  });

  it("passes the visible appearance to native credential entry without secret fields", async () => {
    vi.stubGlobal("document", {
      documentElement: {
        getAttribute: (name: string) =>
          name === "data-theme"
            ? "light"
            : name === "data-text-size"
              ? "large"
              : null,
      },
    });
    try {
      const request = {
        expectedRevision: 1,
        credentialId: "existing-credential",
      };
      await reenterManagedCredential(request);
      expect(tauri.invoke).toHaveBeenCalledWith("reenter_managed_credential", {
        request,
        appearance: { colorScheme: "light", textSize: "large" },
      });
    } finally {
      vi.unstubAllGlobals();
    }
  });

  it("deletes a global MCP resource with its reviewed revision", async () => {
    const snapshot = { globalConfiguration: { revision: 8, mcpServers: [] } };
    tauri.invoke.mockResolvedValue(snapshot);
    const request = { expectedRevision: 7, resourceId: "mcp-resource-1" };
    await expect(deleteGlobalMcpServer(request)).resolves.toEqual(snapshot);
    expect(tauri.invoke).toHaveBeenCalledWith("delete_global_mcp_server", {
      request,
    });
  });

  it.each([
    ["model", deleteGlobalModel],
    ["provider", deleteGlobalProvider],
  ] as const)(
    "deletes a global %s by identity with its reviewed revision",
    async (kind, remove) => {
      const request = { expectedRevision: 7, resourceId: "catalog-resource-1" };
      await remove(request);
      expect(tauri.invoke).toHaveBeenCalledWith(`delete_global_${kind}`, {
        request,
      });
    },
  );

  it("captures queued mentions through the native shared parser before delivery", async () => {
    await resolvePluginSelection("space-1", "@colossus/coding work", [
      "colossus/security-review",
    ]);
    expect(tauri.invoke).toHaveBeenCalledWith("resolve_plugin_selection", {
      targetId: "space-1",
      request: {
        prompt: "@colossus/coding work",
        pluginSkillIds: ["colossus/security-review"],
      },
    });
  });

  it("routes MCP diagnostics and OAuth through native commands", async () => {
    await diagnoseManagedMcpServer("space-1", "docs");
    await managedMcpOAuthStatus("space-1", "docs");
    await beginManagedMcpOAuth("space-1", "docs");
    await completeManagedMcpOAuth(
      "space-1",
      "docs",
      "http://127.0.0.1:8765/callback?code=opaque",
    );
    await logoutManagedMcpOAuth("space-1", "docs");
    await diagnoseManagedProvider("space-1", "openapi");
    await diagnoseManagedModel("space-1", "primary");
    await diagnoseManagedSearch("space-1", "research");
    await diagnoseManagedTelemetry("space-1", "production-otlp");
    await getManagedExtensionInventory("space-1");

    expect(tauri.invoke.mock.calls).toEqual([
      [
        "diagnose_managed_mcp_server",
        { request: { spaceId: "space-1", server: "docs" } },
      ],
      [
        "managed_mcp_oauth_status",
        { request: { spaceId: "space-1", server: "docs" } },
      ],
      [
        "begin_managed_mcp_oauth",
        { request: { spaceId: "space-1", server: "docs" } },
      ],
      [
        "complete_managed_mcp_oauth",
        {
          request: {
            spaceId: "space-1",
            server: "docs",
            callbackUrl: "http://127.0.0.1:8765/callback?code=opaque",
          },
        },
      ],
      [
        "logout_managed_mcp_oauth",
        { request: { spaceId: "space-1", server: "docs" } },
      ],
      [
        "diagnose_managed_provider",
        { request: { spaceId: "space-1", profile: "openapi" } },
      ],
      [
        "diagnose_managed_model",
        { request: { spaceId: "space-1", profile: "primary" } },
      ],
      [
        "diagnose_managed_search",
        { request: { spaceId: "space-1", role: "research" } },
      ],
      [
        "diagnose_managed_telemetry",
        { request: { spaceId: "space-1", profile: "production-otlp" } },
      ],
      ["get_managed_extension_inventory", { request: { spaceId: "space-1" } }],
    ]);
  });

  it("keeps repository inspection and credential mapping in native commands", async () => {
    await inspectRepositoryConfiguration("space-opaque-1");
    await applyRepositoryConfiguration({
      spaceId: "space-opaque-1",
      expectedSha256: "a".repeat(64),
      credentialMappings: {
        "env:OPENAI_API_KEY": "credential-opaque-1",
      },
      conflictDecisions: {
        "provider:primary": {
          action: "rename",
          renamedSourceId: "primary-imported",
        },
      },
    });

    expect(tauri.invoke.mock.calls).toEqual([
      [
        "inspect_repository_configuration",
        { request: { spaceId: "space-opaque-1" } },
      ],
      [
        "apply_repository_configuration",
        {
          request: {
            spaceId: "space-opaque-1",
            expectedSha256: "a".repeat(64),
            credentialMappings: {
              "env:OPENAI_API_KEY": "credential-opaque-1",
            },
            conflictDecisions: {
              "provider:primary": {
                action: "rename",
                renamedSourceId: "primary-imported",
              },
            },
          },
        },
      ],
    ]);
    expect(JSON.stringify(tauri.invoke.mock.calls)).not.toContain(
      "secretValue",
    );
  });

  it("passes an explicit target ID to every run mutation and read", async () => {
    const targetId = "target-opaque-7";
    const create: CreateRunRequest = {
      prompt: "Inspect this workspace",
      role: "primary",
      mode: "execute",
      maxTurns: 4,
      idempotencyKey: "create-key",
    };
    const get: GetRunRequest = {
      runId: "run-1",
      discoveryProof: "opaque-discovery",
      continuationProof: "opaque-continuation",
    };
    const list: ListRunsRequest = { pageToken: "", historyReplacement: true };
    const cancel: CancelRunRequest = {
      runId: "run-1",
      idempotencyKey: "cancel-key",
      discoveryProof: "opaque-discovery",
    };
    const archive: ThreadLifecycleRequest = {
      runId: "run-1",
      idempotencyKey: "archive-key",
      discoveryProof: "opaque-discovery",
    };
    const restore: ThreadLifecycleRequest = {
      runId: "run-1",
      idempotencyKey: "restore-key",
      discoveryProof: "opaque-discovery",
    };
    const respond: RespondInteractionRequest = {
      runId: "run-1",
      interactionId: "interaction-1",
      etag: "etag-1",
      idempotencyKey: "response-key",
      discoveryProof: "opaque-discovery",
      response: {
        type: "approval",
        approved: false,
        requestHash: "request-hash",
      },
    };

    await createRun(targetId, create);
    await getRun(targetId, get);
    await listRuns(targetId, list);
    await listThreads(targetId, { pageToken: "" });
    await cancelRun(targetId, cancel);
    await archiveThread(targetId, archive);
    await restoreThread(targetId, restore);
    await respondInteraction(targetId, respond);

    expect(tauri.invoke.mock.calls).toEqual([
      ["create_run", { targetId, request: create }],
      ["get_run", { targetId, request: get }],
      ["list_runs", { targetId, request: list }],
      ["list_threads", { targetId, request: { pageToken: "" } }],
      ["cancel_run", { targetId, request: cancel }],
      ["archive_thread", { targetId, request: archive }],
      ["restore_thread", { targetId, request: restore }],
      ["respond_interaction", { targetId, request: respond }],
    ]);
  });

  it("requests statistics for a proved session or the selected workspace", async () => {
    const session = {
      sourceRunId: "released-run",
      discoveryProof: "opaque-discovery",
    };
    await getActivityStatistics("selected-target", session);
    await getActivityStatistics("selected-target", {});
    expect(tauri.invoke.mock.calls).toEqual([
      [
        "get_activity_statistics",
        { targetId: "selected-target", request: session },
      ],
      ["get_activity_statistics", { targetId: "selected-target", request: {} }],
    ]);
  });

  it("forwards opaque receipts for session activity and map inspection", async () => {
    const request = {
      sourceRunId: "old-source",
      pageToken: "activity-cursor",
      discoveryProof: "opaque-discovery",
    };
    await listSessionActivity("selected-target", request);
    await getSessionMap("old-source", "opaque-discovery");
    expect(tauri.invoke.mock.calls).toEqual([
      ["list_session_activity", { targetId: "selected-target", request }],
      [
        "get_session_map",
        { sourceRunId: "old-source", discoveryProof: "opaque-discovery" },
      ],
    ]);
  });

  it("routes a watch through the selected target and a private event channel", async () => {
    const request: WatchRunRequest = {
      runId: "run-9",
      afterSequence: 17,
      discoveryProof: "opaque-discovery",
    };
    const handleEvent = vi.fn();

    const watching = watchRun("target-opaque-9", request, handleEvent);

    expect(tauri.channels).toHaveLength(1);
    const complete = { type: "complete", runId: request.runId };
    tauri.channels[0]?.onmessage?.(complete);
    await watching;
    expect(handleEvent).toHaveBeenCalledWith(complete);
    expect(tauri.invoke).toHaveBeenCalledWith("watch_run", {
      targetId: "target-opaque-9",
      request,
      onEvent: tauri.channels[0],
    });
  });

  it("waits for ordered channel delivery after the watch command resolves", async () => {
    const handler = vi.fn();
    const finished = vi.fn();
    const request = { runId: "large", afterSequence: 0 };
    const watch = watchRun("target", request, handler).then(finished);
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(finished).not.toHaveBeenCalled();
    const update = {
      type: "update",
      update: {
        runId: "large",
        sequence: 1,
        update: { type: "output_delta", delta: "x".repeat(9000) },
      },
    };
    const complete = { type: "complete", runId: "large" };
    tauri.channels[0]?.onmessage?.(update);
    tauri.channels[0]?.onmessage?.(complete);
    await watch;
    tauri.channels[0]?.onmessage?.(update);
    expect(handler.mock.calls).toEqual([[update], [complete]]);
    expect(finished).toHaveBeenCalledOnce();
  });

  it("bounds missing channel completion after successful invocation only", async () => {
    vi.useFakeTimers();
    try {
      const request = { runId: "run", afterSequence: 0 };
      const handler = vi.fn();
      let release!: () => void;
      tauri.invoke.mockImplementationOnce(
        () =>
          new Promise<void>((resolve) => {
            release = resolve;
          }),
      );
      const watch = watchRun("target", request, handler);
      await vi.advanceTimersByTimeAsync(60_000);
      expect(vi.getTimerCount()).toBe(0);
      const failed = expect(watch).rejects.toMatchObject({
        detail: {
          code: "watch_delivery_timeout",
          retryable: true,
          outcomeUnknown: false,
        },
      });
      release();
      await vi.runAllTimersAsync();
      await failed;
      tauri.channels[0]?.onmessage?.({ type: "complete", runId: "run" });
      expect(handler).not.toHaveBeenCalled();
      expect(vi.getTimerCount()).toBe(0);
    } finally {
      vi.useRealTimers();
    }
  });

  it("propagates a rejected watch immediately and releases the failed channel", async () => {
    tauri.invoke.mockRejectedValueOnce(new Error("private transport detail"));
    const handler = vi.fn();
    await expect(
      watchRun("target", { runId: "failed", afterSequence: 0 }, handler),
    ).rejects.toMatchObject({ detail: { code: "desktop_request_failed" } });
    tauri.channels[0]?.onmessage?.({ type: "complete", runId: "failed" });
    expect(handler).not.toHaveBeenCalled();
  });

  it("uses null only for the intentional default-target connection path", async () => {
    await connectColossus();
    await connectColossus("external-opaque-1");

    expect(tauri.invoke.mock.calls).toEqual([
      ["connect_colossus", { targetId: null }],
      ["connect_colossus", { targetId: "external-opaque-1" }],
    ]);
  });

  it("keeps setup, target selection, and terminal consent arguments typed", async () => {
    const request: ConfigureManagedRuntimeRequest = {
      workspaceId: "workspace-opaque-2",
      providerKind: "openai_responses",
      model: "gpt-5",
      accessProfile: "development",
      executionBoundary: "workspace_isolated",
      replaceCredential: false,
    };

    await configureManagedRuntime(request);
    await runManagedSelfTest();
    await getSessionMap("run-session-map");
    await getThreadDelegate("run-parent", "agent-child");
    await selectTarget("managed-local");
    await setApprovalMode("risk_auto");
    await setTerminalEnabled(true);
    await showTerminalWindow("colossus_tui");
    await showTerminalWindow("shell");
    await showTerminalWindow("colossus_tui", {
      sessionId: "session-1",
      planId: "plan-1",
    });

    expect(tauri.invoke.mock.calls).toEqual([
      [
        "configure_managed_runtime",
        {
          request,
          appearance: { colorScheme: "system", textSize: "comfortable" },
        },
      ],
      ["run_managed_self_test", undefined],
      ["get_session_map", { sourceRunId: "run-session-map" }],
      [
        "get_thread_delegate",
        { parentRunId: "run-parent", jobId: "agent-child" },
      ],
      ["select_target", { targetId: "managed-local" }],
      ["set_approval_mode", { approvalMode: "risk_auto" }],
      ["set_terminal_enabled", { enabled: true }],
      ["show_terminal_window", { request: { kind: "colossus_tui" } }],
      ["show_terminal_window", { request: { kind: "shell" } }],
      [
        "show_terminal_window",
        {
          request: {
            kind: "colossus_tui",
            sessionId: "session-1",
            planId: "plan-1",
          },
        },
      ],
    ]);
  });

  it("applies provider and model collections without renderer credential values", async () => {
    const request: ApplyManagedModelConfigurationRequest = {
      workspaceId: "workspace-opaque-2",
      providers: [
        {
          profile: "local-provider",
          providerKind: "openai_compatible",
          baseUrl: "http://127.0.0.1:11434/v1",
          timeoutMs: 30_000,
          credentialAction: "none",
        },
      ],
      models: [
        {
          profile: "primary",
          providerProfile: "local-provider",
          model: "local-model",
          contextWindowTokens: 32_768,
          maxOutputTokens: 4_096,
          reasoningEffort: null,
          capabilities: {
            toolCalls: "off",
            streaming: "off",
            imageInputs: "off",
          },
        },
      ],
      roles: { primary: "primary", context_summarizer: "primary" },
      accessProfile: "minimal",
      executionBoundary: "offline_isolated",
    };

    await applyManagedModelConfiguration(request);

    expect(tauri.invoke).toHaveBeenCalledWith(
      "apply_managed_model_configuration",
      {
        request,
        appearance: { colorScheme: "system", textSize: "comfortable" },
      },
    );
    expect(JSON.stringify(request)).not.toContain("apiKey");
    expect(JSON.stringify(request)).not.toContain("credentialId");
  });

  it("invokes only native Codex account commands without renderer credentials", async () => {
    await codexAuthStatus();
    await codexAuthLogin();
    await codexAuthLogout();

    expect(tauri.invoke.mock.calls.slice(-3)).toEqual([
      ["codex_auth_status", undefined],
      ["codex_auth_login", undefined],
      ["codex_auth_logout", undefined],
    ]);
  });

  it("routes managed settings revisions through native commands without secrets", async () => {
    const defaults = {
      expectedRevision: 4,
      accessProfile: "development" as const,
      executionBoundary: "workspace_isolated" as const,
      terminalEnabled: false,
      fieldOverrides: [{ fieldId: "runtime.maxTurns", value: 12 }],
    };
    const mcp = {
      expectedRevision: 5,
      resourceId: null,
      label: "docs",
      server: {
        name: "docs",
        transport: "streamable_http" as const,
        command: null,
        args: [],
        workingDirectory: null,
        environmentCredentials: {},
        url: "https://mcp.example.test",
        headers: {},
        credentialHeaders: {
          Authorization: {
            scheme: "Bearer",
            credentialId: "credential-opaque-1",
          },
        },
        allowStateless: false,
        oauth: null,
        allowedTools: ["search", "read_document"],
        researchTools: [],
        timeoutMs: 30_000,
        maxOutputBytes: 1_048_576,
      },
    };
    const space = {
      expectedGlobalRevision: 6,
      spaceId: "space-opaque-1",
      accessProfileOverride: null,
      executionBoundaryOverride: "offline_isolated" as const,
      terminalEnabledOverride: null,
      fieldOverrides: [],
      selectedProviderResourceIds: ["provider-opaque-1"],
      selectedModelResourceIds: ["model-opaque-1"],
      selectedMcpResourceIds: ["mcp-opaque-1"],
      selectedSearchResourceIds: ["search-opaque-1"],
      selectedTelemetryResourceId: "telemetry-opaque-1",
      searchRoles: { agent: "search-main", research: "search-main" },
      modelRoles: { primary: "primary" },
      credentialOverrides: {
        "credential-slot-1": "credential-opaque-1",
      },
    };

    await getManagedConfiguration();
    await saveGlobalDefaults(defaults);
    await upsertGlobalMcpServer(mcp);
    const provider = {
      expectedRevision: 6,
      resourceId: null,
      label: "OpenAPI",
      provider: {
        profile: "openapi",
        kind: "openai_compatible" as const,
        baseUrl: "https://llm.example.test/v1",
        credentialId: "credential-opaque-1",
        timeoutMs: 30_000,
      },
    };
    const model = {
      expectedRevision: 7,
      resourceId: null,
      label: "Primary",
      model: {
        profile: "primary",
        providerProfile: "openapi",
        model: "gpt-compatible",
        contextWindowTokens: 128_000,
        maxOutputTokens: 16_384,
        capabilities: {
          toolCalls: "on" as const,
          streaming: "on" as const,
          imageInputs: "off" as const,
        },
        reasoningEffort: null,
      },
    };
    await upsertGlobalProvider(provider);
    await upsertGlobalModel(model);
    const search = {
      expectedRevision: 8,
      resourceId: null,
      label: "Search",
      search: {
        profile: "search-main",
        kind: "searxng" as const,
        endpoint: "https://search.example.test/search",
        credentialId: "credential-opaque-1",
        authHeader: "X-Search-Key",
        timeoutMs: 30_000,
      },
    };
    await upsertGlobalSearchProvider(search);
    const telemetry = {
      expectedRevision: 9,
      resourceId: null,
      label: "Local collector",
      telemetry: {
        name: "colossus-desktop",
        endpoint: "http://127.0.0.1:4317",
        protocol: "grpc" as const,
        timeoutMs: 10_000,
        tracesEnabled: true,
        traceSampleRatioMillionths: 100_000,
        metricsEnabled: true,
        metricExportIntervalMs: 60_000,
        logsOtlp: true,
        logsStdoutJson: false,
        journalPayloads: "metadata" as const,
        acknowledgeSensitiveContent: false,
        acknowledgeInsecureTransport: false,
        resourceAttributes: { "service.namespace": "colossus" },
      },
    };
    await upsertGlobalTelemetryProfile(telemetry);
    await saveSpaceConfiguration(space);
    await applySpaceConfiguration(space.spaceId);
    await createManagedCredential({
      expectedRevision: 6,
      label: "Docs token",
      kind: "bearer_token",
    });
    await rotateManagedCredential({
      expectedRevision: 7,
      credentialId: "credential-opaque-1",
    });
    await deleteManagedCredential({
      expectedRevision: 8,
      credentialId: "credential-opaque-1",
    });
    await reenterManagedCredential({
      expectedRevision: 9,
      credentialId: "credential-opaque-1",
    });

    expect(tauri.invoke.mock.calls.slice(-13)).toEqual([
      ["get_managed_configuration", undefined],
      ["save_global_defaults", { request: defaults }],
      ["upsert_global_mcp_server", { request: mcp }],
      ["upsert_global_provider", { request: provider }],
      ["upsert_global_model", { request: model }],
      ["upsert_global_search_provider", { request: search }],
      ["upsert_global_telemetry_profile", { request: telemetry }],
      ["save_space_configuration", { request: space }],
      ["apply_space_configuration", { spaceId: space.spaceId }],
      [
        "create_managed_credential",
        {
          appearance: { colorScheme: "system", textSize: "comfortable" },
          request: {
            expectedRevision: 6,
            label: "Docs token",
            kind: "bearer_token",
          },
        },
      ],
      [
        "rotate_managed_credential",
        {
          appearance: { colorScheme: "system", textSize: "comfortable" },
          request: {
            expectedRevision: 7,
            credentialId: "credential-opaque-1",
          },
        },
      ],
      [
        "delete_managed_credential",
        {
          request: {
            expectedRevision: 8,
            credentialId: "credential-opaque-1",
          },
        },
      ],
      [
        "reenter_managed_credential",
        {
          appearance: { colorScheme: "system", textSize: "comfortable" },
          request: { expectedRevision: 9, credentialId: "credential-opaque-1" },
        },
      ],
    ]);

    const payload = JSON.stringify(tauri.invoke.mock.calls.slice(-13));
    expect(payload).not.toContain("secretValue");
    expect(payload).not.toContain("apiKey");
    expect(payload).not.toContain("clientSecret");
    expect(payload).not.toContain("accessToken");
  });

  it("reads the native compile-time release channel without renderer input", async () => {
    await desktopReleaseChannel();

    expect(tauri.invoke).toHaveBeenCalledWith(
      "desktop_release_channel",
      undefined,
    );
  });

  it("keeps update checks and installation behind explicit native commands", async () => {
    await checkDesktopUpdate();
    await installDesktopUpdate();

    expect(tauri.invoke.mock.calls).toEqual([
      ["check_desktop_update", undefined],
      ["install_desktop_update", undefined],
    ]);
  });

  it("enrolls and removes external targets through opaque native commands", async () => {
    await addExternalTarget();
    await removeExternalTarget("01968a3e-0ab3-7f10-bb27-4eadbd550007");

    expect(tauri.invoke.mock.calls).toEqual([
      ["add_external_target", undefined],
      [
        "remove_external_target",
        { targetId: "01968a3e-0ab3-7f10-bb27-4eadbd550007" },
      ],
    ]);
  });

  it("uses opaque session arguments for the fixed terminal command surface", async () => {
    tauri.invoke.mockResolvedValueOnce({ sessionId: "terminal-session-1" });
    const handleEvent = vi.fn();

    await expect(
      openTerminal(
        "workspace-opaque-1",
        7,
        "colossus_tui",
        24,
        80,
        handleEvent,
      ),
    ).resolves.toBe("terminal-session-1");
    await writeTerminal("terminal-session-1", "aGk=");
    await resizeTerminal("terminal-session-1", 30, 100);
    await signalTerminal("terminal-session-1", "interrupt");
    await closeTerminal("terminal-session-1");

    expect(tauri.channels[0]?.onmessage).toBe(handleEvent);
    expect(tauri.invoke.mock.calls).toEqual([
      [
        "open_terminal",
        {
          request: {
            workspaceId: "workspace-opaque-1",
            contextGeneration: 7,
            kind: "colossus_tui",
            rows: 24,
            cols: 80,
          },
          onEvent: tauri.channels[0],
        },
      ],
      [
        "write_terminal",
        {
          request: {
            sessionId: "terminal-session-1",
            dataBase64: "aGk=",
          },
        },
      ],
      [
        "resize_terminal",
        {
          request: { sessionId: "terminal-session-1", rows: 30, cols: 100 },
        },
      ],
      [
        "signal_terminal",
        {
          request: { sessionId: "terminal-session-1", signal: "interrupt" },
        },
      ],
      ["close_terminal", { request: { sessionId: "terminal-session-1" } }],
    ]);
  });

  it("keeps workspace browsing relative and bound to the opaque workspace ID", async () => {
    await listWorkspaceDirectory("workspace-opaque-1", "apps/desktop/src");
    await readWorkspaceFile("workspace-opaque-1", "apps/desktop/src/App.tsx");

    expect(tauri.invoke.mock.calls).toEqual([
      [
        "list_workspace_directory",
        {
          request: {
            workspaceId: "workspace-opaque-1",
            path: "apps/desktop/src",
          },
        },
      ],
      [
        "read_workspace_file",
        {
          request: {
            workspaceId: "workspace-opaque-1",
            path: "apps/desktop/src/App.tsx",
          },
        },
      ],
    ]);
    expect(JSON.stringify(tauri.invoke.mock.calls)).not.toContain(
      "/Users/alex",
    );
  });
});

describe("workspace inspection requests", () => {
  it("sends only workspace identity, scoped path and native comparison selection", async () => {
    await getWorkspaceGitDiff("workspace", "src/main.rs", {
      repositoryId: "native-handle",
      source: "commit",
      commitId: "listed-sha",
    });
    expect(tauri.invoke).toHaveBeenLastCalledWith("get_workspace_git_diff", {
      request: {
        workspaceId: "workspace",
        path: "src/main.rs",
        repositoryId: "native-handle",
        source: "commit",
        commitId: "listed-sha",
      },
    });
    await searchWorkspaceFiles("workspace", "src/main");
    expect(tauri.invoke).toHaveBeenLastCalledWith("search_workspace_files", {
      request: { workspaceId: "workspace", query: "src/main" },
    });
  });
});

describe("conversation transcript export boundary", () => {
  it("sends a run receipt and format without paths or renderer transcript content", async () => {
    const progress = vi.fn();
    await exportConversation(
      "selected-target",
      "discovered-run",
      "opaque-receipt",
      {
        operationId: "operation-one",
        format: "markdown",
        destination: "save",
        signal: new AbortController().signal,
        onProgress: progress,
      },
    );
    expect(tauri.invoke).toHaveBeenLastCalledWith("export_conversation", {
      targetId: "selected-target",
      request: {
        action: "start",
        operationId: "operation-one",
        runId: "discovered-run",
        discoveryProof: "opaque-receipt",
        format: "markdown",
        destination: "save",
      },
      onProgress: tauri.channels.at(-1),
    });
    tauri.channels
      .at(-1)
      ?.onmessage?.({ phase: "reading", pagesRead: 20, messagesRead: 45 });
    expect(progress).toHaveBeenCalledWith({
      phase: "reading",
      pagesRead: 20,
      messagesRead: 45,
    });
    await cancelConversationExport("selected-target", "operation-one");
    expect(tauri.invoke).toHaveBeenLastCalledWith("export_conversation", {
      targetId: "selected-target",
      request: { action: "cancel", operationId: "operation-one" },
      onProgress: tauri.channels.at(-1),
    });
  });
});
