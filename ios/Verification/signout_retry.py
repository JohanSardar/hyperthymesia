import http.server
import json
import pathlib
import subprocess
import sys
import tempfile
import threading

evidence = pathlib.Path(__file__).resolve().parent
endpoint = "/v1/phone/synthetic-phone/operations"
receipts = []

class Home(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        assert self.path == endpoint
        self.reply(200, [{"id": "synthetic-signout", "action": "phone_signout", "arguments": {}}])

    def do_POST(self):
        assert self.path == endpoint
        receipt = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        assert receipt == {"id": "synthetic-signout", "status": "applied"}
        receipts.append(receipt)
        if len(receipts) == 1:
            self.reply(503, {"error": "synthetic service interruption"})
        else:
            self.reply(200, {"received": "synthetic-signout"})

    def reply(self, status, content):
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(json.dumps(content).encode())

    def log_message(self, *_):
        return

root = pathlib.Path.cwd()
if len(sys.argv) == 2:
    root = pathlib.Path(sys.argv[1])
scratch = root / "target" / "review-evidence"
scratch.mkdir(parents=True, exist_ok=True)
with tempfile.TemporaryDirectory(dir=scratch) as temporary:
    state = pathlib.Path(temporary)
    source = (root / "ios/App/PhoneStore.swift").read_text()
    adapted = state / "PhoneStore.swift"
    adapted.write_text(source.replace("import FamilyControls\n", ""))
    binary = state / "signout-retry"
    subprocess.run(
        ["swiftc", *map(str, sorted((root / "ios/Shared").glob("*.swift"))),
         str(adapted), str(evidence / "SignOutRetry.swift"), "-o", str(binary)],
        check=True,
    )
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Home) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            crash = subprocess.run(
                [binary, f"http://127.0.0.1:{server.server_port}", state, "crash-at-disconnect"],
                timeout=20,
            )
            assert crash.returncode == 86, f"Expected interruption during disconnect, got {crash.returncode}"
            assert not (state / "paired-mac").exists(), "The active login was still present"
            assert not receipts, "The interruption happened after sending the receipt"
            print("Process interrupted after deleting the active login and before sending the receipt", flush=True)
            for phase in ("restart", "restart-after-503", "after-ack"):
                subprocess.run([binary, f"http://127.0.0.1:{server.server_port}", state, phase],
                               check=True, timeout=20)
        finally:
            server.shutdown()
assert len(receipts) == 2, f"Expected a receipt retry after HTTP 503, got {len(receipts)} POST(s)"
