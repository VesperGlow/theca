ALTER TABLE shares RENAME TO shares_legacy_cs2;
DROP INDEX IF EXISTS shares_token_idx;
DROP INDEX IF EXISTS shares_expiry;
DROP INDEX IF EXISTS shares_custom_slug_idx;

CREATE TABLE shares (
    file_id TEXT PRIMARY KEY,
    token TEXT NOT NULL UNIQUE,
    created_at TEXT NOT NULL,
    expires_at TEXT,
    custom_slug TEXT UNIQUE,
    share_type TEXT NOT NULL DEFAULT 'file' CHECK(share_type IN ('file','galgame')),
    engine TEXT CHECK(engine IS NULL OR engine IN ('kirikiri2','siglus','bgi','catsystem2')),
    entry TEXT,
    key_config TEXT CHECK(key_config IS NULL OR length(key_config) <= 16384),
    FOREIGN KEY(file_id) REFERENCES files(id) ON DELETE CASCADE
);

INSERT INTO shares(file_id,token,created_at,expires_at,custom_slug,share_type,engine,entry,key_config)
SELECT file_id,token,created_at,expires_at,custom_slug,share_type,engine,entry,key_config
FROM shares_legacy_cs2;

DROP TABLE shares_legacy_cs2;
CREATE UNIQUE INDEX shares_token_idx ON shares(token);
CREATE INDEX shares_expiry ON shares(expires_at);
CREATE UNIQUE INDEX shares_custom_slug_idx ON shares(custom_slug);

-- Rename child tables first before recreating games table
ALTER TABLE game_runtime_objects RENAME TO game_runtime_objects_legacy_cs2;
ALTER TABLE game_runtimes RENAME TO game_runtimes_legacy_cs2;
ALTER TABLE game_save_generations RENAME TO game_save_generations_legacy_cs2;
ALTER TABLE game_save_conflicts RENAME TO game_save_conflicts_legacy_cs2;
ALTER TABLE game_saves RENAME TO game_saves_legacy_cs2;
ALTER TABLE games RENAME TO games_legacy_cs2;

DROP INDEX IF EXISTS games_source;
DROP INDEX IF EXISTS games_short_id;
DROP TRIGGER IF EXISTS games_short_id_required;
DROP TRIGGER IF EXISTS games_short_id_immutable;

CREATE TABLE games (
    id TEXT PRIMARY KEY,
    file_id TEXT NOT NULL REFERENCES files(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    engine TEXT NOT NULL CHECK(engine IN ('kirikiri2','siglus','bgi','catsystem2')),
    entry TEXT NOT NULL,
    key_config TEXT,
    cover BLOB,
    updated_at TEXT NOT NULL,
    short_id TEXT COLLATE BINARY
        CHECK(short_id IS NULL OR (length(short_id) BETWEEN 1 AND 11
            AND short_id NOT GLOB '*[^0-9a-zA-Z]*'))
);

INSERT INTO games(id,file_id,name,engine,entry,key_config,cover,updated_at,short_id)
SELECT id,file_id,name,engine,entry,key_config,cover,updated_at,short_id
FROM games_legacy_cs2;

DROP TABLE games_legacy_cs2;
CREATE INDEX games_source ON games(file_id);
CREATE UNIQUE INDEX games_short_id ON games(short_id);

CREATE TRIGGER games_short_id_required BEFORE INSERT ON games
WHEN NEW.short_id IS NULL
BEGIN SELECT RAISE(ABORT, 'game short_id is required'); END;

CREATE TRIGGER games_short_id_immutable BEFORE UPDATE OF short_id ON games
WHEN OLD.short_id IS NOT NULL AND NEW.short_id IS NOT OLD.short_id
BEGIN SELECT RAISE(ABORT, 'game short_id is immutable'); END;

-- Recreate game_saves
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
INSERT INTO game_saves SELECT * FROM game_saves_legacy_cs2;
DROP TABLE game_saves_legacy_cs2;
CREATE INDEX game_saves_owner ON game_saves(owner, game_id);

CREATE TRIGGER game_saves_cleanup BEFORE DELETE ON game_saves
BEGIN
    INSERT OR IGNORE INTO object_cleanup(object_key,reason,created_at,updated_at)
    VALUES(OLD.object_key,'game save removed',datetime('now'),datetime('now'));
END;

-- Recreate game_save_conflicts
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
INSERT INTO game_save_conflicts SELECT * FROM game_save_conflicts_legacy_cs2;
DROP TABLE game_save_conflicts_legacy_cs2;
CREATE INDEX game_save_conflicts_lookup ON game_save_conflicts(game_id, owner, path);

CREATE TRIGGER game_save_conflicts_cleanup BEFORE DELETE ON game_save_conflicts
BEGIN
    INSERT OR IGNORE INTO object_cleanup(object_key,reason,created_at,updated_at)
    VALUES(OLD.object_key,'game save conflict removed',datetime('now'),datetime('now'));
END;

-- Recreate game_save_generations
CREATE TABLE game_save_generations (
    game_id TEXT NOT NULL REFERENCES games(id) ON DELETE CASCADE,
    owner TEXT NOT NULL,
    generation INTEGER NOT NULL DEFAULT 0 CHECK(generation >= 0),
    PRIMARY KEY(game_id, owner)
);
INSERT INTO game_save_generations SELECT * FROM game_save_generations_legacy_cs2;
DROP TABLE game_save_generations_legacy_cs2;

-- Recreate game_runtimes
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
INSERT INTO game_runtimes SELECT * FROM game_runtimes_legacy_cs2;
DROP TABLE game_runtimes_legacy_cs2;

-- Recreate game_runtime_objects
CREATE TABLE game_runtime_objects (
    game_id TEXT NOT NULL REFERENCES game_runtimes(game_id) ON DELETE CASCADE,
    object_key TEXT NOT NULL,
    PRIMARY KEY(game_id, object_key)
);
INSERT INTO game_runtime_objects SELECT * FROM game_runtime_objects_legacy_cs2;
DROP TABLE game_runtime_objects_legacy_cs2;

CREATE TRIGGER game_runtime_object_cleanup AFTER DELETE ON game_runtime_objects
WHEN NOT EXISTS(SELECT 1 FROM game_runtime_objects WHERE object_key=OLD.object_key)
BEGIN
    INSERT INTO object_cleanup(object_key,reason,created_at,updated_at)
    VALUES(OLD.object_key,'game-runtime',strftime('%Y-%m-%dT%H:%M:%fZ','now'),strftime('%Y-%m-%dT%H:%M:%fZ','now'))
    ON CONFLICT(object_key) DO UPDATE SET reason=excluded.reason, updated_at=excluded.updated_at, generation=object_cleanup.generation+1;
END;
