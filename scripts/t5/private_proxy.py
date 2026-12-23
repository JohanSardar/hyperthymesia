"""Exercise a saved one-link agent behind the documented private HTTPS proxy."""

from pathlib import Path
import contextlib
import http.client
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import subprocess
import tempfile
import threading
from urllib.parse import urlsplit

from oauth import BIN, home, hx


with tempfile.TemporaryDirectory() as d, home(Path(d)) as url:
    token = subprocess.check_output(
        [
            BIN / "hx-server",
            "--state-dir",
            d,
            "token",
            "create",
            "--name",
            "Existing agent",
            "--scopes",
            "agent",
        ],
        text=True,
    ).strip()
    assert "coverage" in hx(url, token, "status")

    class PrivateTLSHop(BaseHTTPRequestHandler):
        def do_POST(self):
            # Model an already terminated TLS connection preserving its authority.
            headers = {k: v for k, v in self.headers.items() if k.lower() != "host"}
            headers["Host"] = "owner.example.invalid"
            data = self.rfile.read(int(self.headers["Content-Length"]))
            with contextlib.closing(
                http.client.HTTPConnection("127.0.0.1", urlsplit(url).port, timeout=10)
            ) as upstream:
                upstream.request("POST", self.path, data, headers)
                response = upstream.getresponse()
                self.send_response(response.status)
                self.send_header("Content-Type", response.getheader("Content-Type", ""))
                self.end_headers()
                self.wfile.write(response.read())

    with ThreadingHTTPServer(("127.0.0.1", 0), PrivateTLSHop) as proxy:
        threading.Thread(target=proxy.serve_forever, daemon=True).start()
        try:
            assert "coverage" in hx(
                f"http://127.0.0.1:{proxy.server_port}", token, "status"
            )
        finally:
            proxy.shutdown()
