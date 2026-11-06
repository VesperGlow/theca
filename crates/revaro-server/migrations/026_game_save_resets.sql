-- A persistent tombstone prevents an offline device from resurrecting saves.
CREATE TABLE game_save_generations (
    game_id TEXT NOT NULL REFERENCES games(id) ON DELETE CASCADE,
    owner TEXT NOT NULL,
    generation INTEGER NOT NULL DEFAULT 0 CHECK(generation >= 0),
    PRIMARY KEY(game_id, owner)
);
