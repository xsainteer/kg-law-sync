//! Вступление закона в силу: срок из баннеров сайта и день, когда снять пометку `pending`.

use std::collections::BTreeSet;
use std::fmt;
use std::sync::LazyLock;

use chrono::NaiveDate;
use regex::Regex;

use super::laws::related;
use super::{ActHistory, exceptions};
use crate::convert::{Converted, README};
use crate::law::{Law, find_date, find_laws};

/// Когда закон вступает в силу, если не сразу.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InForce {
    On(NaiveDate),
    /// Дословно с сайта: «по истечении шести месяцев со дня официального опубликования».
    When(String),
}

/// Изменения, которые ещё не действуют.
pub struct Pending {
    pub act: usize,
    pub law: Law,
    pub in_force: InForce,
    /// День, когда пометку снять. У одного закона он бывает разным для разных кодексов:
    /// № 257 от 14.11.2025 меняет Трудовой кодекс с 2026 года, а Гражданский процессуальный —
    /// с 2027-го.
    pub released: Option<NaiveDate>,
    pub files: BTreeSet<String>,
}

impl fmt::Display for InForce {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            InForce::On(date) => write!(f, "{date}"),
            InForce::When(term) => f.write_str(term),
        }
    }
}

/// Срок вступления закона в силу по баннерам «Внимание!» той редакции, которую он создал.
pub fn in_force(
    act: &ActHistory,
    edition: usize,
    law: Law,
    warnings: &mut Vec<String>,
) -> Option<InForce> {
    let mut found: Vec<InForce> = Vec::new();
    for clause in notice_clauses(&act.editions[edition].text) {
        let Some((_, term)) = clause
            .split_once("вступают в силу")
            .or_else(|| clause.split_once("вступает в силу"))
        else {
            continue;
        };
        if !find_laws(clause).contains(&law) {
            continue;
        }
        let term = term.trim().trim_end_matches('.');
        let starts_with_date = term
            .trim_start_matches("с ")
            .starts_with(|c: char| c.is_ascii_digit());
        let in_force = match find_date(term) {
            Some(date) if starts_with_date => InForce::On(date),
            _ => InForce::When(term.to_string()),
        };
        if !found.contains(&in_force) {
            found.push(in_force);
        }
    }
    if found.len() > 1 {
        warnings.push(format!(
            "{}: у закона {law} несколько сроков вступления, взят первый",
            act.code
        ));
    }
    // Баннер бывает и забыт; тогда остаётся статус закона на сайте.
    let awaited = related(act, law).is_some_and(|r| !r.in_force || r.in_force_seen.is_some());
    found
        .into_iter()
        .next()
        .or_else(|| awaited.then(|| InForce::When("срок на сайте не указан".to_string())))
}

/// Когда кодекс вступает в силу, по его шапке: «(Вводится в действие Законом КР от 24 января
/// 2017 года № 10 с 1 января 2019 года)».
pub fn code_in_force(act: &ActHistory) -> Option<NaiveDate> {
    static TERM: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)вводится в действие[^)]*?\sс\s+(\d[^)]*)").unwrap());
    if let Some(date) = exceptions::in_force(&act.code) {
        return Some(date);
    }
    let readme = act.editions[0].text.files.get(README)?;
    find_date(&TERM.captures(readme)?[1])
}

/// Когда снять пометку без точного срока: в день, когда заметили смену статуса, а если
/// не застали её — с датой первой следующей редакции, где сайт уже не предупреждает о законе.
pub fn released_on(act: &ActHistory, edition: usize, law: Law) -> Option<NaiveDate> {
    if let Some(related) = related(act, law) {
        if !related.in_force {
            return None;
        }
        if related.in_force_seen.is_some() {
            return related.in_force_seen;
        }
    }
    act.editions[edition + 1..]
        .iter()
        .find(|e| !notice_clauses(&e.text).any(|clause| find_laws(clause).contains(&law)))
        .map(|e| e.date)
}

fn notice_clauses(text: &Converted) -> impl Iterator<Item = &str> {
    text.notices.values().flatten().flat_map(|n| n.split(';'))
}
