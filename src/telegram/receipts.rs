use std::fmt::Write;

use rusqlite::{Connection, Result};
use serde_json::{Value, json};

use super::manual::{Command, number, split};
use crate::{
    category,
    expense::{Change, Draft, Entry},
    receipt::{self, Duplicate, Receipt},
    report::money,
};

const EXAMPLE: &str = "Отправьте фото чека, PDF с текстовым слоем или сообщение по образцу\n\n/receipt\n03.12.2026\nМагазин: У дома\nМолоко 89,90\nХлеб 54,50\nСредство для посуды 179\nИтого 323,40\n\nПосмотреть запись — /receipt #12.";
pub const PAGE: usize = 5;

pub fn command(text: &str) -> Command<'_> {
    if text.is_empty() {
        return Command::Invalid(EXAMPLE);
    }
    if text.starts_with('#') && !text.contains('\n') {
        let (id, page) = split(text);
        let page = if page.is_empty() {
            Some(1)
        } else {
            page.parse::<usize>().ok().filter(|n| *n > 0)
        };
        return match (number(id), page) {
            (Some(id), Some(page)) => Command::ShowReceipt(id, page - 1),
            _ => Command::Invalid(EXAMPLE),
        };
    }
    parse(text, "текст", None)
}

pub fn parse(text: &str, source: &str, date: Option<String>) -> Command<'static> {
    match receipt::parse(text, source, date) {
        Ok((entry, receipt)) => Command::Change(Change::Receipt(entry, receipt)),
        Err(reason) => Command::Invalid(reason),
    }
}

pub fn existing(id: i64) -> String {
    format!("Чек с теми же фискальными реквизитами уже учтён. Посмотреть — /receipt #{id}.")
}

fn details(
    db: &Connection,
    entry: &Entry,
    receipt: &Receipt,
    page: usize,
    cmd: &str,
) -> Result<String> {
    let mut text = format!("{entry} · {}\n", receipt.source);
    let pages = receipt.items.len().div_ceil(PAGE).max(1);
    let page = page.min(pages - 1);
    let difference = receipt.difference(entry);
    for (i, (item, net)) in receipt
        .items
        .iter()
        .zip(receipt.amounts())
        .enumerate()
        .skip(page * PAGE)
        .take(PAGE)
    {
        let label = category::label(db, item.category)?;
        let _ = write!(text, "\n{}. {} · {}\n", i + 1, item.title, label);
        if item.quantity != 1000 || item.unit_price != item.subtotal {
            let quantity = format!("{},{:03}", item.quantity / 1000, item.quantity % 1000);
            let _ = write!(
                text,
                "{} × {} → ",
                quantity.trim_end_matches('0').trim_end_matches(','),
                money(item.unit_price.into())
            );
        }
        let amount = if difference == 0 { net } else { item.subtotal };
        text.push_str(&money(amount.into()));
        if item.remember {
            text.push_str(" · запомнить")
        }
        text.push('\n');
    }
    if pages > 1 {
        let _ = write!(text, "\nСтраница {} из {pages}", page + 1);
        if page > 0 {
            let _ = write!(text, " · назад {cmd} {page}");
        }
        if page + 1 < pages {
            let _ = write!(text, " · далее {cmd} {}", page + 2);
        }
        text.push('\n');
    }
    if receipt.discount > 0 {
        let _ = writeln!(
            text,
            "\nДо общей скидки — {}. Скидка — {}.",
            money(receipt.subtotal()),
            money(receipt.discount.into())
        );
    }
    let _ = write!(text, "\nИтого по чеку — {}", money(entry.kopecks.into()));
    if difference == 0 {
        text.push_str("\nСумма позиций совпадает с итогом.");
    } else {
        let direction = if difference > 0 {
            "больше"
        } else {
            "меньше"
        };
        let _ = write!(
            text,
            "\nСумма позиций с учётом скидки {direction} итога на {}. Исправьте расхождение перед сохранением.",
            money(difference.abs())
        );
    }
    Ok(text)
}

pub fn show(db: &Connection, id: i64, page: usize) -> Result<String> {
    let Some(receipt) = Receipt::load(db, id)? else {
        return Ok("Чек не найден в этом бюджете.".into());
    };
    let entry = db.query_row(
        "SELECT title,spent_on,kopecks,category_id FROM expenses WHERE id=?1",
        [id],
        Entry::read,
    )?;
    Ok(format!(
        "Чек #{id}\n{}",
        details(db, &entry, &receipt, page, &format!("/receipt #{id}"))?
    ))
}

pub fn preview(
    db: &Connection,
    draft: &Draft,
    receipt: &Receipt,
    page: usize,
    busy: bool,
) -> Result<(String, Value)> {
    let mut text = match draft.target {
        Some(id) if draft.deleting => format!("Удалить весь чек #{id}?\n"),
        Some(id) => format!("Исправление чека #{id}\n"),
        None => "Черновик чека\n".into(),
    };
    if busy {
        text.insert_str(
            0,
            "Сначала завершите текущий черновик или отправьте /cancel. Новый ввод не сохранён.\n\n",
        )
    }
    text.push_str(&details(db, &draft.entry, receipt, page, "/draft")?);
    let button = |label: &str, action: &str| json!({"text":label,"callback_data":format!("{action}:{}",draft.token)});
    let mut buttons = Vec::new();
    if draft.deleting {
        buttons.push(button("Удалить", "delete"));
    } else {
        if receipt.source == "фото" {
            text.push_str(
                "\nСверьте с фото дату, товары и суммы. При распознавании возможны ошибки.",
            );
        }
        if receipt.skipped > 0 {
            let _ = write!(
                text,
                "\nПри разборе пропущено строк — {}. Проверьте состав.",
                receipt.skipped
            );
        }
        if receipt.fiscal.is_none() {
            text.push_str("\nНет полных фискальных реквизитов. Проверьте, не учтён ли чек ранее.")
        }
        if receipt.difference(&draft.entry) == 0 {
            match receipt.duplicate(db, &draft.entry, draft.target)? {
                Some(Duplicate::Exact(id)) => {
                    let _ = write!(text, "\n{}", existing(id));
                }
                Some(Duplicate::Possible(id)) => {
                    let _ = write!(
                        text,
                        "\nСовпадают магазин, дата и сумма с /receipt #{id}. Подтвердите, только если это другая покупка."
                    );
                    buttons.push(button("Это другая покупка", &format!("also{id}")));
                }
                None => buttons.push(button("Сохранить", "save")),
            }
        }
        text.push_str("\n\nИсправить товар — /item 2 Хлеб 54,50. Категория — /item 2 #1. Справка — /item. Дата, магазин и итог — /edit 2026-12-03 Магазин 323,40.");
    }
    buttons.push(button("Отменить", "cancel"));
    Ok((text, json!({"inline_keyboard":[buttons]})))
}
