CREATE TABLE categories (
    id INTEGER PRIMARY KEY,
    parent_id INTEGER REFERENCES categories(id),
    name TEXT NOT NULL CHECK (length(name) BETWEEN 1 AND 32),
    normalized TEXT NOT NULL
) STRICT;
CREATE UNIQUE INDEX category_names ON categories(ifnull(parent_id, 0), normalized);

INSERT INTO categories (id, parent_id, name, normalized) VALUES
    (1, NULL, 'Продукты', 'продукты'),
    (2, NULL, 'Транспорт', 'транспорт'),
    (3, 2, 'Такси', 'такси'),
    (4, 2, 'Общественный транспорт', 'общественный транспорт'),
    (5, 2, 'Топливо', 'топливо'),
    (6, NULL, 'Бытовая химия', 'бытовая химия'),
    (7, NULL, 'Кафе и рестораны', 'кафе и рестораны'),
    (8, NULL, 'Здоровье', 'здоровье'),
    (9, NULL, 'Жильё', 'жилье'),
    (10, NULL, 'Развлечения', 'развлечения');

CREATE VIEW category_paths AS
SELECT c.id, coalesce(p.id, c.id) AS root_id,
       coalesce(p.name, c.name) AS root_name,
       coalesce(p.name || ' → ', '') || c.name AS path
FROM categories c LEFT JOIN categories p ON p.id = c.parent_id;

CREATE TABLE category_rules (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    title_key TEXT NOT NULL UNIQUE,
    category_id INTEGER REFERENCES categories(id)
) STRICT;

ALTER TABLE expenses ADD COLUMN category_id INTEGER REFERENCES categories(id);
ALTER TABLE drafts ADD COLUMN category_id INTEGER REFERENCES categories(id);
ALTER TABLE drafts ADD COLUMN remember INTEGER NOT NULL DEFAULT 0 CHECK (remember IN (0, 1));
PRAGMA user_version = 3;
