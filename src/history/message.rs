//! Тексты коммитов.

use std::collections::BTreeSet;

use chrono::NaiveDate;

use super::in_force::{InForce, Pending};
use super::laws::related;
use super::names::{short_title, version_tag};
use super::{ActHistory, EditionRef, Successor, changes};
use crate::convert::file_label;
use crate::initiators::Initiative;
use crate::law::Law;

pub fn law_message(
    acts: &[ActHistory],
    law: Law,
    editions: &[EditionRef],
    pending: &[Pending],
    replaced: &[(usize, &Successor)],
    initiative: Option<&Initiative>,
) -> String {
    let titles = |base: bool| -> String {
        let titles: Vec<String> = editions
            .iter()
            .filter(|step| step.is_base() == base)
            .map(|step| short_title(&acts[step.act]))
            .collect();
        titles.join(", ")
    };
    let base = titles(true);
    let subject = if base.is_empty() {
        format!("Закон КР {law}: изменения в {}", titles(false))
    } else {
        format!("Кодекс КР {law}: {base}")
    };

    let mut paragraphs = vec![subject];
    let related = editions
        .iter()
        .find_map(|step| related(&acts[step.act], law));
    if base.is_empty()
        && let Some(related) = related
    {
        paragraphs.push(related.name.trim().to_string());
    }
    for (old, successor) in replaced {
        paragraphs.push(if successor.in_branch {
            format!(
                "Ещё не вступил в силу, поэтому лежит в ветке {}.\n\
                 До {} действует прежний кодекс {}.",
                version_tag(&acts[successor.act]),
                successor.date.format("%d.%m.%Y"),
                base_law(&acts[*old])
            )
        } else {
            replacement(&acts[*old], successor)
        });
    }
    for step in editions {
        let act = &acts[step.act];
        let changes = changes(act, step.edition);
        let lines: Vec<String> = [
            ("Добавлено", &changes.added),
            ("Изменено", &changes.changed),
            ("Удалено", &changes.removed),
        ]
        .into_iter()
        .filter(|(_, files)| !files.is_empty())
        .map(|(label, files)| format!("{label}: {}", labels(files)))
        .collect();
        if !lines.is_empty() {
            let title = short_title(act);
            paragraphs.push(format!("{title}\n{}", lines.join("\n")));
        }
    }

    let mut trailers: Vec<String> = Vec::new();
    for step in editions.iter().filter(|step| step.is_base()) {
        if let Some(date) = acts[step.act].editions[step.edition].text.adopted {
            trailers.push(format!("Adopted: {date}"));
        }
    }
    if let Some(initiative) = initiative {
        trailers.push(format!("Initiated-by: {}", initiative.initiator));
        if !initiative.readings.is_empty() {
            let dates: Vec<String> = initiative.readings.iter().map(|d| d.to_string()).collect();
            trailers.push(format!("Readings: {}", dates.join(", ")));
        }
        trailers.push(format!("Initiator-Source: {}", initiative.source));
    }
    if let (true, Some(related)) = (base.is_empty(), related) {
        trailers.push(format!(
            "Amending-Act: https://cbd.minjust.gov.kg/{}",
            related.document_code
        ));
    }
    let mut terms: BTreeSet<String> = pending.iter().map(|p| p.in_force.to_string()).collect();
    let merges = replaced.iter().filter(|(_, s)| s.in_branch);
    terms.extend(merges.map(|(_, s)| s.date.to_string()));
    trailers.extend(terms.into_iter().map(|t| format!("In-force: {t}")));
    for step in editions {
        let act = &acts[step.act];
        let (code, id) = (&act.code, act.editions[step.edition].id);
        trailers.push(format!(
            "Source: https://cbd.minjust.gov.kg/{code}/edition/{id}/ru"
        ));
    }
    paragraphs.push(trailers.join("\n"));
    paragraphs.join("\n\n") + "\n"
}

/// Закон, которым принят сам кодекс.
fn base_law(act: &ActHistory) -> Law {
    Law {
        date: act.editions[0].date,
        number: act.number,
    }
}

fn replacement(old: &ActHistory, successor: &Successor) -> String {
    let mut text = format!("Заменяет прежний кодекс {}", base_law(old));
    if let Some(repeal) = successor.repealed_by {
        text.push_str(&format!(", утративший силу по Закону КР {repeal}"));
    }
    let tag = version_tag(old);
    format!("{text}.\nЕго последняя версия — тег {tag}.")
}

/// Новый кодекс вступил в силу: его ветка вливается в `main`.
pub fn merge_message(acts: &[ActHistory], old: usize, successor: &Successor) -> String {
    let new = &acts[successor.act];
    format!(
        "Вступил в силу Кодекс КР {}: {}\n\n\
         Слияние ветки {}.\n\n{}\n\nIn-force: {}\n",
        base_law(new),
        short_title(new),
        version_tag(new),
        replacement(&acts[old], successor),
        successor.date
    )
}

pub fn release_message(law: Law, date: NaiveDate, released: &[Pending]) -> String {
    let is_exact = released
        .iter()
        .any(|p| matches!(p.in_force, InForce::On(_)));
    if is_exact {
        return format!("Вступил в силу Закон КР {law}\n\nIn-force: {date}\n");
    }
    let terms: BTreeSet<String> = released.iter().map(|p| p.in_force.to_string()).collect();
    let terms = terms.into_iter().collect::<Vec<_>>().join("; ");
    format!(
        "Снята пометка о вступлении в силу: Закон КР {law}\n\n\
         Срок был: {terms}.\n\
         Точная дата неизвестна: с этого дня сайт не отмечает закон как не вступивший.\n"
    )
}

/// «статьи 58, 71¹; приложение 1»
fn labels(files: &[String]) -> String {
    let (articles, other): (Vec<_>, Vec<_>) = files
        .iter()
        .map(|f| file_label(f))
        .partition(|label| label.starts_with(|c: char| c.is_ascii_digit()));
    let mut parts = Vec::new();
    match articles.len() {
        0 => {}
        1 => parts.push(format!("статья {}", articles[0])),
        _ => parts.push(format!("статьи {}", articles.join(", "))),
    }
    parts.extend(other);
    parts.join("; ")
}
