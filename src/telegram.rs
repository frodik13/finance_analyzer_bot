mod catalog;
mod manual;
mod media;
mod photo;
mod receipts;
mod summary;

use std::{thread, time::Duration};

use jiff::{Timestamp, tz::TimeZone};
use serde::{Deserialize, de::IgnoredAny};
use serde_json::{Value, json};
use ureq::Agent;

use crate::{
    config::{Config, Token},
    db::Store,
};

#[derive(Deserialize)]
struct Update {
    update_id: u64,
    message: Option<Message>,
    callback_query: Option<manual::Callback>,
    my_chat_member: Option<MembershipChange>,
}

#[derive(Deserialize)]
struct Message {
    message_id: Option<i64>,
    date: Option<i64>,
    reply_to_message: Option<manual::RepliedMessage>,
    reply_markup: Option<manual::Keyboard>,
    chat: Chat,
    from: Option<User>,
    sender_chat: Option<IgnoredAny>,
    text: Option<String>,
    caption: Option<String>,
    document: Option<media::Document>,
    #[serde(default)]
    photo: Vec<media::PhotoSize>,
    migrate_to_chat_id: Option<i64>,
    migrate_from_chat_id: Option<i64>,
    message_thread_id: Option<i64>,
    #[serde(default)]
    is_topic_message: bool,
}

#[derive(Deserialize)]
struct Chat {
    id: i64,
    #[serde(rename = "type")]
    kind: String,
}

impl Chat {
    fn is_group(&self) -> bool {
        self.id < 0 && matches!(self.kind.as_str(), "group" | "supergroup")
    }
}

#[derive(Deserialize)]
struct User {
    id: i64,
    is_bot: bool,
}

#[derive(Deserialize)]
struct BotInfo {
    id: i64,
    username: String,
}

#[derive(Deserialize)]
struct MembershipChange {
    chat: Chat,
    old_chat_member: Member,
    new_chat_member: Member,
}

#[derive(Deserialize)]
struct Member {
    user: User,
    status: String,
    #[serde(default)]
    is_member: bool,
}

impl Member {
    fn present(&self) -> bool {
        match self.status.as_str() {
            "creator" | "administrator" | "member" => true,
            "restricted" => self.is_member,
            _ => false,
        }
    }
}

struct Reply {
    chat_id: i64,
    thread_id: Option<i64>,
    text: String,
    markup: Option<Value>,
}

#[derive(Deserialize)]
struct Response<T> {
    ok: bool,
    result: Option<T>,
    error_code: Option<u16>,
    parameters: Option<Parameters>,
}

#[derive(Deserialize)]
struct Parameters {
    retry_after: Option<u64>,
}

#[derive(Debug, PartialEq)]
enum Failure {
    Token,
    Conflict,
    Wait(u64),
    Temporary,
    Storage,
}

fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> Result<T, Failure> {
    let response: Response<T> = serde_json::from_slice(bytes).map_err(|_| Failure::Temporary)?;
    if response.ok {
        return response.result.ok_or(Failure::Temporary);
    }
    Err(match response.error_code {
        Some(401 | 404) => Failure::Token,
        Some(409) => Failure::Conflict,
        Some(429) => Failure::Wait(
            response
                .parameters
                .and_then(|p| p.retry_after)
                .unwrap_or(5)
                .max(1),
        ),
        _ => Failure::Temporary,
    })
}

struct Telegram {
    client: Agent,
    token: Token,
}

impl Telegram {
    fn new(token: Token) -> Self {
        let client = Agent::config_builder()
            .https_only(true)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_global(Some(Duration::from_secs(45)))
            .build()
            .into();
        Self { client, token }
    }

    fn call<T: serde::de::DeserializeOwned>(
        &self,
        method: &'static str,
        body: Value,
    ) -> Result<T, Failure> {
        // Transport errors may contain the request URL, including the bot token.
        let url = format!(
            "https://api.telegram.org/bot{}/{method}",
            self.token.expose()
        );
        let mut response = self
            .client
            .post(url)
            .header("Content-Type", "application/json")
            .send(body.to_string().as_bytes())
            .map_err(|_| Failure::Temporary)?;
        if response.status().is_redirection() {
            return Err(Failure::Temporary);
        }
        let bytes = response
            .body_mut()
            .with_config()
            .limit(2 * 1024 * 1024)
            .read_to_vec()
            .map_err(|_| Failure::Temporary)?;
        decode(&bytes)
    }

    fn updates(&self, offset: u64, timeout: u8) -> Result<Vec<Update>, Failure> {
        self.call(
            "getUpdates",
            json!({
                "offset": offset, "timeout": timeout, "limit": 10, "allowed_updates": ["message", "my_chat_member", "callback_query"]
            }),
        )
    }

    fn member(&self, chat: i64, user: i64) -> Result<bool, Failure> {
        let member: Member = self.call("getChatMember", json!({"chat_id":chat, "user_id":user}))?;
        Ok(member.present() && member.user.id == user && !member.user.is_bot)
    }

    fn send(&self, reply: Reply) -> Result<(), Failure> {
        let mut body = json!({"chat_id": reply.chat_id, "text": reply.text});
        if let Some(thread) = reply.thread_id {
            body["message_thread_id"] = json!(thread);
        }
        if let Some(markup) = reply.markup {
            body["reply_markup"] = markup;
        }
        body["link_preview_options"] = json!({"is_disabled":true});
        self.call::<IgnoredAny>("sendMessage", body)?;
        Ok(())
    }
    fn callback(
        &self,
        store: &mut Store,
        bot: &BotInfo,
        query: &manual::Callback,
    ) -> Result<(), Failure> {
        let response = manual::callback(store, bot, query, |chat, user| self.member(chat, user));
        let notice = match &response {
            Ok(manual::Response::Notice(text)) => Some(*text),
            Ok(manual::Response::Edit(_)) => None,
            Err(_) => Some("Не удалось выполнить действие. Проверьте /draft и /history."),
        };
        let mut answer = json!({"callback_query_id": query.id});
        if let Some(text) = notice {
            answer["text"] = json!(text);
            answer["show_alert"] = json!(true);
        }
        let ack = self.call::<IgnoredAny>("answerCallbackQuery", answer);
        if let manual::Response::Edit(mut body) = response? {
            body["link_preview_options"] = json!({"is_disabled":true});
            self.call::<IgnoredAny>("editMessageText", body)?;
        }
        ack.map(|_| ())
    }
}

fn handle(
    store: &mut Store,
    zone: &TimeZone,
    bot: &BotInfo,
    update: &Update,
    is_member: impl FnOnce(i64, i64) -> Result<bool, Failure>,
    download: impl FnOnce(&str) -> Result<Vec<u8>, &'static str>,
    photos: &mut photo::Queue,
) -> Result<Option<Reply>, Failure> {
    if let Some(change) = &update.my_chat_member {
        let chat = &change.chat;
        let member = &change.new_chat_member;
        if !chat.is_group() || member.user.id != bot.id || !member.user.is_bot {
            return Ok(None);
        }
        store
            .set_active(chat.id, member.present())
            .map_err(|_| Failure::Storage)?;
        if !member.present() {
            photos.cancel_chat(chat.id);
        }
        if !member.present() || change.old_chat_member.present() {
            return Ok(None);
        }
        return Ok(Some(Reply {
            chat_id: chat.id,
            thread_id: None,
            markup: None,
            text: format!(
                "В этой группе общий бюджет для всех участников. В личном чате у каждого отдельный бюджет. Для начала отправьте /start@{}.",
                bot.username
            ),
        }));
    }
    let Some(msg) = &update.message else {
        return Ok(None);
    };
    let chat = &msg.chat;
    // Only Telegram service fields can change the binding, never message text.
    if chat.is_group() {
        let migration = match (
            chat.kind.as_str(),
            msg.migrate_to_chat_id,
            msg.migrate_from_chat_id,
        ) {
            ("group", Some(new), None) if new < 0 => Some((chat.id, new)),
            ("supergroup", None, Some(old)) if old < 0 => Some((old, chat.id)),
            _ => None,
        };
        if let Some((old, new)) = migration {
            store.migrate_chat(old, new).map_err(|_| Failure::Storage)?;
            photos.cancel_chat(old);
            return Ok(None);
        }
    }
    let Some(user) = &msg.from else {
        return Ok(None);
    };
    if user.is_bot || user.id <= 0 || msg.sender_chat.is_some() {
        return Ok(None);
    }
    let private = chat.kind == "private" && chat.id == user.id;
    if !private && !chat.is_group() {
        return Ok(None);
    }
    let mut reply = Reply {
        chat_id: chat.id,
        thread_id: if msg.is_topic_message {
            msg.message_thread_id
        } else {
            None
        },
        text: String::new(),
        markup: None,
    };
    let sent = msg
        .date
        .and_then(|seconds| Timestamp::new(seconds, 0).ok())
        .unwrap_or_else(Timestamp::now);
    let date = zone.to_datetime(sent).date();
    let Some(mut command) = manual::parse(msg, bot, private, date) else {
        return Ok(None);
    };
    if !private && !is_member(chat.id, user.id)? {
        return Ok(None);
    }
    if let manual::Command::Invalid(reason) = command {
        reply.text = reason.into();
        return Ok(Some(reply));
    }
    let Some(mut db) = store.budget(chat.id).map_err(|_| Failure::Storage)? else {
        return Ok(None);
    };
    if matches!(command, manual::Command::Help) {
        let title = if private {
            "Личный бюджет"
        } else {
            "Общий бюджет группы"
        };
        let example = if private {
            "Такси 350".to_owned()
        } else {
            format!("/add@{} Такси 350", bot.username)
        };
        reply.text = format!(
            "{title} · {date}\n\nДобавить расход — {example}\nПроверьте сумму и категорию. Чтобы применять выбор в будущем, нажмите «Запомнить», затем «Сохранить».\n\n/receipt — добавить чек текстом, фото или PDF\n/item — исправить товар в чеке\n/draft — показать черновик\n/edit Такси 400 — исправить черновик\n/cancel — отменить\n/history — история расходов\n/categories — категории бюджета\n/rules — сохранённые правила\n/report — отчёт за период\n/edit #12 Такси 400 — исправить запись\n/delete 12 — удалить запись"
        );
    } else {
        let Some(message) = msg.message_id.filter(|id| *id > 0) else {
            return Ok(None);
        };
        let source = crate::expense::Source {
            chat: chat.id,
            message,
            author: user.id,
        };
        if photos.pending(&source) {
            match command {
                manual::Command::Change(crate::expense::Change::Cancel) => {
                    photos.cancel(&source);
                    reply.text = "Распознавание фото отменено.".into();
                    return Ok(Some(reply));
                }
                manual::Command::Attachment(..)
                | manual::Command::Draft(_)
                | manual::Command::Change(_) => {
                    reply.text = photo::PENDING.into();
                    return Ok(Some(reply));
                }
                _ => {}
            }
        }
        if let manual::Command::Attachment(document, kind, day) = command {
            let handled: bool = db
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM handled_messages
                     WHERE chat_id = ?1 AND message_id = ?2)",
                    (chat.id, message),
                    |row| row.get(0),
                )
                .map_err(|_| Failure::Storage)?;
            if handled {
                return Ok(None);
            }
            command = if crate::expense::draft(&db, user.id)
                .map_err(|_| Failure::Storage)?
                .is_some()
            {
                manual::Command::Invalid(
                    "Сначала завершите /draft или отправьте /cancel. Файл не загружен.",
                )
            } else if kind == media::Kind::Photo {
                reply.text = photos
                    .submit(source, reply.thread_id, &document.file_id, day)
                    .into();
                return Ok(Some(reply));
            } else {
                match download(&document.file_id).and_then(|bytes| media::extract(&bytes, kind)) {
                    Ok(text) => receipts::parse(&text, "PDF", day),
                    Err(reason) => manual::Command::Invalid(reason),
                }
            };
        }
        manual::render(&mut db, command, source, &mut reply).map_err(|_| Failure::Storage)?;
    }
    Ok(Some(reply))
}

fn retry<T>(mut request: impl FnMut() -> Result<T, Failure>) -> Result<T, &'static str> {
    let mut delay = 1;
    loop {
        match request() {
            Ok(value) => return Ok(value),
            Err(Failure::Token) => return Err("Telegram отклонил токен бота."),
            Err(Failure::Conflict) => {
                return Err("Проверьте webhook и другие запущенные экземпляры бота.");
            }
            Err(Failure::Wait(seconds)) => thread::sleep(Duration::from_secs(seconds)),
            Err(_) => {
                eprintln!("Не удалось получить ответ Telegram. Повтор через {delay} с.");
                thread::sleep(Duration::from_secs(delay));
                delay = (delay * 2).min(60);
            }
        }
    }
}

pub fn poll(config: Config, store: &mut Store) -> Result<(), &'static str> {
    let telegram = Telegram::new(config.token);
    let bot: BotInfo = retry(|| telegram.call("getMe", json!({})))?;
    thread::scope(|scope| {
        let (photos, worker) = photo::channel();
        thread::Builder::new()
            .name("receipt-ocr".into())
            .spawn_scoped(scope, || worker.run(|id| telegram.download(id)))
            .map_err(|_| "Не удалось запустить обработчик фото.")?;
        poll_updates(&telegram, store, &bot, &config.zone, photos)
    })
}

fn poll_updates(
    telegram: &Telegram,
    store: &mut Store,
    bot: &BotInfo,
    zone: &TimeZone,
    mut photos: photo::Queue,
) -> Result<(), &'static str> {
    let mut offset = 0;
    loop {
        loop {
            let result = match photos.ready(store, |chat, user| telegram.member(chat, user)) {
                Ok(Some(reply)) => telegram.send(reply),
                Ok(None) => break,
                Err(error) => Err(error),
            };
            match result {
                Ok(()) => {}
                Err(Failure::Wait(seconds)) => thread::sleep(Duration::from_secs(seconds)),
                Err(Failure::Token) => return Err("Telegram отклонил токен бота."),
                Err(_) => {
                    eprintln!("Не удалось обработать фото или отправить ответ. Проверьте /draft.")
                }
            }
        }
        let updates = retry(|| telegram.updates(offset, photos.timeout()))?;
        for update in updates {
            let result = if let Some(query) = &update.callback_query {
                telegram.callback(store, bot, query)
            } else {
                handle(
                    store,
                    zone,
                    bot,
                    &update,
                    |chat, user| telegram.member(chat, user),
                    |id| telegram.download(id),
                    &mut photos,
                )
                .and_then(|reply| reply.map_or(Ok(()), |reply| telegram.send(reply)))
            };
            match result {
                Ok(()) => {}
                Err(Failure::Wait(seconds)) => {
                    thread::sleep(Duration::from_secs(seconds));
                    break;
                }
                Err(Failure::Token) => return Err("Telegram отклонил токен бота."),
                Err(Failure::Storage) => eprintln!("Ошибка базы бюджета. Обновление пропущено."),
                Err(_) => eprintln!("Не удалось проверить доступ или отправить ответ Telegram."),
            }
            offset = update
                .update_id
                .checked_add(1)
                .ok_or("Некорректный номер обновления.")?;
        }
    }
}

#[cfg(test)]
mod tests {
    mod analytics;
    mod checks;
    mod photos;
    use super::*;
    use crate::db::tests::TestDir;

    fn handle(
        store: &mut Store,
        zone: &TimeZone,
        bot: &BotInfo,
        update: &Update,
        is_member: impl FnOnce(i64, i64) -> Result<bool, Failure>,
        download: impl FnOnce(&str) -> Result<Vec<u8>, &'static str>,
    ) -> Result<Option<Reply>, Failure> {
        super::handle(
            store,
            zone,
            bot,
            update,
            is_member,
            download,
            &mut photo::channel().0,
        )
    }

    fn no_download(_: &str) -> Result<Vec<u8>, &'static str> {
        panic!("unexpected download")
    }

    fn bot() -> BotInfo {
        BotInfo {
            id: 100,
            username: "BudgetBot".into(),
        }
    }

    fn incoming(chat: i64, kind: &str, user: i64, text: &str) -> Value {
        json!({
            "update_id": 42,
            "message": {
                "chat": {"type": kind, "id": chat},
                "from": {"id": user, "is_bot": false},
                "text": text
            }
        })
    }

    fn reply(store: &mut Store, update: &Value) -> Option<Reply> {
        let update = Update::deserialize(update).unwrap();
        handle(
            store,
            &TimeZone::UTC,
            &bot(),
            &update,
            |_, _| Ok(true),
            no_download,
        )
        .unwrap()
    }

    fn change(old: &str, new: &str) -> Value {
        let user = json!({"id":100, "is_bot":true});
        json!({
            "update_id": 17,
            "my_chat_member":{
                "chat":{"id":-5, "type":"group"},
                "old_chat_member":{"status":old, "user":user},
                "new_chat_member":{"status":new, "user":user}
            }
        })
    }

    #[test]
    fn every_group_member_uses_the_same_budget_and_replies_stay_in_the_topic() {
        let root = TestDir::new();
        let mut store = Store::open(&root.0).unwrap();
        for user in [1, 2] {
            let mut update = incoming(-1, "supergroup", user, "/start@budgetbot");
            update["message"]["message_thread_id"] = json!(17);
            update["message"]["is_topic_message"] = json!(true);
            let update = Update::deserialize(update).unwrap();
            let response = handle(
                &mut store,
                &TimeZone::UTC,
                &bot(),
                &update,
                |c, u| {
                    assert_eq!((c, u), (-1, user));
                    Ok(true)
                },
                no_download,
            )
            .unwrap()
            .unwrap();
            assert_eq!(response.chat_id, -1);
            assert_eq!(response.thread_id, Some(17));
            assert!(response.text.contains("Общий бюджет"));
        }
        assert_eq!(root.files(), 1);
        let private = reply(&mut store, &incoming(1, "private", 1, "/help")).unwrap();
        assert_eq!(private.chat_id, 1);
        assert!(private.text.contains("Личный бюджет"));
        reply(&mut store, &incoming(2, "private", 2, "/start")).unwrap();
        reply(&mut store, &incoming(-2, "group", 1, "/start")).unwrap();
        assert_eq!(root.files(), 4);
    }

    #[test]
    fn no_budget_for_non_members_unsupported_chats_or_unrelated_messages() {
        let root = TestDir::new();
        let mut store = Store::open(&root.0).unwrap();
        for update in [
            incoming(1, "private", 2, "/help"),
            incoming(-1, "channel", 1, "/start"),
            incoming(1, "group", 1, "/start"),
            incoming(-1, "group", 1, "/start@otherBot"),
            incoming(-1, "supergroup", 1, "привет"),
            incoming(-1, "group", 1, "/help; DROP TABLE budgets"),
        ] {
            assert!(reply(&mut store, &update).is_none());
        }
        let mut update = incoming(-1, "group", 1, "/start");
        let command = Update::deserialize(&update).unwrap();
        for verdict in [Ok(false), Err(Failure::Temporary)] {
            let result = handle(
                &mut store,
                &TimeZone::UTC,
                &bot(),
                &command,
                |_, _| verdict,
                no_download,
            );
            assert!(matches!(result, Ok(None) | Err(Failure::Temporary)));
        }
        update["message"]["sender_chat"] = json!({"id":-1});
        assert!(reply(&mut store, &update).is_none());
        update["message"]["sender_chat"] = Value::Null;
        update["message"]["from"]["is_bot"] = json!(true);
        assert!(reply(&mut store, &update).is_none());
        update["message"]["from"] = Value::Null;
        assert!(reply(&mut store, &update).is_none());
        let text = "'); DROP TABLE budgets; -- <b>текст</b>";
        let response = reply(&mut store, &incoming(1, "private", 1, text)).unwrap();
        assert!(!response.text.contains(text));
        assert_eq!(root.files(), 0);
    }

    fn send(store: &mut Store, chat: i64, author: i64, id: i64, text: &str) -> Reply {
        let kind = if chat < 0 { "group" } else { "private" };
        let mut value = incoming(chat, kind, author, text);
        value["message"]["message_id"] = json!(id);
        value["message"]["date"] = json!(1796083200);
        reply(store, &value).unwrap()
    }

    fn click(
        store: &mut Store,
        preview: &Reply,
        user: i64,
        index: usize,
        member: bool,
    ) -> manual::Response {
        click_at(store, preview, user, 0, index, member)
    }

    fn click_at(
        store: &mut Store,
        preview: &Reply,
        user: i64,
        row: usize,
        index: usize,
        member: bool,
    ) -> manual::Response {
        let markup = preview.markup.as_ref().unwrap();
        let data = &markup["inline_keyboard"][row][index]["callback_data"];
        assert!(data.as_str().unwrap().len() <= 64);
        let update = Update::deserialize(json!({
            "update_id":123,"callback_query":{
                "id":"query","from":{"id":user,"is_bot":false},"data":data,
                "message":{"message_id":50, "from":{"id":100,"is_bot":true},
                  "chat":{"id":preview.chat_id,"type":if preview.chat_id<0 {"group"} else {"private"}},
                  "reply_markup":markup}
            }
        })).unwrap();
        manual::callback(
            store,
            &bot(),
            &update.callback_query.unwrap(),
            |chat, id| {
                assert_eq!((chat, id), (preview.chat_id, user));
                Ok(member)
            },
        )
        .unwrap()
    }

    #[test]
    fn group_expense_requires_the_current_member_and_original_author() {
        let root = TestDir::new();
        let mut store = Store::open(&root.0).unwrap();
        assert!(reply(&mut store, &incoming(-1, "group", 1, "Такси 350")).is_none());
        let preview = send(&mut store, -1, 1, 1, "/add@BudgetBot Такси 350");
        assert!(preview.text.contains("350,00 ₽"));
        assert!(
            !send(&mut store, -1, 2, 2, "/history")
                .text
                .contains("Такси")
        );
        for (user, member) in [(2, true), (1, false)] {
            assert!(matches!(
                click(&mut store, &preview, user, 0, member),
                manual::Response::Notice(_)
            ));
        }
        let second = send(&mut store, -1, 2, 3, "/add Кофе 150");
        assert!(matches!(
            click(&mut store, &preview, 1, 0, true),
            manual::Response::Edit(_)
        ));
        assert!(matches!(
            click(&mut store, &preview, 1, 0, true),
            manual::Response::Notice(_)
        ));
        assert!(matches!(
            click(&mut store, &second, 2, 2, true),
            manual::Response::Edit(_)
        ));
        let history = send(&mut store, -1, 2, 4, "/history").text;
        assert_eq!(history.matches("350,00 ₽").count(), 1);
        assert!(!history.contains("Кофе"));
        assert!(
            send(&mut store, -1, 1, 1, "/add@BudgetBot Такси 350")
                .markup
                .is_none()
        );
        assert!(
            send(&mut store, -1, 2, 5, "/edit #1 Чай 1")
                .markup
                .is_none()
        );
        assert!(send(&mut store, -1, 2, 6, "/delete 1").markup.is_none());
        assert!(
            !send(&mut store, 1, 1, 1, "/history")
                .text
                .contains("350,00 ₽")
        );
        assert!(
            !send(&mut store, -2, 1, 1, "/history")
                .text
                .contains("350,00 ₽")
        );
    }

    #[test]
    fn draft_survives_restart_old_buttons_expire_and_cancel_does_not_change_history() {
        let root = TestDir::new();
        let mut store = Store::open(&root.0).unwrap();
        let old = send(&mut store, 1, 1, 1, "2026-12-03 Такси 350");
        assert!(send(&mut store, 1, 1, 2, "Чай 50").text.contains("350,00"));
        let mut edited = send(&mut store, 1, 1, 3, "/edit Такси 400,50");
        assert!(edited.text.contains("2026-12-03"));
        assert!(matches!(
            click(&mut store, &old, 1, 0, true),
            manual::Response::Notice(_)
        ));
        edited.chat_id = 2;
        assert!(matches!(
            click(&mut store, &edited, 2, 0, true),
            manual::Response::Notice(_)
        ));
        drop(store);
        let mut store = Store::open(&root.0).unwrap();
        let restored = send(&mut store, 1, 1, 4, "/draft");
        assert!(matches!(
            click(&mut store, &restored, 1, 0, true),
            manual::Response::Edit(_)
        ));
        let edit = send(&mut store, 1, 1, 5, "/edit #1 Поездка 450");
        assert!(
            send(&mut store, 1, 1, 6, "/history")
                .text
                .contains("400,50")
        );
        assert!(matches!(
            click(&mut store, &edit, 1, 0, true),
            manual::Response::Edit(_)
        ));
        assert!(
            send(&mut store, 1, 1, 7, "/history")
                .text
                .contains("2026-12-03 · Поездка · 450,00")
        );
        let deletion = send(&mut store, 1, 1, 8, "/delete #1");
        send(&mut store, 1, 1, 9, "/cancel");
        assert!(matches!(
            click(&mut store, &deletion, 1, 0, true),
            manual::Response::Notice(_)
        ));
        assert!(
            send(&mut store, 1, 1, 10, "/history")
                .text
                .contains("Поездка")
        );
        let deletion = send(&mut store, 1, 1, 11, "/delete 1");
        assert!(matches!(
            click(&mut store, &deletion, 1, 0, true),
            manual::Response::Edit(_)
        ));
        assert!(
            !send(&mut store, 1, 1, 12, "/history")
                .text
                .contains("Поездка")
        );
    }

    #[test]
    fn expense_in_reply_to_bot_uses_chat_timezone() {
        let root = TestDir::new();
        let mut store = Store::open(&root.0).unwrap();
        let mut value = incoming(-1, "group", 1, "Чай 40");
        value["message"]["message_id"] = json!(1);
        value["message"]["date"] = json!(
            "2026-12-31T20:01:00Z"
                .parse::<Timestamp>()
                .unwrap()
                .as_second()
        );
        value["message"]["reply_to_message"] = json!({"from":{"id":100,"is_bot":true}});
        let update = Update::deserialize(value).unwrap();
        let zone = TimeZone::get("Europe/Samara").unwrap();
        let reply = handle(
            &mut store,
            &zone,
            &bot(),
            &update,
            |_, _| Ok(true),
            no_download,
        )
        .unwrap()
        .unwrap();
        assert!(reply.text.contains("2027-01-01 · Чай · 40,00"));
    }

    #[test]
    fn membership_status_is_checked() {
        for (status, flag, expected) in [
            ("creator", false, true),
            ("administrator", false, true),
            ("member", false, true),
            ("restricted", true, true),
            ("restricted", false, false),
            ("left", false, false),
            ("kicked", false, false),
            ("unknown", true, false),
        ] {
            let member: Member = serde_json::from_value(json!({
                "user":{"id":1,"is_bot":false},"status":status,"is_member":flag
            }))
            .unwrap();
            assert_eq!(member.present(), expected);
        }
    }

    #[test]
    fn removal_disables_access_and_rejoining_restores_the_original_file() {
        let root = TestDir::new();
        let mut store = Store::open(&root.0).unwrap();
        let command = incoming(-5, "group", 1, "/start");
        assert_eq!(
            reply(&mut store, &change("left", "member"))
                .unwrap()
                .chat_id,
            -5
        );
        reply(&mut store, &command).unwrap();
        let path = store
            .budget(-5)
            .unwrap()
            .unwrap()
            .path()
            .unwrap()
            .to_owned();
        assert!(reply(&mut store, &change("member", "kicked")).is_none());
        drop(store);
        let mut store = Store::open(&root.0).unwrap();
        assert!(reply(&mut store, &command).is_none());
        assert_eq!(root.files(), 1);
        reply(&mut store, &change("kicked", "member")).unwrap();
        reply(&mut store, &command).unwrap();
        assert_eq!(
            store.budget(-5).unwrap().unwrap().path(),
            Some(path.as_str())
        );
        assert_eq!(root.files(), 1);
    }

    #[test]
    fn both_telegram_migration_notifications_preserve_the_same_file() {
        let root = TestDir::new();
        let mut store = Store::open(&root.0).unwrap();
        let original = store
            .budget(-5)
            .unwrap()
            .unwrap()
            .path()
            .unwrap()
            .to_owned();
        for (id, kind, field, value) in [
            (-5, "group", "migrate_to_chat_id", -1005),
            (-1005, "supergroup", "migrate_from_chat_id", -5),
        ] {
            let mut update = incoming(id, kind, 1, "");
            update["message"][field] = json!(value);
            assert!(reply(&mut store, &update).is_none());
        }
        reply(&mut store, &incoming(-1005, "supergroup", 1, "/start")).unwrap();
        assert_eq!(
            store.budget(-1005).unwrap().unwrap().path(),
            Some(original.as_str())
        );
        assert_eq!(root.files(), 1);
    }

    #[test]
    fn telegram_result_and_errors_are_decoded_without_sensitive_fields() {
        let updates = decode::<Vec<Update>>(br#"{"ok":true,"result":[{"update_id":17}]}"#).unwrap();
        assert_eq!(updates[0].update_id, 17);
        assert!(updates[0].message.is_none());
        assert!(
            decode::<serde::de::IgnoredAny>(br#"{"ok":true,"result":{"message_id":12}}"#).is_ok()
        );
        let errors = [
            (401, Failure::Token),
            (409, Failure::Conflict),
            (429, Failure::Wait(17)),
            (500, Failure::Temporary),
        ];
        for (code, expected) in errors {
            let body = json!({"ok":false,"error_code":code,"description":"private","parameters":{"retry_after":17}});
            assert_eq!(decode::<Value>(body.to_string().as_bytes()), Err(expected));
        }
        assert_eq!(decode::<Value>(b"invalid"), Err(Failure::Temporary));
    }
}
