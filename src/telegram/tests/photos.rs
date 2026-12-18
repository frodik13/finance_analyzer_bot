use super::{analytics::press, *};
use crate::expense;

const SAMPLE: &str = "03.12.2026\nМолоко 89,90\nХлеб 54,50\nМыло 179,00\nИТОГО 323,40";
fn photo_message(chat: i64, author: i64, id: i64, caption: &str) -> Value {
    let kind = if chat > 0 { "private" } else { "supergroup" };
    let mut value = incoming(chat, kind, author, "");
    let msg = &mut value["message"];
    msg["message_id"] = json!(id);
    msg["caption"] = json!(caption);
    msg["photo"] = json!([
        {"file_id":"too-large","width":9000,"height":7000},
        {"file_id":"big","width":900,"height":600,"file_size":23199},
        {"file_id":"too-heavy","width":1200,"height":900,"file_size":8_000_000},
        {"file_id":"small","width":120,"height":90}
    ]);
    value
}

fn receive(store: &mut Store, q: &mut photo::Queue, value: Value, member: bool) -> Option<Reply> {
    let update = Update::deserialize(value).unwrap();
    super::super::handle(
        store,
        &TimeZone::UTC,
        &bot(),
        &update,
        |_, _| Ok(member),
        no_download,
        q,
    )
    .unwrap()
}

#[test]
fn photo_is_scoped_to_author_group_and_topic_and_is_checked_again_before_delivery() {
    let root = TestDir::new();
    let mut store = Store::open(&root.0).unwrap();
    let (mut q, worker) = photo::channel();
    for (caption, member) in [("", true), ("/receipt@OtherBot", true), ("/receipt", false)] {
        assert!(receive(&mut store, &mut q, photo_message(-7, 1, 1, caption), member).is_none());
    }
    assert_eq!(root.files(), 0);
    let mut msg = photo_message(-7, 1, 2, "/receipt@BudgetBot 2026-12-04");
    msg["message"]["message_thread_id"] = json!(11);
    msg["message"]["is_topic_message"] = json!(true);
    let ack = receive(&mut store, &mut q, msg.clone(), true).unwrap();
    assert_eq!(ack.thread_id, Some(11));
    assert!(ack.text.contains("Распознаю"));
    assert_eq!(q.timeout(), 1);
    assert_eq!(
        receive(&mut store, &mut q, msg.clone(), true).unwrap().text,
        photo::PENDING
    );
    worker.simulate("big", SAMPLE);
    assert!(q.ready(&mut store, |_, _| Ok(false)).unwrap().is_none());
    let db = store.budget(-7).unwrap().unwrap();
    assert!(expense::draft(&db, 1).unwrap().is_none());
    receive(&mut store, &mut q, msg.clone(), true).unwrap();
    worker.simulate("big", SAMPLE);
    let draft = q
        .ready(&mut store, |chat, user| {
            assert_eq!((chat, user), (-7, 1));
            Ok(true)
        })
        .unwrap()
        .unwrap();
    assert_eq!(draft.thread_id, Some(11));
    assert!(draft.text.contains("2026-12-04"));
    assert!(matches!(
        click(&mut store, &draft, 2, 0, true),
        manual::Response::Notice(_)
    ));
    assert!(expense::history(&db, 1).unwrap().is_empty());
    press(&mut store, &draft, 1, "Сохранить");
    assert!(receive(&mut store, &mut q, msg, true).is_none());
    assert_eq!(q.timeout(), 30);
    assert!(
        send(&mut store, -7, 2, 3, "/receipt #1")
            .text
            .contains("фото")
    );
    assert!(
        send(&mut store, -7, 1, 4, "/report 2026-12-04 2026-12-04")
            .text
            .contains("323,40 ₽")
    );
    assert!(
        !send(&mut store, 1, 1, 1, "/receipt #1")
            .text
            .contains("Молоко")
    );
}

#[test]
fn cancel_drops_late_result_and_frees_the_authors_slot() {
    let root = TestDir::new();
    let mut store = Store::open(&root.0).unwrap();
    let (mut q, worker) = photo::channel();
    receive(&mut store, &mut q, photo_message(1, 1, 1, ""), true).unwrap();
    worker.simulate("big", SAMPLE);
    let mut cancel = incoming(1, "private", 1, "/cancel");
    cancel["message"]["message_id"] = json!(2);
    assert!(
        receive(&mut store, &mut q, cancel, true)
            .unwrap()
            .text
            .contains("отменено")
    );
    receive(&mut store, &mut q, photo_message(1, 1, 3, ""), true).unwrap();
    assert!(q.ready(&mut store, |_, _| panic!()).unwrap().is_none());
    worker.simulate("big", &SAMPLE.replace("323,40", "320,40"));
    let draft = q.ready(&mut store, |_, _| panic!()).unwrap().unwrap();
    assert!(draft.text.contains("больше итога на 3,00"));
    assert!(!draft.markup.unwrap().to_string().contains("Сохранить"));
    let busy = receive(&mut store, &mut q, photo_message(1, 1, 4, ""), true).unwrap();
    assert!(busy.text.contains("Файл не загружен"));
}

#[test]
fn document_and_reply_routing_queue_limit_and_group_removal() {
    let root = TestDir::new();
    let mut store = Store::open(&root.0).unwrap();
    let (mut q, worker) = photo::channel();
    for (id, file) in [(1, "check.PNG"), (2, "receipt.jpg"), (3, "receipt.jpeg")] {
        let mut msg = incoming(-5, "group", id, "");
        msg["message"]["message_id"] = json!(id);
        msg["message"]["reply_to_message"] = json!({"from":{"id":100,"is_bot":true}});
        msg["message"]["document"] = json!({"file_id":file,"file_name":file});
        assert!(
            receive(&mut store, &mut q, msg, true)
                .unwrap()
                .text
                .contains("Распознаю")
        );
        worker.simulate(file, SAMPLE);
    }
    receive(
        &mut store,
        &mut q,
        photo_message(-5, 4, 4, "/receipt"),
        true,
    )
    .unwrap();
    let full = receive(
        &mut store,
        &mut q,
        photo_message(-5, 5, 5, "/receipt"),
        true,
    )
    .unwrap();
    assert!(full.text.contains("заполнена"));
    receive(&mut store, &mut q, change("member", "left"), true);
    assert!(q.ready(&mut store, |_, _| panic!()).unwrap().is_none());
    assert_eq!(q.timeout(), 30);
}

// Render a synthetic receipt locally. FFmpeg is only needed by this integration test.
fn render(codec: &str) -> Vec<u8> {
    use std::{fmt::Write, process::Command};
    let mut filter = String::from("color=white:size=900x600");
    for (n, line) in SAMPLE.lines().enumerate() {
        write!(
            filter,
            ",drawtext=font='DejaVu Sans':text='{line}':x=70:y={}:fontsize=44:fontcolor=black",
            50 + n * 90
        )
        .unwrap();
    }
    let output = Command::new("/usr/bin/ffmpeg")
        .env_clear()
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            &filter,
            "-frames:v",
            "1",
            "-f",
            "image2pipe",
            "-vcodec",
            codec,
            "-threads",
            "1",
            "-",
        ])
        .output()
        .unwrap();
    assert!(output.status.success());
    output.stdout
}

#[test]
#[ignore = "requires Tesseract rus+eng, Landlock, FFmpeg with drawtext and DejaVu Sans"]
fn real_photo_ocr_from_telegram_to_report() {
    use std::time::Instant;
    let root = TestDir::new();
    let mut store = Store::open(&root.0).unwrap();
    let (mut q, worker) = photo::channel();
    let png = render("png");
    let jpeg = render("mjpeg");
    let text = media::extract(&png, media::Kind::Photo).unwrap();
    assert!(text.contains("323,40"), "{text}");
    let joined = thread::spawn(move || {
        worker.run(|id| {
            assert_eq!(id, "big");
            Ok(jpeg.clone())
        })
    });
    receive(&mut store, &mut q, photo_message(1, 1, 1, ""), true).unwrap();
    let start = Instant::now();
    let draft = loop {
        if let Some(reply) = q.ready(&mut store, |_, _| panic!()).unwrap() {
            break reply;
        }
        assert!(start.elapsed() < Duration::from_secs(17));
        thread::sleep(Duration::from_millis(20));
    };
    drop(q);
    joined.join().unwrap();
    assert!(draft.text.contains("совпадает"), "{}", draft.text);
    press(&mut store, &draft, 1, "Сохранить");
    let report = send(&mut store, 1, 1, 2, "/report 2026-12-03 2026-12-03").text;
    for part in [
        "Записей — 1",
        "Всего — 323,40",
        "Продукты · 144,40",
        "Бытовая химия · 179,00",
    ] {
        assert!(report.contains(part), "{report}");
    }
    let similar = send(&mut store, 1, 1, 3, SAMPLE);
    assert!(similar.text.contains("Совпадают"));
}
