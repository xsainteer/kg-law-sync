//! Редакции актов -> последовательность коммитов. Здесь решается, что, когда и от чьего имени
//! меняется; в git это записывает `git.rs`.
//!
//! Один изменяющий закон — один коммит, даже если он меняет несколько актов. Дата коммита —
//! дата закона (подписание). Изменённые статьи, чей закон ещё не вступил в силу, получают
//! шапку `pending`; в день вступления её убирает отдельный технический коммит.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Result, bail};
use chrono::{NaiveDate, NaiveDateTime, NaiveTime};

use crate::cleanup::clean;
use crate::convert::{Converted, README, file_label};
use crate::law::{Law, find_date, find_laws};

#[derive(Clone)]
pub struct ActHistory {
    /// Код на сайте: 3-38.
    pub code: String,
    /// Полное название: `Кодекс КР от 28 октября 2021 года № 127 "Уголовный кодекс ..."`.
    pub name: String,
    pub number: u32,
    pub authority: String,
    /// От старой к новой, не пустой.
    pub editions: Vec<EditionData>,
    /// Связанные акты с сайта. Список неполный: годится для названий, но не для поиска законов.
    pub references: Vec<RelatedAct>,
}

#[derive(Clone)]
pub struct EditionData {
    pub id: i64,
    /// «03.11.2025 № 249»
    pub name: String,
    pub date: NaiveDate,
    pub text: Converted,
}

#[derive(Clone)]
pub struct RelatedAct {
    pub document_code: u64,
    pub name: String,
    pub in_force: bool,
    /// Был «не вступившим» при прошлой загрузке; день, когда заметили смену статуса.
    pub in_force_seen: Option<NaiveDate>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub name: String,
    pub email: String,
}

#[derive(Debug)]
pub struct Commit {
    /// Время по Бишкеку.
    pub when: NaiveDateTime,
    pub author: Person,
    pub committer: Person,
    pub message: String,
    /// Полное новое содержимое изменившихся папок: путь папки -> имя файла -> текст.
    pub dirs: BTreeMap<String, BTreeMap<String, String>>,
}

pub struct History {
    pub commits: Vec<Commit>,
    /// Последняя версия заменённого кодекса: имя тега -> номер коммита.
    pub tags: BTreeMap<String, usize>,
    pub warnings: Vec<String>,
}

/// Когда закон вступает в силу, если не сразу.
#[derive(Debug, Clone, PartialEq, Eq)]
enum InForce {
    On(NaiveDate),
    /// Дословно с сайта: «по истечении шести месяцев со дня официального опубликования».
    When(String),
}

struct Pending {
    act: usize,
    law: Law,
    in_force: InForce,
    files: BTreeSet<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Event {
    /// Идёт раньше законов того же дня: в силу вступают с начала суток.
    Release(Law),
    Law(Law),
}

/// Новый кодекс, занявший папку прежнего.
struct Successor {
    act: usize,
    /// Дата нового кодекса: с неё прежнего нет.
    date: NaiveDate,
    /// Закон, отменивший прежний кодекс, если у того есть такая редакция.
    repealed_by: Option<Law>,
}

pub fn build(acts: &[ActHistory], today: NaiveDate) -> Result<History> {
    let mut warnings = Vec::new();
    let mut acts = acts.to_vec();
    let mut steps: BTreeMap<Law, Vec<(usize, usize)>> = BTreeMap::new();
    let mut successors: Vec<Option<Successor>> = Vec::new();
    for a in 0..acts.len() {
        let mut laws = edition_laws(&acts[a], &mut warnings)?;
        let mut texts: Vec<&mut Converted> =
            acts[a].editions.iter_mut().map(|e| &mut e.text).collect();
        clean(&mut texts, &laws);

        let mut successor = find_successor(&acts, a);
        if let Some(successor) = &mut successor {
            let end = laws.partition_point(|law| law.date < successor.date);
            successor.repealed_by = laws.get(end).copied();
            if (end..laws.len()).any(|e| !changes(&acts[a], e).all().is_empty()) {
                warnings.push(format!(
                    "{}: отброшены изменения, сделанные после замены кодекса",
                    acts[a].code
                ));
            }
            laws.truncate(end);
            acts[a].editions.truncate(end);
        }
        successors.push(successor);
        for (e, law) in laws.into_iter().enumerate() {
            steps.entry(law).or_default().push((a, e));
        }
    }
    let acts = &acts[..];

    let mut events: BTreeSet<(NaiveDate, Event)> = BTreeSet::new();
    let mut pending_by_law: BTreeMap<Law, Vec<Pending>> = BTreeMap::new();
    for (law, editions) in &steps {
        events.insert((law.date, Event::Law(*law)));
        for &(a, e) in editions {
            let Some(in_force) = in_force(&acts[a], e, *law, &mut warnings) else {
                continue;
            };
            let released = match &in_force {
                InForce::On(date) if *date <= law.date => continue,
                InForce::On(date) => (*date <= today).then_some(*date),
                InForce::When(_) => released_on(&acts[a], e, *law),
            };
            // Вступить в силу после отмены кодекса изменения уже не могут.
            let released = released.filter(|date| {
                let end = successors[a].as_ref().map(|s| s.date);
                end.is_none_or(|end| *date < end)
            });
            if let Some(date) = released {
                events.insert((date, Event::Release(*law)));
            }
            pending_by_law.entry(*law).or_default().push(Pending {
                act: a,
                law: *law,
                in_force,
                files: changes(&acts[a], e).all(),
            });
        }
    }

    let mut current: Vec<Option<usize>> = vec![None; acts.len()];
    let mut active: Vec<Pending> = Vec::new();
    let mut commits = Vec::new();
    let mut tags = BTreeMap::new();
    if let Some((date, _)) = events.first() {
        commits.push(readme_commit(*date));
    }
    for (date, event) in events {
        match event {
            Event::Law(law) => {
                let editions = &steps[&law];
                let new_pending = pending_by_law.remove(&law).unwrap_or_default();
                for &(a, e) in editions {
                    current[a] = Some(e);
                }
                let replaced: Vec<(usize, &Successor)> = successors
                    .iter()
                    .enumerate()
                    .filter_map(|(old, s)| Some((old, s.as_ref()?)))
                    .filter(|(_, s)| editions.contains(&(s.act, 0)))
                    .collect();
                for (old, _) in &replaced {
                    active.retain(|p| p.act != *old);
                    tags.insert(version_tag(&acts[*old]), commits.len() - 1);
                }
                let message = law_message(acts, law, editions, &new_pending, &replaced);
                active.extend(new_pending);
                let is_base = editions.iter().find(|(_, e)| *e == 0);
                commits.push(Commit {
                    when: date.and_time(NaiveTime::MIN) + chrono::TimeDelta::hours(12),
                    author: match is_base {
                        Some((a, _)) => body(&acts[*a].authority),
                        None => body(PARLIAMENT),
                    },
                    committer: president(),
                    message,
                    dirs: editions
                        .iter()
                        .map(|&(a, e)| render(acts, a, e, &active))
                        .collect(),
                });
            }
            Event::Release(law) => {
                let (released, rest): (Vec<_>, Vec<_>) =
                    active.into_iter().partition(|p| p.law == law);
                active = rest;
                let dirs = released
                    .iter()
                    .filter_map(|p| Some(render(acts, p.act, current[p.act]?, &active)))
                    .collect();
                commits.push(Commit {
                    when: date.and_time(NaiveTime::MIN),
                    author: robot(),
                    committer: robot(),
                    message: release_message(law, date, &released),
                    dirs,
                });
            }
        }
    }
    Ok(History {
        commits,
        tags,
        warnings,
    })
}

/// Следующий по дате акт с той же папкой.
fn find_successor(acts: &[ActHistory], act: usize) -> Option<Successor> {
    let adopted = |a: usize| acts[a].editions[0].date;
    let dir = act_dir(&acts[act]);
    (0..acts.len())
        .filter(|&a| adopted(a) > adopted(act) && act_dir(&acts[a]) == dir)
        .min_by_key(|&a| adopted(a))
        .map(|a| Successor {
            act: a,
            date: adopted(a),
            repealed_by: None,
        })
}

/// `trudovoy-kodeks-2004`
fn version_tag(act: &ActHistory) -> String {
    let year = act.editions[0].date.format("%Y");
    format!("{}-{year}", slug(&short_title(act)))
}

/// Закон, которым создана каждая редакция: он есть в её пометках, но не было в прежних.
fn edition_laws(act: &ActHistory, warnings: &mut Vec<String>) -> Result<Vec<Law>> {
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

/// Срок вступления закона в силу по баннерам «Внимание!» той редакции, которую он создал.
fn in_force(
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

/// Когда снять пометку без точного срока: в день, когда заметили смену статуса, а если
/// не застали её — с датой первой следующей редакции, где сайт уже не предупреждает о законе.
fn released_on(act: &ActHistory, edition: usize, law: Law) -> Option<NaiveDate> {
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

fn related(act: &ActHistory, law: Law) -> Option<&RelatedAct> {
    act.references
        .iter()
        .find(|r| r.name.starts_with("Закон") && find_laws(&r.name).first() == Some(&law))
}

#[derive(Default)]
struct Changes {
    added: Vec<String>,
    changed: Vec<String>,
    removed: Vec<String>,
}

impl Changes {
    fn all(self) -> BTreeSet<String> {
        self.added.into_iter().chain(self.changed).collect()
    }
}

/// Статьи и приложения, изменившиеся в редакции по сравнению с предыдущей.
fn changes(act: &ActHistory, edition: usize) -> Changes {
    let mut result = Changes::default();
    if edition == 0 {
        return result;
    }
    let old = &act.editions[edition - 1].text.files;
    let new = &act.editions[edition].text.files;
    for (name, text) in new.iter().filter(|(name, _)| *name != README) {
        match old.get(name) {
            None => result.added.push(name.clone()),
            Some(before) if before != text => result.changed.push(name.clone()),
            Some(_) => {}
        }
    }
    result.removed = old
        .keys()
        .filter(|name| !new.contains_key(*name))
        .cloned()
        .collect();
    // По имени файла `209-1.md` идёт раньше `209.md`, без расширения порядок верный.
    for names in [&mut result.added, &mut result.changed, &mut result.removed] {
        names.sort_by(|a, b| a.trim_end_matches(".md").cmp(b.trim_end_matches(".md")));
    }
    result
}

fn render(
    acts: &[ActHistory],
    act: usize,
    edition: usize,
    active: &[Pending],
) -> (String, BTreeMap<String, String>) {
    let mut files = acts[act].editions[edition].text.files.clone();
    let mut headers: BTreeMap<&str, String> = BTreeMap::new();
    for p in active.iter().filter(|p| p.act == act) {
        let term = match &p.in_force {
            InForce::On(date) => format!("in_force: {date}"),
            // Строка JSON — корректная строка YAML.
            InForce::When(term) => format!("in_force_when: {}", serde_json::json!(term)),
        };
        for file in &p.files {
            headers
                .entry(file)
                .or_default()
                .push_str(&format!("  - law: Закон КР {}\n    {term}\n", p.law));
        }
    }
    for (name, entries) in headers {
        if let Some(text) = files.get_mut(name) {
            *text = format!("---\npending:\n{entries}---\n\n{text}");
        }
    }
    let code = &acts[act].code;
    if let Some(readme) = files.get_mut(README) {
        readme.push_str(&format!(
            "\nИсточник: [cbd.minjust.gov.kg/{code}](https://cbd.minjust.gov.kg/{code}/ru)\n"
        ));
    }
    (act_dir(&acts[act]), files)
}

fn law_message(
    acts: &[ActHistory],
    law: Law,
    editions: &[(usize, usize)],
    pending: &[Pending],
    replaced: &[(usize, &Successor)],
) -> String {
    let titles = |base: bool| -> String {
        let titles: Vec<String> = editions
            .iter()
            .filter(|(_, e)| (*e == 0) == base)
            .map(|(a, _)| short_title(&acts[*a]))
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
    let related = editions.iter().find_map(|(a, _)| related(&acts[*a], law));
    if base.is_empty()
        && let Some(related) = related
    {
        paragraphs.push(related.name.trim().to_string());
    }
    for (old, successor) in replaced {
        let old = &acts[*old];
        let law = Law {
            date: old.editions[0].date,
            number: old.number,
        };
        let mut text = format!("Заменяет прежний кодекс {law}");
        if let Some(repeal) = successor.repealed_by {
            text.push_str(&format!(", утративший силу по Закону КР {repeal}"));
        }
        let tag = version_tag(old);
        paragraphs.push(format!("{text}.\nЕго последняя версия — тег {tag}."));
    }
    for &(a, e) in editions {
        let changes = changes(&acts[a], e);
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
            let title = short_title(&acts[a]);
            paragraphs.push(format!("{title}\n{}", lines.join("\n")));
        }
    }

    let mut trailers: Vec<String> = Vec::new();
    for &(a, e) in editions.iter().filter(|(_, e)| *e == 0) {
        if let Some(date) = acts[a].editions[e].text.adopted {
            trailers.push(format!("Adopted: {date}"));
        }
    }
    if let (true, Some(related)) = (base.is_empty(), related) {
        trailers.push(format!(
            "Amending-Act: https://cbd.minjust.gov.kg/{}",
            related.document_code
        ));
    }
    let terms: BTreeSet<String> = pending.iter().map(|p| term_text(&p.in_force)).collect();
    trailers.extend(terms.into_iter().map(|t| format!("In-force: {t}")));
    for &(a, e) in editions {
        let (code, id) = (&acts[a].code, acts[a].editions[e].id);
        trailers.push(format!(
            "Source: https://cbd.minjust.gov.kg/{code}/edition/{id}/ru"
        ));
    }
    paragraphs.push(trailers.join("\n"));
    paragraphs.join("\n\n") + "\n"
}

fn release_message(law: Law, date: NaiveDate, released: &[Pending]) -> String {
    let is_exact = released
        .iter()
        .any(|p| matches!(p.in_force, InForce::On(_)));
    if is_exact {
        return format!("Вступил в силу Закон КР {law}\n\nIn-force: {date}\n");
    }
    let terms: BTreeSet<String> = released.iter().map(|p| term_text(&p.in_force)).collect();
    let terms = terms.into_iter().collect::<Vec<_>>().join("; ");
    format!(
        "Снята пометка о вступлении в силу: Закон КР {law}\n\n\
         Срок был: {terms}.\n\
         Точная дата неизвестна: с этого дня сайт не отмечает закон как не вступивший.\n"
    )
}

fn term_text(in_force: &InForce) -> String {
    match in_force {
        InForce::On(date) => date.to_string(),
        InForce::When(term) => term.clone(),
    }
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

/// `Кодекс КР ... "Уголовный кодекс Кыргызской Республики"` -> «Уголовный кодекс».
fn short_title(act: &ActHistory) -> String {
    let quoted = act
        .name
        .split_once(['"', '«'])
        .map(|(_, rest)| rest.trim_end().trim_end_matches(['"', '»']));
    let title = quoted.unwrap_or(&act.name);
    title
        .trim_end_matches("Кыргызской Республики")
        .trim_end_matches(" КР")
        .trim()
        .to_string()
}

fn act_dir(act: &ActHistory) -> String {
    format!("kg/kodeksy/{}", slug(&short_title(act)))
}

fn slug(text: &str) -> String {
    let mut out = String::new();
    for c in text.to_lowercase().chars() {
        match transliterate(c) {
            Some(latin) => out.push_str(latin),
            None if c.is_ascii_alphanumeric() => out.push(c),
            None if !out.is_empty() && !out.ends_with('-') => out.push('-'),
            None => {}
        }
    }
    out.trim_end_matches('-').to_string()
}

fn transliterate(c: char) -> Option<&'static str> {
    Some(match c {
        'а' => "a",
        'б' => "b",
        'в' => "v",
        'г' => "g",
        'д' => "d",
        'е' | 'э' => "e",
        'ё' => "yo",
        'ж' => "zh",
        'з' => "z",
        'и' => "i",
        'й' | 'ы' => "y",
        'к' => "k",
        'л' => "l",
        'м' => "m",
        'н' | 'ң' => "n",
        'о' | 'ө' => "o",
        'п' => "p",
        'р' => "r",
        'с' => "s",
        'т' => "t",
        'у' | 'ү' => "u",
        'ф' => "f",
        'х' => "kh",
        'ц' => "ts",
        'ч' => "ch",
        'ш' => "sh",
        'щ' => "shch",
        'ю' => "yu",
        'я' => "ya",
        'ь' | 'ъ' => "",
        _ => return None,
    })
}

const PARLIAMENT: &str = "Жогорку Кенеш Кыргызской Республики";

/// Домен .invalid не может существовать, поэтому GitHub не привяжет коммиты к чужому аккаунту.
fn body(name: &str) -> Person {
    let short = name.trim().trim_end_matches("Кыргызской Республики");
    Person {
        name: name.trim().to_string(),
        email: format!("{}@laws.invalid", slug(short)),
    }
}

fn president() -> Person {
    body("Президент Кыргызской Республики")
}

fn robot() -> Person {
    Person {
        name: "kg-law-sync".to_string(),
        email: "kg-law-sync@laws.invalid".to_string(),
    }
}

fn readme_commit(date: NaiveDate) -> Commit {
    let readme = include_str!("laws_readme.md").replace("\r\n", "\n");
    Commit {
        when: date.and_time(NaiveTime::MIN),
        author: robot(),
        committer: robot(),
        message: "Описание репозитория\n".to_string(),
        dirs: BTreeMap::from([(
            String::new(),
            BTreeMap::from([(README.to_string(), readme)]),
        )]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::convert;

    fn day(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    fn act(code: &str, title: &str, number: u32, editions: &[(&str, &str)]) -> ActHistory {
        ActHistory {
            code: code.into(),
            name: format!("Кодекс КР № {number} \"{title} Кыргызской Республики\""),
            number,
            authority: PARLIAMENT.into(),
            editions: editions
                .iter()
                .enumerate()
                .map(|(i, (date, html))| EditionData {
                    id: i as i64 + 1,
                    name: date.to_string(),
                    date: day(date),
                    text: convert(html).unwrap(),
                })
                .collect(),
            references: Vec::new(),
        }
    }

    /// Закон № 7 меняет два кодекса и вступает в силу позже, чем принят закон № 8.
    #[test]
    fn builds_commits_for_shared_and_pending_laws() {
        let notice = "<p><i>Внимание! Изменения, внесенные Законом КР от 1 марта 2025 года № 7, \
                      вступают в силу с 1 июля 2025 года</i>";
        let first = format!(
            "{notice}<p>КОДЕКС<p><b>Статья 1. А</b><p>Новый.\
             <p>(В редакции Закона КР от 1 марта 2025 года № 7)<p><b>Статья 2. Б</b><p>Текст."
        );
        let second = format!("{first}<p>Ещё.<p>(В редакции Закона КР от 2 апреля 2025 года № 8)");
        let old = "<p>КОДЕКС<p><b>Статья 1. А</b><p>Старый.<p><b>Статья 2. Б</b><p>Текст.";
        let acts = [
            act(
                "3-1",
                "Уголовный кодекс",
                5,
                &[
                    ("2025-01-10", old),
                    ("2025-03-01", &first),
                    ("2025-04-02", &second),
                ],
            ),
            act(
                "3-2",
                "Трудовой кодекс",
                6,
                &[("2025-01-10", old), ("2025-03-01", &first)],
            ),
        ];
        let subjects = |today: &str| -> Vec<String> {
            let commits = build(&acts, day(today)).unwrap().commits;
            let subject = |c: &Commit| c.message.lines().next().unwrap().to_string();
            commits.iter().map(subject).collect()
        };
        let expected = [
            "Описание репозитория",
            "Кодекс КР от 10 января 2025 года № 5: Уголовный кодекс",
            "Кодекс КР от 10 января 2025 года № 6: Трудовой кодекс",
            "Закон КР от 1 марта 2025 года № 7: изменения в Уголовный кодекс, Трудовой кодекс",
            "Закон КР от 2 апреля 2025 года № 8: изменения в Уголовный кодекс",
            "Вступил в силу Закон КР от 1 марта 2025 года № 7",
        ];
        assert_eq!(subjects("2025-07-01"), expected);
        assert_eq!(subjects("2025-06-30"), expected[..5]);

        let commits = build(&acts, day("2025-07-01")).unwrap().commits;
        let article = |commit: usize, name: &str| {
            commits[commit].dirs["kg/kodeksy/ugolovnyy-kodeks"][name].clone()
        };
        let header = "---\npending:\n  - law: Закон КР от 1 марта 2025 года № 7\n    \
                      in_force: 2025-07-01\n---\n\n# Статья 1. А\n\nНовый.\n";
        assert_eq!(article(3, "statya-001.md"), header);
        // Закон № 8 пометку о законе № 7 не снимает и сам действует сразу.
        assert_eq!(article(4, "statya-001.md"), header);
        assert!(article(4, "statya-002.md").starts_with("# Статья 2"));
        assert_eq!(article(5, "statya-001.md"), "# Статья 1. А\n\nНовый.\n");
        assert_eq!(commits[5].dirs.len(), 2);

        assert_eq!(commits[3].author.email, "zhogorku-kenesh@laws.invalid");
        assert_eq!(commits[3].committer.email, "prezident@laws.invalid");
        assert!(commits[3].message.contains("Изменено: статья 1\n"));
        assert!(commits[3].message.contains("\nIn-force: 2025-07-01\n"));
    }

    /// Баннера нет, только статус на сайте. Его смена добавляет коммит, а прежние не меняет.
    #[test]
    fn status_change_appends_commit() {
        let old = "<p>КОДЕКС<p><b>Статья 1. А</b><p>Старый.";
        let new = "<p>КОДЕКС<p><b>Статья 1. А</b><p>Новый.\
                   <p>(В редакции Закона КР от 1 марта 2025 года № 7)";
        let editions = [("2025-01-10", old), ("2025-03-01", new)];
        let commits = |in_force: bool, in_force_seen: Option<NaiveDate>| {
            let mut act = act("3-1", "Уголовный кодекс", 5, &editions);
            act.references.push(RelatedAct {
                document_code: 70,
                name: "Закон КР от 1 марта 2025 года № 7 \"О внесении изменений\"".into(),
                in_force,
                in_force_seen,
            });
            let history = build(&[act], day("2025-07-01")).unwrap();
            let text = |c: &Commit| format!("{c:?}");
            history.commits.iter().map(text).collect::<Vec<_>>()
        };
        let before = commits(false, None);
        assert!(before[2].contains("срок на сайте не указан"));
        let after = commits(true, Some(day("2025-04-05")));
        assert_eq!(after[..3], before[..]);
        assert_eq!(after.len(), 4);
        assert!(after[3].contains("2025-04-05"));
        assert!(!after[3].contains("pending"));
    }

    /// Новый кодекс с тем же названием занимает папку прежнего одним коммитом.
    #[test]
    fn new_code_replaces_old_one() {
        let old = "<p>КОДЕКС<p><b>Статья 1. А</b><p>Старый.<p><b>Статья 2. Б</b><p>Текст.";
        let changed = "<p>КОДЕКС<p><b>Статья 1. А</b><p>Правка.\
                       <p>(В редакции Закона КР от 1 марта 2005 года № 7)\
                       <p><b>Статья 2. Б</b><p>Текст.";
        let repealed = format!(
            "<p>УТРАТИЛ СИЛУ в соответствии с Законом КР от 10 января 2025 года № 24{changed}"
        );
        let new = "<p>КОДЕКС<p><b>Статья 1. В</b><p>Новый.";
        let acts = [
            act(
                "3-1",
                "Трудовой кодекс",
                106,
                &[
                    ("2004-08-04", old),
                    ("2005-03-01", changed),
                    ("2025-01-10", &repealed),
                ],
            ),
            act("3-2", "Трудовой кодекс", 23, &[("2025-01-10", new)]),
        ];
        let history = build(&acts, day("2025-07-01")).unwrap();
        assert!(history.warnings.is_empty());
        assert_eq!(history.commits.len(), 4);
        assert_eq!(
            history.tags,
            BTreeMap::from([("trudovoy-kodeks-2004".to_string(), 2)])
        );
        let last = &history.commits[3];
        let files: Vec<&String> = last.dirs["kg/kodeksy/trudovoy-kodeks"].keys().collect();
        assert_eq!(files, ["README.md", "statya-001.md"]);
        assert!(last.message.contains(
            "Заменяет прежний кодекс от 4 августа 2004 года № 106, \
             утративший силу по Закону КР от 10 января 2025 года № 24."
        ));
    }

    #[test]
    fn refuses_edition_without_known_law() {
        let html = "<p>КОДЕКС<p><b>Статья 1. А</b>";
        let editions = [("2025-01-10", html), ("2025-03-01", html)];
        assert!(build(&[act("3-1", "Кодекс", 5, &editions)], day("2025-07-01")).is_err());
    }
}
