-- Expand the source constraint without rebuilding expenses or its foreign keys.
ALTER TABLE expenses RENAME COLUMN receipt_source TO previous_source;
ALTER TABLE expenses ADD COLUMN receipt_source TEXT CHECK (receipt_source IN ('PDF', 'текст', 'фото'));
UPDATE expenses SET receipt_source = previous_source WHERE previous_source IS NOT NULL;
ALTER TABLE expenses DROP COLUMN previous_source;
PRAGMA user_version = 5;
