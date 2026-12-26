-- Keyboard shortcuts the user changed. An action without a row uses its
-- built-in default. A row with a NULL accelerator means the user turned the
-- shortcut off. UNIQUE keeps two actions from sharing one key combination.
CREATE TABLE shortcuts (
    action      TEXT PRIMARY KEY NOT NULL CHECK (length(action) > 0),
    accelerator TEXT UNIQUE CHECK (accelerator IS NULL OR length(accelerator) > 0),
    updated_at  INTEGER NOT NULL DEFAULT (unixepoch())
) STRICT, WITHOUT ROWID;
