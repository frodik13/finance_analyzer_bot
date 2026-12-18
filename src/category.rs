use rusqlite::{Connection, OptionalExtension, Result};

pub const NONE: &str = "Без категории";

pub fn normalize(text: &str) -> String {
    let mut normalized = String::with_capacity(text.len());
    for word in text.split_whitespace() {
        if !normalized.is_empty() {
            normalized.push(' ');
        }
        normalized.extend(
            word.chars()
                .flat_map(char::to_lowercase)
                .map(|c| if c == 'ё' { 'е' } else { c }),
        );
    }
    normalized
}

pub fn suggest(db: &Connection, title: &str) -> Result<Option<i64>> {
    let key = normalize(title);
    // An explicit choice of "Без категории" also overrides the dictionary.
    if let Some(choice) = db
        .query_row(
            "SELECT category_id FROM category_rules WHERE title_key = ?1",
            [&key],
            |r| r.get(0),
        )
        .optional()?
    {
        return Ok(choice);
    }
    // Stable seed IDs keep suggestions working when a category is renamed.
    Ok(key
        .split(|c: char| !c.is_alphanumeric())
        .find_map(|word| match word {
            "молоко" | "хлеб" | "кефир" | "сыр" | "яйца" | "мясо" | "продукты" | "овощи"
            | "фрукты" => Some(1),
            "транспорт" | "парковка" => Some(2),
            "такси" => Some(3),
            "автобус" | "метро" | "трамвай" | "проезд" | "электричка" => {
                Some(4)
            }
            "бензин" | "топливо" | "азс" | "дизель" => Some(5),
            "порошок" | "мыло" | "посуды" | "химия" => Some(6),
            "кофе" | "кафе" | "ресторан" | "обед" | "пицца" | "капучино" => {
                Some(7)
            }
            "врач" | "аптека" | "лекарства" | "стоматолог" => Some(8),
            "квартплата" | "жкх" | "аренда" => Some(9),
            "кино" | "театр" | "концерт" => Some(10),
            _ => None,
        }))
}

pub fn label(db: &Connection, id: Option<i64>) -> Result<String> {
    match id {
        Some(id) => db.query_row("SELECT path FROM category_paths WHERE id = ?1", [id], |r| {
            r.get(0)
        }),
        None => Ok(NONE.to_owned()),
    }
}

pub fn list(db: &Connection, offset: u32, limit: u32) -> Result<Vec<(i64, String)>> {
    db.prepare("SELECT id, path FROM category_paths ORDER BY root_id, id LIMIT ?1 OFFSET ?2")?
        .query_map((limit, offset), |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect()
}

pub fn rules(db: &Connection, offset: u32, limit: u32) -> Result<Vec<(i64, String)>> {
    db.prepare(
        "SELECT r.id, r.title_key || ' → ' || coalesce(c.path, ?1)
         FROM category_rules r LEFT JOIN category_paths c ON c.id = r.category_id
         ORDER BY r.id LIMIT ?2 OFFSET ?3",
    )?
    .query_map((NONE, limit, offset), |r| Ok((r.get(0)?, r.get(1)?)))?
    .collect()
}

pub enum Action<'a> {
    Add(Option<i64>, &'a str),
    Rename(i64, &'a str),
    RemoveRule(i64),
}

pub fn manage(db: &Connection, action: Action<'_>) -> Result<String> {
    let (parent, name, target) = match action {
        Action::RemoveRule(id) => {
            return Ok(
                if db.execute("DELETE FROM category_rules WHERE id = ?1", [id])? == 1 {
                    "Правило удалено. Сохранённые расходы не изменились."
                } else {
                    "Такого правила нет."
                }
                .into(),
            );
        }
        Action::Add(parent, name) => {
            if let Some(id) = parent {
                let is_root: bool = db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM categories WHERE id = ?1 AND parent_id IS NULL)",
                    [id],
                    |r| r.get(0),
                )?;
                if !is_root {
                    return Ok("Укажите номер существующей категории верхнего уровня.".into());
                }
            }
            (parent, name, None)
        }
        Action::Rename(id, name) => {
            let Some(parent) = db
                .query_row(
                    "SELECT parent_id FROM categories WHERE id = ?1",
                    [id],
                    |r| r.get::<_, Option<i64>>(0),
                )
                .optional()?
            else {
                return Ok("Такой категории нет.".into());
            };
            (parent, name, Some(id))
        }
    };
    let key = normalize(name);
    if name.is_empty()
        || name.chars().count() > 32
        || name.chars().any(char::is_control)
        || name.contains('→')
        || key == "без категории"
    {
        return Ok("Укажите название до 32 символов. «Без категории» зарезервировано, знак → используется для подкатегорий.".into());
    }
    let duplicate: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM categories WHERE parent_id IS ?1 AND normalized = ?2 AND id IS NOT ?3)",
        (parent, &key, target), |r| r.get(0),
    )?;
    if duplicate {
        return Ok("Такое название уже есть на этом уровне.".into());
    }
    let id = if let Some(id) = target {
        db.execute(
            "UPDATE categories SET name = ?1, normalized = ?2 WHERE id = ?3",
            (name, key, id),
        )?;
        id
    } else {
        db.execute(
            "INSERT INTO categories(parent_id,name,normalized) VALUES (?1,?2,?3)",
            (parent, name, key),
        )?;
        db.last_insert_rowid()
    };
    Ok(format!("Категория #{id} · {}", label(db, Some(id))?))
}

pub fn remember(db: &Connection, title: &str, category: Option<i64>) -> Result<()> {
    db.execute(
        "INSERT INTO category_rules (title_key, category_id) VALUES (?1, ?2)
         ON CONFLICT(title_key) DO UPDATE SET category_id = excluded.category_id",
        (normalize(title), category),
    )?;
    Ok(())
}
