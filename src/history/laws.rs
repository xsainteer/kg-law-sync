//! Какой закон создал каждую редакцию акта.

use std::collections::BTreeSet;

use anyhow::{Result, bail};

use super::{ActHistory, EditionData, EditionRef, RelatedAct};
use crate::convert::README;
use crate::law::{Law, find_laws};

/// У отменённого кодекса последняя редакция бывает помечена датой отменившего закона, хотя
/// тот старше прежних правок. Меняется в ней только баннер «УТРАТИЛ СИЛУ». У Конституций
/// такая редакция идёт по порядку, но статьи в ней те же: отмену покажет замена новой
/// Конституцией. Кодекс, отменённый без замены, удаляет как раз эта редакция, её оставляем.
pub fn drop_status_edition(act: &mut ActHistory) {
    if let [.., prev, last] = &act.editions[..] {
        let articles = |e: &EditionData| {
            let mut files = e.text.files.clone();
            files.remove(README);
            files
        };
        let notices = last.text.notices.values().flatten();
        let repealed = notices.map(|n| n.to_lowercase()).any(|n| {
            ["утратил силу", "утратила силу", "утратило силу"]
                .iter()
                .any(|s| n.starts_with(s))
        });
        let same = articles(prev) == articles(last);
        let out_of_order = last.date < prev.date && (repealed || same);
        if out_of_order || (act.kind.single && repealed && same) {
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
    // Показываем сразу все непонятные редакции акта, а не по одной за запуск.
    let mut problems: Vec<String> = Vec::new();
    for (i, edition) in act.editions.iter().enumerate() {
        if i == 0 {
            laws.push(Law::new(edition.date, act.number));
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
            (Some(number), _) => Law::new(edition.date, number),
            (None, 1..) => {
                // В пометках бывают опечатки в номере, в списке связанных актов — нет.
                let names = act.references.iter().map(|r| &r.name);
                let related: BTreeSet<Law> = names.flat_map(|name| find_laws(name)).collect();
                let confirmed: Vec<Law> = mentioned.intersection(&related).copied().collect();
                if let [law] = confirmed[..] {
                    law
                } else {
                    if mentioned.len() > 1 {
                        warnings.push(format!("{where_}: законов за день несколько, взят первый"));
                    }
                    *mentioned.first().expect("длина проверена")
                }
            }
            // Если закон не тронул русский текст, остаётся список связанных актов.
            (None, 0) => {
                let names = act.references.iter().map(|r| &r.name);
                let found: BTreeSet<Law> = names
                    .filter(|name| is_amending_act(name))
                    .filter_map(|name| find_laws(name).first().copied())
                    .filter(|law| law.date == date && !laws.contains(law))
                    .collect();
                if let Some(law) = found.first() {
                    warnings.push(format!(
                        "{where_}: закона нет в пометках, из связанных актов взят {law} (всего {})",
                        found.len()
                    ));
                    *law
                } else if let Some(law) = in_header(edition, date) {
                    // «изложена в Законе ... от 15 января 2007 года № 2»: Конституцию излагали
                    // заново целиком, и пометки под статьями не ставили.
                    law
                } else if let Some(law) = new_in_notes(&act.editions[..=i], &laws) {
                    warnings.push(format!(
                        "{where_}: дата редакции неверна, по новой пометке это {law}"
                    ));
                    law
                } else if let Some(law) = repealed_by(act)
                    .filter(|law| i + 1 == act.editions.len() && !laws.contains(law))
                {
                    // Редакцию с баннером «УТРАТИЛ СИЛУ в соответствии с Законом ...» Минюст
                    // датирует днём, когда внёс её, а не днём закона.
                    warnings.push(format!(
                        "{where_}: дата редакции неверна, по баннеру это {law}"
                    ));
                    law
                } else {
                    problems.push(format!(
                        "{where_}: в пометках нет изменяющего закона за эту дату"
                    ));
                    continue;
                }
            }
        };
        if laws.contains(&law) {
            problems.push(format!("{where_}: закон {law} уже создал другую редакцию"));
        }
        // Редакции одного дня бывают переставлены местами.
        if laws.last().is_some_and(|prev| *prev > law) {
            if laws[0] >= law || laws.last().is_some_and(|prev| prev.date != law.date) {
                problems.push(format!(
                    "{where_}: закон {law} раньше закона предыдущей редакции"
                ));
            } else {
                warnings.push(format!("{where_}: редакции одного дня переставлены"));
            }
        }
        laws.push(law);
    }
    if !problems.is_empty() {
        bail!("{}", problems.join("\n"));
    }
    laws.sort();
    Ok(laws)
}

/// Не у каждого закона на сайте есть своя редакция: два закона одного дня дают одну, а иногда
/// правка просто видна только в следующей. Такому закону добавляем редакцию с прежним текстом,
/// а его изменения переносит в неё чистка — по пометкам под статьями.
pub fn add_missing_editions(act: &mut ActHistory, laws: &mut Vec<Law>, warnings: &mut Vec<String>) {
    let mut seen: BTreeSet<Law> = laws.iter().copied().collect();
    seen.extend(article_laws(&act.editions[0]));
    let mut missing: Vec<(Law, usize)> = Vec::new();
    for i in 1..act.editions.len() {
        let edition = &act.editions[i];
        // В пометках под статьями бывают опечатки, поэтому закон должен быть и в шапке.
        let listed: BTreeSet<Law> = edition
            .text
            .notes
            .get(README)
            .into_iter()
            .flatten()
            .chain(act.references.iter().map(|r| &r.name))
            .flat_map(|note| find_laws(note))
            .collect();
        let next = laws.get(i + 1);
        for law in article_laws(edition) {
            let in_order = law > laws[i - 1] && next.is_none_or(|next| law < *next);
            if seen.insert(law) && in_order && listed.contains(&law) {
                missing.push((law, i));
            }
        }
    }
    for (law, source) in &missing {
        let code = &act.code;
        let name = &act.editions[*source].name;
        warnings.push(format!(
            "{code}: у закона {law} нет своей редакции, его изменения взяты из редакции {name}"
        ));
    }
    let originals = act.editions.clone();
    for (law, source) in missing {
        let at = laws.partition_point(|other| *other < law);
        let mut edition = originals[source].clone();
        edition.date = law.date;
        let notices = std::mem::take(&mut edition.text.notices);
        edition.text = act.editions[at - 1].text.clone();
        edition.text.notices = notices;
        laws.insert(at, law);
        act.editions.insert(at, edition);
    }
}

/// Решение суда вернуло прежнюю редакцию: у него своей редакции на сайте нет, поэтому она
/// собирается из прежней. Ставится после чистки, иначе чистка сочла бы откат правок опечаткой.
pub fn add_restored_editions(act: &mut ActHistory, laws: &mut Vec<Law>) {
    let restorations: Vec<_> = super::exceptions::restorations(&act.code).collect();
    for (decided, restored) in restorations {
        let Some(source) = act.editions.iter().find(|e| e.date == restored) else {
            continue;
        };
        let mut edition = source.clone();
        edition.date = decided;
        // Баннер «УТРАТИЛА СИЛУ» прежней редакции к возвращённому тексту не относится.
        edition.text.notices.clear();
        let law = Law::court(decided);
        let at = laws.partition_point(|other| *other < law);
        laws.insert(at, law);
        act.editions.insert(at, edition);
    }
}

/// Единственный закон с датой редакции в шапке её текста.
fn in_header(edition: &EditionData, date: chrono::NaiveDate) -> Option<Law> {
    let header = edition.text.files.get(README)?;
    let laws: BTreeSet<Law> = find_laws(header)
        .into_iter()
        .filter(|law| law.date == date)
        .collect();
    match laws.len() {
        1 => laws.first().copied(),
        _ => None,
    }
}

/// Законы из пометок под статьями, без шапки акта.
fn article_laws(edition: &EditionData) -> BTreeSet<Law> {
    let notes = edition.text.notes.iter();
    notes
        .filter(|(name, _)| *name != README)
        .flat_map(|(_, notes)| notes)
        .flat_map(|note| find_laws(note))
        .collect()
}

fn is_amending_act(name: &str) -> bool {
    ["Закон", "Декрет", "Решение Конституционного суда", "Кодекс"]
        .iter()
        .any(|kind| name.starts_with(kind))
}

/// Единственный закон, который впервые упомянут в последней из редакций.
fn new_in_notes(editions: &[EditionData], known: &[Law]) -> Option<Law> {
    let mentioned = |e: &EditionData| -> BTreeSet<Law> {
        let notes = e.text.notes.values().flatten();
        notes.flat_map(|note| find_laws(note)).collect()
    };
    let (last, before) = editions.split_last()?;
    let mut new = mentioned(last);
    for edition in before {
        for law in mentioned(edition) {
            new.remove(&law);
        }
    }
    let previous = known.last()?;
    new.retain(|law| law > previous);
    match new.len() {
        1 => new.pop_first(),
        _ => None,
    }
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
        .find(|r| is_amending_act(&r.name) && find_laws(&r.name).first() == Some(&law))
}
