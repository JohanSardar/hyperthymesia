"""Capture the exact synthetic wake request and exercise the real relay without sending to Apple."""

import hashlib
import http.server
import json
import os
from pathlib import Path
import socket
import sqlite3
import subprocess
import tempfile
import threading
import time

from oauth import BIN, home, request


class Capture(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        data = self.rfile.read(int(self.headers["Content-Length"]))
        self.server.received = (self.raw_requestline, self.headers, data)
        self.send_response(502)
        self.end_headers()


with (
    tempfile.TemporaryDirectory() as temp,
    http.server.HTTPServer(("127.0.0.1", 0), Capture) as capture,
):
    root = Path(temp)
    registration = "synthetic-registration"
    threading.Thread(target=capture.handle_request, daemon=True).start()
    state = root / "state"
    with home(
        state,
        HX_PUSH_RELAY_URL=f"http://127.0.0.1:{capture.server_port}",
        HX_PUSH_RELAY_TOKEN=registration,
    ) as url:

        def issue(name, *args):
            return subprocess.check_output(
                [
                    BIN / "hx-server",
                    "--state-dir",
                    state,
                    "token",
                    "create",
                    "--name",
                    name,
                    "--scopes",
                    name,
                    *args,
                ],
                text=True,
            ).strip()

        agent = issue("agent")
        phone = issue("ingest", "--prefix", "ios:phone")
        app = "com.example.private"
        with sqlite3.connect(state / "core.sqlite") as db:
            db.execute("INSERT INTO app_names VALUES(?,?)", (app, "Private activity"))
        address = "abcd" * 16
        request(
            url,
            "/v1/phone/phone/control",
            token=phone,
            body={
                "applied": 0,
                "blocked": [],
                "time_zone": "UTC",
                "push": {"token": address, "sandbox": True, "topic": "local-only"},
            },
        )
        subprocess.run(
            [BIN / "hx", "block", app],
            env=dict(PATH=os.environ["PATH"], HX_URL=url, HX_TOKEN=agent),
            check=False,
        )
        line, headers, data = capture.received
        print(line, headers.as_bytes(), data)
        assert line == b"POST /wake HTTP/1.1\r\n"
        assert set(k.lower() for k in headers) == {
            "host",
            "content-length",
            "content-type",
            "accept",
            "authorization",
        }
        assert headers["Authorization"] == "Bearer " + registration
        wake = json.loads(data)
        assert wake == dict(address=address, version=1, sandbox=True)
        assert not any(
            secret.encode() in headers.as_bytes() + data
            for secret in [app, "Private activity", "local-only", agent, phone]
        )

    # Ephemeral generated fixture, never use an operator key. All relay probes
    # stop at validation before the Apple transport.
    relay = root / "relay"
    relay.mkdir()
    key = relay / "fixture"
    subprocess.run(
        [
            "openssl",
            "genpkey",
            "-algorithm",
            "EC",
            "-pkeyopt",
            "ec_paramgen_curve:P-256",
            "-out",
            key,
        ],
        check=True,
    )
    reg = relay / "registrations"
    reg.write_text(
        hashlib.sha256(f"{registration}:1:{address}".encode()).hexdigest() + "\n"
    )
    before = {p: p.read_bytes() for p in relay.iterdir()}
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        port = sock.getsockname()[1]
    url = f"http://127.0.0.1:{port}"
    process = subprocess.Popen(
        [BIN / "hx-push-relay"],
        cwd=relay,
        env=dict(
            PATH=os.environ["PATH"],
            HX_PUSH_LISTEN=url[7:],
            HX_APNS_TOPIC="test",
            HX_PUSH_REGISTRATIONS=str(reg),
            HX_APNS_KEY=str(key),
            HX_APNS_TEAM_ID="test",
            HX_APNS_KEY_ID="test",
        ),
    )
    try:
        for _ in range(100):
            assert process.poll() is None
            try:
                with socket.create_connection(("127.0.0.1", port)):
                    break
            except ConnectionRefusedError:
                time.sleep(0.05)
        request(url, "/wake", 401, body=wake, token="wrong")
        request(
            url, "/wake", 401, body=dict(wake, address="dcba" * 16), token=registration
        )
        request(url, "/wake", 401, body=dict(wake, sandbox=False), token=registration)
        request(
            url, "/wake", 422, body=dict(wake, apps=["private"]), token=registration
        )
        request(
            url,
            "/wake",
            400,
            body=dict(wake, address="bad/address"),
            token=registration,
        )
        assert before == {p: p.read_bytes() for p in relay.iterdir()}
        print("relay directory unchanged, files:", [p.name for p in before])
        reg.write_text("")
        request(url, "/wake", 401, body=wake, token=registration)
    finally:
        process.terminate()
        process.wait()
