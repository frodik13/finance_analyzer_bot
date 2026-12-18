use crate::category;
use jiff::civil::Date;
use rusqlite::{Connection, OptionalExtension, Result, Row, TransactionBehavior};

#[derive(Debug, PartialEq)]
pub struct Entry {
    pub title: String,
    pub kopecks: i64,
    pub date: String,
    pub category: Option<i64>,
}

fn kopecks(input: &str) -> Option<i64> {
    let (rubles, fraction) = input.split_once([',', '.']).unwrap_or((input, "00"));
    if rubles.is_empty() || !rubles.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let cents = match fraction.as_bytes() {
        [a @ b'0'..=b'9'] => (a - b'0') * 10,
        [a @ b'0'..=b'9', b @ b'0'..=b'9'] => (a - b'0') * 10 + (b - b'0'),
        _ => return None,
    };
    rubles
        .parse::<i64>()
        .ok()?
        .checked_mul(100)?
        .checked_add(i64::from(cents))
        .filter(|n| *n > 0)
}

// Recognize grouped thousands only when the trailing groups have three digits.
fn title_and_amount(body: &str) -> Option<(&str, i64)> {
    let (mut title, amount) = body.rsplit_once(char::is_whitespace)?;
    title = title.trim_end();
    let mut group_len = amount.split([',', '.']).next()?.len();
    while group_len == 3 {
        let Some((before, group)) = title.rsplit_once(char::is_whitespace) else {
            break;
        };
        if !group.bytes().all(|c| c.is_ascii_digit()) {
            break;
        }
        if group.len() > 3 {
            return None;
        }
        group_len = group.len();
        title = before.trim_end();
    }
    let raw = body[title.len()..].trim_start();
    let value = if raw.len() == amount.len() {
        kopecks(amount)?
    } else {
        kopecks(&raw.split_whitespace().collect::<String>())?
    };
    Some((title, value))
}

impl Entry {
    pub fn parse(text: &str, default_date: &str) -> Option<Self> {
        let text = text.trim();
        let (first, rest) = text.split_once(char::is_whitespace)?;
        let (date, body) =
            if first.len() == 10 && first.as_bytes()[4] == b'-' && first.as_bytes()[7] == b'-' {
                let date = first.parse::<Date>().ok()?;
                if date.year() < 1 {
                    return None;
                }
                (first, rest.trim_start())
            } else {
                (default_date, text)
            };
        let body = body.strip_suffix('₽').unwrap_or(body).trim_end();
        let (title, kopecks) = title_and_amount(body)?;
        if title.is_empty() || title.chars().count() > 100 || title.chars().any(char::is_control) {
            return None;
        }
        Some(Self {
            title: title.to_owned(),
            kopecks,
            date: date.to_owned(),
            category: None,
        })
    }

    fn read(row: &Row<'_>) -> Result<Self> {
        Ok(Self {
            title: row.get("title")?,
            kopecks: row.get("kopecks")?,
            date: row.get("spent_on")?,
            category: row.get("category_id")?,
        })
    }
}

impl std::fmt::Display for Entry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} · {} · {},{:02} ₽",
            self.date,
            self.title,
            self.kopecks / 100,
            self.kopecks % 100
        )
    }
}

pub struct Draft {
    pub token: String,
    pub target: Option<i64>,
    pub deleting: bool,
    pub remember: bool,
    pub entry: Entry,
}

pub fn draft(db: &Connection, author: i64) -> Result<Option<Draft>> {
    db.query_row(
        "SELECT token, target_id, deleting, spent_on, title, kopecks, category_id, remember
         FROM drafts WHERE author_id = ?1",
        [author],
        |row| {
            Ok(Draft {
                token: row.get(0)?,
                target: row.get(1)?,
                deleting: row.get(2)?,
                remember: row.get("remember")?,
                entry: Entry::read(row)?,
            })
        },
    )
    .optional()
}

pub enum Change<'a> {
    Add(Entry),
    EditDraft(&'a str),
    Edit(i64, &'a str),
    Delete(i64),
    Cancel,
}

pub enum Outcome {
    Pending(Draft),
    Busy(Draft),
    Invalid,
    Unavailable,
    NoDraft,
    Cancelled,
    Duplicate,
}

pub struct Source {
    pub chat: i64,
    pub message: i64,
    pub author: i64,
}

impl Source {
    pub fn claim(&self, db: &Connection) -> Result<bool> {
        Ok(db.execute(
            "INSERT INTO handled_messages VALUES (?1, ?2) ON CONFLICT DO NOTHING",
            (self.chat, self.message),
        )? == 1)
    }
}

pub fn change(db: &mut Connection, source: Source, change: Change<'_>) -> Result<Outcome> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if !source.claim(&tx)? {
        return Ok(Outcome::Duplicate);
    }
    let result = prepare(&tx, source.author, change)?;
    tx.commit()?;
    Ok(result)
}

fn prepare(db: &Connection, author: i64, change: Change<'_>) -> Result<Outcome> {
    if matches!(change, Change::Cancel) {
        return Ok(
            if db.execute("DELETE FROM drafts WHERE author_id = ?1", [author])? == 1 {
                Outcome::Cancelled
            } else {
                Outcome::NoDraft
            },
        );
    }
    match (change, draft(db, author)?) {
        (Change::EditDraft(text), Some(current)) if !current.deleting => edit(
            db,
            author,
            current.target,
            current.entry,
            text,
            current.remember,
        ),
        (_, Some(current)) => Ok(Outcome::Busy(current)),
        (Change::Add(mut entry), None) => {
            entry.category = category::suggest(db, &entry.title)?;
            pending(db, author, None, false, entry, false)
        }
        (Change::EditDraft(_) | Change::Cancel, None) => Ok(Outcome::NoDraft),
        (action @ (Change::Edit(id, _) | Change::Delete(id)), None) => {
            let Some(old) = db
                .query_row(
                    "SELECT title, kopecks, spent_on, category_id FROM expenses
                 WHERE id = ?1 AND author_id = ?2",
                    (id, author),
                    Entry::read,
                )
                .optional()?
            else {
                return Ok(Outcome::Unavailable);
            };
            match action {
                Change::Edit(_, "") => pending(db, author, Some(id), false, old, false),
                Change::Edit(_, text) => edit(db, author, Some(id), old, text, false),
                _ => pending(db, author, Some(id), true, old, false),
            }
        }
    }
}

fn edit(
    db: &Connection,
    author: i64,
    target: Option<i64>,
    old: Entry,
    text: &str,
    remember: bool,
) -> Result<Outcome> {
    let Some(mut entry) = Entry::parse(text, &old.date) else {
        return Ok(Outcome::Invalid);
    };
    let same_title = category::normalize(&old.title) == category::normalize(&entry.title);
    entry.category = if same_title {
        old.category
    } else {
        category::suggest(db, &entry.title)?
    };
    pending(db, author, target, false, entry, same_title && remember)
}

fn pending(
    db: &Connection,
    author: i64,
    target: Option<i64>,
    deleting: bool,
    entry: Entry,
    remember: bool,
) -> Result<Outcome> {
    // A replacement gets a fresh token, invalidating all earlier keyboards.
    let token = db.query_row(
        "INSERT INTO drafts (author_id, target_id, deleting, title, kopecks, spent_on, category_id, remember)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(author_id) DO UPDATE SET token = excluded.token, target_id = excluded.target_id,
         deleting = excluded.deleting, title = excluded.title, kopecks = excluded.kopecks,
         spent_on = excluded.spent_on, category_id = excluded.category_id, remember = excluded.remember
         RETURNING token",
        (author, target, deleting, &entry.title, entry.kopecks, &entry.date, entry.category, remember),
        |row| row.get(0),
    )?;
    Ok(Outcome::Pending(Draft {
        token,
        target,
        deleting,
        entry,
        remember,
    }))
}

pub enum Decision {
    Pick(Option<i64>),
    Remember,
    Save,
    Delete,
    Cancel,
    Hint,
}

pub enum ResultState {
    Updated(Draft),
    Saved(i64, Entry),
    Deleted(i64),
    Cancelled,
    Hint,
    Stale,
}

pub fn decide(
    db: &mut Connection,
    author: i64,
    token: &str,
    decision: Decision,
) -> Result<ResultState> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let Some(current) = draft(&tx, author)?.filter(|d| d.token == token) else {
        return Ok(ResultState::Stale);
    };
    if matches!(decision, Decision::Hint) {
        return Ok(ResultState::Hint);
    }
    if matches!(decision, Decision::Pick(_) | Decision::Remember) {
        if current.deleting {
            return Ok(ResultState::Stale);
        }
        let mut current = current;
        if let Decision::Pick(id) = decision {
            if let Some(id) = id
                && !tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM categories WHERE id = ?1)",
                    [id],
                    |r| r.get::<_, bool>(0),
                )?
            {
                return Ok(ResultState::Stale);
            }
            current.entry.category = id;
        } else {
            current.remember = !current.remember;
        }
        current.token = tx.query_row(
            "UPDATE drafts SET category_id = ?1, remember = ?2, token = lower(hex(randomblob(16)))
             WHERE author_id = ?3 RETURNING token",
            (current.entry.category, current.remember, author),
            |r| r.get(0),
        )?;
        tx.commit()?;
        return Ok(ResultState::Updated(current));
    }
    if matches!(decision, Decision::Save) && current.remember && !current.deleting {
        tx.execute(
            "INSERT INTO category_rules (title_key, category_id) VALUES (?1, ?2)
             ON CONFLICT(title_key) DO UPDATE SET category_id = excluded.category_id",
            (
                category::normalize(&current.entry.title),
                current.entry.category,
            ),
        )?;
    }
    tx.execute(
        "DELETE FROM drafts WHERE author_id = ?1 AND token = ?2",
        (author, token),
    )?;
    let entry = current.entry;
    let result = match (decision, current.deleting, current.target) {
        (Decision::Cancel, _, _) => ResultState::Cancelled,
        (Decision::Delete, true, Some(id)) => {
            if tx.execute(
                "DELETE FROM expenses WHERE id = ?1 AND author_id = ?2",
                (id, author),
            )? != 1
            {
                return Ok(ResultState::Stale);
            }
            ResultState::Deleted(id)
        }
        (Decision::Save, false, Some(id)) => {
            if tx.execute(
                "UPDATE expenses SET title = ?1, kopecks = ?2, spent_on = ?3, category_id = ?4
                 WHERE id = ?5 AND author_id = ?6",
                (
                    &entry.title,
                    entry.kopecks,
                    &entry.date,
                    entry.category,
                    id,
                    author,
                ),
            )? != 1
            {
                return Ok(ResultState::Stale);
            }
            ResultState::Saved(id, entry)
        }
        (Decision::Save, false, None) => {
            tx.execute(
                "INSERT INTO expenses (author_id,title,kopecks,spent_on,category_id) VALUES (?1, ?2, ?3, ?4, ?5)",
                (author, &entry.title, entry.kopecks, &entry.date, entry.category),
            )?;
            ResultState::Saved(tx.last_insert_rowid(), entry)
        }
        _ => return Ok(ResultState::Stale),
    };
    tx.commit()?;
    Ok(result)
}

pub const PAGE_SIZE: i64 = 10;

pub fn history(db: &Connection, page: u32) -> Result<Vec<(i64, Entry, String)>> {
    let offset = i64::from(page.saturating_sub(1)) * PAGE_SIZE;
    db.prepare(
        "SELECT e.id, e.title, e.kopecks, e.spent_on, e.category_id, coalesce(c.path, ?3)
         FROM expenses e LEFT JOIN category_paths c ON e.category_id = c.id
         ORDER BY e.spent_on DESC, e.id DESC LIMIT ?1 OFFSET ?2",
    )?
    .query_map((PAGE_SIZE + 1, offset, category::NONE), |row| {
        Ok((row.get(0)?, Entry::read(row)?, row.get(5)?))
    })?
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amounts_are_exact_and_bounded() {
        for (text, cents) in [
            ("350", 35_000),
            ("0,01", 1),
            ("149.9", 14_990),
            ("0001,20", 120),
            ("92233720368547758.07", i64::MAX),
        ] {
            assert_eq!(kopecks(text), Some(cents));
        }
        for text in [
            "",
            "0",
            "0,00",
            "-1",
            "+1",
            ".12",
            "2,",
            "2.555",
            "1,0.2",
            "2e4",
            "NaN",
            "92233720368547758.08",
            "9999999999999999999999999",
        ] {
            assert_eq!(kopecks(text), None, "{text}");
        }
    }

    #[test]
    fn manual_input_checks_date_title_and_amount() {
        let parse = |text| Entry::parse(text, "2026-12-01");
        assert_eq!(
            parse("  Кофе с молоком   149,90 ₽ ").unwrap().to_string(),
            "2026-12-01 · Кофе с молоком · 149,90 ₽"
        );
        assert_eq!(parse("2024-02-29 Такси 300").unwrap().date, "2024-02-29");
        assert_eq!(
            parse("2026-12-10 Холодильник 12 345,67").unwrap().kopecks,
            1_234_567
        );
        for text in [
            "350",
            "2026-02-29 Такси 300",
            "2026-13-01 Кофе 100",
            "2026-01-03 15",
            "еда 0",
            "x\ny 1",
            "Кофе 1,004",
        ] {
            assert_eq!(parse(text), None, "{text}");
        }
        assert!(parse(&format!("{} 1", "а".repeat(101))).is_none());
    }

    fn connection() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("../migrations/002_expenses.sql"))
            .unwrap();
        db.execute_batch(include_str!("../migrations/003_categories.sql"))
            .unwrap();
        db
    }

    fn add(db: &mut Connection, message: i64, text: &str) -> Draft {
        let entry = Entry::parse(text, "2026-12-01").unwrap();
        let source = Source {
            chat: 1,
            message,
            author: 1,
        };
        let Outcome::Pending(draft) = change(db, source, Change::Add(entry)).unwrap() else {
            panic!()
        };
        draft
    }

    #[test]
    fn failed_write_rolls_back_and_bad_action_leaves_the_draft_intact() {
        let mut db = connection();
        let token = add(&mut db, 1, "Такси 350").token;
        assert!(matches!(
            decide(&mut db, 1, &token, Decision::Delete).unwrap(),
            ResultState::Stale
        ));
        db.execute_batch("CREATE TRIGGER reject BEFORE INSERT ON expenses BEGIN SELECT RAISE(ABORT,'reject'); END;").unwrap();
        assert!(decide(&mut db, 1, &token, Decision::Save).is_err());
        assert_eq!(draft(&db, 1).unwrap().unwrap().token, token);
        assert!(history(&db, 1).unwrap().is_empty());
        db.execute_batch("DROP TRIGGER reject").unwrap();
        assert!(matches!(
            decide(&mut db, 1, &token, Decision::Save).unwrap(),
            ResultState::Saved(1, _)
        ));
        assert!(matches!(
            decide(&mut db, 1, &token, Decision::Save).unwrap(),
            ResultState::Stale
        ));
        assert_eq!(history(&db, 1).unwrap().len(), 1);
    }

    #[test]
    fn history_orders_by_date_then_id_and_accepts_literal_sql_characters() {
        let mut db = connection();
        for n in 1..=11 {
            let item = if n == 1 {
                "2026-12-31 O'Brien'); DROP TABLE expenses; -- 35"
            } else {
                "Кофе 100"
            };
            let token = add(&mut db, n, item).token;
            decide(&mut db, 1, &token, Decision::Save).unwrap();
        }
        let first = history(&db, 1).unwrap();
        assert_eq!(first[0].0, 1);
        assert_eq!(first[0].1.title, "O'Brien'); DROP TABLE expenses; --");
        assert_eq!(first[1].0, 11);
        assert_eq!(history(&db, 2).unwrap()[0].0, 2);
        assert!(history(&db, 3).unwrap().is_empty());
    }
}
