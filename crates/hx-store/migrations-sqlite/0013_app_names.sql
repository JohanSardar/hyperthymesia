-- Screen Time names apps by bundle ID only. Apple's app lookup gives the name, asked
-- once per app. A null name means Apple does not list that app.
CREATE TABLE app_names (
 id TEXT PRIMARY KEY,
 name TEXT
) STRICT;
