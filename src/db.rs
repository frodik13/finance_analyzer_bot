use std::{
    fs::{self, DirBuilder, OpenOptions},
    io::ErrorKind,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior};

const PRIVATE: &str = "Проверьте права на каталоги и файлы SQLite (700 и 600) и отсутствие ссылок.";
const DATABASE: &str = "Не удалось открыть или обновить SQLite.";

pub struct Store {
    registry: Connection,
    budgets: PathBuf,
}

fn private_dir(dir: &Path) -> Result<(), &'static str> {
    if let Err(e) = DirBuilder::new().mode(0o700).create(dir)
        && e.kind() != ErrorKind::AlreadyExists
    {
        return Err(PRIVATE);
    }
    let meta = fs::symlink_metadata(dir).map_err(|_| PRIVATE)?;
    if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
        return Err(PRIVATE);
    }
    Ok(())
}

fn connect(path: &Path, create: bool) -> Result<Connection, &'static str> {
    if create {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
            .map_err(|_| PRIVATE)?;
    }
    let meta = fs::symlink_metadata(path).map_err(|_| PRIVATE)?;
    if !meta.is_file() || meta.nlink() != 1 || meta.permissions().mode() & 0o077 != 0 {
        return Err(PRIVATE);
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let db = Connection::open_with_flags(path, flags).map_err(|_| DATABASE)?;
    db.execute_batch("PRAGMA foreign_keys = ON; PRAGMA trusted_schema = OFF;")
        .map_err(|_| DATABASE)?;
    Ok(db)
}

fn version(db: &Connection) -> Result<i64, &'static str> {
    db.query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|_| DATABASE)
}

impl Store {
    pub fn open(dir: &Path) -> Result<Self, &'static str> {
        if rusqlite::version_number() < 3_054_000 {
            return Err("Для работы с базой требуется SQLite 3.54.0 или новее.");
        }
        private_dir(dir)?;
        let budgets = dir.join("budgets");
        private_dir(&budgets)?;
        let path = dir.join("system.sqlite3");
        let new = !path.try_exists().map_err(|_| PRIVATE)?;
        let mut registry = connect(&path, new)?;
        match version(&registry)? {
            0 => {
                if fs::read_dir(&budgets)
                    .map_err(|_| PRIVATE)?
                    .next()
                    .is_some()
                {
                    return Err(
                        "Обнаружены файлы бюджетов без реестра. Восстановите system.sqlite3 из резервной копии.",
                    );
                }
                let tx = registry.transaction().map_err(|_| DATABASE)?;
                tx.execute_batch(include_str!("../migrations/001_registry.sql"))
                    .map_err(|_| DATABASE)?;
                tx.commit().map_err(|_| DATABASE)?;
            }
            1 => {}
            _ => return Err(DATABASE),
        }
        Ok(Self { registry, budgets })
    }

    pub fn set_active(&self, chat: i64, active: bool) -> Result<(), &'static str> {
        self.registry
            .execute(
                "UPDATE budgets SET active = ?1 WHERE chat_id = ?2",
                (active, chat),
            )
            .map_err(|_| DATABASE)?;
        Ok(())
    }

    pub fn migrate_chat(&self, old: i64, new: i64) -> Result<(), &'static str> {
        // A conflicting destination must never replace or merge an existing budget.
        self.registry
            .execute(
                "UPDATE budgets SET chat_id = ?1 WHERE chat_id = ?2",
                (new, old),
            )
            .map_err(|_| DATABASE)?;
        Ok(())
    }

    pub fn budget(&mut self, chat: i64) -> Result<Option<Connection>, &'static str> {
        let tx = self
            .registry
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|_| DATABASE)?;
        let entry: Option<(String, bool)> = tx
            .query_row(
                "SELECT budget_key, active FROM budgets WHERE chat_id = ?1",
                [chat],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|_| DATABASE)?;
        let (key, new) = match entry {
            Some((_, false)) => return Ok(None),
            Some((key, true)) => (key, false),
            None => {
                let key = tx
                    .query_row(
                        "INSERT INTO budgets (chat_id) VALUES (?1) RETURNING budget_key",
                        [chat],
                        |row| row.get(0),
                    )
                    .map_err(|_| DATABASE)?;
                (key, true)
            }
        };
        if key.len() != 32 || !key.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(DATABASE);
        }
        private_dir(&self.budgets)?;
        let path = self.budgets.join(format!("{key}.sqlite3"));
        let mut db = connect(&path, new)?;
        let schema = version(&db)?;
        if !new {
            if !matches!(schema, 1..=5) {
                return Err(DATABASE);
            }
            // Verify the identity before applying any migrations to an existing file.
            db.query_row(
                "SELECT 1 FROM budget WHERE id = 1 AND budget_key = ?1",
                [&key],
                |_| Ok(()),
            )
            .map_err(|_| DATABASE)?;
        }
        if schema < 5 {
            let migration = db.transaction().map_err(|_| DATABASE)?;
            if new {
                migration
                    .execute_batch(include_str!("../migrations/001_budget.sql"))
                    .map_err(|_| DATABASE)?;
                migration
                    .execute("INSERT INTO budget (id, budget_key) VALUES (1, ?1)", [&key])
                    .map_err(|_| DATABASE)?;
            }
            if schema < 2 {
                migration
                    .execute_batch(include_str!("../migrations/002_expenses.sql"))
                    .map_err(|_| DATABASE)?;
            }
            if schema < 3 {
                migration
                    .execute_batch(include_str!("../migrations/003_categories.sql"))
                    .map_err(|_| DATABASE)?;
            }
            if schema < 4 {
                migration
                    .execute_batch(include_str!("../migrations/004_receipts.sql"))
                    .map_err(|_| DATABASE)?;
            }
            migration
                .execute_batch(include_str!("../migrations/005_photos.sql"))
                .map_err(|_| DATABASE)?;
            migration.commit().map_err(|_| DATABASE)?;
        }
        tx.commit().map_err(|_| DATABASE)?;
        Ok(Some(db))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::{
        os::unix::fs::symlink,
        sync::atomic::{AtomicU64, Ordering},
    };

    pub struct TestDir(pub PathBuf);

    impl TestDir {
        pub fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let serial = NEXT.fetch_add(1, Ordering::Relaxed);
            let path =
                Path::new("target").join(format!("storage-test-{}-{serial}", std::process::id()));
            fs::create_dir_all("target").unwrap();
            DirBuilder::new().mode(0o700).create(&path).unwrap();
            Self(path)
        }

        pub fn files(&self) -> usize {
            fs::read_dir(self.0.join("budgets")).unwrap().count()
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    fn file(store: &mut Store, chat: i64) -> PathBuf {
        let db = store.budget(chat).unwrap().unwrap();
        PathBuf::from(db.path().unwrap())
    }

    #[test]
    fn budgets_are_independent_across_chats_and_restarts() {
        let root = TestDir::new();
        let legacy = root.0.join("budget.sqlite3");
        fs::write(&legacy, "legacy").unwrap();
        let mut store = Store::open(&root.0).unwrap();
        let group = file(&mut store, -7);
        let db = store.budget(-7).unwrap().unwrap();
        db.execute_batch("CREATE TABLE sample (amount INTEGER); INSERT INTO sample VALUES (100);")
            .unwrap();
        drop(db);
        for id in [-8, 7, 8] {
            let other = store.budget(id).unwrap().unwrap();
            assert!(!other.table_exists(None, "sample").unwrap());
        }
        assert_eq!(root.files(), 4);
        drop(store);
        let mut store = Store::open(&root.0).unwrap();
        assert_eq!(file(&mut store, -7), group);
        let db = store.budget(-7).unwrap().unwrap();
        assert_eq!(
            db.query_row("SELECT amount FROM sample", [], |row| row.get::<_, i64>(0))
                .unwrap(),
            100
        );
        assert_eq!(fs::read_to_string(legacy).unwrap(), "legacy");
    }

    #[test]
    fn permissions_and_links_are_checked_on_every_open() -> std::io::Result<()> {
        let root = TestDir::new();
        let dir = root.0.join("data");
        let mut store = Store::open(&dir).unwrap();
        let path = file(&mut store, 42);
        for directory in [&dir, &store.budgets] {
            assert_eq!(fs::metadata(directory)?.permissions().mode() & 0o777, 0o700);
        }
        for database in [path.clone(), dir.join("system.sqlite3")] {
            assert_eq!(fs::metadata(database)?.permissions().mode() & 0o777, 0o600);
        }
        symlink("data", root.0.join("link"))?;
        assert!(Store::open(&root.0.join("link")).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
        assert!(store.budget(42).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;
        let copy = store.budgets.join("copy");
        fs::rename(&path, &copy)?;
        assert!(store.budget(42).is_err());
        assert!(!path.exists());
        symlink("copy", &path)?;
        assert!(store.budget(42).is_err());
        fs::remove_file(&path)?;
        fs::hard_link(&copy, &path)?;
        assert!(store.budget(42).is_err());
        Ok(())
    }

    #[test]
    fn version_one_budget_is_upgraded_in_place() {
        let root = TestDir::new();
        let mut store = Store::open(&root.0).unwrap();
        let key: String = store
            .registry
            .query_row(
                "INSERT INTO budgets (chat_id) VALUES (-7) RETURNING budget_key",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let path = store.budgets.join(format!("{key}.sqlite3"));
        let old = connect(&path, true).unwrap();
        old.execute_batch(include_str!("../migrations/001_budget.sql"))
            .unwrap();
        old.execute(
            "INSERT INTO budget (id, budget_key, created_at) VALUES (1, ?1, 123)",
            [&key],
        )
        .unwrap();
        drop(old);
        for _ in 0..2 {
            let db = store.budget(-7).unwrap().unwrap();
            assert_eq!(version(&db).unwrap(), 5);
            assert!(db.table_exists(None, "expenses").unwrap());
            assert!(db.table_exists(None, "drafts").unwrap());
            let created: i64 = db
                .query_row(
                    "SELECT created_at FROM budget WHERE budget_key = ?1",
                    [&key],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(created, 123);
        }
        assert_eq!(root.files(), 1);
    }

    #[test]
    fn upgrade_from_v2_keeps_prior_expenses_and_draft_without_auto_assigning_categories() {
        let root = TestDir::new();
        let mut store = Store::open(&root.0).unwrap();
        let key: String = store
            .registry
            .query_row(
                "INSERT INTO budgets (chat_id) VALUES (7) RETURNING budget_key",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let path = store.budgets.join(format!("{key}.sqlite3"));
        let old = connect(&path, true).unwrap();
        old.execute_batch(include_str!("../migrations/001_budget.sql"))
            .unwrap();
        old.execute("INSERT INTO budget (id, budget_key) VALUES (1, ?1)", [&key])
            .unwrap();
        old.execute_batch(include_str!("../migrations/002_expenses.sql"))
            .unwrap();
        old.execute_batch(
            "INSERT INTO expenses(author_id, spent_on, title, kopecks)
             VALUES (7,'2026-12-03','Такси',35000);
             INSERT INTO drafts(author_id,deleting,title,spent_on,kopecks)
             VALUES (7,0,'Кофе','2026-12-03',10000);",
        )
        .unwrap();
        drop(old);
        let db = store.budget(7).unwrap().unwrap();
        assert_eq!(version(&db).unwrap(), 5);
        let draft = crate::expense::draft(&db, 7).unwrap().unwrap();
        assert!(!draft.remember);
        assert_eq!(draft.entry.kopecks, 10000);
        let period = crate::report::Period::parse("2026-12-03", "2026-12-03").unwrap();
        let summary = crate::report::summarize(&db, period, false).unwrap();
        assert_eq!(summary.rows, vec![("Без категории".to_string(), 35000)]);
        assert_eq!(summary.count, 1);
    }

    #[test]
    fn v3_upgrade_preserves_categorized_expenses_rules_and_open_draft() {
        let root = TestDir::new();
        let mut store = Store::open(&root.0).unwrap();
        let key: String = store
            .registry
            .query_row(
                "INSERT INTO budgets (chat_id) VALUES (19) RETURNING budget_key",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let old = connect(&store.budgets.join(format!("{key}.sqlite3")), true).unwrap();
        old.execute_batch(include_str!("../migrations/001_budget.sql"))
            .unwrap();
        old.execute("INSERT INTO budget (id, budget_key) VALUES (1, ?1)", [&key])
            .unwrap();
        old.execute_batch(include_str!("../migrations/002_expenses.sql"))
            .unwrap();
        old.execute_batch(include_str!("../migrations/003_categories.sql"))
            .unwrap();
        old.execute_batch(
            "INSERT INTO expenses(author_id,spent_on,title,kopecks,category_id)
             VALUES (19,'2026-12-03','Чай',7000,1);
             INSERT INTO category_rules(title_key,category_id) VALUES ('чай',1);
             INSERT INTO drafts(author_id,deleting,title,spent_on,kopecks,category_id,remember)
             VALUES (19,0,'Завтрак','2026-12-03',12000,7,1);",
        )
        .unwrap();
        drop(old);
        let db = store.budget(19).unwrap().unwrap();
        let draft = crate::expense::draft(&db, 19).unwrap().unwrap();
        assert!(draft.remember && draft.receipt.is_none());
        assert_eq!(draft.entry.category, Some(7));
        assert_eq!(crate::category::suggest(&db, "Чай").unwrap(), Some(1));
        let period = crate::report::Period::parse("2026-12-03", "2026-12-03").unwrap();
        assert_eq!(
            crate::report::summarize(&db, period, false).unwrap().rows,
            vec![("Продукты".to_string(), 7000)]
        );
    }

    #[test]
    fn swapped_files_and_unsupported_schema_are_rejected() {
        let root = TestDir::new();
        let mut store = Store::open(&root.0).unwrap();
        let first = file(&mut store, 1);
        let second = file(&mut store, 2);
        fs::copy(&first, &second).unwrap();
        assert!(store.budget(2).is_err());
        store
            .budget(1)
            .unwrap()
            .unwrap()
            .execute_batch("PRAGMA user_version = 6")
            .unwrap();
        assert!(store.budget(1).is_err());
        store
            .registry
            .execute_batch("PRAGMA user_version = 2")
            .unwrap();
        drop(store);
        assert!(Store::open(&root.0).is_err());
    }

    #[test]
    fn existing_budgets_are_not_orphaned_by_resetting_the_registry() {
        let root = TestDir::new();
        let mut store = Store::open(&root.0).unwrap();
        let path = file(&mut store, 1);
        drop(store);
        fs::rename(root.0.join("system.sqlite3"), root.0.join("backup")).unwrap();
        assert!(Store::open(&root.0).is_err());
        assert!(path.is_file());
    }

    #[test]
    fn chat_migration_never_merges_budgets() {
        let root = TestDir::new();
        let mut store = Store::open(&root.0).unwrap();
        let first = file(&mut store, -1);
        let second = file(&mut store, -2);
        assert!(store.migrate_chat(-1, -2).is_err());
        assert_eq!(first, file(&mut store, -1));
        assert_eq!(second, file(&mut store, -2));
    }
}
