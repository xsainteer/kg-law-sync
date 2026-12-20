//! Можно ли заменить опубликованную историю новой без человека. Программа строит историю с нуля,
//! поэтому сбой сайта или конвертера иначе сам переписал бы её на GitHub.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;

use anyhow::{Context, Result};
use chrono::{DateTime, NaiveDate, TimeDelta};
use git2::{ObjectType, Oid, Repository, TreeWalkMode, TreeWalkResult};

const PUBLISHED: &str = "refs/remotes/origin/main";
/// Свежие коммиты меняются сами: позже находится инициатор, приходит следующая редакция.
const MAY_CHANGE_DAYS: i64 = 180;

/// Опубликованный `main`, каким его видел последний `git fetch` или `git clone`.
pub fn published(path: &Path) -> Option<Oid> {
    let repo = Repository::open(path).ok()?;
    repo.refname_to_id(PUBLISHED).ok()
}

/// Причины не публиковать. Пусто — можно.
pub fn problems(path: &Path, old: Oid, new: Oid, today: NaiveDate) -> Result<Vec<String>> {
    let repo = Repository::open(path)?;
    let (before, after) = (commits(&repo, old)?, commits(&repo, new)?);
    let mut problems = Vec::new();

    let laws = |ids: &HashSet<Oid>| -> Result<BTreeSet<String>> {
        let titles = ids.iter().map(|id| law(&repo, *id));
        Ok(titles
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .flatten()
            .collect())
    };
    for law in laws(&before)?.difference(&laws(&after)?) {
        problems.push(format!("из истории пропал {law}"));
    }

    let mut oldest: Option<NaiveDate> = None;
    for id in before.symmetric_difference(&after) {
        let time = repo.find_commit(*id)?.time();
        let seconds = time.seconds() + i64::from(time.offset_minutes()) * 60;
        let date = DateTime::from_timestamp(seconds, 0).context("непонятная дата коммита")?;
        let date = date.date_naive();
        oldest = Some(oldest.map_or(date, |oldest| oldest.min(date)));
    }
    if let Some(date) = oldest.filter(|date| *date < today - TimeDelta::days(MAY_CHANGE_DAYS)) {
        problems.push(format!(
            "история меняется с {date}, а сама программа вправе менять только последние \
             {MAY_CHANGE_DAYS} дней"
        ));
    }

    let after = files(&repo, new)?;
    for (dir, count) in files(&repo, old)? {
        let left = after.get(&dir).copied().unwrap_or(0);
        if left * 2 < count {
            problems.push(format!("{dir}: было файлов {count}, осталось {left}"));
        }
    }
    Ok(problems)
}

fn commits(repo: &Repository, head: Oid) -> Result<HashSet<Oid>> {
    let mut walk = repo.revwalk()?;
    walk.push(head)?;
    Ok(walk.collect::<Result<_, _>>()?)
}

/// «Закон КР от 6 ноября 2026 года № 152: изменения в ...» -> часть до двоеточия: список
/// кодексов может дополниться. У технических коммитов закона нет.
fn law(repo: &Repository, id: Oid) -> Result<Option<String>> {
    let commit = repo.find_commit(id)?;
    let subject = commit.summary()?.unwrap_or_default();
    let technical = ["Вступил в силу", "Снята пометка"];
    if technical.iter().any(|start| subject.starts_with(start)) {
        return Ok(None);
    }
    Ok(subject.split(':').next().map(str::to_string))
}

/// Сколько файлов в каждой папке.
fn files(repo: &Repository, commit: Oid) -> Result<BTreeMap<String, usize>> {
    let mut count = BTreeMap::new();
    let tree = repo.find_commit(commit)?.tree()?;
    tree.walk(TreeWalkMode::PreOrder, |dir, entry| {
        if entry.kind() == Some(ObjectType::Blob) {
            *count.entry(dir.to_string()).or_default() += 1;
        }
        TreeWalkResult::Ok
    })?;
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git;
    use crate::history::{Commit, History, Person};

    /// Коммит: дата, заголовок, число статей в папке.
    fn check(old: &[(&str, &str, usize)], new: &[(&str, &str, usize)]) -> Vec<String> {
        let dir = tempfile::tempdir().unwrap();
        let write = |commits: &[(&str, &str, usize)]| {
            let person = Person {
                name: "Жогорку Кенеш".into(),
                email: "a@laws.invalid".into(),
            };
            let commit = |(i, (date, subject, articles)): (usize, &(&str, &str, usize))| Commit {
                when: format!("{date}T12:00:00").parse().unwrap(),
                author: person.clone(),
                committer: person.clone(),
                message: format!("{subject}\n"),
                parents: i.checked_sub(1).into_iter().collect(),
                dirs: BTreeMap::from([(
                    "kg/a".to_string(),
                    (0..*articles)
                        .map(|n| (format!("{n}.md"), "текст".into()))
                        .collect(),
                )]),
            };
            let history = History {
                commits: commits.iter().enumerate().map(commit).collect(),
                tags: BTreeMap::new(),
                main: commits.len() - 1,
                branches: BTreeMap::new(),
                warnings: Vec::new(),
            };
            git::write(dir.path(), &history).unwrap()
        };
        let (old, new) = (write(old), write(new));
        problems(dir.path(), old, new, "2026-12-20".parse().unwrap()).unwrap()
    }

    const OLD: (&str, &str, usize) = ("2020-01-10", "Закон № 1: изменения в А", 10);

    #[test]
    fn lets_recent_changes_through() {
        let fresh = ("2026-11-06", "Закон № 2: изменения в А", 10);
        let next = ("2026-12-19", "Закон № 3: изменения в А", 9);
        assert!(check(&[OLD, fresh], &[OLD, fresh]).is_empty());
        assert!(check(&[OLD, fresh], &[OLD, fresh, next]).is_empty());
        let more = ("2026-11-06", "Закон № 2: изменения в А, Б", 10);
        assert!(check(&[OLD, fresh], &[OLD, more, next]).is_empty());
    }

    #[test]
    fn stops_suspicious_changes() {
        let fresh = ("2026-11-06", "Закон № 2: изменения в А", 10);
        assert_eq!(
            check(&[OLD, fresh], &[OLD]),
            ["из истории пропал Закон № 2"]
        );
        let edited = ("2020-01-10", "Закон № 1: изменения в А, Б", 10);
        let problems = check(&[OLD, fresh], &[edited, fresh]);
        assert!(
            problems[0].starts_with("история меняется с 2020-01-10"),
            "{problems:?}"
        );
        let cut = ("2026-12-19", "Закон № 3: изменения в А", 4);
        let problems = check(&[OLD, fresh], &[OLD, fresh, cut]);
        assert_eq!(problems, ["kg/a/: было файлов 10, осталось 4"]);
    }
}
