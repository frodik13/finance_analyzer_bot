use std::collections::{BTreeMap, btree_map::Entry};

use jiff::{ToSpan, civil::Date};
use rusqlite::{Connection, Result};

use crate::category;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Period {
    pub start: Date,
    pub end: Date,
}

impl Period {
    pub fn parse(start: &str, end: &str) -> Option<Self> {
        fn date(s: &str) -> Option<Date> {
            let d = s.parse::<Date>().ok()?;
            (d.year() > 0 && d.to_string() == s).then_some(d)
        }
        let start = date(start)?;
        let end = date(end)?;
        (start <= end).then_some(Self { start, end })
    }

    pub fn week(day: Date) -> Option<Self> {
        let start = day
            .checked_sub(day.weekday().to_monday_zero_offset().days())
            .ok()?;
        let end = start.checked_add(6.days()).ok()?;
        Some(Self { start, end })
    }

    pub fn month(day: Date) -> Self {
        Self {
            start: day.first_of_month(),
            end: day.last_of_month(),
        }
    }
}

pub struct Summary {
    pub total: i128,
    pub count: u64,
    pub rows: Vec<(String, i128)>,
}

pub fn summarize(db: &Connection, period: Period, detailed: bool) -> Result<Summary> {
    // SQLite SUM overflows when several individually valid i64 amounts are added.
    let mut statement = db.prepare(
        "SELECT coalesce(i.kopecks, e.kopecks), CASE WHEN ?3 THEN c.id ELSE c.root_id END,
                coalesce(CASE WHEN ?3 THEN c.path ELSE c.root_name END, ?4),
                i.line IS NULL OR i.line = 1
         FROM expenses e LEFT JOIN receipt_items i ON i.expense_id = e.id
         LEFT JOIN category_paths c ON c.id = CASE WHEN i.line IS NULL THEN e.category_id ELSE i.category_id END
         WHERE e.spent_on BETWEEN ?1 AND ?2",
    )?;
    let mut data = statement.query((
        period.start.to_string(),
        period.end.to_string(),
        detailed,
        category::NONE,
    ))?;
    let mut amounts = BTreeMap::<Option<i64>, (String, i128)>::new();
    let mut total = 0;
    let mut count = 0;
    while let Some(row) = data.next()? {
        let amount = i128::from(row.get::<_, i64>(0)?);
        match amounts.entry(row.get(1)?) {
            Entry::Occupied(mut bucket) => bucket.get_mut().1 += amount,
            Entry::Vacant(slot) => {
                slot.insert((row.get(2)?, amount));
            }
        }
        total += amount;
        count += u64::from(row.get::<_, bool>(3)?);
    }
    let mut rows: Vec<_> = amounts.into_values().collect();
    rows.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Ok(Summary { total, count, rows })
}

pub fn money(amount: i128) -> String {
    format!("{},{:02} ₽", amount / 100, amount % 100)
}

pub fn share(amount: i128, total: i128) -> String {
    let tenths = if total > 0 {
        (amount * 1000 + total / 2) / total
    } else {
        0
    };
    format!("{},{} %", tenths / 10, tenths % 10)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{Store, tests::TestDir};

    #[test]
    fn calendar_periods_cross_years_and_include_leap_days() {
        let sunday = "2027-01-03".parse().unwrap();
        assert_eq!(
            Period::week(sunday),
            Period::parse("2026-12-28", "2027-01-03")
        );
        let feb = "2024-02-17".parse().unwrap();
        assert_eq!(
            Some(Period::month(feb)),
            Period::parse("2024-02-01", "2024-02-29")
        );
        assert!(Period::parse("2026-05-01T22:00:00", "2026-05-02").is_none());
    }

    #[test]
    fn direct_and_nested_expenses_do_not_overlap_or_overflow_sqlite_sum() {
        let root = TestDir::new();
        let mut store = Store::open(&root.0).unwrap();
        let db = store.budget(1).unwrap().unwrap();
        for (category, amount) in [
            (Some(2), 100),
            (Some(3), 200),
            (Some(4), 300),
            (None, i64::MAX),
            (None, i64::MAX),
        ] {
            db.execute(
                "INSERT INTO expenses(author_id,spent_on,title,kopecks,category_id)
                 VALUES (1,'2026-12-01','покупка',?1,?2)",
                (amount, category),
            )
            .unwrap();
        }
        let period = Period::parse("2026-12-01", "2026-12-01").unwrap();
        let compact = summarize(&db, period, false).unwrap();
        let expanded = summarize(&db, period, true).unwrap();
        assert_eq!(compact.total, i128::from(i64::MAX) * 2 + 600);
        assert_eq!(compact.total, expanded.total);
        assert_eq!(compact.rows[1], ("Транспорт".to_owned(), 600));
        assert_eq!(
            expanded.rows.last().unwrap(),
            &("Транспорт".to_owned(), 100)
        );
        assert_eq!(
            expanded.rows.iter().map(|(_, n)| n).sum::<i128>(),
            compact.total
        );
        assert_eq!(expanded.rows.len(), 4);
        assert_eq!(share(1, 3), "33,3 %");
        assert_eq!(share(0, 0), "0,0 %");
    }
}
