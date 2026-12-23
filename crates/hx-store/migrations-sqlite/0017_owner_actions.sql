CREATE TABLE agent_links(
  hash TEXT PRIMARY KEY, name TEXT NOT NULL
) STRICT;
CREATE TABLE phone_operations(
  id TEXT PRIMARY KEY, device TEXT NOT NULL, action TEXT NOT NULL,
  arguments TEXT NOT NULL CHECK(json_valid(arguments)),
  asked_by TEXT NOT NULL, requested_at INTEGER NOT NULL,
  result TEXT CHECK(result IS NULL OR json_valid(result))
) STRICT;
CREATE INDEX pending_operations ON phone_operations(device,requested_at) WHERE result IS NULL;
CREATE INDEX agent_history ON events(kind,source_start,source_end,device,connector_instance,received_at);
