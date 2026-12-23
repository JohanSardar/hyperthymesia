"""Loopback HTTP regression test. Only Supabase email delivery/verification is simulated."""

import base64
import contextlib
import hashlib
import html
import http.client
import http.server
import json
import os
from pathlib import Path
import re
import secrets
import socket
import sqlite3
import subprocess
import tempfile
import threading
import time
from urllib.parse import parse_qs, urlencode, urlsplit

BIN = Path(os.environ.get("HX_BIN", "target/debug")).resolve()


class Identity(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        assert not self.headers.get("Authorization")
        if self.path == "/auth/v1/otp":
            assert request["create_user"] is False
            result = {}
        elif self.path == "/auth/v1/verify" and request["token"] == "123456":
            result = {"user": {"id": request["email"]}, "access_token": "upstream-only"}
        else:
            self.send_error(403)
            return
        self.send_response(200)
        self.end_headers()
        self.wfile.write(json.dumps(result).encode())


@contextlib.contextmanager
def identity():
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Identity) as server:
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            yield f"http://127.0.0.1:{server.server_port}"
        finally:
            server.shutdown()


@contextlib.contextmanager
def home(directory, issuer=None, user="alice@example.invalid", **extra):
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    origin = f"http://127.0.0.1:{port}"
    env = dict(
        PATH=os.environ["PATH"],
        HOME=str(directory),
        HX_STATE_DIR=str(directory),
        HX_PROVIDER="stub",
        **extra,
    )
    if issuer:
        env.update(
            HX_SUPABASE_URL=issuer,
            HX_SUPABASE_PUBLISHABLE_KEY="sb_publishable_test",
            HX_ACCOUNT_ORIGIN=origin,
        )
    subprocess.run([BIN / "hx-server", "migrate"], env=env, check=True)
    if issuer:
        with sqlite3.connect(directory / "core.sqlite") as db:
            db.execute(
                "INSERT INTO account_owner(singleton,issuer,subject) VALUES(1,?,?)",
                (issuer, user),
            )
    process = subprocess.Popen(
        [BIN / "hx-server", "serve", "--listen", origin[7:]], env=env
    )
    try:
        for _ in range(100):
            assert process.poll() is None
            try:
                with socket.create_connection(("127.0.0.1", port)):
                    break
            except ConnectionRefusedError:
                time.sleep(0.05)
        yield origin
    finally:
        process.terminate()
        process.wait(timeout=15)


def request(
    origin,
    path,
    status=200,
    *,
    body=None,
    form=None,
    headers=None,
    token=None,
    method=None,
):
    h = dict(headers or {})
    if token:
        h["Authorization"] = f"Bearer {token}"
    raw = None
    if form is not None:
        h["Content-Type"] = "application/x-www-form-urlencoded"
        raw = urlencode(form)
    elif body is not None:
        h["Content-Type"] = "application/json"
        raw = json.dumps(body)
    if path == "/mcp":
        h.update(
            {
                "Accept": "application/json, text/event-stream",
                "MCP-Protocol-Version": body.get("params", {}).get(
                    "protocolVersion", "2026-07-28"
                ),
                "MCP-Method": body["method"],
            }
        )
        if "name" in body.get("params", {}):
            h["MCP-Name"] = body["params"]["name"]
    port = urlsplit(origin).port
    if urlsplit(origin).hostname.endswith(".homes.test"):
        h.setdefault("Host", urlsplit(origin).netloc)
        port = int(os.environ["HX_CONTROL_PORT"])
    with contextlib.closing(
        http.client.HTTPConnection("127.0.0.1", port, timeout=90)
    ) as conn:
        conn.request(method or ("POST" if raw is not None else "GET"), path, raw, h)
        reply = conn.getresponse()
        if reply.headers.get_content_type() == "application/x-tar":
            assert reply.status == status
            return reply.read()
        data = reply.read().decode()
        print(
            origin,
            path.split("?")[0],
            reply.status,
            data[:150] if reply.status >= 400 else "",
        )
        assert reply.status == status, (reply.status, status, data[:150])
        if status == 303:
            return parse_qs(urlsplit(reply.headers["location"]).query)
        if path == "/mcp" and status == 401 and not token:
            assert (
                origin + "/.well-known/oauth-protected-resource/mcp"
                in reply.headers["WWW-Authenticate"]
            )
        return json.loads(data) if data.startswith(("{", "[")) else data


LIST = {
    "jsonrpc": "2.0",
    "id": 1,
    "method": "tools/list",
    "params": {
        "_meta": {
            "io.modelcontextprotocol/protocolVersion": "2026-07-28",
            "io.modelcontextprotocol/clientCapabilities": {},
        }
    },
}


def oauth(origin, user, attacks=False, other=None):
    request(origin, "/mcp", 401, body=LIST)
    resource = request(origin, "/.well-known/oauth-protected-resource/mcp")
    assert resource["resource"] == origin + "/mcp" and resource[
        "authorization_servers"
    ] == [origin]
    meta = request(origin, "/.well-known/oauth-authorization-server")
    assert (
        meta["code_challenge_methods_supported"] == ["S256"]
        and meta["issuer"] == origin
    )
    callback = "http://127.0.0.1:42536/callback"
    client = request(
        origin,
        "/oauth/register",
        201,
        body={
            "redirect_uris": [callback],
            "client_name": "Orbit",
            "token_endpoint_auth_method": "none",
            "grant_types": ["authorization_code", "refresh_token"],
        },
    )
    # Native clients can select a different free loopback port at launch.
    callback = "http://127.0.0.1:49192/callback"
    verifier = secrets.token_urlsafe(48)
    challenge = (
        base64.urlsafe_b64encode(hashlib.sha256(verifier.encode()).digest())
        .decode()
        .rstrip("=")
    )
    params = dict(
        client_id=client["client_id"],
        redirect_uri=callback,
        resource=origin + "/mcp",
        response_type="code",
        code_challenge=challenge,
        code_challenge_method="S256",
        scope="agent",
        state=secrets.token_urlsafe(),
    )
    path = "/oauth/authorize"
    if attacks:
        for change in [
            dict(client_id=url)
            for url in [
                "https://127.0.0.1/meta",
                "https://[::1]/meta",
                "https://169.254.169.254/a",
                "https://localhost/meta",
                "http://localhost/a",
                "https://[::ffff:127.0.0.1]/meta",
                "https://a@localhost/a",
            ]
        ] + [
            dict(redirect_uri=callback + "/other"),
            dict(scope="admin"),
            dict(code_challenge="wrong"),
            dict(code_challenge_method="plain"),
            dict(resource=origin + "/other"),
        ]:
            print("reject", change)
            request(origin, path + "?" + urlencode(params | change), 400)
        for field in ("resource", "code_challenge", "code_challenge_method"):
            request(
                origin,
                path + "?" + urlencode({k: v for k, v in params.items() if k != field}),
                400,
            )
        for h in [{"Host": "rebinding.invalid"}, {"Origin": "https://wrong.invalid"}]:
            request(origin, "/mcp", 403, body=LIST, headers=h)
        request(origin, "/mcp", 401, body=LIST, token="upstream-only")
    page = request(origin, path + "?" + urlencode(params))
    hidden = html.unescape(re.search('name="request" value="([^"]+)"', page)[1])
    form = dict(request=hidden, email=user)
    headers = {"Origin": origin}
    request(origin, path, form=form, headers=headers)
    if attacks or other:
        request(
            origin,
            path,
            403,
            form=dict(form, email=other or "bob@example.invalid", code="123456"),
            headers=headers,
        )
        request(origin, path, 400, form=dict(form, code="123456"))
    reply = request(origin, path, 303, form=dict(form, code="123456"), headers=headers)
    assert reply["state"] == [params["state"]] and reply["iss"] == [origin]
    exchange = dict(
        client_id=params["client_id"],
        code=reply["code"][0],
        grant_type="authorization_code",
        resource=params["resource"],
        redirect_uri=callback,
        code_verifier=verifier,
    )
    if attacks:
        for change in [
            dict(resource=origin),
            dict(code_verifier="z" * 43),
            dict(redirect_uri=callback + "x"),
            dict(code_verifier=""),
        ]:
            request(origin, "/oauth/token", 400, form=exchange | change)
    issued = request(origin, "/oauth/token", form=exchange)
    request(origin, "/oauth/token", 400, form=exchange)
    access = issued["access_token"]
    init = dict(
        LIST,
        method="initialize",
        params={
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": {"name": "Orbit", "version": "1"},
        },
    )
    print(
        "negotiated",
        request(origin, "/mcp", token=access, body=init)["result"]["protocolVersion"],
    )
    assert request(origin, "/mcp", token=access, body=LIST)["result"]["tools"]
    refresh = dict(
        grant_type="refresh_token",
        client_id=params["client_id"],
        resource=params["resource"],
        refresh_token=issued["refresh_token"],
    )
    rotated = request(origin, "/oauth/token", form=refresh)
    request(origin, "/oauth/token", 400, form=refresh)
    request(origin, "/mcp", 401, body=LIST, token=access)
    return rotated["access_token"], dict(
        refresh, refresh_token=rotated["refresh_token"]
    )


def hx(origin, token, *args):
    return json.loads(
        subprocess.check_output(
            [BIN / "hx", *args, "--json"],
            env=dict(PATH=os.environ["PATH"], HX_URL=origin, HX_TOKEN=token),
        )
    )


if __name__ == "__main__":
    with (
        tempfile.TemporaryDirectory() as d,
        identity() as issuer,
        home(Path(d), issuer) as url,
    ):
        access, refresh = oauth(url, "alice@example.invalid", True)
        request(url, "/v1/settings/tokens", 401, token=access)
        request(url, "/mcp", 401, body=LIST, headers={"Mcp-Session-Id": "fixed"})
        print("hx status", hx(url, access, "status"))
        logins = hx(url, access, "run", "logins")["record"]["tokens"]
        login = next(r["id"] for r in logins if "Orbit" in r["name"])
        hx(url, access, "run", "revoke_login", "--arguments", json.dumps({"id": login}))
        request(url, "/mcp", 401, token=access, body=LIST)
        request(url, "/oauth/token", 400, form=refresh)
    with tempfile.TemporaryDirectory() as d, home(Path(d)) as url:
        request(url, "/.well-known/oauth-authorization-server", 404)
        seed = subprocess.check_output(
            [
                BIN / "hx-server",
                "--state-dir",
                d,
                "token",
                "create",
                "--name",
                "First",
                "--scopes",
                "agent",
            ],
            text=True,
        ).strip()
        link = hx(
            url,
            seed,
            "run",
            "agent_link",
            "--arguments",
            json.dumps({"name": "Private", "server": url}),
        )["record"]["link"]
        body = {"code": parse_qs(urlsplit(link).query)["code"][0]}
        private = request(url, "/v1/agent/connect", body=body)["token"]
        request(url, "/v1/agent/connect", 401, body=body)
        assert request(url, "/mcp", body=LIST, token=private)["result"]["tools"]
        print("Self-hosted link succeeded without account configuration")
