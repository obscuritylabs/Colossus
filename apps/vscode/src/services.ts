import { exact, record, validProfile, validEndpoint } from "./catalog.js";

export type Service =
  | {
      kind: "searxng" | "serp_api";
      profile: string;
      endpoint: string;
      agent: boolean;
      research: boolean;
    }
  | {
      kind: "mcp";
      profile: string;
      endpoint: string;
      tools: string[];
      stateless: boolean;
    }
  | {
      kind: "telemetry";
      profile: string;
      endpoint: string;
      protocol: "grpc" | "http_protobuf";
      traces: boolean;
      metrics: boolean;
    };
export type ServiceEdit =
  | {
      action: "service";
      resourceId: string | null;
      service: Service;
      authentication: "prompt" | "none" | "keep";
    }
  | { action: "removeService"; profile: string };
export type SavedService = Service & { credential_id: string | null };
export type ServiceView = Service & { hasKey: boolean };
export function isService(edit: Record<string, unknown>): edit is ServiceEdit {
  if (edit.action === "removeService")
    return exact(edit, "action", "profile") && validProfile(edit.profile);
  if (
    edit.action !== "service" ||
    !exact(edit, "action", "service", "authentication", "resourceId") ||
    !(edit.resourceId === null || validProfile(edit.resourceId)) ||
    !["prompt", "none", "keep"].some((mode) => mode === edit.authentication)
  )
    return false;
  const s = edit.service;
  if (!record(s) || !validProfile(s.profile) || !validEndpoint(s.endpoint))
    return false;
  switch (s.kind) {
    case "mcp":
      return (
        exact(s, "kind", "profile", "endpoint", "tools", "stateless") &&
        typeof s.stateless === "boolean" &&
        Array.isArray(s.tools) &&
        s.tools.length > 0 &&
        s.tools.length <= 256 &&
        new Set(s.tools).size === s.tools.length &&
        s.tools.every(
          (name) =>
            typeof name === "string" && /^[A-Za-z0-9._-]{1,128}$/u.test(name),
        )
      );
    case "searxng":
    case "serp_api":
      return (
        exact(s, "kind", "profile", "endpoint", "agent", "research") &&
        typeof s.agent === "boolean" &&
        typeof s.research === "boolean" &&
        (s.agent || s.research) &&
        (s.kind === "searxng"
          ? new URL(s.endpoint).pathname.endsWith("/search")
          : edit.authentication !== "none" &&
            /\/search(?:\.json)?$/u.test(new URL(s.endpoint).pathname))
      );
    case "telemetry":
      return (
        exact(
          s,
          "kind",
          "profile",
          "endpoint",
          "protocol",
          "traces",
          "metrics",
        ) &&
        edit.authentication === "none" &&
        (s.protocol === "grpc" || s.protocol === "http_protobuf") &&
        typeof s.traces === "boolean" &&
        typeof s.metrics === "boolean" &&
        (s.traces || s.metrics)
      );
    default:
      return false;
  }
}
export function serviceConfiguration(services: SavedService[]) {
  const search_roles: Record<string, string> = {};
  const search_profiles = services.flatMap((s) => {
    if (s.kind !== "searxng" && s.kind !== "serp_api") return [];
    if (s.agent) search_roles.agent = s.profile;
    if (s.research) search_roles.research = s.profile;
    return [
      {
        profile: s.profile,
        kind: s.kind,
        endpoint: s.endpoint,
        credential_id: s.credential_id,
        auth_header:
          s.kind === "searxng" && s.credential_id ? "X-API-Key" : null,
        timeout_ms: 30000,
      },
    ];
  });
  const mcp_servers = services.flatMap((s) =>
    s.kind !== "mcp"
      ? []
      : [
          {
            name: s.profile,
            transport: "streamable_http",
            url: s.endpoint,
            command: null,
            args: [],
            working_directory: null,
            environment_credentials: {},
            headers: {},
            credential_headers: s.credential_id
              ? {
                  Authorization: {
                    credential_id: s.credential_id,
                    scheme: "Bearer",
                  },
                }
              : {},
            allow_stateless: s.stateless,
            oauth: null,
            allowed_tools: s.tools,
            research_tools: [],
            timeout_ms: 30000,
            max_output_bytes: null,
          },
        ],
  );
  const exporter = services.find((s) => s.kind === "telemetry");
  const telemetry =
    exporter?.kind === "telemetry"
      ? {
          name: exporter.profile,
          endpoint: exporter.endpoint,
          protocol: exporter.protocol,
          timeout_ms: 10000,
          traces_enabled: exporter.traces,
          trace_sample_ratio_millionths: 1000000,
          metrics_enabled: exporter.metrics,
          metric_export_interval_ms: 60000,
          logs_otlp: false,
          logs_stdout_json: false,
          journal_payloads: "disabled",
          acknowledge_sensitive_content: false,
          acknowledge_insecure_transport: false,
        }
      : null;
  return { search_roles, search_profiles, mcp_servers, telemetry };
}
