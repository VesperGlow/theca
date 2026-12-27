-- Remove Galgame library, cloud save, runtime, and share extensions while preserving ordinary file shares.
DROP TRIGGER IF EXISTS game_runtime_object_cleanup;
DROP TRIGGER IF EXISTS game_save_conflicts_cleanup;
DROP TRIGGER IF EXISTS game_saves_cleanup;
DROP TRIGGER IF EXISTS games_short_id_required;
DROP TRIGGER IF EXISTS games_short_id_immutable;

DROP TABLE IF EXISTS game_runtime_objects;
DROP TABLE IF EXISTS game_runtimes;
DROP TABLE IF EXISTS game_save_generations;
DROP TABLE IF EXISTS game_save_conflicts;
DROP TABLE IF EXISTS game_saves;
DROP TABLE IF EXISTS game_snowflake_state;
DROP TABLE IF EXISTS games;

ALTER TABLE shares RENAME TO shares_legacy_galgame;
DROP INDEX IF EXISTS shares_token_idx;
DROP INDEX IF EXISTS shares_expiry;
DROP INDEX IF EXISTS shares_custom_slug_idx;

CREATE TABLE shares (
    file_id TEXT PRIMARY KEY,
    token TEXT NOT NULL UNIQUE,
    created_at TEXT NOT NULL,
    expires_at TEXT,
    custom_slug TEXT UNIQUE,
    FOREIGN KEY(file_id) REFERENCES files(id) ON DELETE CASCADE
);

INSERT INTO shares(file_id, token, created_at, expires_at, custom_slug)
SELECT file_id, token, created_at, expires_at, custom_slug
FROM shares_legacy_galgame
WHERE share_type = 'file';

DROP TABLE shares_legacy_galgame;
CREATE UNIQUE INDEX shares_token_idx ON shares(token);
CREATE INDEX shares_expiry ON shares(expires_at);
CREATE UNIQUE INDEX shares_custom_slug_idx ON shares(custom_slug);
