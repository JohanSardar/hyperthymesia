-- One projection per immutable revision. Join current_phone_events before summing.
CREATE TABLE measures (
  event_id INTEGER NOT NULL REFERENCES events(id) ON DELETE CASCADE,
  ordinal INTEGER NOT NULL,
  metric TEXT NOT NULL,
  item TEXT,
  category TEXT,
  value REAL,
  unit TEXT,
  PRIMARY KEY(event_id,ordinal)
) STRICT;
CREATE INDEX measure_lookup ON measures(metric,event_id);
