CREATE TABLE budget (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    budget_key TEXT NOT NULL UNIQUE,
    created_at INTEGER NOT NULL DEFAULT (unixepoch())
) STRICT;

PRAGMA user_version = 1;
