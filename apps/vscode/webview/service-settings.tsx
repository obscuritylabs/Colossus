import { useState } from "react";
import { Button, DropdownSelect, TextInput } from "@colossus/ui";
import {
  isService,
  type Service,
  type ServiceView,
  type ServiceEdit,
} from "../src/services.js";

type Kind = "mcp" | "search" | "telemetry";
type Save = (edit: ServiceEdit) => void;
export function ServiceSettings({
  section,
  services,
  busy,
  save,
}: {
  section: Kind;
  services: ServiceView[];
  busy: boolean;
  save: Save;
}) {
  const entries = services.filter((item) =>
    section === "search"
      ? item.kind === "searxng" || item.kind === "serp_api"
      : item.kind === section,
  );
  const [editing, setEditing] = useState<ServiceView | null>();
  return (
    <div
      className="managed-form"
      data-search={section + " service endpoint credentials"}
    >
      <p>
        {section === "mcp"
          ? "Connect an HTTP MCP server. Only named tools are eligible for use with Development access."
          : section === "search"
            ? "Route web searches for the agent or Research. Each route accepts one provider. Development access is required for tools."
            : "Send selected OpenTelemetry signals to one collector. Journal payloads and logs stay off."}
      </p>
      {editing === undefined ? (
        <>
          <div className="settings-card">
            {entries.map((item) => (
              <div className="setting-row" key={item.profile}>
                <div>
                  <strong>{item.profile}</strong>
                  <p>{item.endpoint}</p>
                </div>
                <div>
                  <Button disabled={busy} onClick={() => setEditing(item)}>
                    Edit
                  </Button>{" "}
                  <Button
                    variant="secondary"
                    disabled={busy}
                    onClick={() =>
                      save({ action: "removeService", profile: item.profile })
                    }
                  >
                    Remove
                  </Button>
                </div>
              </div>
            ))}
          </div>
          {!entries.length && (
            <p>
              No{" "}
              {section === "mcp"
                ? "servers"
                : section === "search"
                  ? "providers"
                  : "collectors"}{" "}
              configured.
            </p>
          )}
          {(section === "mcp" ||
            !entries.length ||
            (section === "search" && entries.length === 1)) && (
            <Button disabled={busy} onClick={() => setEditing(null)}>
              Add{" "}
              {section === "mcp"
                ? "server"
                : section === "search"
                  ? "search provider"
                  : "collector"}
            </Button>
          )}
        </>
      ) : (
        <ServiceForm
          {...{ section, busy, save, editing }}
          cancel={() => setEditing(undefined)}
        />
      )}
    </div>
  );
}
function ServiceForm({
  section,
  editing,
  busy,
  save,
  cancel,
}: {
  section: Kind;
  editing: ServiceView | null;
  busy: boolean;
  save: Save;
  cancel: () => void;
}) {
  const [profile, setProfile] = useState(
    editing?.profile ?? (section === "telemetry" ? "colossus" : ""),
  );
  const [endpoint, setEndpoint] = useState(editing?.endpoint ?? "");
  const [adapter, setAdapter] = useState(
    editing?.kind === "serp_api" ? "serp_api" : "searxng",
  );
  const [tools, setTools] = useState(
    editing?.kind === "mcp" ? editing.tools.join(", ") : "",
  );
  const [stateless, setStateless] = useState(
    editing?.kind === "mcp" && editing.stateless,
  );
  const [protocol, setProtocol] = useState(
    editing?.kind === "telemetry" ? editing.protocol : "grpc",
  );
  const [first, setFirst] = useState(
    editing && "agent" in editing
      ? editing.agent
      : editing?.kind === "telemetry"
        ? editing.traces
        : true,
  );
  const [second, setSecond] = useState(
    editing && "research" in editing
      ? editing.research
      : editing?.kind === "telemetry"
        ? editing.metrics
        : true,
  );
  const [key, setKey] = useState(!!editing?.hasKey);
  const service: Service =
    section === "mcp"
      ? {
          kind: "mcp",
          profile,
          endpoint,
          stateless,
          tools: tools.split(",").map((item) => item.trim()),
        }
      : section === "search"
        ? {
            kind: adapter === "serp_api" ? "serp_api" : "searxng",
            profile,
            endpoint,
            agent: first,
            research: second,
          }
        : {
            kind: "telemetry",
            profile,
            endpoint,
            protocol,
            traces: first,
            metrics: second,
          };
  const keep =
    editing?.hasKey &&
    editing.endpoint === endpoint &&
    editing.kind === service.kind;
  const [replace, setReplace] = useState(false);
  const edit: ServiceEdit = {
    action: "service",
    resourceId: editing?.profile ?? null,
    service,
    authentication: key ? (keep && !replace ? "keep" : "prompt") : "none",
  };
  const valid = isService(edit);
  return (
    <form
      onSubmit={(e) => {
        e.preventDefault();
        if (valid && !busy) save(edit);
      }}
    >
      <label>
        Profile ID
        <TextInput
          required
          value={profile}
          maxLength={64}
          disabled={!!editing || busy}
          onChange={(e) => setProfile(e.target.value)}
        />
      </label>
      {section === "search" && (
        <label>
          Provider
          <DropdownSelect
            disabled={busy}
            value={adapter}
            onChange={(e) => {
              setAdapter(e.target.value);
              setKey(e.target.value === "serp_api");
              setEndpoint(
                e.target.value === "serp_api"
                  ? "https://serpapi.com/search.json"
                  : "",
              );
            }}
          >
            <option value="searxng">SearXNG</option>
            <option value="serp_api">SerpAPI</option>
          </DropdownSelect>
        </label>
      )}
      {section === "telemetry" && (
        <label>
          Protocol
          <DropdownSelect
            disabled={busy}
            value={protocol}
            onChange={(e) =>
              setProtocol(e.target.value === "grpc" ? "grpc" : "http_protobuf")
            }
          >
            <option value="grpc">OTLP gRPC</option>
            <option value="http_protobuf">OTLP HTTP / protobuf</option>
          </DropdownSelect>
        </label>
      )}
      <label>
        Endpoint URL
        <TextInput
          required
          type="url"
          value={endpoint}
          disabled={busy}
          onChange={(e) => setEndpoint(e.target.value)}
        />
      </label>
      <p>
        Use HTTPS or loopback HTTP without credentials or query parameters.
        {section === "search" && adapter === "searxng"
          ? " SearXNG endpoints must end in /search."
          : ""}
      </p>
      {section === "mcp" ? (
        <>
          <label>
            Allowed tools, separated by commas
            <TextInput
              required
              value={tools}
              disabled={busy}
              onChange={(e) => setTools(e.target.value)}
            />
          </label>
          <label className="inline-choice">
            <input
              type="checkbox"
              disabled={busy}
              checked={stateless}
              onChange={(e) => setStateless(e.target.checked)}
            />
            Allow stateless sessions
          </label>
        </>
      ) : (
        <>
          <label className="inline-choice">
            <input
              type="checkbox"
              disabled={busy}
              checked={first}
              onChange={(e) => setFirst(e.target.checked)}
            />
            {section === "search" ? "Agent" : "Traces"}
          </label>
          <label className="inline-choice">
            <input
              type="checkbox"
              disabled={busy}
              checked={second}
              onChange={(e) => setSecond(e.target.checked)}
            />
            {section === "search" ? "Research" : "Metrics"}
          </label>
        </>
      )}
      {section !== "telemetry" && (
        <label className="inline-choice">
          <input
            type="checkbox"
            checked={key}
            disabled={busy || adapter === "serp_api"}
            onChange={(e) => setKey(e.target.checked)}
          />
          {section === "mcp"
            ? "Use a bearer token"
            : adapter === "serp_api"
              ? "Use a SerpAPI key"
              : "Use an X-API-Key header"}
        </label>
      )}
      {keep && key && (
        <label className="inline-choice">
          <input
            type="checkbox"
            disabled={busy}
            checked={replace}
            onChange={(e) => setReplace(e.target.checked)}
          />
          Replace saved key
        </label>
      )}
      {profile && endpoint && !valid && (
        <p role="alert">
          Check the ID and endpoint, then select at least one route, signal or
          exact tool name.
        </p>
      )}
      <div>
        <Button disabled={!valid || busy} type="submit">
          Review and save
        </Button>{" "}
        <Button
          variant="secondary"
          type="button"
          disabled={busy}
          onClick={cancel}
        >
          Cancel
        </Button>
      </div>
    </form>
  );
}
