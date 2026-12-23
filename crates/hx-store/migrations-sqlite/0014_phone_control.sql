-- What agents asked each phone to block. phone_control holds the wanted state, so a
-- phone that was off applies only where things stand now, never a queue of old steps.
CREATE TABLE phone_control (
 device TEXT PRIMARY KEY,
 -- The newest control_log row for this phone, or 0 before the first change.
 version INTEGER NOT NULL DEFAULT 0,
 -- JSON [{"id":bundle ID,"name":name}], the apps that should be blocked.
 wanted TEXT NOT NULL,
 -- What the phone last said: the version it applied and what is blocked on it.
 applied_version INTEGER NOT NULL,
 applied_at INTEGER,
 reported TEXT NOT NULL,
 reported_at INTEGER NOT NULL,
 problem TEXT,
 time_zone TEXT NOT NULL,
 push TEXT
) STRICT;
-- Every change, with the login that asked. A null login is the phone's own owner.
CREATE TABLE control_log (
 id INTEGER PRIMARY KEY AUTOINCREMENT,
 device TEXT NOT NULL,
 kind TEXT NOT NULL CHECK(kind IN ('block','unblock')),
 apps TEXT NOT NULL,
 asked_by TEXT,
 at INTEGER NOT NULL
) STRICT;
CREATE INDEX control_log_device ON control_log(device,id);
