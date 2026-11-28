import { spawn } from "node:child_process";
import { randomBytes } from "node:crypto";
import { once } from "node:events";
import { constants, promises as fs } from "node:fs";
import { createServer } from "node:http";
import { homedir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { parseArgs } from "node:util";

const quick = "demo/quick";
const longContext = "demo/long-context";
const maxBodyBytes = 1024 * 1024;
const demoModels = [
  { id: quick, context_length: 32768, max_output_tokens: 4096 },
  {
    id: longContext,
    name: "Long Context",
    context_length: 200000,
    max_output_tokens: 32000,
    input_modalities: ["text", "image"],
  },
];

function json(response, status, body) {
  response.writeHead(status, { "content-type": "application/json" });
  response.end(JSON.stringify(body));
}

async function previewRequest(request, response) {
  if (request.method === "GET" && request.url === "/v1/models") {
    json(response, 200, { data: demoModels });
    return;
  }
  if (request.method !== "POST" || request.url !== "/v1/chat/completions") {
    json(response, 404, { error: "Unknown preview endpoint" });
    return;
  }

  const body = [];
  let bytes = 0;
  let parameters;
  try {
    for await (const chunk of request.iterator({ destroyOnReturn: false })) {
      bytes += chunk.length;
      if (bytes > maxBodyBytes) {
        json(response, 413, { error: "Preview request is too large" });
        request.resume();
        return;
      }
      body.push(chunk);
    }
    parameters = JSON.parse(Buffer.concat(body).toString("utf8"));
  } catch {
    json(response, 400, { error: "Invalid preview request" });
    return;
  }

  const { model, max_tokens: output, stream = false } = parameters ?? {};
  if (
    ![quick, longContext].includes(model) ||
    !Number.isSafeInteger(output) ||
    output < 1 ||
    typeof stream !== "boolean"
  ) {
    json(response, 400, {
      error: "Expected a demo model and positive output limit",
    });
    return;
  }

  const id = "model-card-preview";
  const content = `Preview response from ${model}. Output limit ${output}. Streaming ${stream ? "on" : "off"}.`;
  if (!stream) {
    const message = { role: "assistant", content };
    json(response, 200, {
      id,
      choices: [{ index: 0, finish_reason: "stop", message }],
    });
    return;
  }

  response.writeHead(200, { "content-type": "text/event-stream" });
  const chunks = [
    { delta: { role: "assistant", content }, finish_reason: null },
    { delta: {}, finish_reason: "stop" },
  ];
  for (const chunk of chunks) {
    response.write(
      `data: ${JSON.stringify({ id, choices: [{ index: 0, ...chunk }] })}\n\n`,
    );
  }
  response.end("data: [DONE]\n\n");
}

async function privateDirectory(parent, name) {
  const directory = join(parent, name);
  try {
    await fs.mkdir(directory, { mode: 0o700 });
  } catch (error) {
    if (error.code !== "EEXIST") throw error;
  }
  const stat = await fs.lstat(directory);
  if (
    !stat.isDirectory() ||
    (process.platform !== "win32" && (stat.mode & 0o077) !== 0)
  ) {
    throw new Error(`Expected a private preview directory at ${directory}`);
  }
  return directory;
}

async function readPreviewState(file) {
  let fileInfo;
  try {
    fileInfo = await fs.lstat(file);
  } catch (error) {
    if (error.code === "ENOENT") return undefined;
    throw error;
  }
  if (!fileInfo.isFile() || fileInfo.size > 1024)
    throw new Error("Invalid preview state file");
  try {
    const state = JSON.parse(await fs.readFile(file, "utf8"));
    const key = /^[0-9a-f]{64}$/u;
    if (
      Number.isInteger(state.port) &&
      state.port > 0 &&
      state.port <= 65535 &&
      key.test(state.journal) &&
      key.test(state.signing)
    )
      return state;
  } catch (error) {
    if (error.code) throw error;
  }
  throw new Error("Invalid preview state file");
}

export async function openPreview(workspace) {
  const file = join(workspace, "preview-state.json");
  const previous = await readPreviewState(file);
  const server = createServer(
    { requestTimeout: 10000, headersTimeout: 5000 },
    (request, response) => {
      void previewRequest(request, response).catch(() => response.destroy());
    },
  );
  server.listen(previous?.port ?? 0, "127.0.0.1");
  await once(server, "listening");

  try {
    const { port } = server.address();
    const state = previous ?? {
      port,
      journal: randomBytes(32).toString("hex"),
      signing: randomBytes(32).toString("hex"),
    };
    if (!previous) {
      await fs.writeFile(file, JSON.stringify(state), {
        flag: "wx",
        mode: 0o600,
      });
    }
    return { server, origin: `http://127.0.0.1:${port}`, state };
  } catch (error) {
    server.close();
    server.closeAllConnections();
    throw error;
  }
}

function previewConfig(workflows, origin) {
  return {
    schemaVersion: 3,
    storage: {
      location: "home_workspace",
      path: "state.redb",
      keys: {
        kind: "environment",
        journal_variable: "COLOSSUS_CARD_PREVIEW_JOURNAL",
        signing_variable: "COLOSSUS_CARD_PREVIEW_SIGNING",
        journal_key_id: "card-preview",
        anchor_path: "anchor.json",
      },
    },
    access: {
      profile: "pinned",
      tools: { include: [], exclude: [] },
      actions: {
        allow: [
          "provider.models",
          "provider.openai.chat",
          "presentation.history.append",
        ],
        requireApproval: [],
        deny: [],
      },
    },
    policy: { kind: "built_in", require_post_effect: true },
    workflows: { repository: workflows, user: workflows },
    providers: {
      profiles: {
        demo: {
          kind: "open_ai_compatible",
          baseUrl: `${origin}/v1`,
          credentialReference: "env:COLOSSUS_CARD_PREVIEW_TOKEN",
          timeoutMs: 8000,
        },
      },
    },
    models: {
      profiles: {
        quick: {
          providerProfile: "demo",
          model: quick,
          contextWindowTokens: 32768,
          maxOutputTokens: 4096,
          capabilities: { toolCalls: false, streaming: true },
        },
      },
      roles: { primary: "quick" },
    },
    agent: { maxTurns: 4 },
    sandbox: {
      backend: "native",
      profile: "model-card-preview",
      allowBrokerFallback: false,
      filesystem: [],
      executables: [],
      environment: [],
      networkDestinations: [origin],
      timeoutMs: 8000,
      maxOutputBytes: 1048576,
      maxProcesses: 2,
      maxMemoryBytes: 67108864,
      maxConcurrency: 1,
    },
  };
}

async function runTui(binary, workspace, config, temp, state) {
  const env = Object.fromEntries(
    Object.entries(process.env).filter(
      ([name]) => !name.toUpperCase().startsWith("COLOSSUS_"),
    ),
  );
  const app = spawn(
    binary,
    ["-w", workspace, "--config", config, "--approval-mode", "deny", "tui"],
    {
      cwd: workspace,
      windowsHide: true,
      stdio: "inherit",
      env: {
        ...env,
        COLOSSUS_HOME: join(workspace, "colossus-home"),
        TEMP: temp,
        TMP: temp,
        TMPDIR: temp,
        COLOSSUS_CARD_PREVIEW_TOKEN: "local-preview",
        COLOSSUS_CARD_PREVIEW_JOURNAL: state.journal,
        COLOSSUS_CARD_PREVIEW_SIGNING: state.signing,
      },
    },
  );
  const interrupt = () => app.kill("SIGINT");
  const terminate = () => app.kill("SIGTERM");
  process.on("SIGINT", interrupt);
  process.on("SIGTERM", terminate);
  try {
    const [code, signal] = await once(app, "exit");
    return code ?? (signal === "SIGINT" ? 130 : 1);
  } finally {
    process.off("SIGINT", interrupt);
    process.off("SIGTERM", terminate);
  }
}

async function main() {
  const { values } = parseArgs({
    options: { binary: { type: "string" }, help: { type: "boolean" } },
  });
  if (values.help) {
    console.log("Usage: node scripts/preview-model-cards.mjs [--binary PATH]");
    return;
  }
  const root = fileURLToPath(new URL("..", import.meta.url));
  const binaryName = process.platform === "win32" ? "colossus.exe" : "colossus";
  const binary = resolve(
    values.binary ??
      join(
        process.env.CARGO_TARGET_DIR || join(root, "target"),
        "debug",
        binaryName,
      ),
  );
  await fs.access(binary, constants.X_OK).catch(() => {
    throw new Error(
      `Cannot run ${binary}. Build with cargo build --locked -p colossus-cli --bin colossus or pass --binary PATH.`,
    );
  });

  const parent = await privateDirectory(
    await fs.realpath(homedir()),
    ".colossus-tests",
  );
  const workspace = await privateDirectory(parent, "tui-model-card-preview");
  const workflows = await privateDirectory(workspace, "workflows");
  const temp = await privateDirectory(workspace, "tmp");
  const { server, origin, state } = await openPreview(workspace);
  try {
    const launch = await fs.mkdtemp(join(temp, "launch-"));
    const config = join(launch, "config.json");
    try {
      await fs.writeFile(
        config,
        JSON.stringify(previewConfig(workflows, origin)),
        { flag: "wx", mode: 0o600 },
      );
      process.exitCode = await runTui(binary, workspace, config, temp, state);
    } finally {
      await fs.rm(config, { force: true });
      await fs.rmdir(launch);
    }
  } finally {
    server.close();
    server.closeAllConnections();
  }
}

if (
  process.argv[1] &&
  import.meta.url === pathToFileURL(resolve(process.argv[1])).href
) {
  main().catch((error) => {
    console.error(`Model card preview: ${error.message}`);
    process.exitCode = 1;
  });
}
