CREATE TABLE mcp_clients(
 id TEXT PRIMARY KEY, metadata TEXT NOT NULL, secret_hash TEXT
) STRICT;
CREATE TABLE mcp_codes(
 digest TEXT PRIMARY KEY, request TEXT NOT NULL, expires_at INTEGER NOT NULL
) STRICT;
-- A stable device_tokens row owns the login even when the two bearer secrets rotate.
CREATE TABLE mcp_grants(
 login TEXT PRIMARY KEY REFERENCES device_tokens(hash), client TEXT NOT NULL,
 resource TEXT NOT NULL, access_hash TEXT UNIQUE NOT NULL, refresh_hash TEXT UNIQUE NOT NULL,
 expires_at INTEGER NOT NULL
) STRICT;
