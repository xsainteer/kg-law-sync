//! Тексты коммитов.

use std::collections::BTreeSet;

use chrono::NaiveDate;

use super::exceptions;
use super::in_force::{InForce, Pending};
use super::kind::capitalized;
use super::laws::related;
use super::names::{short_title, version_tag};
use super::{ActHistory, EditionRef, Successor, changes};
use crate::convert::file_label;
use crate::initiators::Initiative;
use crate::law::{Law, russian_date};

pub fn law_message(
    acts: &[ActHistory],
    law: Law,
    editions: &[EditionRef],
    pending: &[Pending],
    replaced: &[(usize, &Successor)],
    repealed: &[EditionRef],
    initiative: Option<&Initiative>,
) -> String {
    let base: Vec<String> = editions
        .iter()
        .filter(|step| step.is_base())
        .map(|step| short_title(&acts[step.act]))
        .collect();
    let base = base.join(", ");
    let base_act = editions.iter().find(|s| s.is_base()).map(|s| &acts[s.act]);
    let subject = match base_act {
        Some(act) if act.kind.single => code_title(act),
        // Закон КР от 30 июля 2002 года № 133 "О внутренней миграции" — как на сайте.
        Some(act) if act.kind.is_law() => {
            format!(
                "{} \"{}\"",
                code_title(act),
                super::names::quoted_title(&act.name)
            )
        }
        Some(act) => format!("{}: {base}", code_title(act)),
        None => {
            let names = |gone: bool| -> String {
                let names = editions.iter().filter(|s| repealed.contains(s) == gone);
                let name = |act: &ActHistory| match (gone, act.kind.words.title_acc) {
                    (false, Some(title)) => title.to_string(),
                    _ => short_title(act),
                };
                let names: Vec<String> = names.map(|s| name(&acts[s.act])).collect();
                names.join(", ")
            };
            let parts = [("изменения в", names(false)), ("утратил силу", names(true))];
            let parts: Vec<String> = parts
                .into_iter()
                .filter(|(_, names)| !names.is_empty())
                .map(|(what, names)| format!("{what} {names}"))
                .collect();
            format!("{}: {}", law.title(), parts.join("; "))
        }
    };

    let mut paragraphs = vec![subject];
    if let Some(day) = exceptions::referendum(law) {
        // Сама Конституция — «принята», закон о её изменении — «принят».
        let ending = if base_act.is_some_and(|act| act.kind.single) {
            "а"
        } else {
            ""
        };
        paragraphs.push(format!(
            "Принят{ending} референдумом (всенародным голосованием) {}.",
            russian_date(day)
        ));
    }
    if let Some(act) = base_act
        && act.adopted != law.date
    {
        paragraphs.push(format!(
            "На сайте нет первоначального текста: самый ранний дан по состоянию на {}.",
            russian_date(act.text_as_of.unwrap_or(law.date))
        ));
    }
    let soviet_base = base_act.is_some_and(|act| act.is_soviet());
    if law.kind == crate::law::Kind::Law
        && exceptions::referendum(law).is_none()
        && !soviet_base
        && let Some(former) = exceptions::former_parliament(law.date)
    {
        paragraphs.push(former.explanation.to_string());
    }
    let restoration = exceptions::restoration(law);
    if let Some(restoration) = restoration {
        paragraphs.push(restoration.explanation.to_string());
    }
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
                 До {} действует {} {}.",
                version_tag(&acts[successor.act]),
                successor.date.format("%d.%m.%Y"),
                acts[*old].kind.words.previous,
                base_law(&acts[*old])
            )
        } else {
            replacement(&acts[*old], &acts[successor.act], successor)
        });
    }
    for step in repealed {
        let act = &acts[step.act];
        let words = &act.kind.words;
        let what = format!("{} {} {}", short_title(act), base_law(act), words.removed);
        paragraphs.push(if act.kind.tagged {
            format!(
                "{what}, {} последняя версия — тег {}.",
                words.it,
                version_tag(act)
            )
        } else {
            format!("{what}.")
        });
    }
    for step in editions.iter().filter(|step| !repealed.contains(step)) {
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
    if let Some(restoration) = restoration {
        trailers.push(format!("Amending-Act: {}", restoration.source));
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
    Law::new(act.adopted, act.number)
}

/// «Кодекс КР от 28 октября 2021 года № 127»
fn code_title(act: &ActHistory) -> String {
    let country = if act.is_soviet() {
        "Киргизской ССР"
    } else {
        "КР"
    };
    format!("{} {country} {}", act.kind.title, base_law(act))
}

/// «Кодекс КР от 2 февраля 2017 года № 19 (Уголовный кодекс)»; у Конституции название уже
/// в начале.
fn full_title(act: &ActHistory) -> String {
    if act.kind.single {
        code_title(act)
    } else {
        format!("{} ({})", code_title(act), short_title(act))
    }
}

fn replacement(old: &ActHistory, new: &ActHistory, successor: &Successor) -> String {
    let words = &old.kind.words;
    let mut text = format!("Заменяет {} {}", words.previous_acc, base_law(old));
    // Иногда прежний кодекс отменён самим новым кодексом, а не отдельным законом.
    if let Some(repeal) = successor.repealed_by.filter(|law| *law != base_law(new)) {
        let participle = words.repealed_participle;
        text.push_str(&format!(", {participle} силу по Закону КР {repeal}"));
    }
    if !old.kind.tagged {
        return format!("{text}.");
    }
    let tag = version_tag(old);
    format!(
        "{text}.\n{} последняя версия — тег {tag}.",
        capitalized(words.it)
    )
}

/// Тег стоит на последнем коммите перед отменой кодекса, а тот обычно о другом законе. Без
/// своего описания GitHub показал бы у тега сообщение этого коммита.
pub fn tag_message(old: &ActHistory, reason: &str) -> String {
    format!(
        "{}: последняя версия\n\n{}.\n{reason}\n\n\
         Тег указывает на последний коммит перед этим, сам коммит может быть {}.\n",
        short_title(old),
        code_title(old),
        old.kind.about_another
    )
}

/// `in_force` — если новый кодекс вступил в силу позже, чем подписан.
pub fn replaced_reason(new: &ActHistory, in_force: Option<NaiveDate>) -> String {
    let term = in_force.map_or_else(String::new, |date| {
        format!(", действует с {}", russian_date(date))
    });
    format!(
        "{}: {}{term}.",
        capitalized(new.kind.words.replaced),
        full_title(new)
    )
}

pub fn repealed_reason(act: &ActHistory, law: Law) -> String {
    format!(
        "{}, {}: {}.",
        capitalized(act.kind.words.repealed),
        act.kind.no_successor,
        law.title()
    )
}

/// Прежний кодекс удаляется отдельным коммитом перед новым: иначе git считает новый текст
/// правкой старого, и `git blame` приписывает совпадающие строки, даже пустые, прежнему кодексу.
pub fn removal_message(old: &ActHistory, new: &ActHistory, in_branch: bool) -> String {
    let words = &old.kind.words;
    let place = if in_branch {
        format!(
            "Из ветки {} {} {} {}: ",
            version_tag(new),
            words.removed,
            words.previous,
            base_law(old)
        )
    } else {
        format!(
            "{} {} {}: ",
            capitalized(words.removed),
            words.previous,
            base_law(old)
        )
    };
    let place = if old.kind.single {
        place.trim_end_matches(": ").to_string()
    } else {
        place
    };
    let tag = if old.kind.tagged {
        format!(
            "Последняя версия {} — тег {}.\n",
            words.previous_gen,
            version_tag(old)
        )
    } else {
        String::new()
    };
    format!(
        "{place}{}\n\n\
         {} заменяет {}, следующим коммитом. Удаление вынесено в отдельный коммит, \
         чтобы `git blame` {} не приписывал {} совпадающие строки.\n{tag}",
        if old.kind.single {
            String::new()
        } else {
            short_title(old)
        },
        capitalized(words.it),
        full_title(new),
        new.kind.words.new_gen,
        words.previous_dat,
    )
}

/// Новый кодекс вступил в силу: его ветка вливается в `main`.
pub fn merge_message(acts: &[ActHistory], old: usize, successor: &Successor) -> String {
    let new = &acts[successor.act];
    format!(
        "Вступил в силу {}: {}\n\n\
         Слияние ветки {}.\n\n{}\n\nIn-force: {}\n",
        code_title(new),
        short_title(new),
        version_tag(new),
        replacement(&acts[old], new, successor),
        successor.date
    )
}

pub fn release_message(law: Law, date: NaiveDate, released: &[Pending]) -> String {
    let is_exact = released
        .iter()
        .any(|p| matches!(p.in_force, InForce::On(_)));
    if is_exact {
        return format!("Вступил в силу {}\n\nIn-force: {date}\n", law.title());
    }
    let terms: BTreeSet<String> = released.iter().map(|p| p.in_force.to_string()).collect();
    let terms = terms.into_iter().collect::<Vec<_>>().join("; ");
    format!(
        "Снята пометка о вступлении в силу: {}\n\n\
         Срок был: {terms}.\n\
         Точная дата неизвестна: с этого дня сайт не отмечает закон как не вступивший.\n",
        law.title()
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
