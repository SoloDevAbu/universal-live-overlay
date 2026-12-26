-- The Pro license key entered on this device. At most one row. The key is
-- verified offline each time it is read; nothing here is trusted on its own.
CREATE TABLE license (
    id           INTEGER PRIMARY KEY CHECK (id = 1),
    license_key  TEXT NOT NULL CHECK (length(license_key) > 0),
    activated_at INTEGER NOT NULL DEFAULT (unixepoch())
) STRICT;
