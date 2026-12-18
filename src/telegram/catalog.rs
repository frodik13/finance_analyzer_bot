use std::fmt::Write;

use rusqlite::{Connection, Result, TransactionBehavior};
use serde_json::{Value, json};

use super::manual::{Command, number, split};
use crate::{
    category::{self, Action},
    expense::{self, Draft, Source},
};

const CATEGORIES_HELP: &str = "Создать категорию — /categories add Дом\nСоздать подкатегорию — /categories add #2 Велосипед\nПереименовать — /categories rename #3 Поездки\nНомер берите из списка.";
const RULES_HELP: &str =
    "Удалить правило — /rules remove 1. Новое правило можно запомнить при подтверждении расхода.";
const PAGE: u32 = 8;

pub fn parse<'a>(rules: bool, args: &'a str) -> Command<'a> {
    let (verb, rest) = split(args);
    let list = |page| Command::Catalog { rules, page };
    let help = Command::Invalid(if rules { RULES_HELP } else { CATEGORIES_HELP });
    match (rules, verb) {
        (_, "") => list(1),
        (true, "remove") => number(rest).map_or(help, |id| Command::Manage(Action::RemoveRule(id))),
        (false, "add") if !rest.is_empty() && !rest.starts_with('#') => {
            Command::Manage(Action::Add(None, rest))
        }
        (false, "add" | "rename") => {
            let (id, name) = split(rest);
            let Some(id) = number(id) else { return help };
            Command::Manage(if verb == "add" {
                Action::Add(Some(id), name)
            } else {
                Action::Rename(id, name)
            })
        }
        _ => args
            .parse::<u32>()
            .ok()
            .filter(|p| *p > 0)
            .map_or(help, list),
    }
}

pub fn manage(db: &mut Connection, source: Source, action: Action<'_>) -> Result<String> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if !source.claim(&tx)? {
        return Ok("Это сообщение уже обработано.".into());
    }
    let text = category::manage(&tx, action)?;
    tx.commit()?;
    Ok(text)
}

pub fn catalog(db: &Connection, rules: bool, page: u32) -> Result<String> {
    let offset = (page - 1).saturating_mul(PAGE);
    let (mut text, rows, cmd, help) = if rules {
        (
            "Правила бюджета\n".to_owned(),
            category::rules(db, offset, PAGE + 1)?,
            "/rules",
            RULES_HELP,
        )
    } else {
        (
            "Категории бюджета\n".to_owned(),
            category::list(db, offset, PAGE + 1)?,
            "/categories",
            CATEGORIES_HELP,
        )
    };
    if rows.is_empty() {
        text.push_str("На этой странице пока нет записей.\n");
    }
    for (id, name) in rows.iter().take(PAGE as usize) {
        let _ = writeln!(text, "#{id} · {name}");
    }
    if rows.len() > PAGE as usize {
        let _ = writeln!(text, "\nДалее — {cmd} {}", u64::from(page) + 1);
    }
    let _ = write!(text, "\n{help}");
    Ok(text)
}

pub fn preview(db: &Connection, draft: &Draft, busy: bool) -> Result<(String, Value)> {
    let label = match (draft.target, draft.deleting) {
        (Some(id), true) => format!("Удалить расход #{id}?"),
        (Some(id), false) => format!("Исправление расхода #{id}"),
        _ => "Новый расход".to_owned(),
    };
    let prefix = if busy {
        "Сначала завершите текущий черновик или отправьте /cancel. Новый ввод не сохранён.\n\n"
    } else {
        ""
    };
    let name = category::label(db, draft.entry.category)?;
    let mut text = format!("{prefix}{label}\n{}\n{name}", draft.entry);
    let button = |label: &str, action: &str| json!({"text":label,"callback_data":format!("{action}:{}",draft.token)});
    let cancel = button("Отменить", "cancel");
    let rows = if draft.deleting {
        vec![vec![button("Удалить", "delete"), cancel]]
    } else {
        let remember = if draft.remember {
            text.push_str(
                "\nПосле сохранения бот запомнит этот выбор для такого названия во всём бюджете.",
            );
            "✓ Запомнить"
        } else {
            "Запомнить"
        };
        vec![
            vec![
                button("Сохранить", "save"),
                button("Исправить", "edit"),
                cancel,
            ],
            vec![button("Категория", "choose0"), button(remember, "remember")],
        ]
    };
    Ok((text, json!({"inline_keyboard":rows})))
}

pub fn picker(db: &Connection, draft: &Draft, page: u32) -> Result<(String, Value)> {
    let rows = category::list(db, page.saturating_mul(PAGE), PAGE + 1)?;
    let button = |label: &str, action: &str| json!({"text":label,"callback_data":format!("{action}:{}",draft.token)});
    let mut keyboard = Vec::new();
    for (id, name) in rows.iter().take(PAGE as usize) {
        keyboard.push(vec![button(name, &format!("pick{id}"))]);
    }
    let mut nav = Vec::new();
    if page > 0 {
        nav.push(button("← Назад", &format!("choose{}", page - 1)));
    }
    if rows.len() > PAGE as usize {
        nav.push(button("Далее →", &format!("choose{}", page + 1)));
    }
    if !nav.is_empty() {
        keyboard.push(nav);
    }
    keyboard.push(vec![
        button(category::NONE, "pick0"),
        button("К черновику", "back"),
    ]);
    Ok((
        format!("Выберите категорию\n{}", draft.entry),
        json!({"inline_keyboard":keyboard}),
    ))
}

pub fn draft_screen(
    db: &Connection,
    author: i64,
    token: &str,
    action: &str,
) -> Result<Option<(String, Value)>> {
    let Some(draft) = expense::draft(db, author)?.filter(|d| d.token == token && !d.deleting)
    else {
        return Ok(None);
    };
    if action == "back" {
        return preview(db, &draft, false).map(Some);
    }
    let Some(page) = action
        .strip_prefix("choose")
        .and_then(|n| n.parse::<u32>().ok())
    else {
        return Ok(None);
    };
    picker(db, &draft, page).map(Some)
}
