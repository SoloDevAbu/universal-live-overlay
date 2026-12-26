-- The overlays of the current working session, kept so they can come back
-- after a restart or a crash. Same JSON configuration document as layout_items.
CREATE TABLE overlays (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    -- Stacking order, lowest first.
    position   INTEGER NOT NULL,
    config     TEXT NOT NULL CHECK (json_valid(config)),
    created_at INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at INTEGER NOT NULL DEFAULT (unixepoch())
) STRICT;
