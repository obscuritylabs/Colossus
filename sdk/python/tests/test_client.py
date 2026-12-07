from __future__ import annotations

import unittest
from collections.abc import AsyncIterator
from pathlib import Path
from types import SimpleNamespace

import grpc
from colossus.api.v1alpha1 import (
    agent_run_pb2,
    agent_run_pb2_grpc,
    system_pb2,
    system_pb2_grpc,
)

from colossus_sdk.client import AgentRuns, ColossusClient, assert_compatible_server_info
from colossus_sdk.credential import StaticBearerCredential
from colossus_sdk.endpoint import EndpointDescriptor, certificate_sha256
from colossus_sdk.watch import RunFeedProtocolError

EXPECTED_INSTANCE_ID = "00000000-0000-4000-8000-000000000001"


def server_info(**changed: object) -> SimpleNamespace:
    values: dict[str, object] = {
        "instance_id": EXPECTED_INSTANCE_ID,
        "api_packages": ["colossus.api.v1alpha1"],
        "deployment_mode": 1,
    }
    values.update(changed)
    return SimpleNamespace(**values)


class ClientIdentityTests(unittest.TestCase):
    def test_live_server_identity_api_and_deployment_are_bound(self) -> None:
        assert_compatible_server_info(server_info(), EXPECTED_INSTANCE_ID, 1)
        for incompatible in (
            server_info(instance_id="00000000-0000-4000-8000-000000000002"),
            server_info(api_packages=["colossus.api.v2"]),
            server_info(deployment_mode=2),
        ):
            with (
                self.subTest(incompatible=incompatible),
                self.assertRaisesRegex(ValueError, "incompatible"),
            ):
                assert_compatible_server_info(incompatible, EXPECTED_INSTANCE_ID, 1)

    def test_grpc_connector_rejects_embedded_or_unspecified_expectation(self) -> None:
        for deployment_mode in (0, 3):
            with (
                self.subTest(deployment_mode=deployment_mode),
                self.assertRaisesRegex(ValueError, "deployment mode"),
            ):
                assert_compatible_server_info(
                    server_info(),
                    EXPECTED_INSTANCE_ID,
                    deployment_mode,
                )


class ConnectorTests(unittest.IsolatedAsyncioTestCase):
    async def test_connector_verifies_tls_bearer_and_live_identity(self) -> None:
        testdata = Path(__file__).parents[2] / "testdata"
        certificate = (testdata / "connector-cert.pem").read_bytes()
        private_key = (testdata / "connector-key.pem").read_bytes()
        authenticated_calls = 0
        advertises_code_mode = False
        legacy_creates = 0
        accepts_explicit = False
        explicit_runs: dict[str, agent_run_pb2.Run] = {}

        class SystemService(system_pb2_grpc.SystemServiceServicer):
            async def GetServerInfo(self, _request: object, context: object) -> object:
                nonlocal authenticated_calls
                metadata = dict(context.invocation_metadata())  # type: ignore[attr-defined]
                self_outer.assertEqual(
                    metadata.get("authorization"),
                    "Bearer connector-test-token",
                )
                authenticated_calls += 1
                return system_pb2.GetServerInfoResponse(
                    server_info=system_pb2.ServerInfo(
                        instance_id=EXPECTED_INSTANCE_ID,
                        api_packages=["colossus.api.v1alpha1"],
                        deployment_mode=1,
                        capabilities=(
                            [system_pb2.Capability(name="tools.code_mode.v1", enabled=True)]
                            if advertises_code_mode
                            else []
                        ),
                    )
                )

        self_outer = self
        large_approval = agent_run_pb2.GetRunResponse(
            pending_interactions=[
                agent_run_pb2.Interaction(
                    approval=agent_run_pb2.ApprovalInteraction(
                        command_context=agent_run_pb2.CommandApprovalContext(
                            justification="A",
                            executable="e",
                            working_directory="w",
                            arguments=["x" * (4 * 1024 * 1024 - 7), "TAIL"],
                            redacted=True,
                        )
                    )
                )
            ]
        )
        self.assertGreater(large_approval.ByteSize(), 4 * 1024 * 1024)

        class AgentService(agent_run_pb2_grpc.AgentRunServiceServicer):
            async def CreateRun(self, _request: object, _context: object) -> object:
                nonlocal legacy_creates
                legacy_creates += 1
                return agent_run_pb2.CreateRunResponse()

            async def CreateRunWithToolInterface(
                self, request: agent_run_pb2.CreateRunWithToolInterfaceRequest, context: object
            ) -> object:
                if not accepts_explicit:
                    await context.abort(  # type: ignore[attr-defined]
                        grpc.StatusCode.UNIMPLEMENTED, "explicit create unavailable"
                    )
                selected = request.request.tool_interface
                run = agent_run_pb2.Run(run_id=f"explicit-{selected}", tool_interface=selected)
                explicit_runs[run.run_id] = run
                return agent_run_pb2.CreateRunWithToolInterfaceResponse(run=run)

            async def GetRun(self, request: agent_run_pb2.GetRunRequest, context: object) -> object:
                metadata = dict(context.invocation_metadata())  # type: ignore[attr-defined]
                self_outer.assertEqual(metadata.get("authorization"), "Bearer connector-test-token")
                if request.run_id in explicit_runs:
                    return agent_run_pb2.GetRunResponse(run=explicit_runs[request.run_id])
                return large_approval

        server = grpc.aio.server()
        system_pb2_grpc.add_SystemServiceServicer_to_server(SystemService(), server)
        agent_run_pb2_grpc.add_AgentRunServiceServicer_to_server(AgentService(), server)
        port = server.add_secure_port(
            "127.0.0.1:0",
            grpc.ssl_server_credentials(((private_key, certificate),)),
        )
        await server.start()
        try:
            pin = certificate_sha256(certificate)
            descriptor = EndpointDescriptor.from_json(
                {
                    "schema_version": 1,
                    "api_version": "colossus.api.v1alpha1",
                    "instance_id": EXPECTED_INSTANCE_ID,
                    "endpoint": f"https://127.0.0.1:{port}",
                    "pid": 1,
                    "certificate_sha256": pin,
                }
            )
            client = await ColossusClient.connect(
                descriptor,
                certificate,
                EXPECTED_INSTANCE_ID,
                pin,
                1,
                StaticBearerCredential("connector-test-token"),
            )
            self.assertEqual(authenticated_calls, 1)
            with self.assertRaisesRegex(ValueError, "does not support code mode"):
                await client.agent_runs.create_run(
                    agent_run_pb2.CreateRunRequest(tool_interface="code_only")
                )
            self.assertEqual(await client.agent_runs.get_run("run-1"), large_approval)
            accepts_explicit = True
            recovered = await client.agent_runs.create_run(
                agent_run_pb2.CreateRunRequest(tool_interface="direct")
            )
            self.assertEqual(recovered.run.tool_interface, "direct")
            accepts_explicit = False
            await client.close()

            advertises_code_mode = True
            capable = await ColossusClient.connect(
                descriptor,
                certificate,
                EXPECTED_INSTANCE_ID,
                pin,
                1,
                StaticBearerCredential("connector-test-token"),
            )
            try:
                for selected in ("direct", "hybrid", "code_only"):
                    with self.assertRaises(grpc.aio.AioRpcError) as unavailable:
                        await capable.agent_runs.create_run(
                            agent_run_pb2.CreateRunRequest(tool_interface=selected)
                        )
                    self.assertEqual(unavailable.exception.code(), grpc.StatusCode.UNIMPLEMENTED)
                self.assertEqual(legacy_creates, 0)
                accepts_explicit = True
                for selected in ("direct", "hybrid", "code_only"):
                    created = await capable.agent_runs.create_run(
                        agent_run_pb2.CreateRunRequest(tool_interface=selected)
                    )
                    self.assertEqual(created.run.tool_interface, selected)
                    read = await capable.agent_runs.get_run(created.run.run_id)
                    self.assertEqual(read.run.tool_interface, selected)
                self.assertEqual(legacy_creates, 0)
                await capable.agent_runs.create_run(agent_run_pb2.CreateRunRequest())
                self.assertEqual(legacy_creates, 1)
            finally:
                await capable.close()

            wrong_leaf = (testdata / "leaf.pem").read_bytes()
            wrong_pin = certificate_sha256(wrong_leaf)
            wrong_descriptor = EndpointDescriptor.from_json(
                {
                    "schema_version": 1,
                    "api_version": "colossus.api.v1alpha1",
                    "instance_id": EXPECTED_INSTANCE_ID,
                    "endpoint": f"https://127.0.0.1:{port}",
                    "pid": 1,
                    "certificate_sha256": wrong_pin,
                }
            )
            with self.assertRaises(grpc.aio.AioRpcError):
                await ColossusClient.connect(
                    wrong_descriptor,
                    wrong_leaf,
                    EXPECTED_INSTANCE_ID,
                    wrong_pin,
                    1,
                    StaticBearerCredential("wrong-leaf-token"),
                )
            self.assertEqual(authenticated_calls, 2)
        finally:
            await server.stop(None)


class RunWatchReconciliationTests(unittest.IsolatedAsyncioTestCase):
    async def collect_watch(self, run: agent_run_pb2.Run) -> list[agent_run_pb2.WatchRunResponse]:
        class Stub:
            def WatchRun(self, _request: object) -> AsyncIterator[agent_run_pb2.WatchRunResponse]:
                async def empty() -> AsyncIterator[agent_run_pb2.WatchRunResponse]:
                    if False:
                        yield agent_run_pb2.WatchRunResponse()

                return empty()

            async def GetRun(self, _request: object) -> agent_run_pb2.GetRunResponse:
                return agent_run_pb2.GetRunResponse(run=run)

        return [response async for response in AgentRuns(Stub(), agent_run_pb2).watch_run("run-1")]

    async def test_clean_eof_requires_status_matched_terminal_payload(self) -> None:
        invalid_runs = (
            agent_run_pb2.Run(
                run_id="run-1",
                status=agent_run_pb2.RUN_STATUS_COMPLETED,
            ),
            agent_run_pb2.Run(
                run_id="run-1",
                status=agent_run_pb2.RUN_STATUS_COMPLETED,
                failure=agent_run_pb2.RunFailure(),
            ),
            agent_run_pb2.Run(
                run_id="run-1",
                status=agent_run_pb2.RUN_STATUS_RUNNING,
                result=agent_run_pb2.RunResult(),
            ),
        )
        for run in invalid_runs:
            with (
                self.subTest(status=run.status, terminal=run.WhichOneof("terminal")),
                self.assertRaisesRegex(RunFeedProtocolError, "exact cursor"),
            ):
                await self.collect_watch(run)

    async def test_clean_eof_accepts_exact_terminal_payload(self) -> None:
        observed = await self.collect_watch(
            agent_run_pb2.Run(
                run_id="run-1",
                status=agent_run_pb2.RUN_STATUS_COMPLETED,
                result=agent_run_pb2.RunResult(),
            )
        )
        self.assertEqual(observed, [])


if __name__ == "__main__":
    unittest.main()
