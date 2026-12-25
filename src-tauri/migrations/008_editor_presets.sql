-- Editor presets: a name and the light and colour of a recipe (JSON, see edit/presets.rs).
CREATE TABLE IF NOT EXISTS edit_presets (
    name       TEXT PRIMARY KEY NOT NULL,
    recipe     TEXT NOT NULL,
    created_ms INTEGER NOT NULL
);
