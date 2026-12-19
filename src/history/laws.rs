//! Какой закон создал каждую редакцию акта.

use std::collections::BTreeSet;

use anyhow::{Result, bail};

use super::{ActHistory, EditionData, RelatedAct};
use crate::law::{Law, find_laws};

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
            (None, 0) => bail!("{where_}: в пометках нет изменяющего закона за эту дату"),
        };
        if laws.last().is_some_and(|prev| *prev >= law) {
            bail!("{where_}: закон {law} не позже закона предыдущей редакции");
        }
        laws.push(law);
    }
    Ok(laws)
}

/// Карточка изменяющего закона среди связанных актов.
pub fn related(act: &ActHistory, law: Law) -> Option<&RelatedAct> {
    act.references
        .iter()
        .find(|r| r.name.starts_with("Закон") && find_laws(&r.name).first() == Some(&law))
}
