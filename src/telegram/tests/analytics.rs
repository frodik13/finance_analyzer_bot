use super::*;

pub(super) fn press(store: &mut Store, preview: &Reply, user: i64, label: &str) -> Reply {
    let rows = preview.markup.as_ref().unwrap()["inline_keyboard"]
        .as_array()
        .unwrap();
    for (row, buttons) in rows.iter().enumerate() {
        for (index, button) in buttons.as_array().unwrap().iter().enumerate() {
            if button["text"] != label {
                continue;
            }
            let manual::Response::Edit(mut body) = click_at(store, preview, user, row, index, true)
            else {
                panic!("unexpected notice for {label}");
            };
            assert_eq!(body["chat_id"], preview.chat_id);
            return Reply {
                chat_id: preview.chat_id,
                thread_id: None,
                text: body["text"].as_str().unwrap().into(),
                markup: Some(body["reply_markup"].take()),
            };
        }
    }
    panic!("no button {label}");
}

#[test]
fn report_matches_readme_for_both_members_and_counts_boundaries_once() {
    let root = TestDir::new();
    let mut store = Store::open(&root.0).unwrap();
    for (id, text) in [
        (1, "/add 2026-11-30 Аптека 900"),
        (2, "/add 2026-12-01 Молоко 89,90"),
        (3, "/add 2026-12-03 Хлеб 54,50"),
        (4, "/add 2026-12-03 Средство для посуды 179"),
        (5, "/add 2026-12-07 Такси 350"),
        (6, "/add 2026-12-08 Такси 100"),
    ] {
        let user = id % 2 + 1;
        let draft = send(&mut store, -7, user, id, text);
        press(&mut store, &draft, user, "Сохранить");
    }
    send(&mut store, -7, 1, 7, "/add 2026-12-05 Метро 33");
    let range = "/report@BudgetBot 2026-12-01 2026-12-07";
    let report = send(&mut store, -7, 1, 8, range);
    assert_eq!(send(&mut store, -7, 2, 9, range).text, report.text);
    for line in [
        "Записей — 4",
        "Всего — 673,40 ₽",
        "Транспорт · 350,00 ₽ · 52,0 %",
        "Бытовая химия · 179,00 ₽ · 26,6 %",
        "Продукты · 144,40 ₽ · 21,4 %",
    ] {
        assert!(report.text.contains(line), "{}", report.text);
    }
    assert!(matches!(
        click(&mut store, &report, 1, 0, false),
        manual::Response::Notice(_)
    ));
    let detail = press(&mut store, &report, 2, "Раскрыть подкатегории");
    assert!(detail.text.contains("Транспорт → Такси · 350,00 ₽"));
    assert!(detail.text.contains("673,40 ₽"));
    assert_eq!(
        press(&mut store, &detail, 1, "Свернуть подкатегории").text,
        report.text
    );
    assert!(
        send(&mut store, 1, 1, 1, range)
            .text
            .contains("Всего — 0,00 ₽")
    );
}

#[test]
fn selection_and_rule_require_author_and_confirmation_and_stay_in_one_budget() {
    let root = TestDir::new();
    let mut store = Store::open(&root.0).unwrap();
    let draft = send(&mut store, -7, 1, 1, "/add Такси 400");
    assert!(draft.text.contains("Транспорт → Такси"));
    assert!(matches!(
        click_at(&mut store, &draft, 2, 1, 0, true),
        manual::Response::Notice(_)
    ));
    let menu = press(&mut store, &draft, 1, "Категория");
    let selected = press(&mut store, &menu, 1, "Продукты");
    let marked = press(&mut store, &selected, 1, "Запомнить");
    assert!(matches!(
        click(&mut store, &draft, 1, 0, true),
        manual::Response::Notice(_)
    ));
    assert!(
        !send(&mut store, -7, 2, 2, "/rules")
            .text
            .contains("такси →")
    );
    press(&mut store, &marked, 1, "Отменить");
    let draft = send(&mut store, -7, 1, 3, "/add ТАКСИ 400");
    assert!(draft.text.contains("Транспорт → Такси"));
    let menu = press(&mut store, &draft, 1, "Категория");
    let selected = press(&mut store, &menu, 1, "Кафе и рестораны");
    let marked = press(&mut store, &selected, 1, "Запомнить");
    assert!(matches!(
        click(&mut store, &marked, 2, 0, true),
        manual::Response::Notice(_)
    ));
    let revised = send(&mut store, -7, 1, 4, "/edit Такси 500");
    assert!(revised.text.contains("Кафе и рестораны"));
    press(&mut store, &revised, 1, "Сохранить");
    drop(store);
    let mut store = Store::open(&root.0).unwrap();
    assert!(
        send(&mut store, -7, 2, 5, "/add такси 300")
            .text
            .contains("Кафе и рестораны")
    );
    assert!(
        send(&mut store, -8, 2, 1, "/add Такси 300")
            .text
            .contains("Транспорт → Такси")
    );
    assert!(
        send(&mut store, -7, 2, 6, "/rules")
            .text
            .contains("такси → Кафе и рестораны")
    );
    send(&mut store, -7, 1, 7, "/rules remove 1");
    assert!(
        send(&mut store, -7, 1, 8, "/add Такси 150")
            .text
            .contains("Транспорт → Такси")
    );
    assert!(
        send(&mut store, -7, 2, 9, "/history")
            .text
            .contains("Кафе и рестораны")
    );
}

#[test]
fn custom_subcategory_rename_and_reclassification_preserve_the_amount() {
    let root = TestDir::new();
    let mut store = Store::open(&root.0).unwrap();
    let add = "/categories add Питомцы";
    assert!(send(&mut store, 1, 1, 1, add).text.contains("#11"));
    assert!(
        send(&mut store, 1, 1, 1, add)
            .text
            .contains("уже обработано")
    );
    assert!(
        send(&mut store, 1, 1, 2, "/categories add ПИТОМЦЫ")
            .text
            .contains("уже есть")
    );
    assert!(
        send(&mut store, 1, 1, 3, "/categories add #11 Корм")
            .text
            .contains("#12")
    );
    assert!(
        send(&mut store, 1, 1, 4, "/categories add #12 Третий уровень")
            .text
            .contains("верхнего уровня")
    );
    assert!(
        send(&mut store, 1, 1, 5, "/categories 2")
            .text
            .contains("Питомцы → Корм")
    );
    let draft = send(&mut store, 1, 1, 6, "2026-12-01 Сухой корм 125");
    assert!(draft.text.contains("Без категории"));
    press(&mut store, &draft, 1, "Сохранить");
    let report = "/report 2026-12-01 2026-12-01";
    let edit = send(&mut store, 1, 1, 7, "/edit #1");
    let menu = press(&mut store, &edit, 1, "Категория");
    let page = press(&mut store, &menu, 1, "Далее →");
    let changed = press(&mut store, &page, 1, "Питомцы → Корм");
    assert!(
        send(&mut store, 1, 1, 8, report)
            .text
            .contains("Без категории · 125,00")
    );
    press(&mut store, &changed, 1, "Сохранить");
    send(&mut store, 1, 1, 9, "/categories rename #12 Питание");
    assert!(
        send(&mut store, 1, 1, 10, "/history")
            .text
            .contains("Питомцы → Питание")
    );
    assert!(
        send(&mut store, 1, 1, 11, report)
            .text
            .contains("Питомцы · 125,00")
    );
    let deletion = send(&mut store, 1, 1, 12, "/delete 1");
    press(&mut store, &deletion, 1, "Удалить");
    assert!(
        send(&mut store, 1, 1, 13, report)
            .text
            .contains("Всего — 0,00 ₽")
    );
}

#[test]
fn period_buttons_and_invalid_ranges() {
    let root = TestDir::new();
    let mut store = Store::open(&root.0).unwrap();
    let menu = send(&mut store, 1, 1, 1, "/report");
    for (button, period) in [
        ("Сегодня", "2026-12-01 — 2026-12-01"),
        ("Эта неделя", "2026-11-30 — 2026-12-06"),
        ("Этот месяц", "2026-12-01 — 2026-12-31"),
    ] {
        let display = press(&mut store, &menu, 1, button);
        assert!(display.text.contains(period), "{}", display.text);
    }
    assert!(matches!(
        click_at(&mut store, &menu, 1, 1, 1, true),
        manual::Response::Notice(_)
    ));
    for args in [
        "2026-12-01",
        "2026-02-29 2026-03-01",
        "2026-02-02 2026-02-01",
        "2026-01-02 2026-03-02 extra",
    ] {
        assert_eq!(
            send(&mut store, 1, 1, 2, &format!("/report {args}")).text,
            summary::RANGE_HELP
        );
    }
}

#[test]
fn report_paging_keeps_the_overall_total_and_does_not_repeat_lines() {
    let root = TestDir::new();
    let mut store = Store::open(&root.0).unwrap();
    let db = store.budget(1).unwrap().unwrap();
    for n in 1..=13 {
        let label = format!("Моя категория {n:02}");
        db.execute(
            "INSERT INTO categories(name,normalized) VALUES (?1,?2)",
            (&label, label.to_lowercase()),
        )
        .unwrap();
        db.execute("INSERT INTO expenses(author_id,spent_on,title,kopecks,category_id) VALUES (1,'2026-12-01','Билет',100,?1)",[db.last_insert_rowid()]).unwrap();
    }
    drop(db);
    let first = send(&mut store, 1, 1, 1, "/report 2026-12-01 2026-12-31");
    assert!(first.text.contains("Страница 1 из 2"));
    assert!(!first.text.contains("Моя категория 13"));
    let second = press(&mut store, &first, 1, "Далее →");
    assert!(second.text.contains("Моя категория 13"));
    assert!(!second.text.contains("Моя категория 12"));
    assert!(second.text.contains("Всего — 13,00 ₽"));
    assert_eq!(press(&mut store, &second, 1, "← Назад").text, first.text);
}
