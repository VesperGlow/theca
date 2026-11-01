-- Independent metadata over existing files; deleting a game never deletes its source.
CREATE TABLE games (
    id TEXT PRIMARY KEY,
    file_id TEXT NOT NULL REFERENCES files(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    engine TEXT NOT NULL CHECK(engine IN ('kirikiri2','siglus')),
    entry TEXT NOT NULL,
    key_config TEXT,
    cover BLOB,
    updated_at TEXT NOT NULL
);
CREATE INDEX games_source ON games(file_id);
