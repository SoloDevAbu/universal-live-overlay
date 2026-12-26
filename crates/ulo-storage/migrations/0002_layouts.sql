-- Saved layouts. A layout is a named, ordered set of overlay configurations.
-- Only configuration and source references are stored, never captured frames.
CREATE TABLE layouts (
    -- AUTOINCREMENT: an id is never reused, so a stale reference to a deleted
    -- layout can never point at a different one.
    id           INTEGER PRIMARY KEY AUTOINCREMENT,
    name         TEXT NOT NULL COLLATE NOCASE UNIQUE CHECK (length(trim(name)) > 0),
    -- Order in the Saved layouts list, lowest first.
    position     INTEGER NOT NULL DEFAULT 0,
    created_at   INTEGER NOT NULL DEFAULT (unixepoch()),
    updated_at   INTEGER NOT NULL DEFAULT (unixepoch()),
    -- NULL until the layout is restored for the first time.
    last_used_at INTEGER
) STRICT;

-- One overlay inside a layout. `config` is the overlay configuration as a JSON
-- document owned by the overlay model, so a new overlay option needs no migration.
CREATE TABLE layout_items (
    id        INTEGER PRIMARY KEY,
    layout_id INTEGER NOT NULL REFERENCES layouts (id) ON DELETE CASCADE,
    -- Stacking order inside the layout, lowest first.
    position  INTEGER NOT NULL,
    config    TEXT NOT NULL CHECK (json_valid(config)),
    UNIQUE (layout_id, position)
) STRICT;
