"""Drop a committed sign-out acknowledgment between the Swift store and hx-server."""
import contextlib
import http.client
import http.server
import json
import os
import pathlib
import socket
import sqlite3
import subprocess
import tempfile
import threading
import time

root = pathlib.Path.cwd()
server = root / "target/debug/hx-server"
endpoint = "/v1/phone/synthetic-phone/operations"
receipts = []

def request(port, method, path, body=None, headers=None):
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
    try:
        connection.request(method, path, body, headers or {})
        response = connection.getresponse()
        return response.status, response.read()
    finally:
        connection.close()

class Proxy(http.server.BaseHTTPRequestHandler):
    def forward(self):
        assert self.path == endpoint
        body = self.rfile.read(int(self.headers.get("Content-Length", "0")))
        headers = {"Authorization": self.headers["Authorization"], "Content-Type": "application/json"}
        status, content = request(upstream, self.command, self.path, body, headers)
        if self.command == "POST":
            receipts.append(status)
            if len(receipts) == 1:
                assert status == 200
                assert json.loads(content) == {"received": operation}
                status, content = 503, b'{"error":"upstream acknowledgment lost"}'
            print(f"Receipt POST {len(receipts)}: upstream {receipts[-1]}, client {status}", flush=True)
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(content)

    do_GET = do_POST = forward

    def log_message(self, *_):
        return

with tempfile.TemporaryDirectory() as scratch:
    work = pathlib.Path(scratch)
    state = work / "home"
    phone = work / "phone"
    phone.mkdir()
    cmd = [server, "--state-dir", state]
    env = {"PATH": os.environ["PATH"], "HX_PROVIDER": "stub"}
    subprocess.run([*cmd, "migrate"], env=env, check=True, capture_output=True)

    def token(name, scope, *prefix):
        return subprocess.check_output(
            [*cmd, "token", "create", "--name", name, "--scopes", scope, *prefix], env=env, text=True
        ).strip()

    phone_login = token("Synthetic phone", "ingest", "--prefix", "ios:synthetic-phone")
    agent_login = token("Synthetic reviewer", "agent")
    with contextlib.closing(sqlite3.connect(state / "core.sqlite")) as db, db:
        db.execute("INSERT INTO account_sessions(token_hash) SELECT hash FROM device_tokens WHERE name='Synthetic phone'")

    shared = sorted((root / "ios/Shared").glob("*.swift"))
    adapted = work / "PhoneStore.swift"
    adapted.write_text((root / "ios/App/PhoneStore.swift").read_text().replace("import FamilyControls\n", ""))
    fixture = work / "SignOutRetry.swift"
    source = (root / "ios/Verification/SignOutRetry.swift").read_text()
    fixture.write_text(source.replace('"synthetic-phone-login"', 'ProcessInfo.processInfo.environment["SOL_TEST_PHONE_LOGIN"]!'))
    binary = work / "signout"
    subprocess.run(["swiftc", *shared, adapted, fixture, "-o", binary], check=True)

    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        upstream = listener.getsockname()[1]
    with subprocess.Popen([*cmd, "serve", "--listen", f"127.0.0.1:{upstream}"], env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as service:
        try:
            for _ in range(100):
                try:
                    if request(upstream, "GET", "/healthz")[0] == 200:
                        break
                except ConnectionRefusedError:
                    time.sleep(0.05)
            else:
                raise RuntimeError("The isolated server did not start")

            def tool(name, args):
                protocol = "2026-07-28"
                body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {
                    "name": name, "arguments": args, "_meta": {
                        "io.modelcontextprotocol/protocolVersion": protocol,
                        "io.modelcontextprotocol/clientCapabilities": {},
                    },
                }})
                headers = {"Authorization": "Bearer " + agent_login, "Content-Type": "application/json",
                           "Accept": "application/json, text/event-stream", "mcp-protocol-version": protocol,
                           "mcp-method": "tools/call", "mcp-name": name}
                status, result = request(upstream, "POST", "/mcp", body, headers)
                assert status == 200, (status, result)
                return json.loads(result)["result"]["structuredContent"]

            queued = tool("run_action", {"name": "phone_signout"})
            assert queued["status"] == "pending", queued
            operation = queued["record"]["id"]
            with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Proxy) as proxy:
                thread = threading.Thread(target=proxy.serve_forever, daemon=True)
                thread.start()
                try:
                    for phase in ("start", "restart", "after-ack"):
                        subprocess.run([binary, f"http://127.0.0.1:{proxy.server_port}", phone, phase],
                                       env={**os.environ, "SOL_TEST_PHONE_LOGIN": phone_login}, check=True, timeout=20)
                finally:
                    proxy.shutdown()
            result = tool("run_action", {"name": "phone_result", "arguments": {"id": operation}})
            assert result["status"] == "applied", result
            status, _ = request(upstream, "GET", endpoint, headers={"Authorization": "Bearer " + phone_login})
            assert status == 401, status
            print("Server confirms applied sign-out and revoked phone login", flush=True)
            pending = phone / "disconnect-receipts"
            assert not pending.exists() or not json.loads(pending.read_text()), (
                "Sign-out credentials remain after acknowledgement recovery"
            )
        finally:
            service.terminate()
