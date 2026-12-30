"""Opt-in ACP qualification on Linux x86-64 using pinned release ZIPs.

Run with Python 3.11+ and pass the directory containing the Vibe archive.
Use --kiro to include Kiro's session lifecycle probe (no prompts).
No model subscription, real API key, user configuration or download is required.
"""

import argparse
import asyncio
import hashlib
import json
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
import shutil
import tempfile
import threading
import zipfile


RELEASES = {
    "vibe": (
        "vibe-acp-linux-x86_64-3.2.9.zip",
        "91774bfdb1f8728ebca2687bab29f5f97c4597bfb7bee748530fb9a0a7d1c986",
    ),
    "kiro": (
        "kirocli-x86_64-linux-musl.zip",
        "73e3622c4f0b6b5c8271029b3b801acc6a7fab6c5934050ece83ee01bd41f624",
    ),
}
MODEL = "mistral-large-4-0"


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


def command(profile, archives, destination, kiro):
    filename, digest = RELEASES[profile]
    archive = kiro if profile == "kiro" else archives / filename
    with archive.open("rb") as source:
        actual = hashlib.file_digest(source, "sha256").hexdigest()
        require(actual == digest, f"Unexpected {profile} archive checksum")
        source.seek(0)
        with zipfile.ZipFile(source) as bundle:
            bundle.extractall(destination)
    if profile == "kiro":
        program = destination / "kirocli/bin/kiro-cli"
        program.chmod(0o700)
        return [program, "acp", "--agent-engine", "v2"]
    program = destination / "vibe-acp"
    program.chmod(0o700)
    return [program]


class Loopback(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        self.send_error(404)

    def mcp(self, frame):
        method = frame["method"]
        if self.headers.get("Authorization") != self.server.grant:
            self.server.failures.append("MCP request with missing or stale grant")
            self.send_error(401)
            return
        if "id" not in frame:
            self.send_response(202)
            self.end_headers()
            return
        if method == "initialize":
            result = {
                "protocolVersion": frame["params"]["protocolVersion"],
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "synthetic", "version": "1.0.0"},
            }
        elif method == "tools/list":
            self.server.discovered = True
            result = {
                "tools": [
                    {
                        "name": "fixture_test",
                        "description": "Act on synthetic data",
                        "inputSchema": {"type": "object"},
                    }
                ]
            }
        else:
            result = {}
        self.respond({"jsonrpc": "2.0", "id": frame["id"], "result": result})

    def do_POST(self):
        raw = self.rfile.read(int(self.headers["Content-Length"]))
        if self.path == "/mcp":
            self.mcp(json.loads(raw))
        elif self.path == "/v1/chat/completions":
            base = {
                "id": "chatcmpl-demo",
                "object": "chat.completion.chunk",
                "created": 1,
                "model": MODEL,
            }
            chunk = {
                "index": 0,
                "delta": {"role": "assistant", "content": self.server.answer},
                "finish_reason": None,
            }
            end = {"index": 0, "delta": {"content": ""}, "finish_reason": "stop"}
            usage = {"prompt_tokens": 5, "completion_tokens": 2, "total_tokens": 7}
            self.respond(
                dict(base, choices=[chunk]),
                dict(base, choices=[end], usage=usage),
                stream=True,
            )
        else:
            self.server.failures.append("Unexpected POST to model endpoint")
            self.send_error(404)

    def respond(self, *frames, stream=False):
        if stream:
            body = "".join(f"data: {json.dumps(frame)}\n\n" for frame in frames)
            body += "data: [DONE]\n\n"
        else:
            body = json.dumps(frames[0])
        payload = body.encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream" if stream else "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)


def configure(profile, home, url):
    env = {
        "PATH": "/usr/local/bin:/usr/bin:/bin",
        "HOME": str(home),
        "HTTPS_PROXY": "http://127.0.0.1:1",
        "HTTP_PROXY": "http://127.0.0.1:1",
        "NO_PROXY": "localhost,127.0.0.1",
    }
    if profile == "kiro":
        settings = home / ".kiro/settings"
        settings.mkdir(parents=True, exist_ok=True)
        (settings / "cli.json").write_text(json.dumps({
            "telemetry.enabled": False,
            "codeWhisperer.shareCodeWhispererContentWithAWS": False,
        }))
        env["KIRO_API_KEY"] = "ksk_synthetic"
    else:
        folder = home / ".vibe"
        folder.mkdir(exist_ok=True)
        cache = folder / "logs/mcp-descriptors"
        if cache.exists():
            shutil.rmtree(cache)
        env.update(VIBE_ENABLE_TELEMETRY="false", MISTRAL_API_KEY="synthetic-key")
        (folder / "config.toml").write_text(
            f"""active_model="{MODEL}"
enable_builtin_models=false
[[providers]]
name="mistral"
api_base="{url}/v1"
api_key_env_var="MISTRAL_API_KEY"
backend="mistral"
[[models]]
name="{MODEL}"
provider="mistral"
alias="{MODEL}"
"""
        )
    return env


async def call(process, method, **params):
    frame = {"jsonrpc": "2.0", "method": method, "params": params, "id": method}
    process.stdin.write((json.dumps(frame) + "\n").encode())
    await process.stdin.drain()
    chunks = []
    async with asyncio.timeout(60):
        while line := await process.stdout.readline():
            reply = json.loads(line)
            if reply.get("id") == method:
                require("result" in reply, f"{method} failed")
                return reply["result"], "".join(chunks)
            if reply.get("method") == "session/update" and method == "session/prompt":
                event = reply["params"]
                if event["update"]["sessionUpdate"] == "agent_message_chunk":
                    require(event["sessionId"] == params["sessionId"], "Wrong session")
                    chunks.append(event["update"]["content"]["text"])
    raise RuntimeError(f"Child exited during {method}")


async def turn(profile, argv, home, server, saved):
    cwd = home / "work"
    cwd.mkdir(exist_ok=True)
    url = f"http://127.0.0.1:{server.server_port}"
    server.grant = "Bearer synthetic-second" if saved else "Bearer synthetic-first"
    server.answer = "RESUMED" if saved else "INITIAL"
    server.discovered = False
    process = await asyncio.create_subprocess_exec(
        *argv,
        env=configure(profile, home, url),
        cwd=cwd,
        stdin=asyncio.subprocess.PIPE,
        stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.DEVNULL,
        limit=16_000_000,
    )
    try:
        initialized, _ = await call(
            process,
            "initialize",
            protocolVersion=1,
            clientCapabilities={},
            clientInfo={"name": "cairn", "version": "0.52.3", "title": "Cairn"},
        )
        caps = initialized["agentCapabilities"]
        require(caps["mcpCapabilities"]["http"], "No HTTP MCP support")
        endpoint = {
            "name": "cairn_workspace",
            "type": "http",
            "url": url + "/mcp",
            "headers": [{"name": "Authorization", "value": server.grant}],
        }
        method = "session/new"
        params = {"cwd": str(cwd), "mcpServers": [endpoint]}
        if saved:
            method = "session/resume" if profile == "vibe" else "session/load"
            params["sessionId"] = saved
        session, _ = await call(process, method, **params)
        sid = session.get("sessionId", saved)
        require(sid and (not saved or saved == sid), "Session identity mismatch")
        if profile == "kiro":
            # The v2 engine advertises MCP over HTTP. Observe discovery
            # separately so session success cannot be mistaken for tool support.
            await asyncio.sleep(3)
            discovery = "observed" if server.discovered else "not observed"
            print(f"kiro {method} passed, HTTP MCP discovery {discovery}, no prompt sent", flush=True)
            return sid
        require(
            any(option.get("currentValue") == MODEL for option in session["configOptions"]),
            "Vibe did not confirm the requested model",
        )
        result, text = await call(
            process,
            "session/prompt",
            sessionId=sid,
            prompt=[{"type": "text", "text": "confirm local"}],
        )
        require(result.get("stopReason") == "end_turn", "Unconfirmed turn")
        require(text == server.answer, "Missing or unexpected stream")
        require(server.discovered, "Missing MCP tools/list with the current grant")
        require(not server.failures, ", ".join(server.failures))
        print(f"{profile} {method} passed MCP discovery, streamed prompt and end_turn", flush=True)
        return sid
    finally:
        process.stdin.close()
        try:
            await asyncio.wait_for(process.wait(), 4)
        except TimeoutError:
            process.kill()
            await process.wait()


async def qualify(archives, kiro):
    with ThreadingHTTPServer(("127.0.0.1", 0), Loopback) as server:
        server.failures = []
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            for profile in RELEASES:
                if profile == "kiro" and not kiro:
                    continue
                with tempfile.TemporaryDirectory() as root:
                    home = Path(root) / "home"
                    home.mkdir()
                    argv = command(profile, archives, Path(root) / "binary", kiro)
                    saved = await turn(profile, argv, home, server, None)
                    await turn(profile, argv, home, server, saved)
        finally:
            server.shutdown()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archives", type=Path)
    parser.add_argument("--kiro", type=Path, help="path to the Kiro release ZIP")
    args = parser.parse_args()
    asyncio.run(qualify(args.archives, args.kiro))
