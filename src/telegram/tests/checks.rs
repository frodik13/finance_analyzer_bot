use super::{analytics::press, *};

const MIXED: &str = "/receipt@BudgetBot\n03.12.2026 14:25\nМагазин: У дома\nМолоко 89,90\nХлеб 54,50\nСредство для посуды 179\nИТОГ =323.40 ₽";
const REPORT: &str = "/report 2026-12-03 2026-12-03";
const FISCAL: &str = "ФН № 1234567890123456 ФД: 567 ФПД: 98765";

#[test]
fn one_purchase_multiple_categories_restart_edit_and_delete() {
    let root = TestDir::new();
    let mut store = Store::open(&root.0).unwrap();
    let draft = send(&mut store, -7, 1, 1, MIXED);
    assert!(draft.text.contains("совпадает"), "{}", draft.text);
    assert!(draft.text.contains("Молоко · Продукты"));
    assert!(draft.text.contains("Средство для посуды · Бытовая химия"));
    assert!(matches!(
        click(&mut store, &draft, 2, 0, true),
        manual::Response::Notice(_)
    ));
    assert!(
        send(&mut store, -7, 2, 2, REPORT)
            .text
            .contains("Записей — 0")
    );
    drop(store);
    let mut store = Store::open(&root.0).unwrap();
    let restored = send(&mut store, -7, 1, 3, "/draft");
    assert_eq!(draft.text, restored.text);
    press(&mut store, &restored, 1, "Сохранить");
    let history = send(&mut store, -7, 2, 4, "/history").text;
    assert!(history.contains("/receipt #1"));
    assert_eq!(history.matches("323,40").count(), 1);
    let report = send(&mut store, -7, 2, 5, REPORT).text;
    for part in [
        "Записей — 1",
        "Всего — 323,40",
        "Продукты · 144,40",
        "Бытовая химия · 179,00",
    ] {
        assert!(report.contains(part), "{report}");
    }
    assert!(
        send(&mut store, -7, 2, 6, "/receipt #1")
            .text
            .contains("Хлеб")
    );
    assert!(
        !send(&mut store, -8, 1, 1, "/receipt #1")
            .text
            .contains("Хлеб")
    );
    assert!(send(&mut store, -7, 2, 7, "/edit #1").markup.is_none());
    send(&mut store, -7, 1, 8, "/edit #1");
    let edit = send(&mut store, -7, 1, 9, "/item 2 #3 запомнить");
    assert!(edit.text.contains("Транспорт → Такси"));
    assert!(!send(&mut store, -7, 2, 10, "/rules").text.contains("хлеб"));
    press(&mut store, &edit, 1, "Сохранить");
    assert!(
        send(&mut store, -7, 2, 11, "/rules")
            .text
            .contains("хлеб → Транспорт")
    );
    let report = send(&mut store, -7, 2, 12, REPORT);
    let detail = press(&mut store, &report, 2, "Раскрыть подкатегории");
    assert!(detail.text.contains("Транспорт → Такси · 54,50"));
    assert!(detail.text.contains("Всего — 323,40"));
    let delete = send(&mut store, -7, 1, 13, "/delete 1");
    press(&mut store, &delete, 1, "Удалить");
    assert!(
        send(&mut store, -7, 2, 14, REPORT)
            .text
            .contains("Записей — 0")
    );
    let db = store.budget(-7).unwrap().unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM receipt_items", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn mismatch_blocks_save_even_if_callback_is_forged_and_edits_expire_buttons() {
    use crate::expense::{self, Decision, ResultState};
    let root = TestDir::new();
    let mut store = Store::open(&root.0).unwrap();
    let bad = send(&mut store, -7, 1, 1, &MIXED.replace("54,50", "50,50"));
    assert!(bad.text.contains("меньше итога на 4,00"), "{}", bad.text);
    assert!(!bad.markup.unwrap().to_string().contains("Сохранить"));
    let mut db = store.budget(-7).unwrap().unwrap();
    let token = expense::draft(&db, 1).unwrap().unwrap().token;
    assert!(matches!(
        expense::decide(&mut db, 1, &token, Decision::Save).unwrap(),
        ResultState::Updated(_)
    ));
    assert!(expense::history(&db, 1).unwrap().is_empty());
    let corrected = send(&mut store, -7, 1, 2, "/item 2 Хлеб 54,50");
    assert!(corrected.text.contains("совпадает"));
    send(&mut store, -7, 1, 3, "/item 2 -");
    assert!(matches!(
        click(&mut store, &corrected, 1, 0, true),
        manual::Response::Notice(_)
    ));
    let fixed = send(&mut store, -7, 1, 4, "/item add Хлеб 54,50");
    assert!(fixed.text.contains("совпадает"));
    let revised = send(
        &mut store,
        -7,
        1,
        5,
        "/edit 2026-12-04 Другой магазин 323,40",
    );
    press(&mut store, &revised, 1, "Сохранить");
    assert!(
        send(&mut store, -7, 1, 6, "/receipt #1")
            .text
            .contains("2026-12-04 · Другой магазин")
    );
}

#[test]
fn duplicate_checked_again_when_two_authors_confirm_and_isolated_by_budget() {
    let root = TestDir::new();
    let mut store = Store::open(&root.0).unwrap();
    let text = format!("{MIXED}\n{FISCAL}");
    let a = send(&mut store, -7, 1, 1, &text);
    let b = send(&mut store, -7, 2, 2, &text);
    assert!(!a.text.contains("1234567890123456"));
    press(&mut store, &a, 1, "Сохранить");
    let duplicate = press(&mut store, &b, 2, "Сохранить");
    assert!(duplicate.text.contains("уже учтён"));
    assert!(
        send(&mut store, -7, 1, 3, &text)
            .text
            .contains("/receipt #1")
    );
    assert!(send(&mut store, -8, 1, 1, &text).markup.is_some());
    let similar = send(&mut store, -7, 1, 4, MIXED);
    assert!(similar.text.contains("Совпадают"));
    assert!(
        send(&mut store, -7, 1, 5, REPORT)
            .text
            .contains("Записей — 1")
    );
    press(&mut store, &similar, 1, "Это другая покупка");
    assert!(
        send(&mut store, -7, 1, 6, REPORT)
            .text
            .contains("Записей — 2")
    );
}

#[test]
fn rollback_preserves_draft_without_partial_items_or_rules() {
    use crate::expense::{self, Decision};
    let root = TestDir::new();
    let mut store = Store::open(&root.0).unwrap();
    send(&mut store, -7, 1, 1, MIXED);
    send(&mut store, -7, 1, 2, "/item 1 #3 запомнить");
    let mut db = store.budget(-7).unwrap().unwrap();
    db.execute_batch("CREATE TRIGGER reject BEFORE INSERT ON receipt_items WHEN NEW.line=2 BEGIN SELECT RAISE(ABORT,'reject'); END;").unwrap();
    let token = expense::draft(&db, 1).unwrap().unwrap().token;
    assert!(expense::decide(&mut db, 1, &token, Decision::Save).is_err());
    assert_eq!(expense::draft(&db, 1).unwrap().unwrap().token, token);
    assert!(expense::history(&db, 1).unwrap().is_empty());
    assert!(crate::category::rules(&db, 0, 10).unwrap().is_empty());
}

fn document(caption: &str, size: u64) -> Update {
    let mut value = incoming(-1, "group", 1, "");
    let msg = &mut value["message"];
    msg["message_id"] = json!(123);
    msg["document"] = json!({"file_id":"test","file_name":"../../file.pdf","file_size":size});
    msg["caption"] = json!(caption);
    Update::deserialize(value).unwrap()
}

#[test]
fn pdf_download_requires_addressed_message_access_valid_size_and_free_draft() {
    let root = TestDir::new();
    let mut store = Store::open(&root.0).unwrap();
    for (caption, size, member) in [
        ("", 500, true),
        ("/receipt@OtherBot", 500, true),
        ("/receipt", 500, false),
        ("/receipt", 5_000_000, true),
    ] {
        let update = document(caption, size);
        handle(
            &mut store,
            &TimeZone::UTC,
            &bot(),
            &update,
            |_, _| Ok(member),
            no_download,
        )
        .unwrap();
    }
    assert_eq!(root.files(), 0);
    send(&mut store, -1, 1, 1, "/add Такси 350");
    let update = document("/receipt@BudgetBot", 500);
    handle(
        &mut store,
        &TimeZone::UTC,
        &bot(),
        &update,
        |_, _| Ok(true),
        no_download,
    )
    .unwrap();
}

// A synthetic PDF with an embedded Cyrillic character map. No personal data or network.
fn sample_pdf() -> Vec<u8> {
    use std::fmt::Write;
    let stream = |s: &str| format!("<< /Length {} >>\nstream\n{s}\nendstream", s.len());
    let objects=[
        "<< /Type /Catalog /Pages 2 0 R >>".into(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 500] /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>".into(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /ToUnicode 6 0 R >>".into(),
        stream("BT /F1 12 Tf 20 450 Td (03.12.2026) Tj 0 -18 Td (Tea 54.50) Tj 0 -18 Td (ABCDE 54.50) Tj ET"),
        stream("begincmap 1 begincodespacerange <00> <FF> endcodespacerange 5 beginbfchar <41> <0418> <42> <0442> <43> <043E> <44> <0433> <45> <043E> endbfchar endcmap"),
    ];
    let mut pdf = String::from("%PDF-1.4\n");
    let mut xref = String::from("xref\n0 7\n0000000000 65535 f \n");
    for (n, obj) in objects.iter().enumerate() {
        writeln!(xref, "{:010} 00000 n ", pdf.len()).unwrap();
        writeln!(pdf, "{} 0 obj\n{obj}\nendobj", n + 1).unwrap();
    }
    let start = pdf.len();
    writeln!(
        pdf,
        "{xref}trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n{start}\n%%EOF"
    )
    .unwrap();
    pdf.into_bytes()
}

#[test]
#[ignore = "requires local pdftotext and Linux Landlock"]
fn real_pdf_through_restricted_converter_and_telegram_handler() {
    let root = TestDir::new();
    let mut store = Store::open(&root.0).unwrap();
    let bytes = sample_pdf();
    let update = document("/receipt@BudgetBot", bytes.len() as u64);
    let draft = handle(
        &mut store,
        &TimeZone::UTC,
        &bot(),
        &update,
        |_, _| Ok(true),
        |_| Ok(bytes),
    )
    .unwrap()
    .unwrap();
    assert!(
        draft.text.contains("Tea") && draft.text.contains("совпадает"),
        "{}",
        draft.text
    );
    press(&mut store, &draft, 1, "Сохранить");
    assert!(send(&mut store, -1, 1, 2, REPORT).text.contains("54,50 ₽"));
    assert!(
        handle(
            &mut store,
            &TimeZone::UTC,
            &bot(),
            &update,
            |_, _| Ok(true),
            no_download
        )
        .unwrap()
        .is_none()
    );
}

#[test]
fn discounted_check_and_manual_expense_share_a_report_and_page_numbers_are_bounded() {
    let root = TestDir::new();
    let mut store = Store::open(&root.0).unwrap();
    let draft = send(
        &mut store,
        1,
        1,
        1,
        "03.12.2026\nМагазин: Дом\nХлеб 20\nМыло 20\nЯйца 20\nКефир 20\nКофе 10\nТакси 10\nСкидка 5\nИтого\n90",
    );
    assert!(draft.text.contains("Страница 1 из 2"));
    assert!(draft.text.contains("больше итога на 5,00"));
    send(&mut store, 1, 1, 2, "/item скидка 10");
    let page = send(&mut store, 1, 1, 3, "/draft 2");
    assert!(page.text.contains("Такси · Транспорт → Такси"));
    press(&mut store, &page, 1, "Сохранить");
    let page = send(&mut store, 1, 1, 4, "/receipt #1 4294967295");
    assert!(page.text.contains("Страница 2 из 2"));
    let manual = send(&mut store, 1, 1, 5, "2026-12-03 Хлеб 10");
    press(&mut store, &manual, 1, "Сохранить");
    let report = send(&mut store, 1, 1, 6, REPORT).text;
    for part in [
        "Записей — 2",
        "Всего — 100,00",
        "Продукты · 64,00",
        "Бытовая химия · 18,00",
        "Транспорт · 9,00",
        "Кафе и рестораны · 9,00",
    ] {
        assert!(report.contains(part), "{report}");
    }
}
