"""Synthetic snapshot regression cases for the T2 offline merge CLI."""

import hashlib
import json
import os
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
import unittest
from contextlib import closing
from datetime import datetime, timezone
from pathlib import Path

ROOT = Path.cwd()
SERVER = ROOT / os.environ.get("HX_SERVER", "target/debug/hx-server")
MERGE = ROOT / "scripts/merge-phone-home.py"
MIGRATIONS = ROOT / "crates/hx-store/migrations-sqlite"
START = 1795478400000000
HALF_HOUR = 1800000000
FOUR_HOURS = 8 * HALF_HOUR
PHONE_START = START + HALF_HOUR


def iso(timestamp):
    return datetime.fromtimestamp(timestamp / 1000000, timezone.utc).isoformat()


def server(state, *args):
    return subprocess.run(
        [str(SERVER), "--state-dir", str(state), *args],
        capture_output=True,
        text=True,
        check=True,
    ).stdout


def old_home(state, version):
    state.mkdir(mode=0o700)
    with closing(sqlite3.connect(state / "core.sqlite")) as connection:
        connection.execute("PRAGMA foreign_keys=ON")
        connection.execute("""CREATE TABLE _sqlx_migrations (
            version BIGINT PRIMARY KEY, description TEXT NOT NULL,
            installed_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
            success BOOLEAN NOT NULL, checksum BLOB NOT NULL, execution_time BIGINT NOT NULL
        )""")
        for migration in sorted(MIGRATIONS.glob("*.sql")):
            number, description = migration.stem.split("_", 1)
            if int(number) > version:
                break
            body = migration.read_bytes()
            connection.executescript(body.decode())
            connection.execute(
                "INSERT INTO _sqlx_migrations(version,description,success,checksum,execution_time)"
                " VALUES(?,?,1,?,0)",
                (
                    int(number),
                    description.replace("_", " "),
                    hashlib.sha384(body).digest(),
                ),
            )
            connection.commit()
    (state / "agent.sqlite").touch(mode=0o600)
    (state / "core.sqlite").chmod(0o600)


def write(state, statement, args=()):
    with closing(sqlite3.connect(state / "core.sqlite")) as connection, connection:
        connection.execute("PRAGMA foreign_keys=ON")
        connection.execute(statement, args)


def read(state, statement, args=()):
    with closing(sqlite3.connect(state / "core.sqlite")) as connection:
        return connection.execute(statement, args).fetchall()


def event(state, event_id, start, *, phone=True, normalized=True, subtype="health"):
    device, kind, connector = (
        ("synthetic-phone", "phone.activity", "ios:synthetic-phone")
        if phone
        else ("synthetic-mac", "focus.span", "macos-agent:synthetic-mac")
    )
    payload = (
        {
            "kind": subtype,
            "title": f"Synthetic recording {event_id}",
            "summary": "review",
        }
        if phone
        else {"title": "Synthetic Mac"}
    )
    envelope = json.dumps(
        {
            "envelope_version": 1,
            "schema_version": 1,
            "observation_id": f"{event_id:026d}",
            "connector_instance": connector,
            "kind": kind,
            "source_key": f"test-{event_id}",
            "revision": "1",
            "operation": "upsert",
            "device": device,
            "time": {
                "source_start": iso(start),
                "observed_at": iso(start),
                "resolution_ms": 1,
            },
            "payload": payload,
            "blobs": [],
            "sensitivity": "sensitive" if phone else "normal",
        }
    )
    write(
        state,
        "INSERT INTO events VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?)",
        (
            event_id,
            f"{event_id:026d}",
            connector,
            f"test-{event_id}",
            "1",
            kind,
            start,
            None,
            start,
            device,
            "sensitive" if phone else "normal",
            envelope,
            start,
        ),
    )
    write(state, "UPDATE evidence_seq SET next_id=max(next_id,?)", (event_id + 1,))
    if normalized:
        write(
            state,
            "INSERT INTO normalized VALUES(?,?,?,?)",
            (event_id, "normalize/v1", envelope, f"synthetic-recording-{event_id}"),
        )


def window(state, start, duration=HALF_HOUR):
    write(
        state,
        "INSERT INTO windows(start_at,end_at,generation) VALUES(?,?,1)",
        (start, start + duration),
    )


def publish(state, revision_id, key, start, prior=None):
    interpretation = {"summary": key, "episodes": []}
    if prior is not None:
        interpretation["input_manifest"] = {"prior_revision_ids": [prior]}
        interpretation["episodes"] = [{"continues_revision_id": prior}]
    write(
        state,
        "INSERT INTO revisions(id,start_at,input_generation,interpretation,created_at,output_key)"
        " SELECT ?,start_at,generation,?,?,? FROM windows WHERE start_at=?",
        (revision_id, json.dumps(interpretation), start + 1, key, start),
    )
    if prior is not None:
        write(
            state, "INSERT INTO revision_dependencies VALUES(?,?)", (revision_id, prior)
        )
    write(
        state,
        "UPDATE windows SET canonical_revision=? WHERE start_at=?",
        (revision_id, start),
    )


def job(state, start, revision24=False):
    display_start = datetime.fromtimestamp(start / 1000000, timezone.utc).strftime(
        "%Y-%m-%d %H:%M:%S UTC"
    )
    key = f"{'revision24' if revision24 else 'interpret'}:{display_start}"
    payload = json.dumps(
        {
            "window": {"start": iso(start), "end": iso(start + HALF_HOUR)},
            "generation": 1,
            "revision24": revision24,
        }
    )
    write(
        state,
        """INSERT INTO jobs(id,output_key,kind,payload,available_at,window_start,generation)
            VALUES(1,?,'interpret',?,?,?,1)""",
        (key, payload, start, start),
    )
    return key


WINDOW = (
    "SELECT generation,dirty,compiled_generation,input_changed_at,timeline_hash "
    "FROM windows WHERE start_at=?"
)
TOKEN = "5" * 64


class MergePhoneHome(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(
            prefix="case-", dir=Path(__file__).parent
        )
        self.addCleanup(self.tmp.cleanup)
        root = Path(self.tmp.name)
        self.home = root / "staged-home"
        self.phone = root / "phone-snapshot"
        self.delta = root / "new-phone-snapshot"
        for path, old_version in ((self.home, 10), (self.phone, 12)):
            old_home(path, old_version)
            server(path, "migrate")
            self.assertEqual(
                read(path, "SELECT max(version) FROM _sqlx_migrations"), [(14,)]
            )

    def merge(self, path):
        result = subprocess.run(
            [sys.executable, str(MERGE), str(self.home), str(path)],
            capture_output=True,
            text=True,
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        return json.loads(result.stdout)

    def snapshot_delta(self):
        shutil.copytree(self.phone, self.delta)

    def file_digests(self, state):
        return tuple(
            hashlib.sha256((state / name).read_bytes()).hexdigest()
            for name in ("core.sqlite", "agent.sqlite")
        )

    def test_first_import_repeat_and_additive_delta(self):
        for index in range(119):
            start = START + index * FOUR_HOURS
            window(self.home, start, FOUR_HOURS)
            window(self.phone, start)
        window(self.phone, PHONE_START)
        window(self.phone, PHONE_START + HALF_HOUR)
        event(self.home, 1, START + 10, phone=False)
        sha = "a" * 64
        write(
            self.home, "INSERT INTO blobs(sha256,created_at) VALUES(?,?)", (sha, START)
        )
        write(
            self.home,
            "INSERT INTO ocr_jobs(sha256,engine_version,source_event_id,available_at)"
            " VALUES(?,'review',1,?)",
            (sha, START),
        )
        write(
            self.home,
            "INSERT INTO ocr_evidence(id,observation_id,source_event_id,sha256,engine_version)"
            " VALUES(2,'mac-ocr',1,?,'review')",
            (sha,),
        )
        write(self.home, "UPDATE evidence_seq SET next_id=3")
        event(self.phone, 501, PHONE_START + 10)
        event(self.phone, 502, PHONE_START + HALF_HOUR + 10, subtype="screen_time")
        publish(self.home, 1, "mac-revision", START)
        publish(self.phone, 1, "phone-prior", PHONE_START)
        publish(self.phone, 2, "phone-next", PHONE_START + HALF_HOUR, prior=1)
        write(
            self.home,
            "INSERT INTO jobs(id,output_key,kind,payload,available_at)"
            " VALUES(1,'normalize:mac','normalize','{}',?)",
            (START,),
        )
        phone_key = job(self.phone, PHONE_START)
        write(
            self.phone,
            "INSERT INTO agent_runs(kind,job_id,window_start,started_at,state,revision_id)"
            " VALUES('pass',1,?,?,'done',1)",
            (PHONE_START, PHONE_START + 2),
        )
        write(
            self.phone,
            "INSERT INTO phone_control VALUES"
            " ('synthetic-phone',0,'[]',0,NULL,'[]',?,NULL,'UTC',NULL)",
            (PHONE_START,),
        )
        initial_digest = self.file_digests(self.phone)
        self.assertEqual(self.merge(self.phone)["added"], 2)
        self.assertEqual(self.merge(self.phone)["added"], 0)
        self.assertEqual(self.file_digests(self.phone), initial_digest)
        self.assertEqual(
            read(self.home, "SELECT id FROM events ORDER BY id"), [(1,), (501,), (502,)]
        )
        self.assertEqual(
            read(self.home, "SELECT id,source_event_id FROM ocr_evidence"), [(2, 1)]
        )
        self.assertEqual(
            read(self.home, "SELECT * FROM revision_dependencies"), [(3, 2)]
        )
        self.assertEqual(
            read(
                self.home,
                "SELECT j.output_key,r.output_key FROM agent_runs a"
                " JOIN jobs j ON j.id=a.job_id JOIN revisions r ON r.id=a.revision_id",
            ),
            [(phone_key, "phone-prior")],
        )
        self.assertEqual(
            read(self.home, "SELECT id FROM revisions WHERE output_key='mac-revision'"),
            [(1,)],
        )
        self.assertEqual(
            read(
                self.home,
                "SELECT rowid FROM normalized_fts"
                " WHERE normalized_fts MATCH '\"synthetic-recording-501\"'",
            ),
            [(501,)],
        )
        records = json.loads(
            server(
                self.home,
                "phone",
                "--from",
                iso(START),
                "--to",
                iso(START + FOUR_HOURS),
            )
        )
        self.assertEqual([r["evidence"] for r in records["events"]], [501, 502])
        self.snapshot_delta()
        new_start = PHONE_START + 2 * HALF_HOUR
        window(self.delta, new_start)
        event(self.delta, 503, new_start + 10, subtype="motion")
        write(
            self.delta,
            "UPDATE phone_control SET reported_at=reported_at+1,push=?",
            ('{"synthetic":"new-address"}',),
        )
        delta_digest = self.file_digests(self.delta)
        self.assertEqual(self.merge(self.delta)["added"], 1)
        self.assertEqual(self.merge(self.delta)["added"], 0)
        self.assertEqual(self.file_digests(self.delta), delta_digest)
        self.assertEqual(read(self.home, "SELECT next_id FROM evidence_seq"), [(504,)])
        self.assertEqual(
            read(
                self.home, "SELECT json_extract(push,'$.synthetic') FROM phone_control"
            ),
            [("new-address",)],
        )
        records = json.loads(
            server(
                self.home,
                "phone",
                "--from",
                iso(START),
                "--to",
                iso(START + FOUR_HOURS),
            )
        )
        self.assertEqual([r["evidence"] for r in records["events"]], [501, 502, 503])

    def test_phone_publish_at_coincident_start_imports_at_original_width(self):
        window(self.home, START, FOUR_HOURS)
        window(self.phone, START)
        event(self.home, 1, START + 10, phone=False)
        event(self.phone, 501, START + 20)
        self.merge(self.phone)
        self.snapshot_delta()
        publish(self.delta, 1, "phone-canonical", START)
        event(self.delta, 502, START + 30)
        self.merge(self.delta)
        self.assertIn(
            (START, START + HALF_HOUR, "phone-canonical"),
            read(
                self.home,
                "SELECT w.start_at,w.end_at,r.output_key FROM windows w"
                " JOIN revisions r ON r.id=w.canonical_revision",
            ),
        )

    def test_upload_to_imported_window_invalidates_old_generation(self):
        window(self.phone, PHONE_START)
        write(
            self.phone,
            "UPDATE windows SET dirty=0,empty_generation=1 WHERE start_at=?",
            (PHONE_START,),
        )
        self.merge(self.phone)
        self.snapshot_delta()
        event(self.delta, 501, PHONE_START + 10, normalized=False)
        write(
            self.delta,
            "UPDATE windows SET dirty=1,generation=generation+1 WHERE start_at=?",
            (PHONE_START,),
        )
        for kind in ("normalize", "compile"):
            payload = json.dumps(
                {
                    "window": {
                        "start": iso(PHONE_START),
                        "end": iso(PHONE_START + HALF_HOUR),
                    },
                    "generation": 2,
                }
            )
            write(
                self.delta,
                "INSERT INTO jobs(output_key,kind,payload,available_at,window_start,generation)"
                " VALUES(?,?,?,?,?,2)",
                (
                    kind + ":2026-11-24 00:30:00 UTC",
                    kind,
                    payload,
                    PHONE_START + 10,
                    PHONE_START,
                ),
            )
        self.assertEqual(self.merge(self.delta)["added"], 1)
        self.assertEqual(
            read(
                self.home,
                "SELECT generation,dirty,empty_generation=generation FROM windows",
            ),
            [(2, 1, 0)],
            "new phone activity must stop the window being served as idle",
        )

    def test_existing_job_keeps_identity_and_finished_state(self):
        window(self.phone, PHONE_START)
        key = job(self.phone, PHONE_START, revision24=True)
        write(
            self.phone,
            "UPDATE jobs SET state='running',attempts=1,leased_version=1,"
            " lease_until=?,lease_owner='phone-worker'",
            (PHONE_START + 4000000,),
        )
        self.merge(self.phone)
        original_ids = read(self.home, "SELECT id FROM jobs WHERE output_key=?", (key,))
        self.snapshot_delta()
        write(
            self.delta, "UPDATE jobs SET state='done',lease_owner=NULL,lease_until=NULL"
        )
        self.merge(self.delta)
        self.assertEqual(
            read(
                self.home,
                "SELECT id,state,lease_owner FROM jobs WHERE output_key=?",
                (key,),
            ),
            [(original_ids[0][0], "done", None)],
            "a finished phone job remains leased in staging",
        )

    def test_daily_sweep_started_between_snapshots_does_not_abort_delta(self):
        window(self.phone, PHONE_START)
        day = iso(PHONE_START)[:10]
        write(
            self.phone, "INSERT INTO daily_sweeps VALUES(?,?,1,0)", (day, PHONE_START)
        )
        self.merge(self.phone)
        self.snapshot_delta()
        write(self.delta, "UPDATE daily_sweeps SET started=1 WHERE day=?", (day,))
        event(self.delta, 501, PHONE_START + 10)
        self.assertEqual(self.merge(self.delta)["added"], 1)
        self.assertEqual(
            read(self.home, "SELECT started FROM daily_sweeps WHERE day=?", (day,)),
            [(1,)],
        )

    def test_revocation_on_primary_does_not_abort_delta(self):
        token = "5" * 64
        write(
            self.phone,
            "INSERT INTO device_tokens VALUES(?,'synthetic','[\"ios:synthetic-phone\"]','[\"ingest\"]',0)",
            (token,),
        )
        self.merge(self.phone)
        self.snapshot_delta()
        write(self.delta, "UPDATE device_tokens SET revoked=1 WHERE hash=?", (token,))
        event(self.delta, 501, PHONE_START + 10)
        self.assertEqual(self.merge(self.delta)["added"], 1)
        self.assertEqual(
            read(self.home, "SELECT revoked FROM device_tokens WHERE hash=?", (token,)),
            [(1,)],
        )

    def test_s2_input_timestamp_survives_generation_change(self):
        window(self.phone, PHONE_START)
        write(self.phone, "UPDATE windows SET dirty=0,empty_generation=1")
        self.merge(self.phone)

        self.snapshot_delta()
        event(self.delta, 501, PHONE_START + 10)
        write(self.delta, "UPDATE windows SET generation=2,dirty=1")
        # The source change was already settled when the final snapshot was taken.
        write(self.delta, "UPDATE windows SET input_changed_at=?", (PHONE_START + 10,))
        self.assertEqual(self.merge(self.delta)["added"], 1)
        self.assertEqual(
            read(self.home, WINDOW, (PHONE_START,)),
            read(self.delta, WINDOW, (PHONE_START,)),
            "the importer must carry the input time from the snapshot",
        )

    def test_s2_same_generation_finishes_compiling_before_final_snapshot(self):
        window(self.phone, PHONE_START)
        event(self.phone, 501, PHONE_START + 10)
        write(self.phone, "UPDATE windows SET generation=2,dirty=1")
        self.merge(self.phone)

        self.snapshot_delta()
        server(
            self.delta,
            "compile",
            "--from",
            iso(PHONE_START),
            "--to",
            iso(PHONE_START + HALF_HOUR),
        )
        current = read(self.delta, WINDOW, (PHONE_START,))
        self.assertEqual(current[0][:3], (2, 0, 2))
        self.assertIsNotNone(current[0][4])
        self.assertEqual(self.merge(self.delta)["added"], 0)
        self.assertEqual(read(self.home, WINDOW, (PHONE_START,)), current)

    def test_s3_job_that_retries_releases_its_lease(self):
        window(self.phone, PHONE_START)
        key = job(self.phone, PHONE_START, revision24=True)
        now = time.time_ns() // 1000
        write(
            self.phone,
            "UPDATE jobs SET state='running',attempts=1,leased_version=1,"
            "lease_until=?,lease_owner='synthetic-worker'",
            (now + 120_000_000,),
        )
        self.merge(self.phone)
        self.assertEqual(
            json.loads(server(self.home, "status"))["running_interpret_leases"], 1
        )

        self.snapshot_delta()
        # hx_jobs::finish_attempt after a provider error with attempts left.
        write(
            self.delta,
            "UPDATE jobs SET state='ready',lease_owner=NULL,lease_until=NULL,"
            "last_error='interpretation provider failed',available_at=?",
            (now + 5_000_000,),
        )
        self.merge(self.delta)
        self.assertEqual(
            json.loads(server(self.delta, "status"))["running_interpret_leases"], 0
        )
        status = json.loads(server(self.home, "status"))
        row = read(
            self.home,
            "SELECT id,state,lease_owner,last_error FROM jobs WHERE output_key=?",
            (key,),
        )
        self.assertEqual(
            (status["running_interpret_leases"], row),
            (0, [(1, "ready", None, "interpretation provider failed")]),
        )

    def test_s4_release_committed_while_sweep_still_running(self):
        window(self.phone, PHONE_START)
        day = iso(PHONE_START)[:10]
        job(self.phone, PHONE_START)
        write(
            self.phone,
            "UPDATE jobs SET payload=json_set(payload,'$.sweep_day',?)",
            (day,),
        )
        write(
            self.phone, "INSERT INTO daily_sweeps VALUES(?,?,1,0)", (day, PHONE_START)
        )
        self.merge(self.phone)
        self.snapshot_delta()
        write(
            self.delta,
            "UPDATE jobs SET state='running',lease_owner='phone',leased_version=1,lease_until=?",
            (PHONE_START + 1,),
        )
        write(self.delta, "DELETE FROM daily_sweeps")
        self.merge(self.delta)
        self.assertEqual(read(self.home, "SELECT * FROM daily_sweeps"), [])

    def test_s4_phone_release_keeps_distinct_mac_sweep_at_same_start(self):
        day = iso(START)[:10]
        for state, duration in ((self.home, FOUR_HOURS), (self.phone, HALF_HOUR)):
            window(state, START, duration)
            job(state, START)
            write(
                state,
                "UPDATE jobs SET payload=json_set(payload,'$.sweep_day',?,'$.window.end',?)",
                (day, iso(START + duration)),
            )
        write(self.home, "INSERT INTO daily_sweeps VALUES(?,?,1,0)", (day, START))
        write(
            self.phone,
            "UPDATE jobs SET state='running',lease_owner='phone',leased_version=1,lease_until=?",
            (START + 1,),
        )
        for _ in range(2):
            self.merge(self.phone)
            self.assertEqual(
                read(self.home, "SELECT * FROM daily_sweeps"), [(day, START, 1, 0)]
            )
            self.assertEqual(read(self.home, "SELECT count(*) FROM jobs"), [(2,)])
            # The Mac worker can finish after its reserved day without spending the slot.
            write(self.home, "UPDATE jobs SET state='done' WHERE id=1")

    def test_s4_deferred_sweep_can_release_its_start(self):
        window(self.phone, PHONE_START)
        day = datetime.now(timezone.utc).date().isoformat()
        write(
            self.phone, "INSERT INTO daily_sweeps VALUES(?,?,1,1)", (day, PHONE_START)
        )
        self.merge(self.phone)

        self.snapshot_delta()
        # Store::release_daily_sweep after a pre-provider deferral.
        write(self.delta, "UPDATE daily_sweeps SET started=0 WHERE day=?", (day,))
        self.merge(self.delta)
        self.assertEqual(
            read(self.home, "SELECT started FROM daily_sweeps WHERE day=?", (day,)),
            [(0,)],
            "a deferred daily sweep should be allowed to start again that day",
        )

    def test_s5_destination_revocation_survives_an_older_phone_snapshot(self):
        write(
            self.phone,
            "INSERT INTO device_tokens VALUES(?,'synthetic',?,?,0)",
            (TOKEN, json.dumps(["ios:synthetic-phone"]), json.dumps(["ingest"])),
        )
        self.merge(self.phone)
        server(self.home, "token", "revoke", TOKEN)
        self.snapshot_delta()
        event(self.delta, 501, PHONE_START + 10)
        self.assertEqual(self.merge(self.delta)["added"], 1)
        tokens = json.loads(server(self.home, "token", "list"))
        self.assertEqual([(t["id"], t["revoked"]) for t in tokens], [(TOKEN, True)])
        self.assertEqual(self.merge(self.delta)["added"], 0)


if __name__ == "__main__":
    unittest.main()
