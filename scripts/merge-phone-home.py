#!/usr/bin/env python3
"""Merge a phone-only snapshot into a staged Mac home. See docs/maintainers/one-home.md."""

import argparse
import json
import sqlite3
from pathlib import Path


def check(ok, message):
    if not ok:
        raise ValueError(message)


def counts(db, schema):
    return list(
        db.execute(f"""
        SELECT device,kind,CASE WHEN kind='phone.activity'
             THEN coalesce(json_extract(envelope,'$.payload.kind'),json_extract(envelope,'$.operation')) END,
             count(*),min(source_start),max(coalesce(source_end,source_start))
        FROM {schema}.events GROUP BY 1,2,3 ORDER BY 1,2,3""")
    )


def verify(db, schema):
    for name in ("integrity_check", "foreign_key_check"):
        result = list(db.execute(f"PRAGMA {schema}.{name}"))
        check(
            result == ([("ok",)] if name == "integrity_check" else []),
            f"{schema}: {name} failed",
        )


def remap(text, ids):
    # Only structured references change. Leave the model's words and the original
    # provider transcript (which records what it saw at the time) alone.
    value = json.loads(text)
    manifest = value.get("input_manifest", {})
    if "prior_revision_ids" in manifest:
        manifest["prior_revision_ids"] = [
            ids[i] for i in manifest["prior_revision_ids"]
        ]
    for episode in value.get("episodes", []):
        if episode.get("continues_revision_id") is not None:
            episode["continues_revision_id"] = ids[episode["continues_revision_id"]]
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


def transfer(db):
    # The phone has no media, custom sources or secondary tables. Verify that
    # assumption on each new snapshot instead of silently skipping anything.
    simple = (
        "device_tokens",
        "account_owner",
        "account_sessions",
        "pair_codes",
        "device_names",
        "app_names",
        "phone_requests",
        "phone_control",
        "control_log",
        "watermarks",
        "daily_sweeps",
    )
    handled = {
        *simple,
        "_sqlx_migrations",
        "evidence_seq",
        "events",
        "normalized",
        "windows",
        "jobs",
        "agent_runs",
        "revisions",
        "revision_dependencies",
        "sqlite_sequence",
    }
    for (table,) in db.execute(
        "SELECT name FROM phone.sqlite_schema WHERE type='table'"
    ):
        if table not in handled and not table.startswith("normalized_fts"):
            name = table.replace('"', '""')
            check(
                not db.execute(f'SELECT 1 FROM phone."{name}" LIMIT 1').fetchone(),
                f"Unmapped phone table: {table}",
            )
    check(
        not db.execute(
            "SELECT 1 FROM phone.events WHERE kind!='phone.activity' LIMIT 1"
        ).fetchone(),
        "Expected a phone-only snapshot",
    )
    check(
        not db.execute(
            "SELECT 1 FROM phone.events JOIN main.ocr_evidence USING(id) LIMIT 1"
        ).fetchone(),
        "Evidence ID collides with existing OCR",
    )
    for table, key in (("events", "id"), ("normalized", "event_id")):
        db.execute(
            f"INSERT INTO main.{table} SELECT * FROM phone.{table} WHERE true ON CONFLICT({key}) DO NOTHING"
        )
        check(
            not db.execute(
                f"SELECT * FROM phone.{table} EXCEPT SELECT m.* FROM phone.{table} p CROSS JOIN main.{table} m ON m.{key}=p.{key} LIMIT 1"
            ).fetchone(),
            f"Conflicting {table} identity or content",
        )
    db.execute(
        "UPDATE evidence_seq SET next_id=max(next_id,(SELECT next_id FROM phone.evidence_seq))"
    )

    # Durable evidence IDs don't overlap on these homes. Local revision and
    # queue IDs do. Keep an explicit translation for every dependent row.
    def rows(table):
        cursor = db.execute(f"SELECT * FROM phone.{table}")
        keys = [item[0] for item in cursor.description]
        for row in cursor:
            yield dict(zip(keys, row))

    def insert(table, values):
        marks = ",".join("?" for _ in values)
        return db.execute(
            f"INSERT INTO main.{table} ({','.join(values)}) VALUES ({marks})",
            tuple(values.values()),
        ).lastrowid

    def refresh(table, values, key, identity):
        db.execute(
            f"UPDATE main.{table} SET {','.join(k + '=?' for k in values)} WHERE {key}=?",
            (*values.values(), identity),
        )

    for window in rows("windows"):
        # windows is a derived cache with one slot per start. An unpublished
        # four-hour cache must not hide a newly published half-hour page.
        # Keep immutable evidence and bind the translated canonical below.
        published = window.pop("canonical_revision") is not None
        start = window["start_at"]
        prior = db.execute(
            "SELECT end_at,canonical_revision,generation,input_changed_at,NOT dirty,revision24_finished FROM windows WHERE start_at=?",
            (start,),
        ).fetchone()
        if not prior:
            insert("windows", window)
        elif (prior[0] != window["end_at"] and published and prior[1] is None) or (
            prior[0] == window["end_at"]
            and (
                window["generation"],
                window["input_changed_at"],
                not window["dirty"],
                window["revision24_finished"],
            )
            > prior[2:]
        ):
            refresh("windows", window, "start_at", start)
            # The generation trigger records local ingestion time. Restore the
            # actual source time so importing a settled window never defers it.
            db.execute(
                "UPDATE windows SET input_changed_at=? WHERE start_at=?",
                (window["input_changed_at"], start),
            )
    ids = {}
    next_id = db.execute("SELECT coalesce(max(id),0) FROM revisions").fetchone()[0]
    for old, key in db.execute("SELECT id,output_key FROM phone.revisions ORDER BY id"):
        check(key is not None, "Phone revision missing its output key")
        prior = db.execute(
            "SELECT id FROM revisions WHERE output_key=?", (key,)
        ).fetchone()
        if not prior:
            next_id += 1
        ids[old] = prior[0] if prior else next_id
    for rev in rows("revisions"):
        rev["id"] = ids[rev["id"]]
        rev["interpretation"] = remap(rev["interpretation"], ids)
        prior = db.execute(
            "SELECT * FROM revisions WHERE id=?", (rev["id"],)
        ).fetchone()
        if prior:
            check(prior == tuple(rev.values()), "Conflicting revision")
        else:
            insert("revisions", rev)
    db.executemany(
        "INSERT INTO revision_dependencies VALUES (?,?) ON CONFLICT DO NOTHING",
        (
            (ids[a], ids[b])
            for a, b in db.execute("SELECT * FROM phone.revision_dependencies")
        ),
    )
    for start, end, old in db.execute(
        "SELECT start_at,end_at,canonical_revision FROM phone.windows WHERE canonical_revision IS NOT NULL"
    ):
        check(
            db.execute(
                "SELECT end_at FROM windows WHERE start_at=?", (start,)
            ).fetchone()
            == (end,),
            "Both homes need the same start for different published windows",
        )
        db.execute(
            """UPDATE windows SET canonical_revision=? WHERE start_at=? AND
                     (canonical_revision IS NULL OR
                      (SELECT created_at FROM revisions WHERE id=canonical_revision) <
                      (SELECT created_at FROM revisions WHERE id=?))""",
            (ids[old], start, ids[old]),
        )
    # Reconcile committed releases before copying any new phone jobs. A day,
    # start and generation alone cannot distinguish a four-hour Mac sweep
    # from a half-hour phone sweep. Require the staged job's interval too.
    db.execute("""DELETE FROM main.daily_sweeps AS m WHERE NOT m.started
                  AND NOT EXISTS (SELECT 1 FROM phone.daily_sweeps p WHERE p.day=m.day)
                  AND EXISTS (
                    SELECT 1 FROM main.jobs prior JOIN phone.jobs j
                      ON prior.output_key IN (j.output_key,'phone-import:'||j.output_key)
                     AND json_extract(prior.payload,'$.window.end')=json_extract(j.payload,'$.window.end')
                    WHERE j.kind='interpret' AND j.window_start=m.start_at AND j.generation=m.generation
                     AND prior.window_start=m.start_at AND prior.generation=m.generation
                     AND json_extract(prior.payload,'$.sweep_day')=m.day
                     AND json_extract(j.payload,'$.sweep_day')=m.day
                     AND NOT EXISTS (
                       SELECT 1 FROM main.jobs other WHERE other.window_start=m.start_at
                         AND other.generation=m.generation AND other.state!='done'
                         AND json_extract(other.payload,'$.sweep_day')=m.day
                         AND json_extract(other.payload,'$.window.end')!=json_extract(j.payload,'$.window.end')))""")
    job_ids = {}
    for job in rows("jobs"):
        old = job.pop("id")
        key = job["output_key"]
        # output_key identifies a job across retries and generation changes.
        # A historical four-hour job can have the same key but a different
        # interval. Its phone counterpart gets a stable, separate key.
        prior = db.execute(
            "SELECT id,payload,state,request_version FROM jobs WHERE output_key=?",
            (key,),
        ).fetchone()
        if prior and json.loads(prior[1]).get("window") != json.loads(
            job["payload"]
        ).get("window"):
            job["output_key"] = "phone-import:" + key
            prior = db.execute(
                "SELECT id,payload,state,request_version FROM jobs WHERE output_key=?",
                (job["output_key"],),
            ).fetchone()
        if not prior:
            job_ids[old] = insert("jobs", job)
        else:
            job_ids[old] = prior[0]
            # A deferral can refund the attempt. Request versions increase,
            # attempts do not. Keep completed work from this same request.
            if job["request_version"] > prior[3] or (
                job["request_version"] == prior[3] and prior[2] != "done"
            ):
                refresh("jobs", job, "id", prior[0])
    for run in rows("agent_runs"):
        run.pop("id")
        if run["job_id"] is not None:
            run["job_id"] = job_ids[run["job_id"]]
        if run["revision_id"] is not None:
            run["revision_id"] = ids[run["revision_id"]]
        match = db.execute(
            "SELECT id FROM agent_runs WHERE started_at=? AND job_id IS ? AND window_start IS ?",
            (run["started_at"], run["job_id"], run["window_start"]),
        ).fetchone()
        if not match:
            insert("agent_runs", run)
        elif run["state"] != "running":
            db.execute(
                f"UPDATE agent_runs SET {','.join(k + '=?' for k in run)} WHERE id=? AND state='running'",
                (*run.values(), match[0]),
            )
    for table in simple:
        db.execute(
            f"INSERT INTO main.{table} SELECT * FROM phone.{table} WHERE true ON CONFLICT DO NOTHING"
        )
    db.execute("""UPDATE device_tokens SET revoked=1
                  WHERE hash IN (SELECT hash FROM phone.device_tokens WHERE revoked=1)""")
    db.execute("""UPDATE daily_sweeps AS m SET (start_at,generation,started)=
                  (p.start_at,p.generation,p.started) FROM phone.daily_sweeps p WHERE m.day=p.day""")
    db.execute("""UPDATE pair_codes AS m SET used_at=p.used_at,token_hash=p.token_hash,revoked=max(p.revoked,m.revoked)
                  FROM phone.pair_codes p WHERE p.hash=m.hash AND m.used_at IS NULL""")
    db.execute("""UPDATE app_names AS m SET name=p.name FROM phone.app_names p
                  WHERE m.id=p.id AND m.name IS NULL""")
    db.execute("""UPDATE watermarks AS m SET (observed_through,sequence)=(p.observed_through,p.sequence)
                  FROM phone.watermarks p WHERE m.connector_instance=p.connector_instance
                  AND m.observed_through<p.observed_through""")
    db.execute("""UPDATE phone_requests AS m SET detail=p.detail FROM phone.phone_requests p
                  WHERE m.id=p.id AND m.detail IS NULL AND p.detail IS NOT NULL""")
    # During the final delta the phone still reports to the original home.
    # A newer report for the same wanted state carries the latest push address.
    db.execute("""UPDATE phone_control AS m SET (version,wanted,applied_version,applied_at,reported,reported_at,problem,time_zone,push)=
                  (p.version,p.wanted,p.applied_version,p.applied_at,p.reported,p.reported_at,p.problem,p.time_zone,p.push)
                  FROM phone.phone_control p WHERE m.device=p.device AND
                  (p.version>m.version OR (p.version=m.version AND p.wanted=m.wanted AND p.reported_at>m.reported_at))""")
    # The destination may have revoked an imported desktop token when
    # preparing its own session. Never reactivate it from an older snapshot.
    columns = {
        "device_tokens": "hash,name,prefixes,scopes",
    }
    for table in simple:
        fields = columns.get(table, "*")
        check(
            not db.execute(
                f"SELECT {fields} FROM phone.{table} EXCEPT SELECT {fields} FROM main.{table} LIMIT 1"
            ).fetchone(),
            f"Conflicting {table} rows; compare snapshots before cutover",
        )


def merge(home, phone):
    db = sqlite3.connect(
        (home / "core.sqlite").resolve().as_uri() + "?mode=rw", uri=True
    )
    db.execute("PRAGMA foreign_keys=ON")
    with sqlite3.connect(
        (phone / "agent.sqlite").resolve().as_uri() + "?mode=ro", uri=True
    ) as agent:
        check(
            not agent.execute(
                "SELECT 1 FROM sqlite_schema WHERE type='table' LIMIT 1"
            ).fetchone(),
            "Phone has secondary tables to migrate",
        )
    db.execute(
        "ATTACH ? AS phone", ((phone / "core.sqlite").resolve().as_uri() + "?mode=ro",)
    )
    with db:
        db.execute("BEGIN")
        db.execute("PRAGMA defer_foreign_keys=ON")
        for schema in ("main", "phone"):
            verify(db, schema)
            versions = list(
                db.execute(
                    f"SELECT version,checksum FROM {schema}._sqlx_migrations WHERE success ORDER BY version"
                )
            )
            check(
                versions and versions[-1][0] == 14,
                "Migrate both staging copies to schema 14 first",
            )
            if schema == "main":
                target_versions = versions
            else:
                check(versions == target_versions, "Migration checksums differ")
        before = counts(db, "main")
        source = counts(db, "phone")
        added = db.execute(
            "SELECT count(*) FROM phone.events p LEFT JOIN main.events m USING(id) WHERE m.id IS NULL"
        ).fetchone()[0]
        expected = {tuple(row[:3]): tuple(row[3:]) for row in before}
        for device, kind, subtype, n, first, last in db.execute("""
            SELECT p.device,p.kind,coalesce(json_extract(p.envelope,'$.payload.kind'),json_extract(p.envelope,'$.operation')),
                   count(*),min(p.source_start),max(coalesce(p.source_end,p.source_start))
            FROM phone.events p LEFT JOIN main.events m USING(id) WHERE m.id IS NULL GROUP BY 1,2,3"""):
            key = (device, kind, subtype)
            prior, lo, hi = expected.get(key, (0, first, last))
            expected[key] = (n + prior, min(first, lo), max(last, hi))
        transfer(db)
        after = counts(db, "main")
        check(
            sum(r[3] for r in before) + added == sum(r[3] for r in after),
            "Event count mismatch",
        )
        check(
            expected == {tuple(row[:3]): tuple(row[3:]) for row in after},
            "Per-device counts or dates changed",
        )
        verify(db, "main")
    db.close()
    print(
        json.dumps(
            dict(before=before, phone=source, after=after, added=added), indent=2
        )
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("home", type=Path)
    parser.add_argument("phone", type=Path)
    args = parser.parse_args()
    merge(args.home, args.phone)
