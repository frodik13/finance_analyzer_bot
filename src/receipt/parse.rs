use super::{Item, MAX_ITEMS, Receipt};
use crate::expense::{Entry, kopecks};
use jiff::civil::Date;

const DATE: &str = "Укажите дату покупки в начале чека, например /receipt 2026-12-03, затем текст с новой строки. Для фото или PDF укажите дату в подписи /receipt 2026-12-03.";
const TOTAL: &str = "Не удалось определить единственный итог чека. Укажите строку «Итого 323,40» и отправьте один чек.";
const INVALID: &str = "Не удалось разобрать позиции. Пришлите один чек с датой, товарами и итогом. Пример — /receipt.";

pub fn date(s: &str) -> Option<String> {
    if s.len() != 10 || !s.is_ascii() {
        return None;
    }
    let value = if s.as_bytes()[2] == b'.' && s.as_bytes()[5] == b'.' {
        let mut parts = s.split('.');
        let (d, m, y) = (parts.next()?, parts.next()?, parts.next()?);
        format!("{y}-{m}-{d}")
    } else {
        s.to_owned()
    };
    let parsed = value.parse::<Date>().ok()?;
    (parsed.year() > 0 && parsed.to_string() == value).then_some(value)
}

fn strip_money(s: &str) -> &str {
    let s = s.trim().trim_end_matches(['₽', ' ']);
    for suffix in ["руб.", "руб", "РУБ.", "РУБ", "р."] {
        if let Some(value) = s.strip_suffix(suffix) {
            return value.trim_end();
        }
    }
    s
}

fn price(s: &str) -> Option<i64> {
    let s = strip_money(s).trim_start_matches(['=', ':', ' ']);
    if s.contains(char::is_whitespace) {
        let raw = format!("_ {s}");
        let (prefix, n) = crate::expense::title_and_amount(&raw)?;
        return (prefix == "_").then_some(n);
    }
    kopecks(s)
}

fn quantity(s: &str) -> Option<i64> {
    let s = s
        .trim_end_matches("шт.")
        .trim_end_matches("шт")
        .trim_end_matches("кг")
        .trim();
    if s.ends_with(['.', ',']) {
        return None;
    }
    let (a, b) = s.split_once(['.', ',']).unwrap_or((s, ""));
    if a.is_empty() || b.len() > 3 || !a.bytes().chain(b.bytes()).all(|c| c.is_ascii_digit()) {
        return None;
    }
    let units = a.parse::<i64>().ok()?.checked_mul(1000)?;
    let fraction = if b.is_empty() {
        0
    } else {
        b.parse::<i64>().ok()? * 10i64.pow(3 - b.len() as u32)
    };
    units.checked_add(fraction).filter(|n| *n > 0)
}

fn name(s: &str) -> Option<&str> {
    let s = s.trim().trim_end_matches(['=', ':', ' ']);
    let s = if let Some((n, rest)) = s.split_once(' ')
        && n.ends_with(['.', ')'])
        && n[..n.len() - 1].parse::<u16>().is_ok()
    {
        rest.trim()
    } else {
        s
    };
    (!s.is_empty() && s.chars().count() <= 100 && !s.chars().any(char::is_control)).then_some(s)
}

fn product(title: &str, qty: &str, unit: &str, printed: Option<i64>) -> Option<Item> {
    let quantity = quantity(qty)?;
    let unit_price = price(unit)?;
    let gross = (i128::from(quantity) * i128::from(unit_price) + 500) / 1000;
    let gross = i64::try_from(gross).ok()?;
    let subtotal = printed.unwrap_or(gross);
    if subtotal == 0 || subtotal > gross {
        return None;
    }
    Some(Item {
        title: name(title)?.into(),
        quantity,
        unit_price,
        subtotal,
        category: None,
        remember: false,
    })
}

fn table_row(line: &str, price_first: bool) -> Option<Item> {
    let mut parts = strip_money(line).rsplitn(4, ' ');
    let subtotal = price(parts.next()?)?;
    let second = parts.next()?;
    let first = parts.next()?;
    let title = parts.next()?;
    let (qty, unit) = if price_first {
        (second, first)
    } else {
        (first, second)
    };
    product(title, qty, unit, Some(subtotal))
}

pub(super) fn item(line: &str) -> Option<Item> {
    let line = strip_money(line);
    let (body, printed) = match line.rsplit_once('=') {
        Some((body, sum)) => (body.trim(), Some(price(sum)?)),
        None => (line, None),
    };
    // A numeric multiplier may be attached to the numbers. Do not split words like «Хлеб».
    if let Some((left, right)) = body.rsplit_once(['x', 'х', 'Х', 'X', '*', '×'])
        && right.trim_start().starts_with(|c: char| c.is_ascii_digit())
        && let Some((title, first)) = left
            .trim_end()
            .trim_end_matches("шт.")
            .trim_end_matches("шт")
            .trim_end_matches("кг")
            .trim_end()
            .rsplit_once(char::is_whitespace)
        && first.starts_with(|c: char| c.is_ascii_digit())
    {
        let right = right.trim();
        let (right, printed) = if printed.is_none()
            && let Some((value, sum)) = right.split_once(' ')
            && price(sum).is_some()
        {
            (value, price(sum))
        } else {
            (right, printed)
        };
        let has_unit = |value: &str| {
            ["шт", "кг", "шт."]
                .iter()
                .any(|s| value.trim_end().ends_with(s))
        };
        let price_first = !has_unit(left)
            && (has_unit(right)
                || kopecks(right).is_none()
                || (first.contains([',', '.'])
                    && !right.contains([',', '.'])
                    && kopecks(first) > kopecks(right)));
        return if price_first {
            product(title, right, first, printed)
        } else {
            product(title, first, right, printed)
        };
    }
    let (title, subtotal) = if let Some(value) = printed {
        (body, value)
    } else {
        crate::expense::title_and_amount(body)?
    };
    Some(Item {
        title: name(title)?.into(),
        quantity: 1000,
        unit_price: subtotal,
        subtotal,
        category: None,
        remember: false,
    })
}

// Some fiscal PDFs put a numbered title and its calculation on separate lines.
// "Цена * Кол" specifies the order even when both operands are integers.
fn calculation(line: &str) -> Option<&str> {
    let (label, rest) = line.split_once(['*', '×'])?;
    if label.trim().to_lowercase() != "цена" {
        return None;
    }
    let (count, values) = rest.trim_start().split_once(char::is_whitespace)?;
    matches!(
        count.trim_end_matches('.').to_lowercase().as_str(),
        "кол" | "кол-во" | "количество"
    )
    .then_some(values.trim())
}

fn numbered_title(line: &str) -> Option<&str> {
    let rest = line.trim_start_matches(|c: char| c.is_ascii_digit());
    if rest.len() == line.len() {
        return None;
    }
    let title = rest.trim_start().strip_prefix(['.', ')'])?.trim_start();
    Some(
        title
            .strip_prefix("[М]")
            .or_else(|| title.strip_prefix("[M]"))
            .unwrap_or(title)
            .trim_start(),
    )
}

fn calculated_item(title: &str, values: &str) -> Option<Item> {
    let (operands, subtotal) = values.split_once('=')?;
    let (unit, qty) = operands.split_once(['*', '×', 'x', 'х'])?;
    product(title, qty.trim(), unit.trim(), Some(price(subtotal)?))
}

fn push_item(items: &mut Vec<Item>, product: Item) -> Result<(), &'static str> {
    if items.len() >= MAX_ITEMS {
        return Err("В одном чеке допустимо до 100 позиций.");
    }
    items.push(product);
    Ok(())
}

fn fiscal_fields(line: &str, fields: &mut [Option<String>; 3]) -> Result<bool, &'static str> {
    let mut parts = line.split([' ', ':', '№', '=']).filter(|p| !p.is_empty());
    let mut found = false;
    while let Some(label) = parts.next() {
        let i = match label {
            "фн" => 0,
            "фд" => 1,
            "фп" | "фпд" => 2,
            _ => continue,
        };
        found = true;
        if let Some(n) = parts
            .next()
            .filter(|n| n.len() <= 20 && n.bytes().all(|c| c.is_ascii_digit()))
        {
            let code = n.trim_start_matches('0');
            if code.is_empty() {
                continue;
            }
            if fields[i].as_deref().is_some_and(|v| v != code) {
                return Err(INVALID);
            }
            fields[i] = Some(code.into());
        }
    }
    Ok(found)
}

fn after<'a>(s: &'a str, labels: &[&str]) -> Option<&'a str> {
    labels.iter().find_map(|label| {
        s.strip_prefix(label)
            .filter(|tail| tail.is_empty() || tail.starts_with([' ', ':', '=']))
            .map(|tail| tail.trim_start_matches([' ', ':', '=']))
    })
}

pub fn parse(
    input: &str,
    source: &str,
    supplied_date: Option<String>,
) -> Result<(Entry, Receipt), &'static str> {
    let mut day = supplied_date;
    let mut shop = None;
    let mut fields = [None, None, None];
    let mut total = None;
    let mut discount = 0i64;
    let mut items = Vec::new();
    let mut skipped = 0;
    let labelled = input
        .lines()
        .any(|line| calculation(line).is_some_and(|s| s.contains('=')));
    let mut previous: Option<String> = None;
    let mut table = None;
    let mut total_label = None;
    let mut waiting_for_total = false;
    for raw in input.lines() {
        let line = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.is_empty() || line.chars().all(|c| matches!(c, '-' | '=' | '_' | ' ')) {
            continue;
        }
        if waiting_for_total {
            total = Some(price(&line).ok_or(TOTAL)?);
            waiting_for_total = false;
            continue;
        }
        let lower = line.to_lowercase();
        // The form type is not the fiscal document number.
        if after(&lower, &["код формы фд"]).is_some() {
            continue;
        }
        if lower.contains("возврат")
            || lower == "расход"
            || lower.starts_with("кассовый чек расход")
        {
            return Err("Поддерживаются только покупки. Возвраты и выплаты пока не учитываются.");
        }
        if let Some(d) = line.split_whitespace().find_map(date) {
            if day.is_none() {
                day = Some(d)
            }
            if shop.is_none()
                && let Some(first) = line.split_whitespace().next()
                && date(first).is_some()
            {
                let rest = line[first.len()..].trim_start_matches([' ', '·']);
                if rest.chars().next().is_some_and(char::is_alphabetic) {
                    shop = name(rest).map(str::to_owned);
                }
            }
            fiscal_fields(&lower, &mut fields)?;
            if total.is_some() && lower.contains("кассовый чек") {
                return Err(TOTAL);
            }
            continue;
        }
        if lower.starts_with("дата") {
            continue;
        }
        if fiscal_fields(&lower, &mut fields)? || line.contains('@') {
            continue;
        }
        if let Some(value) = after(
            &lower,
            &[
                "итого к оплате",
                "итого",
                "итог",
                "к оплате",
                "всего к оплате",
            ],
        ) {
            if value.is_empty() && total.is_none() {
                waiting_for_total = true;
                total_label = Some(lower.trim_end_matches([' ', ':', '=']).to_owned());
                continue;
            }
            let value = price(value).ok_or(TOTAL)?;
            let label = lower.split([' ', ':', '=']).next().unwrap_or_default();
            if total.is_some_and(|n| n != value) || total_label.as_deref() == Some(label) {
                return Err(TOTAL);
            }
            total_label = Some(label.to_owned());
            total = Some(value);
            continue;
        }
        if total.is_some() {
            if lower.starts_with("кассовый чек") {
                return Err(TOTAL);
            }
            continue;
        }
        if let Some(col) = lower.find("кол-во").or_else(|| lower.find("количество"))
            && let Some(unit) = lower.find("цена")
            && lower.contains("сумма")
        {
            table = Some(unit < col);
            continue;
        }
        if let Some(value) = after(
            &lower,
            &["скидка по чеку", "скидка на чек", "скидка", "скидки"],
        ) {
            let value = value.trim_start_matches(['-', '−', ' ']);
            if !matches!(value, "0" | "0.00" | "0,00") {
                discount = discount
                    .checked_add(price(value).ok_or(INVALID)?)
                    .ok_or(INVALID)?;
            }
            continue;
        }
        if after(&lower, &["место расчетов", "место расчётов"]).is_some()
        {
            let place = line
                .splitn(3, ' ')
                .nth(2)
                .unwrap_or_default()
                .trim_start_matches([':', ' ']);
            shop = name(place).map(str::to_owned);
            continue;
        }
        if let Some((label, value)) = line.split_once(':')
            && matches!(label.trim().to_lowercase().as_str(), "магазин" | "продавец")
        {
            shop = Some(name(value).ok_or(INVALID)?.to_owned());
            continue;
        }
        if labelled {
            if let Some(values) = calculation(&lower) {
                let title = previous.take().ok_or(INVALID)?;
                push_item(&mut items, calculated_item(&title, values).ok_or(INVALID)?)?;
            } else if let Some(title) = numbered_title(&line) {
                if previous.is_some() {
                    return Err(INVALID);
                }
                previous = Some(title.to_owned());
            } else if let Some(title) = &mut previous {
                // A long product name may wrap onto the next line in the PDF.
                title.push(' ');
                title.push_str(&line);
            }
            continue;
        }
        if [
            "кассовый чек",
            "приход",
            "кассир",
            "смена",
            "инн",
            "адрес",
            "рн ккт",
            "ккт",
            "ндс",
            "сумма ндс",
            "без ндс",
            "телефон покупателя",
            "телефон клиента",
            "телефон:",
            "тел. ",
            "почта покупателя",
            "телефон или",
            "покупатель",
            "эл. адрес",
            "e-mail",
            "электронная почта",
            "сайт",
            "система налогообложения",
            "наименование",
            "цена",
            "наличными",
            "безналичными",
            "промежуточный итог",
            "оплата",
            "чек №",
            "www.",
            "http",
        ]
        .iter()
        .any(|key| lower.starts_with(key))
        {
            continue;
        }
        let parse_line = |s: &str| {
            table
                .and_then(|order| table_row(s, order))
                .or_else(|| item(s))
        };
        let parsed = if let Some(prev) = previous.take() {
            if line.starts_with(|c: char| c.is_ascii_digit() || c == '=')
                && !line
                    .split_once(' ')
                    .is_some_and(|(n, _)| n.ends_with(['.', ')']))
            {
                parse_line(&format!("{prev} {line}"))
            } else {
                if shop.is_none() && items.is_empty() {
                    shop = Some(prev)
                } else {
                    skipped += 1
                }
                parse_line(&line)
            }
        } else {
            parse_line(&line)
        };
        if let Some(product) = parsed {
            push_item(&mut items, product)?;
        } else if let Some(title) = name(&line) {
            previous = Some(title.to_owned());
        } else {
            skipped += 1
        }
    }
    if previous.is_some() {
        if labelled {
            return Err(INVALID);
        }
        skipped += 1
    }
    let total = total.ok_or(TOTAL)?;
    let date = day.ok_or(DATE)?;
    if items.is_empty() {
        return Err(INVALID);
    }
    let fiscal = match fields {
        [Some(a), Some(b), Some(c)] => Some(format!("{a}:{b}:{c}")),
        _ => None,
    };
    let entry = Entry {
        title: shop.unwrap_or_else(|| "Чек".to_owned()),
        date,
        kopecks: total,
        category: None,
    };
    let mut receipt = Receipt {
        source: source.into(),
        items,
        fiscal,
        discount,
        skipped,
    };
    // Some receipts repeat the savings below prices already reduced at the till.
    if receipt.subtotal() == i128::from(total) {
        receipt.discount = 0
    }
    Ok((entry, receipt))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(input: &str) -> (Entry, Receipt) {
        parse(input, "текст", None).unwrap()
    }

    #[test]
    fn russian_multiline_units_fractional_weights_and_printed_discounts() {
        let (header, r) = read(
            "Кассовый чек\nМагазин у дома\nДата: 03.12.2026 15:23\nИНН 123456\n1. Молоко\n2 шт. x 45,00 = 89,90\nНДС 10% 8,17\n2) Хлеб 54,50 * 1 =54,50\nЯблоки 0,625 кг × 160.00\nИТОГ: 244.40 руб.\nБезналичными 244,40\nФН: 12345\nФД № 004\nФП 123",
        );
        assert_eq!(header.date, "2026-12-03");
        assert_eq!(header.title, "Магазин у дома");
        assert_eq!(r.items.len(), 3);
        assert_eq!(r.fiscal.as_deref(), Some("12345:4:123"));
        assert_eq!(r.difference(&header), 0);
        for (i, (title, qty, unit, sum)) in [
            ("Молоко", 2000, 4500, 8990),
            ("Хлеб", 1000, 5450, 5450),
            ("Яблоки", 625, 16000, 10000),
        ]
        .into_iter()
        .enumerate()
        {
            let row = &r.items[i];
            assert_eq!(
                (
                    row.title.as_str(),
                    row.quantity,
                    row.unit_price,
                    row.subtotal
                ),
                (title, qty, unit, sum)
            );
        }
        assert_eq!(item("Яблоки 0.125 × 2.04").unwrap().subtotal, 26);
        assert_eq!(item("Яблоки 1,5 кг × 200").unwrap().quantity, 1500);
    }

    #[test]
    fn numbered_fiscal_pdf_keeps_repeated_items_and_ignores_service_fields() {
        let input = r#"ООО Тест
Адрес магазина 123
Дата | Время                     05.01.2026 | 12:00
Место расчетов                   Магазин у дома
Смена №                          42
Чек №                            7
КАССОВЫЙ ЧЕК
приход
1 . [М] Молоко 1 л
Цена * Кол                       60.00 * 2 шт. = 120.00
НДС 10%
Способ расчета                   Полный расчет
Предмет расчета                  ТМ
2 . [М] Молоко 1 л
Цена * Кол                       60.00 * 1 шт. = 60.00
3. Яблоки
   сезонные
Цена * Кол                       100.00 * 0.500 кг = 50.00
Итог                             230.00
Безналичные                      230.00
ФД                               321
ФН                               123
ФПД                              456
Код формы ФД                     3"#;
        let (entry, receipt) = parse(input, "PDF", None).unwrap();
        assert_eq!(entry.title, "Магазин у дома");
        assert_eq!(entry.date, "2026-01-05");
        assert_eq!(entry.kopecks, 23000);
        assert_eq!(receipt.difference(&entry), 0);
        assert_eq!(receipt.fiscal.as_deref(), Some("123:321:456"));
        assert_eq!(receipt.skipped, 0);
        assert_eq!(receipt.items.len(), 3);
        assert_eq!(receipt.items[0].title, "Молоко 1 л");
        assert_eq!(receipt.items[1].title, receipt.items[0].title);
        assert_eq!(receipt.items[0].unit_price, 6000);
        assert_eq!(receipt.items[0].quantity, 2000);
        assert_eq!(receipt.items[2].title, "Яблоки сезонные");
        assert_eq!(receipt.items[2].quantity, 500);
        assert!(parse(&format!("{input}\nФД 999"), "PDF", None).is_err());
    }

    #[test]
    fn numbered_items_require_a_calculation_and_preserve_total_mismatches() {
        let input = "2026-01-05\n1 . Чай\nЦена * Кол 80 * 2 шт. = 150\nИтог 155";
        let (entry, receipt) = read(input);
        assert_eq!(receipt.difference(&entry), -500);
        assert_eq!(receipt.items[0].unit_price, 8000);
        assert_eq!(receipt.items[0].quantity, 2000);
        for bad in [
            input.replace("1 . Чай", ""),
            input.replace("Итог", "2 . Хлеб\nИтог"),
            input.replace("80 *", "ошибка *"),
            input.replace("2 шт.", "0 шт."),
        ] {
            assert!(parse(&bad, "PDF", None).is_err());
        }
    }

    #[test]
    fn table_column_order_and_receipt_discount_are_accounted_for_once() {
        for table in [
            "Наименование Цена Кол-во Сумма\nХлеб 20,00 2 40,00",
            "Товар Количество Цена Сумма\nХлеб 2 20.00 40.00",
        ] {
            let (entry, r) = read(&format!("2026-12-03\n{table}\nСкидка -10,00\nК оплате 30"));
            assert_eq!(r.items[0].quantity, 2000);
            assert_eq!(r.items[0].unit_price, 2000);
            assert_eq!(r.difference(&entry), 0);
            assert_eq!(r.amounts().sum::<i64>(), 3000);
        }
        let (entry, r) = read("2026-12-03\nХлеб 30\nСкидка 10,00\nИтого 30");
        assert_eq!(r.discount, 0);
        assert_eq!(r.difference(&entry), 0);
        let (entry, r) = read("2026-12-03\nХлеб 10\nМолоко 10\nМыло 10\nСкидка -0,01\nИтого 29,99");
        assert_eq!(r.difference(&entry), 0);
        assert_eq!(r.amounts().collect::<Vec<_>>(), [1000, 999, 1000]);
    }

    #[test]
    fn missing_date_invalid_amounts_and_ambiguous_checks_are_rejected() {
        for input in [
            "Хлеб 55\nИтог 55",
            "2026-02-29\nХлеб 55\nИтог 55",
            "2026-12-01\nХлеб 55",
            "2026-12-01\nХлеб -55\nИтог 55",
            "2026-12-01\nВозврат прихода\nМыло 12\nИтого 12",
            "2026-12-01\nЧай 90\nИтого 90\nИтого 90",
            "2026-12-01\nЧай 90\nИтого 90\nК оплате 10",
            "2026-12-01\nХлеб 55\nИтог 55\nФД 1\nФД 2",
        ] {
            assert!(parse(input, "текст", None).is_err(), "{input}");
        }
        assert!(
            parse(
                &format!("2026-12-01\n{}Итого 101", "Хлеб 1\n".repeat(101)),
                "текст",
                None
            )
            .is_err()
        );
        for line in [
            "Мыло 1,0001 * 50",
            "Хлеб 10 × 92233720368547758.07",
            "Молоко 0 × 20",
            "Хлеб 2 x 10 = 25",
        ] {
            assert!(item(line).is_none(), "{line}");
        }
    }
}
