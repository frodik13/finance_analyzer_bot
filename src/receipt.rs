mod parse;

use rusqlite::{Connection, OptionalExtension, Result};
use serde::{Deserialize, Serialize};

use crate::{category, expense::Entry};

pub use parse::{date, parse};
pub const MAX_ITEMS: usize = 100;
pub const ITEM_HELP: &str = "Примеры — /item 2 Хлеб 54,50 или /item add Чай 90. Удалить строку — /item 2 -. Общая скидка — /item скидка 10. Для категории — /item 2 #1 или /item 2 #1 запомнить. Номера — /categories, без категории — #0.";

#[derive(Serialize, Deserialize)]
pub struct Item {
    pub title: String,
    // Thousandths of a unit. All monetary values are integer kopecks.
    pub quantity: i64,
    pub unit_price: i64,
    pub subtotal: i64,
    pub category: Option<i64>,
    pub remember: bool,
}

#[derive(Serialize, Deserialize)]
pub struct Receipt {
    pub source: String,
    pub items: Vec<Item>,
    pub fiscal: Option<String>,
    pub discount: i64,
    pub skipped: usize,
}

pub enum Duplicate {
    Exact(i64),
    Possible(i64),
}

impl Receipt {
    pub fn subtotal(&self) -> i128 {
        self.items.iter().map(|i| i128::from(i.subtotal)).sum()
    }

    pub fn difference(&self, entry: &Entry) -> i128 {
        self.subtotal() - i128::from(self.discount) - i128::from(entry.kopecks)
    }

    // Allocate by cumulative share so rounding never creates or loses a kopeck.
    pub fn amounts(&self) -> impl Iterator<Item = i64> + '_ {
        let total = self.subtotal();
        let discount = i128::from(self.discount);
        let mut sum = 0i128;
        let mut allocated = 0;
        self.items.iter().map(move |item| {
            if discount == 0 || discount >= total || total > i128::from(i64::MAX) * 2 {
                return item.subtotal;
            }
            sum += i128::from(item.subtotal);
            let next = (sum * discount + total / 2) / total;
            let share = next - allocated;
            allocated = next;
            item.subtotal - share as i64
        })
    }

    pub fn duplicate(
        &self,
        db: &Connection,
        entry: &Entry,
        target: Option<i64>,
    ) -> Result<Option<Duplicate>> {
        if let Some(key) = &self.fiscal
            && let Some(id) = db
                .query_row(
                    "SELECT id FROM expenses WHERE fiscal = ?1 AND id IS NOT ?2",
                    (key, target),
                    |r| r.get(0),
                )
                .optional()?
        {
            return Ok(Some(Duplicate::Exact(id)));
        }
        db.query_row(
            "SELECT id FROM expenses WHERE shop_key = ?1 AND spent_on = ?2 AND kopecks = ?3
             AND id IS NOT ?4 AND (fiscal IS NULL OR ?5 IS NULL) ORDER BY id DESC LIMIT 1",
            (
                category::normalize(&entry.title),
                &entry.date,
                entry.kopecks,
                target,
                &self.fiscal,
            ),
            |r| Ok(Duplicate::Possible(r.get(0)?)),
        )
        .optional()
    }

    pub fn edit_item(&mut self, db: &Connection, args: &str) -> Result<Option<usize>> {
        let Some((number, value)) = args.split_once(char::is_whitespace) else {
            return Ok(None);
        };
        let value = value.trim();
        if number == "скидка" {
            self.discount = match value {
                "0" | "0,00" | "0.00" => 0,
                _ => match crate::expense::kopecks(value) {
                    Some(value) => value,
                    None => return Ok(None),
                },
            };
            return Ok(Some(0));
        }
        let index = if number == "add" && self.items.len() < MAX_ITEMS {
            self.items.len()
        } else if let Some(i) = number
            .parse::<usize>()
            .ok()
            .and_then(|n| n.checked_sub(1))
            .filter(|&i| i < self.items.len())
        {
            i
        } else {
            return Ok(None);
        };
        let Some(old) = self.items.get_mut(index) else {
            let Some(mut item) = parse::item(value) else {
                return Ok(None);
            };
            item.category = category::suggest(db, &item.title)?;
            self.items.push(item);
            return Ok(Some(index));
        };
        if value == "-" {
            if self.items.len() < 2 {
                return Ok(None);
            }
            self.items.remove(index);
            return Ok(Some(index.min(self.items.len() - 1)));
        }
        if let Some(choice) = value.strip_prefix('#') {
            let remember = choice.ends_with(" запомнить");
            let Some(id) = choice
                .trim_end_matches(" запомнить")
                .parse::<i64>()
                .ok()
                .filter(|n| *n >= 0)
            else {
                return Ok(None);
            };
            if id != 0
                && !db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM categories WHERE id=?1)",
                    [id],
                    |r| r.get::<_, bool>(0),
                )?
            {
                return Ok(None);
            }
            old.category = (id != 0).then_some(id);
            old.remember = remember;
        } else {
            let Some(mut item) = parse::item(value) else {
                return Ok(None);
            };
            if category::normalize(&item.title) == category::normalize(&old.title) {
                item.category = old.category;
                item.remember = old.remember;
            } else {
                item.category = category::suggest(db, &item.title)?;
            }
            *old = item;
        }
        Ok(Some(index))
    }

    pub fn load(db: &Connection, id: i64) -> Result<Option<Self>> {
        let header = db
            .query_row(
                "SELECT receipt_source, fiscal, discount FROM expenses
             WHERE id=?1 AND receipt_source IS NOT NULL",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let Some((source, fiscal, discount)) = header else {
            return Ok(None);
        };
        let mut statement = db.prepare(
            "SELECT title,quantity,unit_price,subtotal,category_id FROM receipt_items
             WHERE expense_id=?1 ORDER BY line",
        )?;
        let items = statement
            .query_map([id], |r| {
                Ok(Item {
                    title: r.get(0)?,
                    quantity: r.get(1)?,
                    unit_price: r.get(2)?,
                    subtotal: r.get(3)?,
                    category: r.get(4)?,
                    remember: false,
                })
            })?
            .collect::<Result<_>>()?;
        let receipt = Self {
            source,
            fiscal,
            discount,
            items,
            skipped: 0,
        };
        Ok(Some(receipt))
    }

    // Called inside the same transaction as the expense, draft removal and family rules.
    pub fn save(&self, db: &Connection, id: i64, entry: &Entry) -> Result<()> {
        db.execute(
            "UPDATE expenses SET shop_key=?1, receipt_source=?2, fiscal=?3, discount=?4 WHERE id=?5",
            (category::normalize(&entry.title), &self.source, &self.fiscal, self.discount, id)
        )?;
        db.execute("DELETE FROM receipt_items WHERE expense_id=?1", [id])?;
        let mut insert = db.prepare(
            "INSERT INTO receipt_items(expense_id,line,title,quantity,unit_price,subtotal,kopecks,category_id)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8)"
        )?;
        for (index, (item, net)) in self.items.iter().zip(self.amounts()).enumerate() {
            insert.execute((
                id,
                (index + 1) as i64,
                &item.title,
                item.quantity,
                item.unit_price,
                item.subtotal,
                net,
                item.category,
            ))?;
            if item.remember {
                category::remember(db, &item.title, item.category)?;
            }
        }
        Ok(())
    }
}
