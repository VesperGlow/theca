-- Derived runtime data is disposable and separate from game saves and originals.
CREATE TABLE game_runtimes (
    game_id TEXT PRIMARY KEY REFERENCES games(id) ON DELETE CASCADE,
    source_version TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL CHECK(status IN ('queued','processing','ready','failed')),
    completed INTEGER NOT NULL DEFAULT 0,
    total INTEGER NOT NULL DEFAULT 0,
    error TEXT,
    manifest TEXT,
    updated_at TEXT NOT NULL
);
CREATE TABLE game_runtime_objects (
    game_id TEXT NOT NULL REFERENCES game_runtimes(game_id) ON DELETE CASCADE,
    object_key TEXT NOT NULL,
    PRIMARY KEY(game_id, object_key)
);
CREATE TRIGGER game_runtime_object_cleanup AFTER DELETE ON game_runtime_objects
WHEN NOT EXISTS(SELECT 1 FROM game_runtime_objects WHERE object_key=OLD.object_key)
BEGIN
    INSERT INTO object_cleanup(object_key,reason,created_at,updated_at)
    VALUES(OLD.object_key,'game-runtime',strftime('%Y-%m-%dT%H:%M:%fZ','now'),strftime('%Y-%m-%dT%H:%M:%fZ','now'))
    ON CONFLICT(object_key) DO UPDATE SET reason=excluded.reason, updated_at=excluded.updated_at, generation=object_cleanup.generation+1;
END;
