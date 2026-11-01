-- The migration runner fills existing rows before committing this migration.
ALTER TABLE games ADD COLUMN short_id TEXT COLLATE BINARY
    CHECK(short_id IS NULL OR (length(short_id) BETWEEN 1 AND 11
        AND short_id NOT GLOB '*[^0-9a-zA-Z]*'));
CREATE UNIQUE INDEX games_short_id ON games(short_id);

-- Keep the high-water mark even after a game is removed or the server restarts.
CREATE TABLE game_snowflake_state (
    worker_id INTEGER PRIMARY KEY CHECK(worker_id BETWEEN 0 AND 1023),
    last_id INTEGER NOT NULL CHECK(last_id >= 0)
);
CREATE TRIGGER games_short_id_required BEFORE INSERT ON games
WHEN NEW.short_id IS NULL
BEGIN SELECT RAISE(ABORT, 'game short_id is required'); END;
CREATE TRIGGER games_short_id_immutable BEFORE UPDATE OF short_id ON games
WHEN OLD.short_id IS NOT NULL AND NEW.short_id IS NOT OLD.short_id
BEGIN SELECT RAISE(ABORT, 'game short_id is immutable'); END;
