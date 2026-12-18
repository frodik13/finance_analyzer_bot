-- Only drafts store a serialized working copy. Confirmed rows are queryable by category.
ALTER TABLE drafts ADD COLUMN receipt TEXT;
ALTER TABLE expenses ADD COLUMN shop_key TEXT;
ALTER TABLE expenses ADD COLUMN receipt_source TEXT CHECK (receipt_source IN ('PDF', 'текст'));
ALTER TABLE expenses ADD COLUMN fiscal TEXT;
ALTER TABLE expenses ADD COLUMN discount INTEGER NOT NULL DEFAULT 0 CHECK (discount >= 0);
CREATE UNIQUE INDEX fiscal_once ON expenses(fiscal) WHERE fiscal IS NOT NULL;
CREATE INDEX similar_receipts ON expenses(shop_key, spent_on, kopecks) WHERE shop_key IS NOT NULL;

CREATE TABLE receipt_items (
    expense_id INTEGER NOT NULL REFERENCES expenses(id) ON DELETE CASCADE,
    line INTEGER NOT NULL CHECK (line > 0),
    title TEXT NOT NULL CHECK (length(title) BETWEEN 1 AND 100),
    quantity INTEGER NOT NULL CHECK (quantity > 0),
    unit_price INTEGER NOT NULL CHECK (unit_price > 0),
    subtotal INTEGER NOT NULL CHECK (subtotal > 0),
    kopecks INTEGER NOT NULL CHECK (kopecks BETWEEN 0 AND subtotal),
    category_id INTEGER REFERENCES categories(id),
    PRIMARY KEY (expense_id, line)
) STRICT, WITHOUT ROWID;
PRAGMA user_version = 4;
