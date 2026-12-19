//! Чистка истории статей: какие отличия редакций сделал закон, а какие — набор текста.
//!
//! Старые редакции набирали по-разному, а часть распознали сканером с ошибками
//! («Пратштрлъгттюм»). Без чистки `git blame` приписывал бы эти отличия закону, создавшему
//! редакцию. Три правила:
//!
//! 1. Изменение относится к закону из новой пометки под статьёй, даже если сайт поместил его
//!    в соседнюю редакцию.
//! 2. Если пометки нет и слова те же, остаётся прежний текст.
//! 3. Правка, которую одна из следующих редакций отменила без пометки о законе, — опечатка,
//!    остаётся прежний текст.

use std::collections::{BTreeMap, BTreeSet};

use similar::{Algorithm, DiffOp, capture_diff_slices};

use crate::convert::{Converted, README};
use crate::law::{Law, find_laws};

/// Статья в одной редакции.
struct Version {
    text: Option<String>,
    /// Законы из пометок под статьёй.
    laws: BTreeSet<Law>,
    /// В этой редакции у статьи появилась пометка о новом законе.
    marked: bool,
}

/// `laws[i]` — закон, создавший `editions[i]`.
pub fn clean(editions: &mut [&mut Converted], laws: &[Law]) {
    let names: BTreeSet<String> = editions
        .iter()
        .flat_map(|e| e.files.keys().cloned())
        .collect();
    for name in names {
        let versions = versions(editions, &name);
        for (edition, text) in editions.iter_mut().zip(clean_file(&versions, laws)) {
            match text {
                Some(text) => edition.files.insert(name.clone(), text),
                None => edition.files.remove(&name),
            };
        }
    }
}

fn versions(editions: &[&mut Converted], name: &str) -> Vec<Version> {
    let mut versions: Vec<Version> = Vec::with_capacity(editions.len());
    for edition in editions {
        // В README пометка одна на весь акт и растёт с каждым законом.
        let notes = edition.notes.get(name).filter(|_| name != README);
        let laws: BTreeSet<Law> = notes
            .into_iter()
            .flatten()
            .flat_map(|note| find_laws(note))
            .collect();
        versions.push(Version {
            text: edition.files.get(name).cloned(),
            marked: versions
                .last()
                .is_some_and(|prev| !laws.is_subset(&prev.laws)),
            laws,
        });
    }
    versions
}

fn clean_file(versions: &[Version], laws: &[Law]) -> Vec<Option<String>> {
    let index: BTreeMap<Law, usize> = laws.iter().enumerate().map(|(i, law)| (*law, i)).collect();
    let mut kept = vec![versions[0].text.clone()];
    // Пометки, чьи изменения уже учтены.
    let mut seen = versions[0].laws.clone();
    for (e, version) in versions.iter().enumerate().skip(1) {
        let previous = kept[e - 1].clone();
        let (Some(old), Some(new)) = (&previous, &version.text) else {
            seen.extend(&version.laws);
            kept.push(version.text.clone());
            continue;
        };
        let targets: BTreeSet<usize> = version
            .laws
            .difference(&seen)
            .filter_map(|law| index.get(law).copied())
            .collect();
        // Закон принят позже: изменение подождёт его редакции.
        if targets.first().is_some_and(|first| *first > e) {
            kept.push(previous);
            continue;
        }
        seen.extend(&version.laws);
        let text = merge(old, new, !targets.is_empty(), &versions[e + 1..]);
        kept.push(Some(text));
        // Закон принят раньше, чем изменение попало на сайт.
        if let Some(&target) = targets.last()
            && target > 0
            && target < e
            && kept[target - 1..e].iter().all(|text| *text == previous)
        {
            let text = kept[e].clone();
            kept[target..e].fill(text);
        }
    }
    kept
}

/// Новый текст, в котором абзацы, отличающиеся только набором, взяты из старого.
fn merge(old: &str, new: &str, marked: bool, later: &[Version]) -> String {
    if old == new || (!marked && letters(old) == letters(new)) {
        return old.to_string();
    }
    let old: Vec<&str> = old.trim_end().split("\n\n").collect();
    let new: Vec<&str> = new.trim_end().split("\n\n").collect();
    let keys =
        |paragraphs: &[&str]| -> Vec<String> { paragraphs.iter().map(|p| letters(p)).collect() };
    let (old_keys, new_keys) = (keys(&old), keys(&new));

    let mut out: Vec<&str> = Vec::with_capacity(new.len());
    for op in capture_diff_slices(Algorithm::Myers, &old_keys, &new_keys) {
        let (a, b) = (&old[op.old_range()], &new[op.new_range()]);
        if old_keys[op.old_range()].concat() == new_keys[op.new_range()].concat()
            && (!marked || (a != b && is_restored(a, later)))
        {
            // Те же слова, разве что иначе разбитые на абзацы.
            out.extend(a);
        } else if a.len() == b.len() {
            for (a, b) in a.iter().zip(b) {
                let same = !marked && letters(a) == letters(b);
                out.push(if same || is_typo(a, b, marked, later) {
                    a
                } else {
                    b
                });
            }
        } else if is_typo(&a.join(" "), &b.join(" "), marked, later) {
            out.extend(a);
        } else {
            out.extend(b);
        }
    }
    out.join("\n\n") + "\n"
}

/// Абзацы снова появились в точности такими же, и пометки о законе при этом не было.
fn is_restored(paragraphs: &[&str], later: &[Version]) -> bool {
    let text = paragraphs.join("\n\n");
    returned(later, true, |later| later.contains(&text))
}

/// Все отличия слов отменены одной из следующих редакций.
fn is_typo(old: &str, new: &str, marked: bool, later: &[Version]) -> bool {
    let (old, new) = (words(old), words(new));
    let mut found = false;
    for op in capture_diff_slices(Algorithm::Myers, &old, &new) {
        if matches!(op, DiffOp::Equal { .. }) {
            continue;
        }
        let (a, b) = (op.old_range(), op.new_range());
        if old[a.clone()].concat() == new[b.clone()].concat() {
            continue;
        }
        // Вместе с соседними словами: «пункте 6 настоящей».
        let context = |words: &[String], start: usize, end: usize| {
            let range = start.saturating_sub(1)..(end + 1).min(words.len());
            format!(" {} ", words[range].join(" "))
        };
        let (a, b) = (context(&old, a.start, a.end), context(&new, b.start, b.end));
        let undone = returned(later, marked, |later| {
            let later = format!(" {} ", words(later).join(" "));
            later.contains(&a) && !later.contains(&b)
        });
        if !undone {
            return false;
        }
        found = true;
    }
    found
}

/// Вернулся ли прежний текст. Если правку сделал закон (`strict`), вернуть текст мог и другой
/// закон, и тогда обе правки настоящие.
fn returned(later: &[Version], strict: bool, matches: impl Fn(&str) -> bool) -> bool {
    later
        .iter()
        .find(|v| v.text.as_deref().is_some_and(&matches))
        .is_some_and(|v| !strict || !v.marked)
}

/// Буквы и цифры подряд: не зависят от пробелов, дефисов, кавычек и разбивки на абзацы.
fn letters(text: &str) -> String {
    words(text).concat()
}

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        // Латинская «N» вместо «№»; сам знак номера буквой не считается.
        .filter(|word| !word.is_empty() && *word != "N")
        .map(str::to_lowercase)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn law(number: u32) -> Law {
        let date = format!("{}-01-01", 2000 + number).parse().unwrap();
        Law { date, number }
    }

    /// Прогоняет одну статью; редакцию `i` создал закон № `i`, у редакции — текст и законы
    /// из пометок.
    fn run(editions: &[(&str, &[u32])]) -> Vec<String> {
        let laws: Vec<Law> = (0..editions.len() as u32).map(law).collect();
        let mut versions: Vec<Version> = Vec::new();
        for (text, noted) in editions {
            let laws: BTreeSet<Law> = noted.iter().copied().map(law).collect();
            versions.push(Version {
                text: Some(format!("{text}\n")),
                marked: versions.last().is_some_and(|p| !laws.is_subset(&p.laws)),
                laws,
            });
        }
        let texts = clean_file(&versions, &laws);
        let trim = |text: Option<String>| text.unwrap().trim_end().to_string();
        texts.into_iter().map(trim).collect()
    }

    #[test]
    fn ignores_typography_and_undone_typos() {
        let good = "Утверждает Правительством по пункту 6 статьи";
        let texts = run(&[
            (good, &[]),
            ("Утверждает Пратштрлъгттюм по пункту б статьи", &[]),
            ("Утверждает – Правительством\n\nпо пункту 6 статьи", &[]),
        ]);
        assert_eq!(texts, [good, good, good]);
    }

    #[test]
    fn keeps_unmarked_change_of_words() {
        let texts = run(&[
            ("Труд-инвалидов.\n\nПрава инвалидов тут", &[]),
            ("Труд – инвалидов.\n\nПрава лиц с ОВЗ тут", &[]),
        ]);
        assert_eq!(texts[1], "Труд-инвалидов.\n\nПрава лиц с ОВЗ тут");
    }

    #[test]
    fn keeps_marked_changes_even_if_another_law_undoes_them() {
        let source: [(&str, &[u32]); 3] = [
            ("Штраф до 100 сомов", &[]),
            ("Штраф до 200 сомов", &[1]),
            ("Штраф до 100 сомов", &[1, 2]),
        ];
        assert_eq!(run(&source), source.map(|(text, _)| text));
        // Закон мог заменить и один знак.
        let source: [(&str, &[u32]); 2] = [("Отпуск.", &[]), ("Отпуск;", &[1])];
        assert_eq!(run(&source), source.map(|(text, _)| text));
    }

    #[test]
    fn moves_change_to_the_law_from_the_note() {
        // Изменение закона № 2 сайт показал в редакции закона № 1 и наоборот.
        assert_eq!(
            run(&[("А", &[]), ("Б", &[2]), ("Б", &[2])]),
            ["А", "А", "Б"]
        );
        assert_eq!(run(&[("А", &[]), ("А", &[]), ("Б", &[1])]), ["А", "Б", "Б"]);
    }
}
