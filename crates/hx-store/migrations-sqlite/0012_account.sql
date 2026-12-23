-- One owner per state directory, independent of the optional cloud directory.
CREATE TABLE account_owner (
 singleton INTEGER PRIMARY KEY CHECK(singleton=1),
 issuer TEXT NOT NULL,
 subject TEXT,
 claim_hash TEXT,
 expires_at INTEGER,
 CHECK((subject IS NULL AND claim_hash IS NOT NULL AND expires_at IS NOT NULL)
    OR (subject IS NOT NULL AND claim_hash IS NULL AND expires_at IS NULL))
) STRICT;
CREATE TABLE account_sessions (
 token_hash TEXT PRIMARY KEY REFERENCES device_tokens(hash),
 reader_hash TEXT REFERENCES device_tokens(hash),
 expires_at INTEGER
) STRICT;
