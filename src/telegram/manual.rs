use std::fmt::Write;

use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{Value, json};

use super::{BotInfo, Failure, Message, Reply, User, catalog, summary};
use crate::{
    category,
    db::Store,
    expense::{self, Change, Decision, Draft, Entry, Outcome, ResultState, Source},
    report::Period,
};

const EXAMPLE: &str = "Укажите название и сумму в рублях, например «Такси 350» или «Кофе 149,90». Дату можно указать в начале, например «2026-12-03 Такси 350».";
const EMPTY: &str = "У вас нет черновика в этом чате.";
const STALE: &str = "Эта кнопка устарела или черновик принадлежит другому участнику.";

pub(super) enum Command<'a> {
    Help,
    History(u32),
    Catalog { rules: bool, page: u32 },
    Manage(category::Action<'a>),
    PeriodMenu(jiff::civil::Date),
    Report(Period),
    Draft,
    Change(Change<'a>),
    Invalid(&'static str),
}

pub(super) fn split(text: &str) -> (&str, &str) {
    text.split_once(char::is_whitespace)
        .map_or((text, ""), |(name, rest)| (name, rest.trim_start()))
}

pub(super) fn number(text: &str) -> Option<i64> {
    let digits = text.strip_prefix('#').unwrap_or(text);
    digits
        .bytes()
        .all(|c| c.is_ascii_digit())
        .then(|| digits.parse().ok())
        .flatten()
        .filter(|n| *n > 0)
}

pub(super) fn parse<'a>(
    msg: &'a Message,
    bot: &BotInfo,
    private: bool,
    today: jiff::civil::Date,
) -> Option<Command<'a>> {
    let text = msg.text.as_deref()?.trim();
    let (first, args) = split(text);
    let add = |value| {
        Entry::parse(value, &today.to_string()).map_or(Command::Invalid(EXAMPLE), |entry| {
            Command::Change(Change::Add(entry))
        })
    };
    if !first.starts_with('/') {
        let reply_to_bot = msg
            .reply_to_message
            .as_ref()
            .and_then(|m| m.from.as_ref())
            .is_some_and(|sender| sender.id == bot.id && sender.is_bot);
        return (private || reply_to_bot).then(|| add(text));
    }
    let name = match first.split_once('@') {
        Some((name, target)) if target.eq_ignore_ascii_case(&bot.username) => name,
        Some(_) => return None,
        None => first,
    };
    Some(match name {
        "/start" | "/help" => Command::Help,
        "/add" => add(args),
        "/categories" | "/rules" => catalog::parse(name == "/rules", args),
        "/report" if args.is_empty() => Command::PeriodMenu(today),
        "/report" => {
            let (start, end) = split(args);
            Period::parse(start, end).map_or(Command::Invalid(summary::RANGE_HELP), Command::Report)
        }
        "/draft" if args.is_empty() => Command::Draft,
        "/cancel" if args.is_empty() => Command::Change(Change::Cancel),
        "/history" if args.is_empty() => Command::History(1),
        "/history" => args.parse::<u32>().ok().filter(|p| *p > 0).map_or(
            Command::Invalid("Для выбора страницы отправьте /history 2."),
            Command::History,
        ),
        "/edit" if args.starts_with('#') => {
            let (id, value) = split(args);
            number(id).map_or(
                Command::Invalid("Пример исправления — /edit #12 Такси 400."),
                |id| Command::Change(Change::Edit(id, value)),
            )
        }
        "/edit" if !args.is_empty() => Command::Change(Change::EditDraft(args)),
        "/edit" => Command::Invalid(
            "Для черновика отправьте /edit Такси 400. Для записи из истории — /edit #12 Такси 400.",
        ),
        "/delete" => number(args).map_or(
            Command::Invalid("Укажите номер из истории, например /delete 12."),
            |id| Command::Change(Change::Delete(id)),
        ),
        _ => return None,
    })
}

fn preview(db: &Connection, reply: &mut Reply, draft: &Draft, busy: bool) -> rusqlite::Result<()> {
    let (text, keyboard) = catalog::preview(db, draft, busy)?;
    reply.text = text;
    reply.markup = Some(keyboard);
    Ok(())
}

pub(super) fn render(
    db: &mut Connection,
    command: Command<'_>,
    source: Source,
    reply: &mut Reply,
) -> rusqlite::Result<()> {
    match command {
        Command::Catalog { rules, page } => reply.text = catalog::catalog(db, rules, page)?,
        Command::Manage(action) => reply.text = catalog::manage(db, source, action)?,
        Command::PeriodMenu(date) => summary::menu(reply, date),
        Command::Report(period) => {
            let (text, markup) = summary::show(db, period, false, 0)?;
            reply.text = text;
            reply.markup = Some(markup);
        }
        Command::History(page) => {
            let entries = expense::history(db, page)?;
            if entries.is_empty() {
                reply.text = if page == 1 {
                    "Подтверждённых расходов пока нет."
                } else {
                    "На этой странице нет расходов."
                }
                .into();
                return Ok(());
            }
            reply.text = format!("История расходов · стр. {page}\n");
            for (id, entry, label) in entries.iter().take(expense::PAGE_SIZE as usize) {
                let _ = writeln!(reply.text, "\n#{id} · {entry} · {label}");
            }
            if entries.len() > expense::PAGE_SIZE as usize {
                let _ = writeln!(reply.text, "\nДалее — /history {}", u64::from(page) + 1);
            }
            reply.text.push_str("\nСвои записи можно изменить через /edit #12 Такси 400 или удалить через /delete 12. Замените 12 на номер записи.");
        }
        Command::Draft => match expense::draft(db, source.author)? {
            Some(draft) => preview(db, reply, &draft, false)?,
            None => reply.text = EMPTY.into(),
        },
        Command::Change(change) => match expense::change(db, source, change)? {
            Outcome::Pending(draft) => preview(db, reply, &draft, false)?,
            Outcome::Busy(draft) => preview(db, reply, &draft, true)?,
            Outcome::Invalid => reply.text = EXAMPLE.into(),
            Outcome::Unavailable => {
                reply.text = "Запись не найдена или принадлежит другому участнику.".into()
            }
            Outcome::NoDraft => reply.text = EMPTY.into(),
            Outcome::Cancelled => reply.text = "Черновик отменён. История не изменилась.".into(),
            Outcome::Duplicate => {
                reply.text = "Это сообщение уже обработано. Проверьте /draft или /history.".into()
            }
        },
        Command::Invalid(reason) => reply.text = reason.into(),
        Command::Help => {}
    }
    Ok(())
}

#[derive(Deserialize)]
pub(super) struct Callback {
    pub id: String,
    from: User,
    message: Option<Message>,
    data: Option<String>,
}

pub(super) enum Response {
    Notice(&'static str),
    Edit(Value),
}

pub(super) fn callback(
    store: &mut Store,
    bot: &BotInfo,
    query: &Callback,
    member: impl FnOnce(i64, i64) -> Result<bool, Failure>,
) -> Result<Response, Failure> {
    let stale = Response::Notice(STALE);
    let Some(msg) = &query.message else {
        return Ok(stale);
    };
    let Some(message_id) = msg.message_id.filter(|id| *id > 0) else {
        return Ok(stale);
    };
    let Some(data) = query.data.as_deref() else {
        return Ok(stale);
    };
    let Some((action, token)) = data.split_once(':') else {
        return Ok(stale);
    };
    let author = query.from.id;
    let chat = &msg.chat;
    if author <= 0
        || query.from.is_bot
        || !msg
            .from
            .as_ref()
            .is_some_and(|from| from.id == bot.id && from.is_bot)
        || !msg.reply_markup.as_ref().is_some_and(|markup| {
            markup
                .inline_keyboard
                .iter()
                .flatten()
                .any(|button| button.callback_data.as_deref() == Some(data))
        })
    {
        return Ok(stale);
    }
    if chat.is_group() {
        if !member(chat.id, author)? {
            return Ok(stale);
        }
    } else if chat.kind != "private" || chat.id != author {
        return Ok(stale);
    }
    let Some(mut db) = store.budget(chat.id).map_err(|_| Failure::Storage)? else {
        return Ok(stale);
    };
    let screen = |(text, markup): (String, Value)| {
        Response::Edit(json!({
            "chat_id":chat.id, "message_id":message_id,"text":text,"reply_markup":markup
        }))
    };
    if action == "report" {
        if token == "custom" {
            return Ok(Response::Notice(summary::RANGE_HELP));
        }
        let Some((period, detailed, page)) = summary::parse(token) else {
            return Ok(stale);
        };
        return summary::show(&db, period, detailed, page)
            .map(screen)
            .map_err(|_| Failure::Storage);
    }
    if token.len() != 32 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(stale);
    }
    if action.starts_with("choose") || action == "back" {
        return Ok(catalog::draft_screen(&db, author, token, action)
            .map_err(|_| Failure::Storage)?
            .map_or(stale, screen));
    }
    let decision = match action {
        "save" => Decision::Save,
        "delete" => Decision::Delete,
        "cancel" => Decision::Cancel,
        "edit" => Decision::Hint,
        "remember" => Decision::Remember,
        _ => {
            let Some(id) = action
                .strip_prefix("pick")
                .and_then(|id| id.parse::<i64>().ok())
                .filter(|id| *id >= 0)
            else {
                return Ok(stale);
            };
            Decision::Pick((id != 0).then_some(id))
        }
    };
    let text = match expense::decide(&mut db, author, token, decision)
        .map_err(|_| Failure::Storage)?
    {
        ResultState::Updated(draft) => {
            return catalog::preview(&db, &draft, false)
                .map(screen)
                .map_err(|_| Failure::Storage);
        }
        ResultState::Hint => {
            return Ok(Response::Notice(
                "Отправьте /edit Такси 400 с новым названием и суммой. Дату можно указать перед названием.",
            ));
        }
        ResultState::Stale => return Ok(stale),
        ResultState::Cancelled => "Черновик отменён. История не изменилась.".into(),
        ResultState::Saved(id, entry) => {
            let label = category::label(&db, entry.category).map_err(|_| Failure::Storage)?;
            format!("Расход #{id} сохранён\n{entry}\n{label}")
        }
        ResultState::Deleted(id) => format!("Расход #{id} удалён."),
    };
    Ok(Response::Edit(
        json!({"chat_id":chat.id,"message_id":message_id,"text":text,"reply_markup":{"inline_keyboard":[]}}),
    ))
}

#[derive(Deserialize)]
pub(super) struct Keyboard {
    inline_keyboard: Vec<Vec<Button>>,
}

#[derive(Deserialize)]
struct Button {
    callback_data: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct RepliedMessage {
    pub from: Option<User>,
}
