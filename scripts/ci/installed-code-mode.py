"""Exercise code-mode interfaces using the installed CLI and a local provider."""
import argparse
import hashlib
import json
import os
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
import re
import subprocess
import sys
import tempfile
from threading import Thread


def export_installer(binary, directory):
    """Check that an installed binary carries the matching offline installer."""
    empty_path = directory / "empty-path"
    empty_path.mkdir()
    home = directory / "unused-home"
    env = {**os.environ, "PATH": str(empty_path), "COLOSSUS_HOME": str(home)}
    command = [binary, "--output", "json", "config", "export-runtime-installer", directory]
    installer = directory / "install-workspace-runtime.py"
    invalid = subprocess.run([*command, "--tool-interface", "direct"], cwd=directory,
                             env=env, capture_output=True, timeout=30)
    if invalid.returncode == 0 or installer.exists():
        raise RuntimeError("installer export accepted a run-only option")
    # macOS volumes may reject the name before it can reach the CLI.
    if sys.platform.startswith("linux"):
        invalid_dir = directory / os.fsdecode(b"invalid-\xff")
        invalid_dir.mkdir()
        invalid = subprocess.run([*command[:-1], invalid_dir], cwd=directory, env=env,
                                 capture_output=True, timeout=30)
        if invalid.returncode == 0 or any(invalid_dir.iterdir()):
            raise RuntimeError("installer export wrote an unreportable path")
    result = subprocess.run(command, cwd=directory, env=env, check=True, capture_output=True,
                            encoding="utf-8", timeout=30)
    if Path(json.loads(result.stdout)["installer_path"]) != installer or home.exists():
        raise RuntimeError("installer export used runtime state or reported the wrong destination")
    source = Path(__file__).resolve().parents[1] / installer.name
    if installer.read_bytes() != source.read_bytes():
        raise RuntimeError("packaged workspace installer differs from the release source")
    sources = subprocess.run([sys.executable, "-IB", installer, "both", "--sources"],
                             cwd=directory, check=True, capture_output=True, encoding="utf-8", timeout=30)
    lines = sources.stdout.splitlines()
    if len(lines) != 2 or any(not re.fullmatch(r"[0-9a-f]{64}  https://\S+", line) for line in lines):
        raise RuntimeError("installer did not report both pinned archives")
    existing = empty_path / installer.name
    existing.write_bytes(b"operator-owned file")
    retry = subprocess.run([*command[:-1], empty_path], cwd=directory, env=env,
                           capture_output=True, timeout=30)
    if retry.returncode == 0 or existing.read_bytes() != b"operator-owned file":
        raise RuntimeError("installer export replaced an existing file")
    print("workspace installer: matching offline copy, sources and no-overwrite check verified")
    return installer


def install_archives(installer, archives):
    """Optionally test the exported installer using previously downloaded archives."""
    command = [sys.executable, "-IB", installer, "both", "--archives", archives,
               "--root", installer.parent / "runtimes"]
    if os.name == "nt":
        command.append("--windows-appcontainer-read")
    result = subprocess.run(command, cwd=installer.parent, check=True, capture_output=True,
                            encoding="utf-8", timeout=180)
    sandbox = json.loads(result.stdout)["sandbox"]
    if len(sandbox["executables"]) != 2:
        raise RuntimeError("expected both interpreter grants from the exported installer")
    return sandbox


def runtime_cells(runtime):
    """Exercise direct file and argv operations without a JS coordination cell."""
    name = runtime.stem if os.name == "nt" else runtime.name
    output = "verified-42"
    payloads = {}
    if name == "node":
        payloads["src/value.cjs"] = "module.exports = 42;\n"
        payloads["src/check file.mjs"] = (
            "import value from './value.cjs';\n"
            "import {writeFileSync} from 'node:fs';\n"
            "writeFileSync('result.txt', 'verified-' + value);\n"
            "console.log(process.version);\n"
        )
        flags = ["--preserve-symlinks", "--preserve-symlinks-main"] if os.name == "nt" else []
        argv = [name, *flags, "src/check file.mjs"]
    elif name in ("python", "python3.12"):
        payloads["src/check file.py"] = (
            "from pathlib import Path\nimport sys\n"
            "Path('result.txt').write_text('verified-' + str(6 * 7), encoding='utf-8')\n"
            "print(sys.version.split()[0])\n"
        )
        argv = [name, "-I", "-B", "src/check file.py"]
    else:
        raise ValueError("unexpected interpreter name")
    package = runtime.parent.parent if runtime.parent.name == "bin" else runtime.parent
    manifest = json.loads((package / "runtime.json").read_text(encoding="utf-8"))
    version = ("v" if name == "node" else "") + manifest["version"]
    options = {"op": "workspace", "target": "isolated"}
    checks = [({**options, "file": {"action": "writeText", "path": path, "content": text}},
               {"exit_code": 0}) for path, text in payloads.items()]
    checks.append(
        ({**options, "argv": argv, "justification": "Check the installed workspace interpreter."},
         {"exit_code": 0, "stdout": version + os.linesep if name != "node" else version + "\n",
          "stderr": "", "truncated": False})
    )
    if os.name == "nt" and name == "node":
        # The Windows worker cannot service Node's default piped child stdio.
        # Exercise the documented opt-in path and verify the test actually ran.
        test = "src/value.test.cjs"
        source = (
            "const fs = require('node:fs');\n"
            "require('node:test')('value', () => {\n"
            "  require('node:assert/strict').equal(fs.readFileSync('result.txt', 'utf8'), 'verified-42');\n"
            "  fs.writeFileSync('tested.txt', 'passed');\n"
            "});\n"
        )
        test_argv = [name, *flags, "--test", "--test-isolation=none",
                     "--test-reporter=tap", "--test-reporter-destination=report.tap", test]
        checks.extend([
            ({**options, "file": {"action": "writeText", "path": test, "content": source}}, {"exit_code": 0}),
            ({**options, "argv": test_argv, "justification": "Run the isolated helper's single-process test."},
             {"exit_code": 0, "stdout": "", "stderr": "", "truncated": False}),
            ({**options, "file": {"action": "readText", "path": "tested.txt"}}, {"text": "passed"}),
        ])
    checks.extend([
        ({**options, "file": {"action": "readText", "path": "result.txt"}}, {"text": output}),
        ({**options, "file": {"action": "exportFile", "from": "result.txt", "to": "published-helper"}},
         {"bytes": len(output), "sha256": hashlib.sha256(output.encode()).hexdigest()}),
    ])
    return checks, output


def run_profile(binary, directory, mode, target=None, runtime=None, runtime_grants=()):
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
    if mode == "workspace-only" and target is None:
        tools = []
        compute = """
            if ((await tools.search("echo")).length !== 0) throw new Error("unexpected catalog");
            return "sum=" + [2, 3, 5].reduce((total, value) => total + value, 0);
        """
        cells = [({"code": compute}, "sum=10")]
    if target:
        if os.name == "nt":
            shell = Path(os.environ["SystemRoot"]) / "System32" / "cmd.exe"
            filename, argv, program = "helper.cmd", [str(shell), "/d", "/c", "helper.cmd"], "@echo off\r\necho "
            comment = "rem "
        else:
            shell = Path("/bin/sh")
            filename, argv, program = "helper.sh", [str(shell), "helper.sh"], "echo "
            comment = "# "
        tools = ["filesystem.read", "filesystem.write", "shell.run"]
        options = {"op": "workspace", "target": target}
        execute = "return (await workspace.exec(" + json.dumps({
            "argv": argv, "justification": "Run the installed package acceptance helper."
        }) + ")).stdout.trim();"
        cells = []
        for revision, write_mode in [("one", "create"), ("two", "overwrite")]:
            content = program + "revision-" + revision + "\n" + comment + 'literal \\n and "quotes"\n'
            write = f"await workspace.writeText({json.dumps(filename)}, workspace.inputs[0], {json.dumps(write_mode)});"
            cells.append(({**options, "code": write + execute, "inputs": [content]}, "revision-" + revision))
        cells.append(({**options, "code": execute}, "revision-two"))
        if mode == "workspace-only":
            denied = """
                if ((await tools.search("read")).length !== 0) throw new Error("unexpected catalog");
                const blocked = await tools.call("filesystem.write", {
                    path: "unexpected.txt", content: "unexpected effect", mode: "create",
                }).then(() => false, () => true);
                if (!blocked) throw new Error("unexpected generic dispatch");
            """
            cells.insert(0, ({**options, "code": denied + 'return "catalog sealed";'}, "catalog sealed"))
            publish = f"await workspace.exportFile({json.dumps(filename)}, 'published-helper');"
            cells[-1][0]["code"] = publish + execute
    if runtime:
        cells, content = runtime_cells(runtime)
        filename = "result.txt"

    class Provider(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_POST(self):
            try:
                if self.path != "/v1/chat/completions":
                    raise ValueError("unexpected provider path")
                request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
                names = sorted(item["function"]["name"] for item in request["tools"])
                expected = ["code_exec", "echo"] if mode == "hybrid" else ["code_exec"]
                if names != expected:
                    raise ValueError(f"provider-visible catalog {names} differs from {expected}")
                turn = len(calls)
                if mode == "workspace-only" and turn == 0:
                    description = request["tools"][0]["function"]["description"]
                    generic_apis = ("tools.search", "tools.call", "tools.describe")
                    if ("workspace.exec" in description) != bool(target) or any(api in description for api in generic_apis):
                        raise ValueError("workspace-only declaration exposed the wrong surface")
                if target is None and turn == 0:
                    if mode == "code-only" and "echo({text:string})" not in request["tools"][0]["function"]["description"]:
                        raise ValueError("the initial evaluator declaration omitted the eligible echo signature")
                if turn:
                    previous = [m for m in request["messages"] if m.get("role") == "tool"
                                and m.get("tool_call_id") == f"installed-cell-{turn - 1}"]
                    if len(previous) != 1:
                        raise ValueError(f"missing computed result from cell {turn - 1}")
                    value = previous[0]["content"]
                    expected_result = cells[turn - 1][1]
                    if isinstance(expected_result, dict):
                        if json.loads(value) != expected_result:
                            raise ValueError(f"unexpected structured result from cell {turn - 1}")
                    elif expected_result not in json.dumps(value):
                        raise ValueError(f"unexpected computed result from cell {turn - 1}")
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
        if mode == "workspace-only":
            settings["agent"] = {"allowedToolInterfaces": ["direct", "workspace_only"]}
        if mode == "workspace-only" and target:
            settings["sandbox"]["filesystem"] = [{"root": str(directory), "mode": "write"}]
        if runtime:
            settings["sandbox"]["executables"].append(str(runtime))
            settings["sandbox"]["maxMemoryBytes"] = 536870912
            # Only apply matching installer grants. Do not fill in missing access
            # in the fixture or silently give one runtime another's permissions.
            needed = None
            if os.name != "nt" and runtime.name == "python3.12":
                needed = runtime.parent.parent
            elif sys.platform == "linux" and runtime.name == "node":
                needed = Path("/etc/ssl/openssl.cnf")
            if needed is not None:
                grant = {"mode": "read", "root": str(needed)}
                if grant in runtime_grants:
                    settings["sandbox"]["filesystem"].append(grant)
        config.write_text(json.dumps(settings), encoding="utf-8")
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            result = subprocess.run([binary, "--config", config, "--tool-interface", mode, "run",
                                     "Verify the installed worker", "--stream", "--max-turns", str(max(5, len(cells) + 1))],
                                    cwd=directory, capture_output=True, encoding="utf-8", timeout=180,
                                    env=cli_env)
        finally:
            server.shutdown()
            thread.join()
        if errors or result.returncode != 0 or calls != ["tool_calls"] * len(cells) + ["stop"]:
            raise RuntimeError(f"{target or mode} failed ({calls}, {errors}): {result.stderr[-1500:]}")
        if target and (directory / filename).exists() != (target == "host"):
            raise RuntimeError(f"helper was written to the wrong execution target for {target}")
        if mode == "workspace-only" and target:
            if (directory / "unexpected.txt").exists():
                raise RuntimeError("workspace-only executed a generic child tool")
            if (directory / "published-helper").read_bytes() != content.encode("utf-8"):
                raise RuntimeError("workspace-only failed to publish the literal revised helper")
        if json.loads(result.stdout)["output"] != "worker verified":
            raise RuntimeError(f"{mode} final output differs")
        audit = subprocess.run([binary, "--config", config, "audit", "verify"], cwd=directory, check=True,
                               capture_output=True, encoding="utf-8", timeout=30,
                               env=cli_env)
        if json.loads(audit.stdout)["last_sequence"] < 1:
            raise RuntimeError("installed code-mode journal is empty")
        scenario = " ".join(filter(None, [mode, target, runtime.name if runtime else None]))
        print(f"{scenario}: installed worker, expected catalog, computed result and audit verified")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    runtimes = parser.add_mutually_exclusive_group()
    runtimes.add_argument("grants", nargs="?", type=Path, help="trusted sandbox grants JSON")
    runtimes.add_argument("--archives", type=Path, help="test both pinned archives offline")
    args = parser.parse_args()
    executable = args.cli.resolve(strict=True)
    # Keep the normal workspace path in the CLI manifest. TemporaryDirectory
    # needs a long-path spelling for cleanup of deeply nested, read-only blobs.
    root = Path.cwd()
    temp_root = str(root)
    if os.name == "nt":
        temp_root = "\\\\?\\UNC\\" + temp_root[2:] if temp_root.startswith("\\\\") else "\\\\?\\" + temp_root
    with tempfile.TemporaryDirectory(prefix="cm-", dir=temp_root) as tmp:
        installer = export_installer(executable, root / Path(tmp).name)
        for profile in ("code-only", "hybrid"):
            run_profile(executable, root / Path(tmp).name / profile, profile)
        for target in ("isolated", "host"):
            run_profile(executable, root / Path(tmp).name / target, "code-only", target)
        # Keep fixture paths short for Windows installer roots and nested workspace state.
        run_profile(executable, root / Path(tmp).name / "compute", "workspace-only")
        run_profile(executable, root / Path(tmp).name / "work", "workspace-only", "isolated")
        if args.archives or args.grants:
            config = (install_archives(installer, args.archives.resolve(strict=True))
                      if args.archives else json.loads(args.grants.read_text(encoding="utf-8-sig"))["sandbox"])
            grants = config["executables"]
            if not 1 <= len(grants) <= 2:
                raise ValueError("expected one or two installed interpreter paths")
            for index, path in enumerate(grants):
                run_profile(executable, root / Path(tmp).name / f"r{index}", "workspace-only",
                            "isolated", Path(path), config.get("filesystem", []))
