CREATE TABLE budgets (
    chat_id INTEGER PRIMARY KEY CHECK (chat_id != 0),
    budget_key TEXT NOT NULL UNIQUE DEFAULT (lower(hex(randomblob(16)))),
    active INTEGER NOT NULL DEFAULT 1 CHECK (active IN (0, 1))
) STRICT;

PRAGMA user_version = 1;
