import { execFile, spawn } from "node:child_process";
import { randomBytes, randomUUID } from "node:crypto";
import { once } from "node:events";
import { constants, promises as fs } from "node:fs";
import { createServer } from "node:http";
import { homedir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { parseArgs, promisify } from "node:util";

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

async function privateDirectory(directory) {
  try {
    await fs.mkdir(directory, { mode: 0o700 });
  } catch (error) {
    if (error.code !== "EEXIST") throw error;
  }
  const stat = await fs.lstat(directory);
  if (
    !stat.isDirectory() ||
    stat.uid !== process.geteuid() ||
    (stat.mode & 0o077) !== 0
  ) {
    throw new Error(`Expected a private preview directory at ${directory}`);
  }
}

export async function preparePreviewDirectories(profileDirectory = homedir()) {
  const profile = await fs.realpath(profileDirectory);
  const root = join(profile, ".colossus-model-card-preview");
  const directories = {
    root,
    workspace: join(root, "workspace"),
    home: join(root, "colossus-home"),
    workflows: join(root, "workflows"),
    temp: join(root, "tmp"),
  };
  if (process.platform === "win32") {
    const script = fileURLToPath(
      new URL("./preview-model-cards-private.ps1", import.meta.url),
    );
    const powershell = join(
      process.env.SystemRoot,
      "System32",
      "WindowsPowerShell",
      "v1.0",
      "powershell.exe",
    );
    await promisify(execFile)(
      powershell,
      [
        "-NoProfile",
        "-NonInteractive",
        "-ExecutionPolicy",
        "RemoteSigned",
        "-File",
        script,
        ...Object.values(directories),
      ],
      { windowsHide: true },
    );
  } else {
    for (let path = profile; ; path = dirname(path)) {
      const stat = await fs.lstat(path);
      if (
        !stat.isDirectory() ||
        (stat.uid !== 0 && stat.uid !== process.geteuid()) ||
        ((stat.mode & 0o022) !== 0 && (stat.mode & 0o1000) === 0)
      ) {
        throw new Error(
          `Unsafe parent directory for the model preview: ${path}`,
        );
      }
      if (dirname(path) === path) break;
    }
    for (const directory of Object.values(directories))
      await privateDirectory(directory);
  }
  return directories;
}

async function readPreviewState(file) {
  // lstat also excludes Windows reparse links before opening the fixed state name.
  let info;
  try {
    info = await fs.lstat(file);
  } catch (error) {
    if (error.code === "ENOENT") return undefined;
    throw error;
  }
  if (
    !info.isFile() ||
    info.size > 1024 ||
    (process.platform !== "win32" &&
      (info.uid !== process.geteuid() || (info.mode & 0o077) !== 0))
  )
    throw new Error("Invalid preview state file");
  const handle = await fs.open(
    file,
    constants.O_RDONLY | (constants.O_NOFOLLOW ?? 0),
  );
  try {
    const state = JSON.parse(await handle.readFile("utf8"));
    const key = /^[0-9a-f]{64}$/u;
    if (
      Number.isInteger(state.port) &&
      state.port > 0 &&
      state.port <= 65535 &&
      typeof state.journal === "string" &&
      typeof state.signing === "string" &&
      key.test(state.journal) &&
      key.test(state.signing)
    )
      return state;
  } catch (error) {
    if (error.code) throw error;
  } finally {
    await handle.close();
  }
  throw new Error("Invalid preview state file");
}

export async function openPreview(root) {
  const file = join(root, "preview-state.json");
  const previous = await readPreviewState(file);
  if (!previous) {
    const entries = await fs
      .readdir(join(root, "colossus-home"))
      .catch((error) => {
        if (error.code === "ENOENT") return [];
        throw error;
      });
    if (entries.length)
      throw new Error(
        "Missing preview-state.json for the existing preview home. Restore the matching state file before restarting.",
      );
  }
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
      // Publish a complete identity without replacing a concurrent first launch.
      const staged = join(root, `preview-state-${randomUUID()}.tmp`);
      const handle = await fs.open(staged, "wx", 0o600);
      try {
        try {
          await handle.writeFile(JSON.stringify(state));
          await handle.sync();
        } finally {
          await handle.close();
        }
        await fs.link(staged, file);
      } finally {
        await fs.unlink(staged);
      }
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

async function runTui(binary, { workspace, home, temp }, config, state) {
  const env = Object.fromEntries(
    Object.entries(process.env).filter(
      ([name]) =>
        !name.toUpperCase().startsWith("COLOSSUS_") &&
        name.toUpperCase() !== "HERDR_ENV",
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
        COLOSSUS_HOME: home,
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

  const directories = await preparePreviewDirectories();
  const { server, origin, state } = await openPreview(directories.root);
  try {
    const launch = await fs.mkdtemp(join(directories.temp, "launch-"));
    const config = join(launch, "config.json");
    try {
      await fs.writeFile(
        config,
        JSON.stringify(previewConfig(directories.workflows, origin)),
        { flag: "wx", mode: 0o600 },
      );
      process.exitCode = await runTui(binary, directories, config, state);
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
