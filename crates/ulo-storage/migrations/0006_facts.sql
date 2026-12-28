-- Small things the app remembers about itself, such as that the introduction
-- was shown. Not settings: the user does not choose them, and resetting the
-- settings leaves them alone.
CREATE TABLE facts (
    key   TEXT PRIMARY KEY CHECK (length(key) > 0),
    value TEXT NOT NULL
) STRICT;
