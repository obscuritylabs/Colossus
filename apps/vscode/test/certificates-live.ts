import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { X509Certificate } from "node:crypto";
import { once } from "node:events";
import { existsSync } from "node:fs";
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { createServer } from "node:https";
import { join } from "node:path";
import type { TLSSocket } from "node:tls";

// Fresh, test-only PKI. Never consult the user's certificates or change OS trust.
export async function privateProvider(root: string) {
  const cwd = join(root, "tls-fixture");
  await mkdir(cwd, { mode: 0o700 });
  const gitSSL = join(
    process.env.ProgramFiles ?? "C:\\Program Files",
    "Git",
    "usr",
    "bin",
    "openssl.exe",
  );
  const bin =
    process.platform === "win32" && existsSync(gitSSL) ? gitSSL : "openssl";
  const run = (...args: string[]) =>
    execFileSync(bin, args, { cwd, stdio: "pipe", windowsHide: true });
  // OpenSSL 1.1.1 can append -addext to a system v3_ca section, producing
  // duplicate basic constraints. Define the fixture's extensions exactly once.
  await writeFile(
    join(cwd, "fixture.cnf"),
    `[req]
distinguished_name = dn
[dn]
CN = Colossus Fixture
[authority]
basicConstraints = critical,CA:TRUE
keyUsage = critical,keyCertSign,cRLSign
subjectKeyIdentifier = hash
`,
  );
  const keys = [
    "-config",
    "fixture.cnf",
    "-newkey",
    "ec",
    "-pkeyopt",
    "ec_paramgen_curve:prime256v1",
    "-pkeyopt",
    "ec_param_enc:named_curve",
    "-nodes",
    "-sha256",
  ];
  run(
    "req",
    "-new",
    "-x509",
    ...keys,
    "-subj",
    "/CN=Colossus Fixture Authority",
    "-days",
    "2",
    "-extensions",
    "authority",
    "-out",
    "ca.pem",
    "-keyout",
    "ca.key",
  );
  const ca = await readFile(join(cwd, "ca.pem"));
  assert.ok(new X509Certificate(ca).ca, "Fixture must issue a valid CA");
  for (const name of ["server", "client"]) {
    run(
      "req",
      "-new",
      ...keys,
      "-subj",
      "/CN=fixture-" + name,
      "-keyout",
      name + ".key",
      "-out",
      name + ".csr",
    );
    await writeFile(
      join(cwd, "usage.cnf"),
      "basicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=" +
        name +
        "Auth\n" +
        (name === "server" ? "subjectAltName=IP:127.0.0.1\n" : ""),
    );
    run(
      "x509",
      "-sha256",
      "-req",
      "-in",
      name + ".csr",
      "-CA",
      "ca.pem",
      "-CAkey",
      "ca.key",
      "-set_serial",
      name === "server" ? "101" : "102",
      "-days",
      "2",
      "-extfile",
      "usage.cnf",
      "-out",
      name + ".pem",
    );
  }
  const file = (name: string) => join(cwd, name);
  const requests: string[] = [];
  const server = createServer(
    {
      ca,
      cert: await readFile(file("server.pem")),
      key: await readFile(file("server.key")),
      requestCert: true,
      rejectUnauthorized: true,
    },
    (request, response) => {
      const peer = request.socket as TLSSocket;
      assert.equal(peer.authorized, true);
      assert.equal(peer.getPeerCertificate().subject.CN, "fixture-client");
      requests.push(request.url!);
      request.resume();
      if (request.method === "GET" && request.url === "/v1/models") {
        response.writeHead(200, { "content-type": "application/json" });
        response.end(
          JSON.stringify({
            object: "list",
            data: [
              { id: "private-model", object: "model", owned_by: "fixture" },
            ],
          }),
        );
        return;
      }
      assert.equal(request.url, "/v1/chat/completions");
      response.writeHead(200, { "content-type": "text/event-stream" });
      const event = {
        id: "fixture",
        choices: [
          {
            index: 0,
            delta: { content: "Authenticated private response" },
            finish_reason: "stop",
          },
        ],
      };
      response.end("data: " + JSON.stringify(event) + "\n\ndata: [DONE]\n\n");
    },
  );
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const address = server.address();
  assert.ok(address && typeof address !== "string");
  return {
    source: {
      preset: "custom-chat",
      baseUrl: "https://127.0.0.1:" + address.port + "/v1",
      useKey: false,
    },
    requests,
    ca: file("ca.pem"),
    client: file("client.pem"),
    key: file("client.key"),
    mismatch: file("server.key"),
    close: () => {
      server.closeAllConnections();
      server.close();
    },
  };
}
