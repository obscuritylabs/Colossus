"""Exercise both code-mode interfaces using the installed CLI and a local provider."""
import json
import os
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
import subprocess
import sys
import tempfile
from threading import Thread


def run_profile(binary, directory, mode, target=None):
    calls = []
    errors = []
    helper = """
        async function upperEcho(name) {
            const result = await tools.call(name, {text: "verified cell"});
            return result.output.toUpperCase();
        }
    """
    discover = """
        const [tool] = await tools.search("echo");
        const detail = await tools.describe(tool.name);
        return await upperEcho(detail.name);
    """
    source = helper + ('return await upperEcho("echo");' if mode == "code-only" else discover)
    cells = [({"code": source}, "VERIFIED CELL")]
    tools = ["echo"]
    if target:
        if os.name == "nt":
            shell = Path(os.environ["SystemRoot"]) / "System32" / "cmd.exe"
            filename, argv, program = "helper.cmd", [str(shell), "/d", "/c", "helper.cmd"], "@echo off\r\necho "
        else:
            shell = Path("/bin/sh")
            filename, argv, program = "helper.sh", [str(shell), "helper.sh"], "echo "
        tools = ["filesystem.read", "filesystem.write", "shell.run"]
        options = {"op": "workspace", "target": target}
        execute = "return (await workspace.exec(" + json.dumps({
            "argv": argv, "justification": "Run the installed package acceptance helper."
        }) + ")).stdout.trim();"
        cells = []
        for revision, write_mode in [("one", "create"), ("two", "overwrite")]:
            content = program + "revision-" + revision + "\n"
            write = f"await workspace.writeText({json.dumps(filename)}, {json.dumps(content)}, {json.dumps(write_mode)});"
            cells.append(({**options, "code": write + execute}, "revision-" + revision))
        cells.append(({**options, "code": execute}, "revision-two"))

    class Provider(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            try:
                if self.path != "/v1/chat/completions":
                    raise ValueError("unexpected provider path")
                request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                names = sorted(item["function"]["name"] for item in request["tools"])
                expected = ["code_exec"] if mode == "code-only" else ["code_exec", "echo"]
                if names != expected:
                    raise ValueError(f"provider-visible catalog {names} differs from {expected}")
                turn = len(calls)
                if target is None and turn == 0:
                    if mode == "code-only" and "echo({text:string})" not in request["tools"][0]["function"]["description"]:
                        raise ValueError("the initial evaluator declaration omitted the eligible echo signature")
                if turn:
                    previous = [m for m in request["messages"] if m.get("role") == "tool"
                                and m.get("tool_call_id") == f"installed-cell-{turn - 1}"]
                    if len(previous) != 1 or cells[turn - 1][1] not in json.dumps(previous[0]["content"]):
                        raise ValueError(f"missing computed result from cell {turn - 1}")
                if turn < len(cells):
                    delta = {"tool_calls": [{"index": 0, "id": f"installed-cell-{turn}", "type": "function",
                                              "function": {"name": "code_exec", "arguments": json.dumps(cells[turn][0])}}]}
                    reason = "tool_calls"
                else:
                    delta, reason = {"content": "worker verified"}, "stop"
                calls.append(reason)
                event = {"id": "fixture", "choices": [{"index": 0, "delta": delta, "finish_reason": reason}]}
                body = ("data: " + json.dumps(event) + "\n\ndata: [DONE]\n\n").encode()
                self.send_response(200)
                self.send_header("Content-Type", "text/event-stream")
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)
            except Exception as error:
                errors.append(str(error))
                self.send_error(400)

    with HTTPServer(("127.0.0.1", 0), Provider) as server:
        origin = f"http://127.0.0.1:{server.server_port}"
        directory.mkdir()
        empty_path = directory / "empty-path"
        empty_path.mkdir()
        cli_env = {**os.environ, "PATH": str(empty_path), "COLOSSUS_HOME": str(directory / "home")}
        config = directory / "config.json"
        settings = {
            "schemaVersion": 3,
            "storage": {"path": str(directory / "state.redb"), "keys": {"kind": "none"}},
            "access": {"profile": "pinned", "tools": {"include": tools},
                       "actions": {"allow": ["provider.openai.chat", "code.output.release"]}},
            "policy": {"kind": "built_in", "require_post_effect": True},
            "providers": {"profiles": {"fixture": {"kind": "open_ai_compatible", "baseUrl": origin + "/v1", "timeoutMs": 10000}}},
            "models": {"profiles": {"fixture": {"providerProfile": "fixture", "model": "fixture", "contextWindowTokens": 32768,
                      "maxOutputTokens": 4096, "capabilities": {"toolCalls": True, "streaming": True}}}, "roles": {"primary": "fixture"}},
            "sandbox": {"backend": "native", "profile": "installed-code-worker", "allowBrokerFallback": False,
                        "networkDestinations": [origin], "timeoutMs": 10000, "maxOutputBytes": 1048576,
                        "maxProcesses": 1, "maxMemoryBytes": 67108864, "maxConcurrency": 1},
        }
        if target:
            settings["access"]["actions"]["allow"].extend(tools)
            backend = "danger_full_access" if target == "host" else "windows_job" if os.name == "nt" else "native"
            settings["sandbox"].update({
                "backend": backend, "profile": "installed-host" if target == "host" else "workspace-development",
                "acknowledgeDangerFullAccess": target == "host",
                "executables": [str(shell.resolve(strict=True))], "timeoutMs": 30000,
                "maxProcesses": 8, "maxMemoryBytes": 268435456,
            })
            cli_env["SHELL"] = str(shell)
        config.write_text(json.dumps(settings), encoding="utf-8")
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            result = subprocess.run([binary, "--config", config, "--tool-interface", mode, "run",
                                     "Verify the installed worker", "--stream", "--max-turns", "5"],
                                    cwd=directory, capture_output=True, encoding="utf-8", timeout=180,
                                    env=cli_env)
        finally:
            server.shutdown()
            thread.join()
        if errors or result.returncode != 0 or calls != ["tool_calls"] * len(cells) + ["stop"]:
            raise RuntimeError(f"{target or mode} failed ({calls}, {errors}): {result.stderr[-1500:]}")
        if target and (directory / filename).exists() != (target == "host"):
            raise RuntimeError(f"helper was written to the wrong execution target for {target}")
        if json.loads(result.stdout)["output"] != "worker verified":
            raise RuntimeError(f"{mode} final output differs")
        audit = subprocess.run([binary, "--config", config, "audit", "verify"], cwd=directory, check=True,
                               capture_output=True, encoding="utf-8", timeout=30,
                               env=cli_env)
        if json.loads(audit.stdout)["last_sequence"] < 1:
            raise RuntimeError("installed code-mode journal is empty")
        print(f"{target or mode}: installed worker, expected catalog, computed result and audit verified")


if __name__ == "__main__":
    executable = Path(sys.argv[1]).resolve(strict=True)
    # Keep the normal workspace path in the CLI manifest. TemporaryDirectory
    # needs a long-path spelling for cleanup of deeply nested, read-only blobs.
    root = Path.cwd()
    temp_root = str(root)
    if os.name == "nt":
        temp_root = "\\\\?\\UNC\\" + temp_root[2:] if temp_root.startswith("\\\\") else "\\\\?\\" + temp_root
    with tempfile.TemporaryDirectory(prefix="cm-", dir=temp_root) as tmp:
        for profile in ("code-only", "hybrid"):
            run_profile(executable, root / Path(tmp).name / profile, profile)
        for target in ("isolated", "host"):
            run_profile(executable, root / Path(tmp).name / target, "code-only", target)
