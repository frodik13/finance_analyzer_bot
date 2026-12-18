use std::fmt::Write;

use jiff::civil::Date;
use rusqlite::{Connection, Result};
use serde_json::{Value, json};

use super::Reply;
use crate::report::{self, Period};

pub const RANGE_HELP: &str = "Отправьте /report 2026-12-01 2026-12-07. Обе даты включаются. Начальная дата должна быть не позже конечной.";
const PAGE: usize = 12;

fn data(period: Period, detailed: bool, page: usize) -> String {
    format!(
        "report:{}:{}:{}:{page}",
        period.start,
        period.end,
        u8::from(detailed)
    )
}

pub fn menu(reply: &mut Reply, today: Date) {
    let Some(week) = Period::week(today) else {
        reply.text = RANGE_HELP.into();
        return;
    };
    let day = Period {
        start: today,
        end: today,
    };
    let month = Period::month(today);
    reply.text = format!("За какой период показать расходы?\n\n{RANGE_HELP}");
    reply.markup = Some(json!({"inline_keyboard":[
        [{"text":"Сегодня","callback_data":data(day,false,0)},
         {"text":"Эта неделя","callback_data":data(week,false,0)}],
        [{"text":"Этот месяц","callback_data":data(month,false,0)},
         {"text":"Свои даты","callback_data":"report:custom"}]
    ]}));
}

pub fn parse(data: &str) -> Option<(Period, bool, usize)> {
    let mut fields = data.split(':');
    let period = Period::parse(fields.next()?, fields.next()?)?;
    let detailed = match fields.next()? {
        "1" => true,
        "0" => false,
        _ => return None,
    };
    let page = fields.next()?.parse::<u32>().ok()? as usize;
    fields.next().is_none().then_some((period, detailed, page))
}

pub fn show(
    db: &Connection,
    period: Period,
    detailed: bool,
    page: usize,
) -> Result<(String, Value)> {
    let summary = report::summarize(db, period, detailed)?;
    let mut text = format!(
        "Расходы · {} — {}\nЗаписей — {}\nВсего — {}\n",
        period.start,
        period.end,
        summary.count,
        report::money(summary.total)
    );
    let pages = summary.rows.len().div_ceil(PAGE).max(1);
    let page = page.min(pages - 1);
    if summary.rows.is_empty() {
        text.push_str("\nЗа этот период подтверждённых расходов нет.");
    } else {
        text.push_str(if detailed {
            "\nС подкатегориями\n"
        } else {
            "\nПо категориям\n"
        });
        for (label, amount) in summary.rows.iter().skip(page * PAGE).take(PAGE) {
            let _ = writeln!(
                text,
                "{label} · {} · {}",
                report::money(*amount),
                report::share(*amount, summary.total)
            );
        }
    }
    let mut buttons = vec![];
    if pages > 1 {
        let _ = write!(text, "\nСтраница {} из {pages}", page + 1);
        let mut nav = vec![];
        if page > 0 {
            nav.push(json!({"text":"← Назад","callback_data":data(period,detailed,page-1)}));
        }
        if page + 1 < pages {
            nav.push(json!({"text":"Далее →","callback_data":data(period,detailed,page+1)}));
        }
        buttons.push(nav);
    }
    if summary.count > 0 {
        let toggle = if detailed {
            "Свернуть подкатегории"
        } else {
            "Раскрыть подкатегории"
        };
        buttons.push(vec![
            json!({"text":toggle,"callback_data":data(period,!detailed,0)}),
        ]);
    }
    Ok((text, json!({"inline_keyboard":buttons})))
}
