//! Редакции актов -> последовательность коммитов. Здесь решается, что, когда и от чьего имени
//! меняется; в git это записывает `git.rs`.
//!
//! Один изменяющий закон — один коммит, даже если он меняет несколько актов. Дата коммита —
//! дата закона (подписание). Изменённые статьи, чей закон ещё не вступил в силу, получают
//! шапку `pending`; в день вступления её убирает отдельный технический коммит.

mod in_force;
mod laws;
mod message;
mod names;

use std::collections::{BTreeMap, BTreeSet};

use anyhow::Result;
use chrono::{NaiveDate, NaiveDateTime, NaiveTime};

use crate::cleanup::clean;
use crate::convert::{Converted, README};
use crate::law::Law;
use in_force::{InForce, Pending, in_force, released_on};
use laws::edition_laws;
use message::{law_message, release_message};
use names::{PARLIAMENT, act_dir, body, president, robot, version_tag};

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

/// Редакция акта: номера в `Plan::acts` и `ActHistory::editions`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EditionRef {
    act: usize,
    edition: usize,
}

impl EditionRef {
    /// Первая редакция — сам акт, а не изменения в него.
    fn is_base(self) -> bool {
        self.edition == 0
    }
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

/// Очищенные акты и законы, которые их меняли.
struct Plan {
    acts: Vec<ActHistory>,
    /// По одному на акт.
    successors: Vec<Option<Successor>>,
    /// Закон -> созданные им редакции.
    steps: BTreeMap<Law, Vec<EditionRef>>,
}

struct Schedule {
    events: BTreeSet<(NaiveDate, Event)>,
    pending: BTreeMap<Law, Vec<Pending>>,
}

pub fn build(acts: &[ActHistory], today: NaiveDate) -> Result<History> {
    let mut warnings = Vec::new();
    let plan = plan(acts.to_vec(), &mut warnings)?;
    let schedule = schedule(&plan, today, &mut warnings);

    let mut writer = Writer::new(&plan, schedule.pending);
    if let Some((date, _)) = schedule.events.first() {
        writer.commits.push(readme_commit(*date));
    }
    for (date, event) in schedule.events {
        match event {
            Event::Law(law) => writer.law(law),
            Event::Release(law) => writer.release(law, date),
        }
    }
    Ok(History {
        commits: writer.commits,
        tags: writer.tags,
        warnings,
    })
}

/// Определяет закон каждой редакции, чистит тексты и обрывает акты там, где их заменили.
fn plan(mut acts: Vec<ActHistory>, warnings: &mut Vec<String>) -> Result<Plan> {
    let mut steps: BTreeMap<Law, Vec<EditionRef>> = BTreeMap::new();
    let mut successors = Vec::with_capacity(acts.len());
    for a in 0..acts.len() {
        let mut laws = edition_laws(&acts[a], warnings)?;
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
        for (edition, law) in laws.into_iter().enumerate() {
            let step = EditionRef { act: a, edition };
            steps.entry(law).or_default().push(step);
        }
    }
    Ok(Plan {
        acts,
        successors,
        steps,
    })
}

/// Расставляет законы и их вступление в силу по датам.
fn schedule(plan: &Plan, today: NaiveDate, warnings: &mut Vec<String>) -> Schedule {
    let mut events = BTreeSet::new();
    let mut pending: BTreeMap<Law, Vec<Pending>> = BTreeMap::new();
    for (law, editions) in &plan.steps {
        events.insert((law.date, Event::Law(*law)));
        for step in editions {
            let act = &plan.acts[step.act];
            let Some(in_force) = in_force(act, step.edition, *law, warnings) else {
                continue;
            };
            let released = match &in_force {
                InForce::On(date) if *date <= law.date => continue,
                InForce::On(date) => (*date <= today).then_some(*date),
                InForce::When(_) => released_on(act, step.edition, *law),
            };
            // Вступить в силу после отмены кодекса изменения уже не могут.
            let end = plan.successors[step.act].as_ref().map(|s| s.date);
            if let Some(date) = released.filter(|date| end.is_none_or(|end| *date < end)) {
                events.insert((date, Event::Release(*law)));
            }
            pending.entry(*law).or_default().push(Pending {
                act: step.act,
                law: *law,
                in_force,
                files: changes(act, step.edition).all(),
            });
        }
    }
    Schedule { events, pending }
}

/// Проходит события по порядку и помнит, что сейчас лежит в репозитории.
struct Writer<'a> {
    plan: &'a Plan,
    /// Ещё не наступившие законы.
    upcoming: BTreeMap<Law, Vec<Pending>>,
    /// Принятые, но не вступившие в силу изменения.
    active: Vec<Pending>,
    /// Последняя записанная редакция каждого акта.
    current: Vec<Option<EditionRef>>,
    commits: Vec<Commit>,
    tags: BTreeMap<String, usize>,
}

impl<'a> Writer<'a> {
    fn new(plan: &'a Plan, upcoming: BTreeMap<Law, Vec<Pending>>) -> Self {
        Self {
            plan,
            upcoming,
            active: Vec::new(),
            current: vec![None; plan.acts.len()],
            commits: Vec::new(),
            tags: BTreeMap::new(),
        }
    }

    fn law(&mut self, law: Law) {
        let acts = &self.plan.acts;
        let editions = &self.plan.steps[&law];
        for step in editions {
            self.current[step.act] = Some(*step);
        }
        let base = editions.iter().find(|step| step.is_base());
        let replaced: Vec<(usize, &Successor)> = self
            .plan
            .successors
            .iter()
            .enumerate()
            .filter_map(|(old, s)| Some((old, s.as_ref()?)))
            .filter(|(_, s)| editions.iter().any(|e| e.is_base() && e.act == s.act))
            .collect();
        for (old, _) in &replaced {
            self.active.retain(|p| p.act != *old);
            let last = self.commits.len() - 1;
            self.tags.insert(version_tag(&acts[*old]), last);
        }
        let pending = self.upcoming.remove(&law).unwrap_or_default();
        let message = law_message(acts, law, editions, &pending, &replaced);
        self.active.extend(pending);
        self.commits.push(Commit {
            when: law.date.and_time(NaiveTime::MIN) + chrono::TimeDelta::hours(12),
            author: body(base.map_or(PARLIAMENT, |step| &acts[step.act].authority)),
            committer: president(),
            message,
            dirs: editions.iter().map(|step| self.render(*step)).collect(),
        });
    }

    fn release(&mut self, law: Law, date: NaiveDate) {
        let released: Vec<Pending> = self.active.extract_if(.., |p| p.law == law).collect();
        let dirs = released
            .iter()
            .filter_map(|p| Some(self.render(self.current[p.act]?)))
            .collect();
        self.commits.push(Commit {
            when: date.and_time(NaiveTime::MIN),
            author: robot(),
            committer: robot(),
            message: release_message(law, date, &released),
            dirs,
        });
    }

    /// Папка акта целиком, с пометками `pending` и ссылкой на источник.
    fn render(&self, step: EditionRef) -> (String, BTreeMap<String, String>) {
        let act = &self.plan.acts[step.act];
        let mut files = act.editions[step.edition].text.files.clone();
        let mut headers: BTreeMap<&str, String> = BTreeMap::new();
        for p in self.active.iter().filter(|p| p.act == step.act) {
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
        let code = &act.code;
        if let Some(readme) = files.get_mut(README) {
            readme.push_str(&format!(
                "\nИсточник: [cbd.minjust.gov.kg/{code}](https://cbd.minjust.gov.kg/{code}/ru)\n"
            ));
        }
        (act_dir(act), files)
    }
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

fn readme_commit(date: NaiveDate) -> Commit {
    let readme = include_str!("../laws_readme.md").replace("\r\n", "\n");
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
