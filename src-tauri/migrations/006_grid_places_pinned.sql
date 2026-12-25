-- Grid: folders pinned to the places sidebar, in the user's order.
CREATE TABLE IF NOT EXISTS pinned (
    path  TEXT PRIMARY KEY,
    label TEXT NOT NULL,
    pos   INTEGER NOT NULL
);
