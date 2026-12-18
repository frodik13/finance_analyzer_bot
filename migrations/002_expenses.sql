-- Public history numbers must never be reused after deletion.
CREATE TABLE expenses (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    author_id INTEGER NOT NULL CHECK (author_id > 0),
    spent_on TEXT NOT NULL CHECK (length(spent_on) = 10),
    title TEXT NOT NULL CHECK (length(title) BETWEEN 1 AND 100),
    kopecks INTEGER NOT NULL CHECK (kopecks > 0)
) STRICT;

CREATE INDEX expenses_by_date ON expenses(spent_on DESC, id DESC);

CREATE TABLE drafts (
    author_id INTEGER PRIMARY KEY CHECK (author_id > 0),
    token TEXT NOT NULL UNIQUE DEFAULT (lower(hex(randomblob(16)))),
    target_id INTEGER REFERENCES expenses(id),
    deleting INTEGER NOT NULL CHECK (deleting IN (0, 1)),
    spent_on TEXT NOT NULL,
    title TEXT NOT NULL,
    kopecks INTEGER NOT NULL CHECK (kopecks > 0),
    CHECK (deleting = 0 OR target_id IS NOT NULL)
) STRICT;

-- Deduplicate Telegram deliveries without retaining the original message text.
CREATE TABLE handled_messages (
    chat_id INTEGER NOT NULL,
    message_id INTEGER NOT NULL,
    PRIMARY KEY (chat_id, message_id)
) STRICT, WITHOUT ROWID;

PRAGMA user_version = 2;
