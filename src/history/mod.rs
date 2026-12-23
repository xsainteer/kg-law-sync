//! Редакции актов -> последовательность коммитов. Здесь решается, что, когда и от чьего имени
//! меняется; в git это записывает `git.rs`.
//!
//! Один изменяющий закон — один коммит, даже если он меняет несколько актов. Дата коммита —
//! дата закона (подписание). Изменённые статьи, чей закон ещё не вступил в силу, получают
//! шапку `pending`; в день вступления её убирает отдельный технический коммит.
//!
//! Новый кодекс заменяет прежний одним коммитом. Если прежний продолжали менять и после
//! подписания нового, новый лежит в своей ветке и вливается в `main`, когда вступит в силу.

mod exceptions;
mod in_force;
pub mod kind;
mod laws;
mod message;
mod names;

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};
use chrono::{NaiveDate, NaiveDateTime, NaiveTime, TimeDelta};

use crate::cleanup::clean;
use crate::convert::{Converted, README};
use crate::initiators::{Initiative, LawTitle};
use crate::law::Law;
use crate::parallel;
use in_force::{InForce, Pending, code_in_force, in_force, released_on};
use kind::ActKind;
use laws::{
    add_missing_editions, add_restored_editions, drop_status_edition, edition_laws, law_title,
    repealed_by,
};
use message::{
    law_message, merge_message, release_message, removal_message, repealed_reason, replaced_reason,
    tag_message,
};
use names::{act_dir, adopting_body, amending_bodies, president, robot, short_title, version_tag};

#[derive(Clone)]
pub struct ActHistory {
    pub kind: &'static ActKind,
    /// Код на сайте: 3-38.
    pub code: String,
    /// Полное название: `Кодекс КР от 28 октября 2021 года № 127 "Уголовный кодекс ..."`.
    pub name: String,
    /// 0 — без номера.
    pub number: u32,
    /// Дата самого акта. Текст первой редакции бывает намного новее.
    pub adopted: NaiveDate,
    /// «По состоянию на 1 июля 1996 года»: первоначального текста на сайте нет.
    pub text_as_of: Option<NaiveDate>,
    /// От старой к новой, не пустой.
    pub editions: Vec<EditionData>,
    /// Связанные акты с сайта. Список неполный: годится для названий, но не для поиска законов.
    pub references: Vec<RelatedAct>,
}

impl ActHistory {
    fn is_soviet(&self) -> bool {
        // «КОНСТИТУЦИЯ КИРГИЗСКОЙ СОВЕТСКОЙ СОЦИАЛИСТИЧЕСКОЙ РЕСПУБЛИКИ»
        self.name.contains("ССР")
            || self
                .name
                .to_lowercase()
                .contains("советской социалистической")
    }

    /// Исправляет дату первой редакции: текст советских кодексов на сайте намного новее самих
    /// актов, а история должна идти по порядку.
    pub fn date_first_text(&mut self) {
        let [first, rest @ ..] = &mut self.editions[..] else {
            return;
        };
        self.text_as_of = first.text.as_of().filter(|date| *date > self.adopted);
        if let Some(as_of) = self.text_as_of {
            first.date = as_of;
        }
        if let Some(second) = rest.first()
            && first.date >= second.date
        {
            let date = second.date - TimeDelta::days(1);
            first.text.warnings.push(format!(
                "дата {} не раньше следующей редакции, взята {date}",
                first.date
            ));
            first.date = date;
        }
    }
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
    /// Номера родительских коммитов; у слияния их два, первый — `main`.
    pub parents: Vec<usize>,
    /// Полное новое содержимое изменившихся папок: путь папки -> имя файла -> текст.
    pub dirs: BTreeMap<String, BTreeMap<String, String>>,
}

pub struct History {
    pub commits: Vec<Commit>,
    /// Последняя версия заменённого кодекса: имя тега -> номер коммита.
    pub tags: BTreeMap<String, Tag>,
    /// Последний коммит `main`.
    pub main: usize,
    /// Подписанные кодексы, которые ещё не вступили в силу: имя ветки -> номер коммита.
    pub branches: BTreeMap<String, usize>,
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

/// README репозитория законов. Он появился, когда история уже была опубликована, поэтому лежит
/// в отдельном коммите этого дня: в первом он изменил бы все хэши.
const REPOSITORY_README: &str = include_str!("repository.md");
const REPOSITORY_README_DATE: NaiveDate = NaiveDate::from_ymd_opt(2026, 12, 21).unwrap();

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Event {
    /// Новый кодекс вступил в силу, его ветка вливается в `main`. Идёт раньше `Release`: правки
    /// нового кодекса часто вступают в силу в один день с ним самим.
    Merge(usize),
    /// Идёт раньше законов того же дня: в силу вступают с начала суток.
    Release(Law),
    Readme,
    Law(Law),
}

/// Последняя версия прежнего кодекса.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tag {
    pub commit: usize,
    pub when: NaiveDateTime,
    pub author: Person,
    pub message: String,
}

/// Новый кодекс, занявший папку прежнего.
struct Successor {
    act: usize,
    /// С этого дня прежнего кодекса нет.
    date: NaiveDate,
    /// До этого дня новый кодекс лежит в ветке.
    in_branch: bool,
    /// Закон, отменивший прежний кодекс, если у того есть такая редакция.
    repealed_by: Option<Law>,
}

/// Очищенные акты и законы, которые их меняли.
pub struct Plan {
    acts: Vec<ActHistory>,
    /// По одному на акт.
    successors: Vec<Option<Successor>>,
    /// Закон -> созданные им редакции.
    steps: BTreeMap<Law, Vec<EditionRef>>,
    warnings: Vec<String>,
}

impl Plan {
    /// Редакция, которой кодекс отменён, а нового вместо него нет.
    fn is_repeal(&self, step: EditionRef) -> bool {
        let act = &self.acts[step.act];
        !step.is_base()
            && step.edition + 1 == act.editions.len()
            && self.successors[step.act].is_none()
            && repealed_by(act).is_some_and(|law| law.date == act.editions[step.edition].date)
    }
}

struct Schedule {
    events: BTreeSet<(NaiveDate, Event)>,
    pending: BTreeMap<Law, Vec<Pending>>,
}

/// Изменяющий закон уже есть в истории коммитом, своей папки у него нет, даже если сайт
/// показывает у него несколько редакций.
pub fn has_own_history(code: &str, name: &str) -> bool {
    !(kind::of(code).is_law() && crate::law::is_amending(&names::quoted_title(name)))
}

/// Законы истории с названиями: по ним ищутся инициаторы.
pub fn law_titles(plan: &Plan) -> Vec<LawTitle> {
    let titles = plan.steps.iter().map(|(law, editions)| LawTitle {
        law: *law,
        title: editions
            .iter()
            .find_map(|step| law_title(&plan.acts[step.act], *step, *law)),
        codes: editions
            .iter()
            .map(|step| short_title(&plan.acts[step.act]))
            .collect(),
    });
    titles.collect()
}

pub fn build(
    plan: &Plan,
    initiatives: &BTreeMap<Law, Initiative>,
    today: NaiveDate,
) -> Result<History> {
    let mut warnings = plan.warnings.clone();
    let schedule = schedule(plan, today, &mut warnings);

    let mut writer = Writer::new(plan, initiatives, schedule.pending);
    for (date, event) in schedule.events {
        match event {
            Event::Law(law) => writer.law(law),
            Event::Release(law) => writer.release(law, date),
            Event::Readme => writer.readme(date),
            Event::Merge(act) => writer.merge(act, date),
        }
    }
    let branches = writer.branches.iter();
    Ok(History {
        branches: branches
            .map(|(act, tip)| (version_tag(&plan.acts[*act]), *tip))
            .collect(),
        main: writer.main.context("история пуста")?,
        commits: writer.commits,
        tags: writer.tags,
        warnings,
    })
}

/// Определяет закон каждой редакции, чистит тексты и обрывает акты там, где их заменили.
pub fn plan(mut acts: Vec<ActHistory>) -> Result<Plan> {
    let mut warnings = Vec::new();
    let cleaned = clean_acts(&mut acts, &mut warnings)?;
    let mut steps: BTreeMap<Law, Vec<EditionRef>> = BTreeMap::new();
    let mut successors = Vec::with_capacity(acts.len());
    // Законов тысячи: имя папки считается один раз, а не для каждой пары актов.
    let dirs: Vec<String> = acts.iter().map(act_dir).collect();
    for (a, mut laws) in cleaned.into_iter().enumerate() {
        let mut successor = find_successor(&acts, &dirs, a);
        if let Some(successor) = &mut successor {
            let mut end = laws.partition_point(|law| law.date < successor.date);
            successor.repealed_by = laws.get(end).copied();
            // Последняя редакция обычно только сообщает об отмене, а текст в ней набран заново.
            let last = laws.len() - 1;
            let only_repeal = repealed_by(&acts[a]) == Some(laws[last]);
            let until = laws.len() - usize::from(only_repeal);
            let changed_since =
                |end: usize| (end..until).any(|e| !changes(&acts[a], e).all().is_empty());
            if changed_since(end)
                && let Some(date) = code_in_force(&acts[successor.act])
            {
                successor.in_branch = true;
                successor.date = date;
                successor.repealed_by = repealed_by(&acts[a]);
                end = laws.partition_point(|law| law.date < date);
            }
            if changed_since(end) {
                warnings.push(format!(
                    "{}: отброшены изменения, сделанные после замены",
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
        warnings,
    })
}

/// Законы редакций каждого акта. Закон, который не разобрался, выбрасывается: их тысячи,
/// а кодекс или Конституция без истории — ошибка.
fn clean_acts(acts: &mut Vec<ActHistory>, warnings: &mut Vec<String>) -> Result<Vec<Vec<Law>>> {
    let cleaned = parallel::map(acts.iter_mut(), |act| {
        let mut warnings = Vec::new();
        (clean_act(act, &mut warnings), warnings)
    });
    let mut all = Vec::with_capacity(cleaned.len());
    let mut dropped = Vec::new();
    for (a, (laws, act_warnings)) in cleaned.into_iter().enumerate() {
        warnings.extend(act_warnings);
        match laws {
            Ok(laws) => all.push(laws),
            Err(err) if acts[a].kind.is_law() => {
                warnings.push(format!("{} пропущен: {err:#}", acts[a].code));
                dropped.push(a);
            }
            Err(err) => return Err(err),
        }
    }
    for a in dropped.into_iter().rev() {
        acts.remove(a);
    }
    Ok(all)
}

fn clean_act(act: &mut ActHistory, warnings: &mut Vec<String>) -> Result<Vec<Law>> {
    drop_status_edition(act);
    let mut laws = edition_laws(act, warnings)?;
    // В названиях редакций встречаются опечатки в датах, закон надёжнее.
    for (edition, law) in act.editions.iter_mut().zip(&laws) {
        edition.date = law.date;
    }
    add_missing_editions(act, &mut laws, warnings);
    let mut texts: Vec<&mut Converted> = act.editions.iter_mut().map(|e| &mut e.text).collect();
    clean(&mut texts, &laws);
    add_restored_editions(act, &mut laws);
    Ok(laws)
}

/// Расставляет законы и их вступление в силу по датам.
fn schedule(plan: &Plan, today: NaiveDate, warnings: &mut Vec<String>) -> Schedule {
    let mut events = BTreeSet::new();
    let mut pending: BTreeMap<Law, Vec<Pending>> = BTreeMap::new();
    for successor in plan.successors.iter().flatten() {
        if successor.in_branch && successor.date <= today {
            events.insert((successor.date, Event::Merge(successor.act)));
        }
    }
    if REPOSITORY_README_DATE <= today {
        events.insert((REPOSITORY_README_DATE, Event::Readme));
    }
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
            let released = released.filter(|date| end.is_none_or(|end| *date < end));
            if let Some(date) = released {
                events.insert((date, Event::Release(*law)));
            }
            pending.entry(*law).or_default().push(Pending {
                act: step.act,
                law: *law,
                in_force,
                released,
                files: changes(act, step.edition).all(),
            });
        }
    }
    Schedule { events, pending }
}

/// Проходит события по порядку и помнит, что сейчас лежит в репозитории.
struct Writer<'a> {
    plan: &'a Plan,
    initiatives: &'a BTreeMap<Law, Initiative>,
    /// Ещё не наступившие законы.
    upcoming: BTreeMap<Law, Vec<Pending>>,
    /// Принятые, но не вступившие в силу изменения.
    active: Vec<Pending>,
    /// Последняя записанная редакция каждого акта.
    current: Vec<Option<EditionRef>>,
    commits: Vec<Commit>,
    main: Option<usize>,
    /// Акт -> последний коммит его ветки.
    branches: BTreeMap<usize, usize>,
    tags: BTreeMap<String, Tag>,
}

impl<'a> Writer<'a> {
    fn new(
        plan: &'a Plan,
        initiatives: &'a BTreeMap<Law, Initiative>,
        upcoming: BTreeMap<Law, Vec<Pending>>,
    ) -> Self {
        Self {
            plan,
            initiatives,
            upcoming,
            active: Vec::new(),
            current: vec![None; plan.acts.len()],
            commits: Vec::new(),
            main: None,
            branches: BTreeMap::new(),
            tags: BTreeMap::new(),
        }
    }

    /// Дописывает коммит в ветку кодекса или в `main`.
    fn push(&mut self, branch: Option<usize>, mut commit: Commit) {
        let index = self.commits.len();
        let tip = match branch {
            Some(act) => self.branches.insert(act, index).or(self.main),
            None => self.main.replace(index),
        };
        commit.parents.splice(0..0, tip);
        self.commits.push(commit);
    }

    /// Прежний кодекс, который акт заменит, когда вступит в силу.
    fn predecessor(&self, act: usize) -> Option<(usize, &'a Successor)> {
        let successors = self.plan.successors.iter().enumerate();
        successors
            .filter_map(|(old, s)| Some((old, s.as_ref()?)))
            .find(|(_, s)| s.act == act)
    }

    /// Ветка, в которой акт лежит на эту дату.
    fn branch(&self, act: usize, date: NaiveDate) -> Option<usize> {
        self.predecessor(act)
            .filter(|(_, s)| s.in_branch && date < s.date)
            .map(|_| act)
    }

    /// Закон, меняющий и действующий кодекс, и кодекс в ветке, даёт по коммиту в каждую.
    fn law(&mut self, law: Law) {
        let mut by_branch: BTreeMap<Option<usize>, Vec<EditionRef>> = BTreeMap::new();
        for step in &self.plan.steps[&law] {
            let branch = self.branch(step.act, law.date);
            by_branch.entry(branch).or_default().push(*step);
        }
        let mut pending = self.upcoming.remove(&law).unwrap_or_default();
        for (branch, editions) in by_branch {
            let here = |p: &mut Pending| editions.iter().any(|step| step.act == p.act);
            let pending = pending.extract_if(.., here).collect();
            self.law_in(branch, law, &editions, pending);
        }
    }

    fn law_in(
        &mut self,
        branch: Option<usize>,
        law: Law,
        editions: &[EditionRef],
        pending: Vec<Pending>,
    ) {
        let acts = &self.plan.acts;
        for step in editions {
            self.current[step.act] = Some(*step);
        }
        let base = editions.iter().find(|step| step.is_base());
        let replaced: Vec<(usize, &Successor)> = editions
            .iter()
            .filter(|step| step.is_base())
            .filter_map(|step| self.predecessor(step.act))
            .collect();
        for (old, successor) in &replaced {
            if branch.is_none() {
                self.retire(*old, law.date, &replaced_reason(&acts[successor.act], None));
            }
            self.remove(branch, *old, successor, law.date);
        }
        let repealed: Vec<EditionRef> = editions
            .iter()
            .copied()
            .filter(|step| self.plan.is_repeal(*step))
            .collect();
        for step in &repealed {
            self.retire(step.act, law.date, &repealed_reason(&acts[step.act], law));
        }
        let message = law_message(
            acts,
            law,
            editions,
            &pending,
            &replaced,
            &repealed,
            self.initiatives.get(&law),
        );
        self.active.extend(pending);
        let (author, committer) = match base.map(|step| &acts[step.act]) {
            Some(act) if act.is_soviet() => (adopting_body(act), adopting_body(act)),
            Some(act) => (adopting_body(act), president()),
            None => amending_bodies(law),
        };
        let commit = Commit {
            when: law.date.and_time(NaiveTime::MIN) + TimeDelta::hours(12),
            author,
            committer,
            message,
            parents: Vec::new(),
            dirs: editions.iter().map(|step| self.render(*step)).collect(),
        };
        self.push(branch, commit);
    }

    /// Прежнего кодекса больше нет, на его последнюю версию ставится тег.
    fn retire(&mut self, old: usize, date: NaiveDate, reason: &str) {
        self.active.retain(|p| p.act != old);
        let act = &self.plan.acts[old];
        let Some(commit) = self.main.filter(|_| act.kind.tagged) else {
            return;
        };
        let tag = Tag {
            commit,
            when: date.and_time(NaiveTime::MIN),
            author: robot(),
            message: tag_message(act, reason),
        };
        self.tags.insert(version_tag(act), tag);
    }

    fn readme(&mut self, date: NaiveDate) {
        let files = BTreeMap::from([(README.to_string(), REPOSITORY_README.to_string())]);
        let commit = Commit {
            when: date.and_time(NaiveTime::MIN),
            author: robot(),
            committer: robot(),
            message: "README: описание репозитория\n".to_string(),
            parents: Vec::new(),
            dirs: BTreeMap::from([(String::new(), files)]),
        };
        self.push(None, commit);
    }

    /// Удаляет прежний кодекс перед новым, в `main` или в ветке нового.
    fn remove(
        &mut self,
        branch: Option<usize>,
        old: usize,
        successor: &Successor,
        date: NaiveDate,
    ) {
        let acts = &self.plan.acts;
        let commit = Commit {
            when: date.and_time(NaiveTime::MIN),
            author: robot(),
            committer: robot(),
            message: removal_message(&acts[old], &acts[successor.act], branch.is_some()),
            parents: Vec::new(),
            dirs: BTreeMap::from([(act_dir(&acts[old]), BTreeMap::new())]),
        };
        self.push(branch, commit);
    }

    fn merge(&mut self, act: usize, date: NaiveDate) {
        let (Some((old, successor)), Some(step), Some(tip)) = (
            self.predecessor(act),
            self.current[act],
            self.branches.remove(&act),
        ) else {
            return;
        };
        let reason = replaced_reason(&self.plan.acts[act], Some(date));
        self.retire(old, date, &reason);
        self.remove(None, old, successor, date);
        let commit = Commit {
            when: date.and_time(NaiveTime::MIN),
            author: robot(),
            committer: robot(),
            message: merge_message(&self.plan.acts, old, successor),
            parents: vec![tip],
            dirs: BTreeMap::from([self.render(step)]),
        };
        self.push(None, commit);
    }

    fn release(&mut self, law: Law, date: NaiveDate) {
        let released: Vec<Pending> = self
            .active
            .extract_if(.., |p| p.law == law && p.released == Some(date))
            .collect();
        let mut by_branch: BTreeMap<Option<usize>, Vec<Pending>> = BTreeMap::new();
        for p in released {
            let branch = self.branch(p.act, date);
            by_branch.entry(branch).or_default().push(p);
        }
        for (branch, released) in by_branch {
            let dirs = released
                .iter()
                .filter_map(|p| Some(self.render(self.current[p.act]?)))
                .collect();
            let commit = Commit {
                when: date.and_time(NaiveTime::MIN),
                author: robot(),
                committer: robot(),
                message: release_message(law, date, &released),
                parents: Vec::new(),
                dirs,
            };
            self.push(branch, commit);
        }
    }

    /// Папка акта целиком, с пометками `pending` и ссылкой на источник.
    fn render(&self, step: EditionRef) -> (String, BTreeMap<String, String>) {
        let act = &self.plan.acts[step.act];
        if self.plan.is_repeal(step) {
            return (act_dir(act), BTreeMap::new());
        }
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
                    .push_str(&format!("  - law: {}\n    {term}\n", p.law.title()));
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
fn find_successor(acts: &[ActHistory], dirs: &[String], act: usize) -> Option<Successor> {
    let adopted = |a: usize| acts[a].editions[0].date;
    (0..acts.len())
        .filter(|&a| adopted(a) > adopted(act) && dirs[a] == dirs[act])
        .min_by_key(|&a| adopted(a))
        .map(|a| Successor {
            act: a,
            date: adopted(a),
            in_branch: false,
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::convert;

    fn build(
        acts: &[ActHistory],
        initiatives: &BTreeMap<Law, Initiative>,
        today: NaiveDate,
    ) -> Result<History> {
        super::build(&plan(acts.to_vec())?, initiatives, today)
    }

    fn day(text: &str) -> NaiveDate {
        text.parse().unwrap()
    }

    fn act(code: &str, title: &str, number: u32, editions: &[(&str, &str)]) -> ActHistory {
        ActHistory {
            code: code.into(),
            kind: &kind::CODE,
            name: format!("Кодекс КР № {number} \"{title} Кыргызской Республики\""),
            number,
            adopted: day(editions[0].0),
            text_as_of: None,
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

    #[test]
    fn readme_comes_after_older_laws() {
        let text = "<p>КОДЕКС<p><b>Статья 1. А</b><p>Текст.";
        let acts = [act("3-1", "Уголовный кодекс", 5, &[("2025-01-10", text)])];
        let build = |today: &str| build(&acts, &BTreeMap::new(), day(today)).unwrap();
        assert_eq!(build("2026-12-20").commits.len(), 1);
        let history = build("2026-12-21");
        assert_eq!(history.main, 1);
        assert!(history.commits[1].dirs[""].contains_key(README));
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
            let commits = build(&acts, &BTreeMap::new(), day(today)).unwrap().commits;
            let subject = |c: &Commit| c.message.lines().next().unwrap().to_string();
            commits.iter().map(subject).collect()
        };
        let expected = [
            "Кодекс КР от 10 января 2025 года № 5: Уголовный кодекс",
            "Кодекс КР от 10 января 2025 года № 6: Трудовой кодекс",
            "Закон КР от 1 марта 2025 года № 7: изменения в Уголовный кодекс, Трудовой кодекс",
            "Закон КР от 2 апреля 2025 года № 8: изменения в Уголовный кодекс",
            "Вступил в силу Закон КР от 1 марта 2025 года № 7",
        ];
        assert_eq!(subjects("2025-07-01"), expected);
        assert_eq!(subjects("2025-06-30"), expected[..4]);

        let commits = build(&acts, &BTreeMap::new(), day("2025-07-01"))
            .unwrap()
            .commits;
        let article = |commit: usize, name: &str| {
            commits[commit].dirs["kg/kodeksy/ugolovnyy-kodeks"][name].clone()
        };
        let header = "---\npending:\n  - law: Закон КР от 1 марта 2025 года № 7\n    \
                      in_force: 2025-07-01\n---\n\n# Статья 1. А\n\nНовый.\n";
        assert_eq!(article(2, "statya-001.md"), header);
        // Закон № 8 пометку о законе № 7 не снимает и сам действует сразу.
        assert_eq!(article(3, "statya-001.md"), header);
        assert!(article(3, "statya-002.md").starts_with("# Статья 2"));
        assert_eq!(article(4, "statya-001.md"), "# Статья 1. А\n\nНовый.\n");
        assert_eq!(commits[4].dirs.len(), 2);

        assert_eq!(commits[2].author.email, "zhogorku-kenesh@laws.invalid");
        assert_eq!(commits[2].committer.email, "prezident@laws.invalid");
        assert!(commits[2].message.contains("Изменено: статья 1\n"));
        assert!(commits[2].message.contains("\nIn-force: 2025-07-01\n"));
    }

    /// Закон № 7 меняет два кодекса с разными сроками: пометка снимается в каждом в свой день.
    #[test]
    fn releases_each_act_on_its_own_date() {
        let edition = |date: &str| {
            format!(
                "<p><i>Внимание! Изменения, внесенные Законом КР от 1 марта 2025 года № 7, \
                 вступают в силу с {date}</i><p>КОДЕКС<p><b>Статья 1. А</b><p>Новый.\
                 <p>(В редакции Закона КР от 1 марта 2025 года № 7)"
            )
        };
        let old = "<p>КОДЕКС<p><b>Статья 1. А</b><p>Старый.";
        let (soon, later) = (edition("1 июля 2025 года"), edition("1 января 2026 года"));
        let acts = [
            act(
                "3-1",
                "Уголовный кодекс",
                5,
                &[("2025-01-10", old), ("2025-03-01", &soon)],
            ),
            act(
                "3-2",
                "Трудовой кодекс",
                6,
                &[("2025-01-10", old), ("2025-03-01", &later)],
            ),
        ];
        let history = build(&acts, &BTreeMap::new(), day("2025-12-31")).unwrap();
        let release = history.commits.last().unwrap();
        assert!(
            release
                .message
                .starts_with("Вступил в силу Закон КР от 1 марта 2025 года № 7")
        );
        assert_eq!(
            release.dirs.keys().collect::<Vec<_>>(),
            ["kg/kodeksy/ugolovnyy-kodeks"]
        );
        let history = build(&acts, &BTreeMap::new(), day("2026-01-01")).unwrap();
        let release = history.commits.last().unwrap();
        assert_eq!(
            release.dirs.keys().collect::<Vec<_>>(),
            ["kg/kodeksy/trudovoy-kodeks"]
        );
        assert!(release.message.contains("In-force: 2026-01-01"));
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
            let history = build(&[act], &BTreeMap::new(), day("2025-07-01")).unwrap();
            let text = |c: &Commit| format!("{c:?}");
            history.commits.iter().map(text).collect::<Vec<_>>()
        };
        let before = commits(false, None);
        assert!(before[1].contains("срок на сайте не указан"));
        let after = commits(true, Some(day("2025-04-05")));
        assert_eq!(after[..2], before[..]);
        assert_eq!(after.len(), 3);
        assert!(after[2].contains("2025-04-05"));
        assert!(!after[2].contains("pending"));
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
        let history = build(&acts, &BTreeMap::new(), day("2025-07-01")).unwrap();
        assert!(history.warnings.is_empty());
        assert_eq!(history.commits.len(), 4);
        assert_eq!(
            history.tags.keys().collect::<Vec<_>>(),
            ["trudovoy-kodeks-2004"]
        );
        let tag = &history.tags["trudovoy-kodeks-2004"];
        assert_eq!(tag.commit, 1);
        insta::assert_snapshot!(tag.message);
        let dir = "kg/kodeksy/trudovoy-kodeks";
        let removal = &history.commits[2];
        assert!(removal.dirs[dir].is_empty());
        assert!(
            removal
                .message
                .starts_with("Удалён прежний кодекс от 4 августа 2004 года № 106")
        );
        let last = &history.commits[3];
        let files: Vec<&String> = last.dirs["kg/kodeksy/trudovoy-kodeks"].keys().collect();
        assert_eq!(files, ["README.md", "statya-001.md"]);
        assert!(last.message.contains(
            "Заменяет прежний кодекс от 4 августа 2004 года № 106, \
             утративший силу по Закону КР от 10 января 2025 года № 24."
        ));
    }

    /// Прежний кодекс ещё меняют, когда новый уже подписан: новый ждёт в ветке.
    #[test]
    fn merges_signed_code_when_it_takes_effect() {
        let old = "<p>КОДЕКС<p><b>Статья 1. А</b><p>Старый.";
        let changed = "<p>УТРАЧИВАЕТ СИЛУ с 1 января 2019 года в соответствии с Законом КР \
                       от 24 января 2017 года № 10<p>КОДЕКС<p><b>Статья 1. А</b><p>Правка.\
                       <p>(В редакции Закона КР от 20 февраля 2017 года № 26)";
        let repealed = changed.replace("УТРАЧИВАЕТ", "УТРАТИЛ");
        let new = "<p>(Вводится в действие Законом КР от 24 января 2017 года № 10 \
                   с 1 января 2019 года)<p>КОДЕКС<p><b>Статья 1. В</b><p>Новый.";
        let editions = [
            ("1997-10-01", old),
            ("2017-02-20", changed),
            // Сайт добавляет в конец редакцию с датой отменившего закона.
            ("2017-01-24", &repealed),
        ];
        let mut acts = [
            act("3-1", "Уголовный кодекс", 68, &editions),
            act("3-2", "Уголовный кодекс", 19, &[("2017-02-02", new)]),
        ];
        acts[0].name = "Кодекс КР от 1 октября 1997 года № 68 \
                        \"Уголовный кодекс Кыргызской Республики от 1 октября 1997 года № 68\""
            .into();
        let history = build(&acts, &BTreeMap::new(), day("2025-07-01")).unwrap();
        assert!(history.warnings.is_empty(), "{:?}", history.warnings);
        let parents: Vec<&[usize]> = history.commits.iter().map(|c| &c.parents[..]).collect();
        // Старый кодекс; в ветке удаление старого и новый; правка старого; удаление старого
        // в `main`; слияние.
        let expected: [&[usize]; 6] = [&[], &[0], &[1], &[0], &[3], &[4, 2]];
        assert_eq!(parents, expected);
        assert_eq!(history.main, 5);
        assert!(history.branches.is_empty());
        assert_eq!(history.tags["ugolovnyy-kodeks-1997"].commit, 3);
        let dir = "kg/kodeksy/ugolovnyy-kodeks";
        assert!(history.commits[1].dirs[dir].is_empty() && history.commits[4].dirs[dir].is_empty());
        assert_eq!(history.commits[5].dirs[dir], history.commits[2].dirs[dir]);
        insta::assert_snapshot!(
            [1, 2, 4, 5]
                .map(|i| history.commits[i].message.as_str())
                .join("-----\n")
        );

        let history = build(&acts, &BTreeMap::new(), day("2018-12-31")).unwrap();
        assert_eq!(history.main, 3);
        assert_eq!(history.branches["ugolovnyy-kodeks-2017"], 2);
        assert!(history.tags.is_empty());
    }

    #[test]
    fn dates_first_text_before_the_second() {
        let text = "<p>КОДЕКС<p>(По состоянию на 1 июля 1996 года)<p><b>Статья 1. А</b><p>Текст.";
        let dated = |second: &str| {
            let mut act = act(
                "3-1",
                "Уголовный кодекс",
                0,
                &[("1960-12-29", text), (second, text)],
            );
            act.date_first_text();
            let first = &act.editions[0];
            (act.text_as_of, first.date, first.text.warnings.len())
        };
        let as_of = day("1996-07-01");
        assert_eq!(dated("1997-01-01"), (Some(as_of), as_of, 0));
        // Следующая редакция не может быть раньше первой.
        assert_eq!(dated("1996-05-01"), (Some(as_of), day("1996-04-30"), 1));
    }

    /// Правка нового кодекса вступает в силу в один день с ним: сначала слияние.
    #[test]
    fn merge_goes_before_release_of_the_same_day() {
        let old = "<p>КОДЕКС<p><b>Статья 1. А</b><p>Старый.";
        let repealed = "<p>УТРАТИЛ СИЛУ в соответствии с Законом КР от 24 января 2017 года № 10\
                        <p>КОДЕКС<p><b>Статья 1. А</b><p>Правка.\
                        <p>(В редакции Закона КР от 20 марта 2018 года № 26)";
        let new = "<p>(Вводится в действие Законом КР от 24 января 2017 года № 10 \
                   с 1 января 2019 года)<p>КОДЕКС<p><b>Статья 1. В</b><p>Новый.";
        let changed = "<p>Внимание! Изменения, внесенные Законом КР от 4 августа 2018 года № 85, \
                       вступают в силу с 1 января 2019 года\
                       <p>(Вводится в действие Законом КР от 24 января 2017 года № 10 \
                       с 1 января 2019 года)<p>КОДЕКС<p><b>Статья 1. В</b><p>Другой.\
                       <p>(В редакции Закона КР от 4 августа 2018 года № 85)";
        let editions = [("1997-10-01", old), ("2018-03-20", repealed)];
        let acts = [
            act("3-1", "Уголовный кодекс", 68, &editions),
            act(
                "3-2",
                "Уголовный кодекс",
                19,
                &[("2017-02-02", new), ("2018-08-04", changed)],
            ),
        ];
        let history = build(&acts, &BTreeMap::new(), day("2025-07-01")).unwrap();
        let [.., merge, release] = &history.commits[..] else {
            panic!("мало коммитов");
        };
        assert_eq!(merge.parents.len(), 2);
        let branch = &history.commits[merge.parents[1]];
        assert_eq!(merge.dirs, branch.dirs);
        let file =
            |commit: &Commit| commit.dirs["kg/kodeksy/ugolovnyy-kodeks"]["statya-001.md"].clone();
        assert!(file(merge).starts_with("---\npending:"));
        assert!(file(release).starts_with("# Статья 1. В"));
    }

    /// Правка закона № 7 видна только в редакции закона № 8.
    #[test]
    fn law_without_own_edition_gets_commit() {
        let old = "<p>КОДЕКС<p><b>Статья 1. А</b><p>Старый.<p><b>Статья 2. Б</b><p>Прежний.";
        let new = "<p>КОДЕКС<p>(В редакции Законов КР от 1 марта 2025 года № 7, 2 апреля 2025 года № 8)\
                   <p><b>Статья 1. А</b><p>Новый.<p>(В редакции Закона КР от 1 марта 2025 года № 7)\
                   <p><b>Статья 2. Б</b><p>Другой.<p>(В редакции Закона КР от 2 апреля 2025 года № 8)";
        let editions = [("2025-01-10", old), ("2025-04-02", new)];
        let acts = [act("3-1", "Уголовный кодекс", 5, &editions)];
        let history = build(&acts, &BTreeMap::new(), day("2025-07-01")).unwrap();
        assert_eq!(history.commits.len(), 3);
        let message = |i: usize| history.commits[i].message.as_str();
        assert!(message(1).starts_with("Закон КР от 1 марта 2025 года № 7:"));
        assert!(message(1).contains("Изменено: статья 1\n"));
        assert!(message(2).contains("Изменено: статья 2\n"));
    }

    /// Кодекс отменён, нового вместо него нет: папка исчезает, последняя версия остаётся в теге.
    #[test]
    fn repealed_code_is_removed() {
        let old = "<p>КОДЕКС<p><b>Статья 1. А</b><p>Старый.";
        let repealed =
            format!("<p>УТРАТИЛ СИЛУ<p>в соответствии с Законом КР от 2 июля 2011 года № 68{old}");
        let editions = [("1999-05-29", old), ("2011-07-02", &repealed)];
        let acts = [act("3-4", "О выборах в", 39, &editions)];
        let history = build(&acts, &BTreeMap::new(), day("2025-07-01")).unwrap();
        assert_eq!(history.commits.len(), 2);
        let last = &history.commits[1];
        assert!(last.dirs["kg/kodeksy/kodeks-o-vyborakh-v"].is_empty());
        assert!(
            last.message.starts_with(
                "Закон КР от 2 июля 2011 года № 68: утратил силу Кодекс о выборах в\n"
            )
        );
        assert_eq!(history.tags["kodeks-o-vyborakh-v-1999"].commit, 0);
        assert!(
            history.tags["kodeks-o-vyborakh-v-1999"]
                .message
                .contains("Закон КР от 2 июля 2011 года № 68")
        );
    }

    #[test]
    fn refuses_edition_without_known_law() {
        let html = "<p>КОДЕКС<p><b>Статья 1. А</b>";
        let editions = [("2025-01-10", html), ("2025-03-01", html)];
        assert!(
            build(
                &[act("3-1", "Кодекс", 5, &editions)],
                &BTreeMap::new(),
                day("2025-07-01")
            )
            .is_err()
        );
    }
}
