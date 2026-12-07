import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import * as grpc from "@grpc/grpc-js";

import { StaticBearerCredential } from "../src/credential.js";
import { certificateSha256, parseEndpointDescriptor } from "../src/endpoint.js";
import {
  assertCompatibleServerInfo,
  createSecureGrpcClient,
} from "../src/grpc.js";
import {
  AgentRunServiceClient,
  AgentRunServiceService,
  CreateRunRequest,
  CreateRunWithToolInterfaceResponse,
  GetRunResponse,
  type AgentRunServiceServer,
} from "../src/gen/colossus/api/v1alpha1/agent_run.js";
import {
  DeploymentMode,
  SystemServiceService,
  type SystemServiceServer,
  type ServerInfo,
} from "../src/gen/colossus/api/v1alpha1/system.js";

const expectedInstanceId = "00000000-0000-4000-8000-000000000001";

function serverInfo(changed: Partial<ServerInfo> = {}): ServerInfo {
  return {
    instanceId: expectedInstanceId,
    serverVersion: "0.9.0",
    apiPackages: ["colossus.api.v1alpha1"],
    deploymentMode: DeploymentMode.DEPLOYMENT_MODE_SHARED_DAEMON,
    capabilities: [],
    limits: [],
    deprecations: [],
    modelProfiles: [],
    toolInterfaceProfiles: [],
    serverTime: undefined,
    ...changed,
  };
}

test("authenticated server info binds live identity, API, and deployment", () => {
  assert.doesNotThrow(() =>
    assertCompatibleServerInfo(
      serverInfo(),
      expectedInstanceId,
      DeploymentMode.DEPLOYMENT_MODE_SHARED_DAEMON,
    ),
  );
  for (const incompatible of [
    serverInfo({ instanceId: "00000000-0000-4000-8000-000000000002" }),
    serverInfo({ apiPackages: ["colossus.api.v2"] }),
    serverInfo({ deploymentMode: DeploymentMode.DEPLOYMENT_MODE_SIDECAR }),
  ]) {
    assert.throws(
      () =>
        assertCompatibleServerInfo(
          incompatible,
          expectedInstanceId,
          DeploymentMode.DEPLOYMENT_MODE_SHARED_DAEMON,
        ),
      /incompatible/u,
    );
  }
});

test("gRPC connectors cannot claim embedded or unspecified deployment", () => {
  for (const deploymentMode of [
    DeploymentMode.DEPLOYMENT_MODE_UNSPECIFIED,
    DeploymentMode.DEPLOYMENT_MODE_EMBEDDED,
  ]) {
    assert.throws(
      () =>
        assertCompatibleServerInfo(
          serverInfo(),
          expectedInstanceId,
          deploymentMode,
        ),
      /deployment mode/u,
    );
  }
});

test("connector verifies pinned TLS, bearer auth, and live server identity", async () => {
  const certificate = readFileSync(
    new URL("../../../testdata/connector-cert.pem", import.meta.url),
  );
  const privateKey = readFileSync(
    new URL("../../../testdata/connector-key.pem", import.meta.url),
  );
  const server = new grpc.Server();
  let authenticatedCalls = 0;
  let advertisesCodeMode = false;
  let supportsExplicitCreate = true;
  const explicitRequests: CreateRunRequest[] = [];
  let legacyCreates = 0;
  let applicationClientConstructed = false;
  let applicationChannelRequests = 0;
  let clientExistedDuringCompatibilityCall = false;
  class TrackingAgentRunServiceClient extends AgentRunServiceClient {
    public constructor(
      address: string,
      credentials: grpc.ChannelCredentials,
      options?: grpc.ClientOptions,
    ) {
      super(address, credentials, options);
      applicationClientConstructed = true;
    }

    public override getChannel() {
      applicationChannelRequests += 1;
      return super.getChannel();
    }
  }
  const implementation: SystemServiceServer = {
    getServerInfo(call, callback) {
      assert.deepEqual(call.metadata.get("authorization"), [
        "Bearer connector-test-token",
      ]);
      authenticatedCalls += 1;
      clientExistedDuringCompatibilityCall = applicationClientConstructed;
      callback(null, {
        serverInfo: serverInfo({
          capabilities: advertisesCodeMode
            ? [{ name: "tools.code_mode.v1", enabled: true, detail: "" }]
            : [],
        }),
      });
    },
    getReadiness(_call, callback) {
      callback(null, { status: 1, checks: [] });
    },
  };
  server.addService(SystemServiceService, implementation);
  const largeApproval = GetRunResponse.fromPartial({
    pendingInteractions: [
      {
        content: {
          $case: "approval",
          value: {
            commandContext: {
              justification: "A",
              executable: "e",
              workingDirectory: "w",
              arguments: ["x".repeat(4 * 1024 * 1024 - 7), "TAIL"],
              redacted: true,
            },
          },
        },
      },
    ],
  });
  assert.ok(
    GetRunResponse.encode(largeApproval).finish().length > 4 * 1024 * 1024,
  );
  server.addService(AgentRunServiceService, {
    createRun(_call, callback) {
      legacyCreates += 1;
      callback(null, { run: undefined });
    },
    createRunWithToolInterface(call, callback) {
      if (!supportsExplicitCreate) {
        callback({ code: grpc.status.UNIMPLEMENTED, message: "older worker" });
        return;
      }
      if (!call.request.request?.toolInterface) {
        callback({ code: grpc.status.INVALID_ARGUMENT, message: "explicit tool interface required" });
        return;
      }
      explicitRequests.push(call.request.request);
      callback(null, CreateRunWithToolInterfaceResponse.fromPartial({
        run: { runId: "created-run", toolInterface: call.request.request.toolInterface },
      }));
    },
    getRun(call, callback) {
      assert.deepEqual(call.metadata.get("authorization"), [
        "Bearer connector-test-token",
      ]);
      callback(null, largeApproval);
    },
  } satisfies Partial<AgentRunServiceServer>);
  const port = await new Promise<number>((resolve, reject) => {
    server.bindAsync(
      "127.0.0.1:0",
      grpc.ServerCredentials.createSsl(null, [
        { cert_chain: certificate, private_key: privateKey },
      ]),
      (error, boundPort) => {
        if (error !== null) {
          reject(error);
          return;
        }
        resolve(boundPort);
      },
    );
  });
  try {
    const pin = certificateSha256(certificate);
    const descriptor = parseEndpointDescriptor({
      schema_version: 1,
      api_version: "colossus.api.v1alpha1",
      instance_id: expectedInstanceId,
      endpoint: `https://127.0.0.1:${port}`,
      pid: 1,
      certificate_sha256: pin,
    });
    const client = await createSecureGrpcClient(
      TrackingAgentRunServiceClient,
      descriptor,
      certificate,
      expectedInstanceId,
      pin,
      DeploymentMode.DEPLOYMENT_MODE_SHARED_DAEMON,
      new StaticBearerCredential("connector-test-token"),
    );
    assert.equal(authenticatedCalls, 1);
    assert.equal(clientExistedDuringCompatibilityCall, true);
    assert.equal(applicationChannelRequests, 1);
    assert.throws(
      () => client.createRun(
        CreateRunRequest.fromPartial({ toolInterface: "hybrid" }),
        () => {},
      ),
      /does not support code mode/u,
    );
    const received = await new Promise<GetRunResponse>((resolve, reject) => {
      client.getRun({ runId: "run-1" }, (error, response) => {
        if (error !== null) reject(error);
        else resolve(response);
      });
    });
    assert.deepEqual(received, largeApproval);
    client.close();
    advertisesCodeMode = true;
    const capable = await createSecureGrpcClient(
      AgentRunServiceClient,
      descriptor,
      certificate,
      expectedInstanceId,
      pin,
      DeploymentMode.DEPLOYMENT_MODE_SHARED_DAEMON,
      new StaticBearerCredential("connector-test-token"),
    );
    try {
      for (const selected of ["direct", "hybrid", "code_only"]) {
        const request = CreateRunRequest.fromPartial({
          role: "primary", toolInterface: selected, maxTurns: 4, idempotencyKey: "fixture-" + selected,
          input: [{ content: { $case: "text", value: { text: "Create a test run" } } }],
        });
        const result = await new Promise<string | undefined>((resolve, reject) =>
          capable.createRun(request, (error, response) =>
            error ? reject(error) : resolve(response.run?.toolInterface),
          ),
        );
        assert.equal(result, selected);
        assert.deepEqual(explicitRequests.at(-1), request);
      }
      assert.equal(legacyCreates, 0);
      supportsExplicitCreate = false;
      const create = (toolInterface?: string) =>
        new Promise<void>((resolve, reject) => {
          capable.createRun(
            CreateRunRequest.fromPartial({ toolInterface }),
            (error) => error ? reject(error) : resolve(),
          );
        });
      for (const selected of ["direct", "hybrid", "code_only"]) {
        await assert.rejects(
          create(selected),
          (error: grpc.ServiceError) => error.code === grpc.status.UNIMPLEMENTED,
        );
      }
      assert.equal(legacyCreates, 0);
      await create();
      assert.equal(legacyCreates, 1);
    } finally {
      capable.close();
    }

    const wrongLeaf = readFileSync(
      new URL("../../../testdata/leaf.pem", import.meta.url),
    );
    const wrongPin = certificateSha256(wrongLeaf);
    const wrongDescriptor = parseEndpointDescriptor({
      schema_version: 1,
      api_version: "colossus.api.v1alpha1",
      instance_id: expectedInstanceId,
      endpoint: `https://127.0.0.1:${port}`,
      pid: 1,
      certificate_sha256: wrongPin,
    });
    await assert.rejects(() =>
      createSecureGrpcClient(
        AgentRunServiceClient,
        wrongDescriptor,
        wrongLeaf,
        expectedInstanceId,
        wrongPin,
        DeploymentMode.DEPLOYMENT_MODE_SHARED_DAEMON,
        new StaticBearerCredential("wrong-leaf-token"),
      ),
    );
    assert.equal(authenticatedCalls, 2);
  } finally {
    await new Promise<void>((resolve) => server.tryShutdown(() => resolve()));
  }
});
