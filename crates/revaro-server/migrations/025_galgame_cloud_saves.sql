-- Private Galgame save metadata. Save bytes live in the object store and are
-- intentionally outside `files`, so ordinary listings, search and shares can
-- never expose them.
CREATE TABLE game_saves (
    game_id TEXT NOT NULL REFERENCES games(id) ON DELETE CASCADE,
    owner TEXT NOT NULL,
    path TEXT NOT NULL,
    object_key TEXT NOT NULL,
    size INTEGER NOT NULL CHECK(size >= 0),
    etag TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    revision INTEGER NOT NULL CHECK(revision > 0),
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    PRIMARY KEY(game_id, owner, path)
);
CREATE INDEX game_saves_owner ON game_saves(owner, game_id);

-- A conflicting device write is retained for explicit recovery rather than
-- silently replacing either device's progress.
CREATE TABLE game_save_conflicts (
    id TEXT PRIMARY KEY,
    game_id TEXT NOT NULL REFERENCES games(id) ON DELETE CASCADE,
    owner TEXT NOT NULL,
    path TEXT NOT NULL,
    object_key TEXT NOT NULL,
    size INTEGER NOT NULL CHECK(size >= 0),
    content_hash TEXT NOT NULL,
    base_revision INTEGER NOT NULL CHECK(base_revision >= 0),
    current_revision INTEGER NOT NULL CHECK(current_revision >= 0),
    created_at TEXT NOT NULL
);
CREATE INDEX game_save_conflicts_lookup ON game_save_conflicts(game_id, owner, path);

CREATE TRIGGER game_saves_cleanup BEFORE DELETE ON game_saves
BEGIN
    INSERT OR IGNORE INTO object_cleanup(object_key,reason,created_at,updated_at)
    VALUES(OLD.object_key,'game save removed',datetime('now'),datetime('now'));
END;
CREATE TRIGGER game_save_conflicts_cleanup BEFORE DELETE ON game_save_conflicts
BEGIN
    INSERT OR IGNORE INTO object_cleanup(object_key,reason,created_at,updated_at)
    VALUES(OLD.object_key,'game save conflict removed',datetime('now'),datetime('now'));
END;
