-- One request per immutable revision. An owner erase removes the answer too.
CREATE TABLE phone_requests (
 event_id INTEGER PRIMARY KEY REFERENCES events(id) ON DELETE CASCADE,
 id TEXT NOT NULL UNIQUE,
 detail TEXT
) STRICT;
CREATE INDEX pending_phone_requests ON phone_requests(event_id) WHERE detail IS NULL;
CREATE INDEX phone_event_times ON events(source_start) WHERE kind='phone.activity';

-- A correction may move a visit out of the queried range, or delete it entirely.
-- Select its current revision before applying any device or time range filters.
CREATE VIEW current_phone_events AS
 SELECT e.* FROM events e
 WHERE e.kind='phone.activity' AND e.connector_instance GLOB 'ios:*'
 AND json_extract(e.envelope,'$.operation') <> 'delete'
 AND NOT EXISTS (
   SELECT 1 FROM events newer
   WHERE newer.connector_instance=e.connector_instance AND newer.source_key=e.source_key
     AND (newer.observed_at,newer.revision) > (e.observed_at,e.revision)
 );
