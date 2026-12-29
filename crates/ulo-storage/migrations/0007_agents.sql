-- AI agents the user has given a key to. The key itself is not kept, only
-- what the app needs to recognise it. AUTOINCREMENT, so that a key never
-- comes to belong to an agent that was added after its own was removed.
CREATE TABLE agents (
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    name         TEXT    NOT NULL UNIQUE COLLATE NOCASE CHECK (length(name) > 0),
    verifier     BLOB    NOT NULL CHECK (length(verifier) = 32),
    created_at   INTEGER NOT NULL DEFAULT (unixepoch()),
    last_seen_at INTEGER
) STRICT;
