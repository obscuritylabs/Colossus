"""Exercise both code-mode interfaces using the installed CLI and a local provider."""
import json
import os
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
import subprocess
import sys
import tempfile
from threading import Thread


def run_profile(binary, directory, mode):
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
                if not calls:
                    if mode == "code-only" and "echo({text:string})" not in request["tools"][0]["function"]["description"]:
                        raise ValueError("the initial evaluator declaration omitted the eligible echo signature")
                    delta = {"tool_calls": [{"index": 0, "id": "installed-cell", "type": "function",
                                              "function": {"name": "code_exec", "arguments": json.dumps({"code": source})}}]}
                    reason = "tool_calls"
                else:
                    messages = [m for m in request["messages"] if m.get("role") == "tool"]
                    if len(calls) != 1 or not any("VERIFIED CELL" in json.dumps(m["content"]) for m in messages):
                        raise ValueError("provider did not receive the computed nested-tool result")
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
        config.write_text(json.dumps({
            "schemaVersion": 3,
            "storage": {"path": str(directory / "state.redb"), "keys": {"kind": "none"}},
            "access": {"profile": "pinned", "tools": {"include": ["echo"]},
                       "actions": {"allow": ["provider.openai.chat", "code.output.release"]}},
            "policy": {"kind": "built_in", "require_post_effect": True},
            "providers": {"profiles": {"fixture": {"kind": "open_ai_compatible", "baseUrl": origin + "/v1", "timeoutMs": 10000}}},
            "models": {"profiles": {"fixture": {"providerProfile": "fixture", "model": "fixture", "contextWindowTokens": 32768,
                      "maxOutputTokens": 4096, "capabilities": {"toolCalls": True, "streaming": True}}}, "roles": {"primary": "fixture"}},
            "sandbox": {"backend": "native", "profile": "installed-code-worker", "allowBrokerFallback": False,
                        "networkDestinations": [origin], "timeoutMs": 10000, "maxOutputBytes": 1048576,
                        "maxProcesses": 1, "maxMemoryBytes": 67108864, "maxConcurrency": 1},
        }), encoding="utf-8")
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            result = subprocess.run([binary, "--config", config, "--tool-interface", mode, "run",
                                     "Verify the installed worker", "--stream", "--max-turns", "4"],
                                    cwd=directory, capture_output=True, text=True, timeout=90,
                                    env=cli_env)
        finally:
            server.shutdown()
            thread.join()
        if errors or result.returncode != 0 or calls != ["tool_calls", "stop"]:
            raise RuntimeError(f"{mode} failed ({calls}, {errors}): {result.stderr[-1500:]}")
        if json.loads(result.stdout)["output"] != "worker verified":
            raise RuntimeError(f"{mode} final output differs")
        audit = subprocess.run([binary, "--config", config, "audit", "verify"], cwd=directory, check=True,
                               capture_output=True, text=True, timeout=30,
                               env=cli_env)
        if json.loads(audit.stdout)["last_sequence"] < 1:
            raise RuntimeError("installed code-mode journal is empty")
        print(f"{mode}: installed worker, expected catalog, nested echo, returned result and audit verified")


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
