-- Keep one sequence for app edits, independent Screen Time rules and Health writes.
-- Unretired rules are the wanted state. A Health command remains due until receipted.
ALTER TABLE control_log RENAME TO previous_control_log;
CREATE TABLE control_log (
 id INTEGER PRIMARY KEY AUTOINCREMENT,
 device TEXT NOT NULL,
 kind TEXT NOT NULL CHECK(kind IN ('block','unblock','rule','remove','health')),
 apps TEXT NOT NULL,
 asked_by TEXT,
 at INTEGER NOT NULL,
 payload TEXT,
 result TEXT,
 retired_by INTEGER,
 request_id TEXT,
 UNIQUE(device,request_id)
) STRICT;
INSERT INTO control_log(id,device,kind,apps,asked_by,at)
 SELECT id,device,kind,apps,asked_by,at FROM previous_control_log;
-- Preserve the old high-water mark even if entries were removed. An empty
-- INSERT SELECT creates a zero sequence on a fresh database, unlike T1.
UPDATE sqlite_sequence SET seq=(SELECT seq FROM sqlite_sequence WHERE name='previous_control_log')
 WHERE name='control_log' AND EXISTS(SELECT 1 FROM sqlite_sequence WHERE name='previous_control_log');
DELETE FROM sqlite_sequence WHERE name='control_log' AND seq=0
 AND NOT EXISTS(SELECT 1 FROM sqlite_sequence WHERE name='previous_control_log');
DROP TABLE previous_control_log;
CREATE INDEX control_log_device ON control_log(device,id);
