"""Isolated Linux VM only. Real Docker homes, simulated Supabase and device clients."""

from pathlib import Path
import http.server
import io
import json
import os
import secrets
import socket
import ssl
import subprocess
import tarfile
import tempfile
import threading
import time
from urllib.parse import parse_qs, urlsplit
from uuid import uuid4

from oauth import LIST, oauth, request

ACCOUNTS = "https://accounts.homes.test"
people = {name: str(uuid4()) for name in ("alice", "bob")}


class Identity(http.server.BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, user):
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(json.dumps(user).encode())))
        self.end_headers()
        self.wfile.write(json.dumps(user).encode())

    def do_GET(self):
        name = self.headers.get("Authorization", "").removeprefix("Bearer ")
        if name not in people or self.path != "/auth/v1/user":
            return self.send_error(401)
        self.reply({"id": people[name], "email_confirmed_at": "2026-12-23"})

    def do_POST(self):
        payload = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        name = payload["email"].split("@")[0]
        if self.path == "/auth/v1/otp":
            return self.reply({})
        if name not in people or payload["token"] != "123456":
            return self.send_error(403)
        self.reply({"user": {"id": people[name]}, "access_token": name})


def launch():
    proc = subprocess.Popen(["python3", "accounts/hosting/control.py"])
    for _ in range(500):
        assert proc.poll() is None
        try:
            with socket.create_connection(
                ("127.0.0.1", int(os.environ["HX_CONTROL_PORT"]))
            ):
                return proc
        except ConnectionRefusedError:
            time.sleep(0.05)
    raise RuntimeError("controller startup")


def tool(url, token, tool_name, **arguments):
    body = dict(
        LIST,
        method="tools/call",
        params=dict(LIST["params"], name=tool_name, arguments=arguments),
    )
    return request(url, "/mcp", body=body, token=token)["result"]["structuredContent"]


def pair(user, device):
    link = request(
        ACCOUNTS, user["path"] + "/pair/" + device, method="POST", token=user["name"]
    )["link"]
    return {"code": parse_qs(urlsplit(link).query)["code"][0], "device_id": device}


def run(root):
    users = []
    for name in people:
        data = request(ACCOUNTS, "/homes", method="POST", token=name)
        assert data == request(ACCOUNTS, "/homes", method="POST", token=name)
        url = data["origin"]
        user = dict(
            name=name, url=url, path="/homes/" + data["home"], disk=root / data["home"]
        )
        users.append(user)
        assert len((root / "registrations").read_text().splitlines()) == len(users) - 1
        for device, path in [("mac", "/v1/pair"), ("phone", "/v1/phone/pair")]:
            user[device] = request(url, path, body=pair(user, device))["token"]
            user[device + "_link"] = pair(user, device)
        access, refresh = oauth(
            url,
            name + "@example.invalid",
            other=next(n for n in people if n != name) + "@example.invalid",
        )
        user.update(access=access, refresh=refresh)
        link = tool(
            url,
            access,
            "run_action",
            name="agent_link",
            arguments={"name": "Test", "server": url},
        )["record"]["link"]
        user["link"] = {"code": parse_qs(urlsplit(link).query)["code"][0]}
        stamp = "2026-01-01T09:00:00Z"
        obs = dict(
            envelope_version=1,
            observation_id="01ARZ3NDEKTSV4RRFFQ69G5FAV",
            connector_instance="macos-agent:mac",
            source_key="fixture",
            revision="0",
            operation="observe",
            kind="web.visit",
            schema_version=1,
            time=dict(observed_at=stamp, source_start=stamp, resolution_ms=1),
            payload={
                "url": "https://example.invalid",
                "title": name + " private starfish",
            },
        )
        reply = request(
            url,
            "/v1/events",
            token=user["mac"],
            body={"batch_id": "01ARZ3NDEKTSV4RRFFQ69G5FAW", "envelopes": [obs]},
        )
        assert reply["accepted"] == 1, reply
        result = tool(url, access, "get_record", id="1")
        print("record", result)
        assert name + " private starfish" in str(result)
        report = {"applied": 0, "blocked": [], "time_zone": "UTC"}
        report["push"] = {
            "token": ("ab" if name == "alice" else "cd") * 32,
            "sandbox": True,
            "topic": "test",
        }
        request(url, "/v1/phone/phone/control", token=user["phone"], body=report)
        assert len((root / "registrations").read_text().splitlines()) == len(users)
        old = set((root / "registrations").read_text().splitlines())
        report["push"]["token"] = ("ef" if name == "alice" else "01") * 32
        request(url, "/v1/phone/phone/control", token=user["phone"], body=report)
        assert len(old - set((root / "registrations").read_text().splitlines())) == 1
        print(name, "updated paired push address and removed old registration")
    alice, bob = users
    assert (
        alice["disk"] != bob["disk"]
        and (alice["disk"] / "key").read_bytes() != (bob["disk"] / "key").read_bytes()
    )
    for a, b in [(alice, bob), (bob, alice)]:
        url = b["url"]
        print("cross-home", a["name"], "to", b["name"])
        request(url, "/mcp", 401, token=a["access"], body=LIST)
        request(url, "/v1/agent/connect", 401, body=a["link"])
        a["linked"] = request(a["url"], "/v1/agent/connect", body=a["link"])["token"]
        assert request(a["url"], "/mcp", body=LIST, token=a["linked"])["result"][
            "tools"
        ]
        request(url, "/mcp", 401, body=LIST, token=a["linked"])
        request(url, "/v1/agent/connect", 401, body=a["link"])
        request(url, "/v1/pair", 410, body=a["mac_link"])
        request(url, "/v1/phone/pair", 410, body=a["phone_link"])
        request(url, "/v1/phone/phone/control", 401, token=a["phone"], body=report)
        request(url, "/v1/device", 401, token=a["mac"])
        request(url, "/v1/evidence/1", 401, token=a["access"])
        result = tool(url, b["access"], "get_record", id="1")
        assert b["name"] + " private starfish" in str(result) and a[
            "name"
        ] + " private starfish" not in str(result)
        request(ACCOUNTS, b["path"] + "/export", 404, token=a["name"])
        request(ACCOUNTS, b["path"], 404, method="DELETE", token=a["name"])
        request(ACCOUNTS, b["path"] + "/export", 401, token=a["access"])
        request(url, "/oauth/token", 400, form=a["refresh"])
        request(url, "/mcp", 401, body=LIST, token=a["name"])
    return users


def leave(users):
    for user in users:
        name = user["name"]
        url = user["url"]
        assert name + " private starfish" in str(
            tool(url, user["access"], "get_record", id="1")
        )
        archive = request(ACCOUNTS, user["path"] + "/export", token=name)
        with tarfile.open(fileobj=io.BytesIO(archive)) as data:
            db = data.extractfile("./core.sqlite").read()
            assert (name + " private starfish").encode() in db
            assert data.getmember("./agent.sqlite") and data.getmember(
                "./manifest.json"
            )
        print(name, "export verified", len(archive))
        request(ACCOUNTS, user["path"], 204, method="DELETE", token=name)
        assert not user["disk"].exists()
        request(url, "/mcp", 404, token=user["access"], body=LIST)
        request(url, "/v1/device", 404, token=user["mac"])
        request(url, "/mcp", 404, token=user["linked"], body=LIST)
        request(url, "/oauth/token", 404, form=user["refresh"])
        request(url, "/v1/phone/phone/control", 404, token=user["phone"], body={})
        print(name, "deleted, volume gone")


if __name__ == "__main__":
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain("auth/leaf.crt", "auth/leaf.key")
    with http.server.ThreadingHTTPServer(("172.17.0.1", 18443), Identity) as server:
        server.socket = ctx.wrap_socket(server.socket, server_side=True)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        root = Path(tempfile.mkdtemp())
        (root / "kek").write_bytes(secrets.token_bytes(32))
        os.environ.update(
            HX_WRAPPING_KEY_FILE=str(root / "kek"),
            HX_HOMES=str(root / "homes"),
            HX_CONTROL_PORT="17581",
            HX_HOME_IMAGE="hx-home:test",
            HX_PUSH_RELAY_URL="https://relay.example.invalid",
            HX_HOMES_DOMAIN="homes.test",
            HX_SUPABASE_PUBLISHABLE_KEY="sb_publishable_test",
            HX_SUPABASE_URL="https://172.17.0.1:18443",
            SSL_CERT_FILE=str(Path("auth/cert.crt").resolve()),
        )
        controller = launch()
        try:
            users = run(root / "homes")
            controller.terminate()
            controller.wait()
            controller = launch()
            print("controller restarted")
            leave(users)
            assert not (root / "homes" / "registrations").read_bytes()
        finally:
            controller.terminate()
            controller.wait()
            server.shutdown()
