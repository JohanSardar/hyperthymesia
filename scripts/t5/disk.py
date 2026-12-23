"""Run on a disposable Linux host with FUSE, hx-server, sqlite3 and strings."""

import hashlib
import os
from pathlib import Path
import secrets
import shutil
import sqlite3
import subprocess
import tempfile

from cryptography.exceptions import InvalidTag
from volume import Volume

with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    key = secrets.token_bytes(32)
    home = Volume(root, "alice", key)
    home.create()
    data = home.unlock()
    try:
        state = data / "state"
        server = [os.environ["HX_SERVER"], "--state-dir", state]
        subprocess.run([*server, "migrate"], check=True)
        body = b"synthetic violet starfish media"
        sha = hashlib.sha256(body).hexdigest()
        blob = Path("blobs") / sha[:2] / sha
        (state / blob).parent.mkdir(exist_ok=True)
        (state / blob).write_bytes(body)
        with sqlite3.connect(state / "core.sqlite") as db:
            db.execute(
                "INSERT INTO app_names VALUES('com.example.diary','Lemon marigold journal')"
            )
            db.execute(
                "INSERT INTO blobs(sha256,bytes,published,created_at) VALUES(?,?,1,1)",
                (sha, len(body)),
            )
        db.close()
        with sqlite3.connect(state / "agent.sqlite") as db:
            db.execute("CREATE TABLE fixture AS SELECT 'Orchid outbox' AS note")
        db.close()
        subprocess.run([*server, "backup", "--to", data / "backup"], check=True)
    finally:
        home.lock()
    copy = Volume(root / "copy", "alice", key)
    shutil.copytree(home.path, copy.path)
    files = [p for p in copy.cipher.rglob("*") if p.is_file()]
    for file in files:
        raw = file.read_bytes()
        strings = subprocess.check_output(["strings", file])
        for needle in [
            b"SQLite format",
            b"CREATE TABLE",
            b"Lemon marigold",
            b"Orchid outbox",
            body,
        ]:
            assert needle not in raw and needle not in strings
        if len(raw) > 4096:
            probe = subprocess.run(
                ["sqlite3", "-readonly", file, ".schema"], capture_output=True
            )
            assert probe.returncode != 0
    print(
        len(files),
        "ciphertext files scanned, raw media, SQLite schema, rows and backup markers absent",
    )
    try:
        Volume(root / "copy", "alice", secrets.token_bytes(32)).unlock()
        raise AssertionError("wrong wrapping key accepted")
    except InvalidTag:
        print("incorrect wrapping key rejected")
    data = copy.unlock()
    try:
        for name in ("state", "backup"):
            with sqlite3.connect(data / name / "core.sqlite") as db:
                assert db.execute("SELECT name FROM app_names").fetchone() == (
                    "Lemon marigold journal",
                )
            db.close()
            with sqlite3.connect(data / name / "agent.sqlite") as db:
                assert db.execute("SELECT note FROM fixture").fetchone() == (
                    "Orchid outbox",
                )
            db.close()
            assert (data / name / blob).read_bytes() == body
            print(
                name,
                "both SQLite records and exact media bytes recovered on the copied disk",
            )
    finally:
        copy.lock()
