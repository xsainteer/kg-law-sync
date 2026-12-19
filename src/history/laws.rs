//! Какой закон создал каждую редакцию акта.

use std::collections::BTreeSet;

use anyhow::{Result, bail};

use super::{ActHistory, EditionData, EditionRef, RelatedAct};
use crate::convert::README;
use crate::law::{Law, find_laws};

/// У отменённого кодекса последняя редакция бывает помечена датой отменившего закона, хотя
/// тот старше прежних правок. Меняется в ней только баннер «УТРАТИЛ СИЛУ».
pub fn drop_status_edition(act: &mut ActHistory) {
    if let [.., prev, last] = &act.editions[..]
        && last.date < prev.date
    {
        let articles = |e: &EditionData| {
            let mut files = e.text.files.clone();
            files.remove(README);
            files
        };
        if articles(prev) == articles(last) {
            act.editions.pop();
        }
    }
}

/// Закон из баннера «УТРАТИЛ СИЛУ в соответствии с Законом КР ...».
pub fn repealed_by(act: &ActHistory) -> Option<Law> {
    let notices = act.editions.last()?.text.notices.values().flatten();
    notices
        .filter(|notice| notice.to_lowercase().starts_with("утра"))
        .find_map(|notice| find_laws(notice).first().copied())
}

/// Закон, которым создана каждая редакция: он есть в её пометках, но не было в прежних.
pub fn edition_laws(act: &ActHistory, warnings: &mut Vec<String>) -> Result<Vec<Law>> {
    let mut laws: Vec<Law> = Vec::new();
    for (i, edition) in act.editions.iter().enumerate() {
        if i == 0 {
            laws.push(Law {
                date: edition.date,
                number: act.number,
            });
            continue;
        }
        let date = edition.date;
        let where_ = format!("{} от {}", act.code, edition.name);
        // Номер иногда указан прямо в названии редакции.
        let named = edition
            .name
            .split_once('№')
            .and_then(|(_, n)| n.trim().parse().ok());
        let mentioned_in = |edition: &EditionData| -> BTreeSet<Law> {
            let notes = edition.text.notes.values().flatten();
            let notices = edition.text.notices.values().flatten();
            notes
                .chain(notices)
                .flat_map(|note| find_laws(note))
                .filter(|law| law.date == date && !laws.contains(law))
                .collect()
        };
        // Бывает, что закон забыли упомянуть и добавили пометку только в следующей редакции.
        let mentioned = act.editions[i..]
            .iter()
            .map(mentioned_in)
            .find(|laws| !laws.is_empty())
            .unwrap_or_default();
        let law = match (named, mentioned.len()) {
            (Some(number), _) => Law {
                date: edition.date,
                number,
            },
            (None, 1..) => {
                if mentioned.len() > 1 {
                    warnings.push(format!("{where_}: законов за день несколько, взят первый"));
                }
                *mentioned.first().expect("длина проверена")
            }
            // Если закон не тронул русский текст, остаётся список связанных актов.
            (None, 0) => {
                let names = act.references.iter().map(|r| &r.name);
                let found: BTreeSet<Law> = names
                    .filter(|name| name.starts_with("Закон"))
                    .filter_map(|name| find_laws(name).first().copied())
                    .filter(|law| law.date == date && !laws.contains(law))
                    .collect();
                let Some(law) = found.first() else {
                    bail!("{where_}: в пометках нет изменяющего закона за эту дату");
                };
                warnings.push(format!(
                    "{where_}: закона нет в пометках, из связанных актов взят {law} (всего {})",
                    found.len()
                ));
                *law
            }
        };
        if laws.last().is_some_and(|prev| *prev >= law) {
            bail!("{where_}: закон {law} не позже закона предыдущей редакции");
        }
        laws.push(law);
    }
    Ok(laws)
}

/// Название закона без даты и номера; у самого кодекса — название акта.
pub fn law_title(act: &ActHistory, step: EditionRef, law: Law) -> Option<String> {
    let name = if step.is_base() {
        &act.name
    } else {
        &related(act, law)?.name
    };
    let (_, title) = name.split_once(['"', '«', '“'])?;
    Some(title.trim().trim_end_matches(['"', '»', '”']).to_string())
}

/// Карточка изменяющего закона среди связанных актов.
pub fn related(act: &ActHistory, law: Law) -> Option<&RelatedAct> {
    act.references
        .iter()
        .find(|r| r.name.starts_with("Закон") && find_laws(&r.name).first() == Some(&law))
}
