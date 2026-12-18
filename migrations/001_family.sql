CREATE TABLE family_members (
    telegram_id INTEGER PRIMARY KEY CHECK (telegram_id BETWEEN 1 AND 4503599627370495),
    active INTEGER NOT NULL CHECK (active IN (0, 1))
) STRICT;

PRAGMA user_version = 1;
