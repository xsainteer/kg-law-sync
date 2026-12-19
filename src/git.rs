//! Запись готовой истории в git-репозиторий.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use anyhow::{Context, Result};
use git2::build::CheckoutBuilder;
use git2::{FileMode, Oid, Repository, RepositoryInitOptions, Signature, Time};

use crate::history::{Commit, Person};

const TAGS: &str = "refs/tags/";
const BRANCH: &str = "refs/heads/main";
/// Бишкек, UTC+6, в минутах.
const OFFSET: i32 = 6 * 60;

#[derive(Default)]
struct Dir {
    files: BTreeMap<String, Oid>,
    dirs: BTreeMap<String, Dir>,
}

/// Строит историю с нуля и переставляет на неё `main`. Одинаковые данные дают те же самые
/// хэши коммитов, поэтому повторный запуск без изменений ничего не меняет.
///
/// `tags` — имя тега -> номер коммита в `commits`.
pub fn write(path: &Path, commits: &[Commit], tags: &BTreeMap<String, usize>) -> Result<Oid> {
    let repo = if path.join(".git").exists() {
        Repository::open(path)
    } else {
        Repository::init_opts(path, RepositoryInitOptions::new().initial_head("main"))
    }
    .with_context(|| format!("не открыл репозиторий {}", path.display()))?;

    let mut root = Dir::default();
    let mut head: Option<Oid> = None;
    let mut written = Vec::with_capacity(commits.len());
    // Большинство статей от коммита к коммиту не меняется; второй раз их не записываем.
    let mut blobs: HashMap<&str, Oid> = HashMap::new();
    for commit in commits {
        for (dir_path, files) in &commit.dirs {
            let mut dir = &mut root;
            for part in dir_path.split('/').filter(|p| !p.is_empty()) {
                dir = dir.dirs.entry(part.to_string()).or_default();
            }
            dir.files.clear();
            for (name, text) in files {
                let blob = match blobs.get(text.as_str()) {
                    Some(blob) => *blob,
                    None => repo.blob(text.as_bytes())?,
                };
                blobs.insert(text, blob);
                dir.files.insert(name.clone(), blob);
            }
        }
        let tree = repo.find_tree(write_tree(&repo, &root)?)?;
        let parent = head.map(|oid| repo.find_commit(oid)).transpose()?;
        let time = Time::new(
            commit.when.and_utc().timestamp() - i64::from(OFFSET) * 60,
            OFFSET,
        );
        head = Some(repo.commit(
            None,
            &signature(&commit.author, &time)?,
            &signature(&commit.committer, &time)?,
            &commit.message,
            &tree,
            &parent.iter().collect::<Vec<_>>(),
        )?);
        written.extend(head);
    }

    let head = head.context("история пуста")?;
    repo.reference(BRANCH, head, true, "kg-law-sync build")?;
    for (name, commit) in tags {
        let name = format!("{TAGS}{name}");
        repo.reference(&name, written[*commit], true, "kg-law-sync build")?;
    }
    repo.set_head(BRANCH)?;
    repo.checkout_head(Some(CheckoutBuilder::new().force()))?;
    Ok(head)
}

fn signature(person: &Person, time: &Time) -> Result<Signature<'static>> {
    Ok(Signature::new(&person.name, &person.email, time)?)
}

fn write_tree(repo: &Repository, dir: &Dir) -> Result<Oid> {
    let mut builder = repo.treebuilder(None)?;
    for (name, blob) in &dir.files {
        builder.insert(name, *blob, FileMode::Blob.into())?;
    }
    for (name, child) in &dir.dirs {
        builder.insert(name, write_tree(repo, child)?, FileMode::Tree.into())?;
    }
    Ok(builder.write()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(when: &str, text: &str) -> Commit {
        let person = |name: &str| Person {
            name: name.into(),
            email: "a@laws.invalid".into(),
        };
        Commit {
            when: when.parse().unwrap(),
            author: person("Жогорку Кенеш"),
            committer: person("Президент"),
            message: "Закон\n".into(),
            dirs: BTreeMap::from([(
                "kg/a".to_string(),
                BTreeMap::from([("1.md".to_string(), text.to_string())]),
            )]),
        }
    }

    #[test]
    fn writes_reproducible_history() {
        let dir = tempfile::tempdir().unwrap();
        let commits = [
            commit("2025-01-10T12:00:00", "старый"),
            commit("2025-03-01T12:00:00", "новый"),
        ];
        let tags = BTreeMap::from([("a-2025".to_string(), 0)]);
        let head = write(dir.path(), &commits, &tags).unwrap();
        assert_eq!(write(dir.path(), &commits, &tags).unwrap(), head);

        let repo = Repository::open(dir.path()).unwrap();
        let last = repo.head().unwrap().peel_to_commit().unwrap();
        assert_eq!(last.parent_count(), 1);
        let tagged = repo.refname_to_id("refs/tags/a-2025").unwrap();
        assert_eq!(last.parent_id(0).unwrap(), tagged);
        assert_eq!(last.author().name(), Ok("Жогорку Кенеш"));
        assert_eq!(last.committer().name(), Ok("Президент"));
        // Полдень в Бишкеке — 06:00 UTC.
        assert_eq!(last.time().seconds() % 86_400, 6 * 3600);
        assert_eq!(last.time().offset_minutes(), 360);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("kg/a/1.md")).unwrap(),
            "новый"
        );
    }
}
