//! Запись готовой истории в git-репозиторий.

use std::cell::OnceCell;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::rc::Rc;

use anyhow::{Context, Result};
use chrono::NaiveDateTime;
use git2::build::CheckoutBuilder;
use git2::{FileMode, Oid, Repository, RepositoryInitOptions, Signature, Time};

use crate::history::{History, Person};

const BRANCHES: &str = "refs/heads/";
const MAIN: &str = "refs/heads/main";
/// Бишкек, UTC+6, в минутах.
const OFFSET: i32 = 6 * 60;

/// Папка после коммита. Неизменившиеся папки у коммитов общие, иначе тысяча коммитов по
/// двадцать тысяч файлов не поместилась бы в память.
#[derive(Default, Clone)]
struct Dir {
    files: BTreeMap<String, Oid>,
    dirs: BTreeMap<String, Rc<Dir>>,
    /// Уже записанное дерево git.
    tree: OnceCell<Oid>,
}

/// Строит историю с нуля и переставляет на неё `main`. Одинаковые данные дают те же самые
/// хэши коммитов, поэтому повторный запуск без изменений ничего не меняет.
pub fn write(path: &Path, history: &History) -> Result<Oid> {
    let repo = if path.join(".git").exists() {
        Repository::open(path)
    } else {
        Repository::init_opts(path, RepositoryInitOptions::new().initial_head("main"))
    }
    .with_context(|| format!("не открыл репозиторий {}", path.display()))?;

    // Коммит меняет то, что было в первом родителе, поэтому содержимое помним по коммитам.
    let mut written: Vec<(Oid, Dir)> = Vec::with_capacity(history.commits.len());
    // Большинство статей от коммита к коммиту не меняется; второй раз их не записываем.
    let mut blobs: HashMap<&str, Oid> = HashMap::new();
    for commit in &history.commits {
        let first = commit.parents.first();
        let mut root = first.map_or_else(Dir::default, |p| written[*p].1.clone());
        for (dir_path, files) in &commit.dirs {
            let mut dir = &mut root;
            dir.tree.take();
            for part in dir_path.split('/').filter(|p| !p.is_empty()) {
                dir = Rc::make_mut(dir.dirs.entry(part.to_string()).or_default());
                dir.tree.take();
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
        let parents = commit
            .parents
            .iter()
            .map(|p| repo.find_commit(written[*p].0));
        let parents = parents.collect::<Result<Vec<_>, _>>()?;
        let time = bishkek(commit.when);
        let oid = repo.commit(
            None,
            &signature(&commit.author, &time)?,
            &signature(&commit.committer, &time)?,
            &commit.message,
            &tree,
            &parents.iter().collect::<Vec<_>>(),
        )?;
        written.push((oid, root));
    }

    let head = written[history.main].0;
    repo.reference(MAIN, head, true, "kg-law-sync build")?;
    for (name, tag) in &history.tags {
        let commit = repo.find_object(written[tag.commit].0, None)?;
        let tagger = signature(&tag.author, &bishkek(tag.when))?;
        repo.tag(name, &commit, &tagger, &tag.message, true)?;
    }
    for (name, commit) in &history.branches {
        let name = format!("{BRANCHES}{name}");
        repo.reference(&name, written[*commit].0, true, "kg-law-sync build")?;
    }
    repo.set_head(MAIN)?;
    repo.checkout_head(Some(CheckoutBuilder::new().force()))?;
    Ok(head)
}

fn bishkek(when: NaiveDateTime) -> Time {
    Time::new(when.and_utc().timestamp() - i64::from(OFFSET) * 60, OFFSET)
}

fn signature(person: &Person, time: &Time) -> Result<Signature<'static>> {
    Ok(Signature::new(&person.name, &person.email, time)?)
}

impl Dir {
    fn is_empty(&self) -> bool {
        self.files.is_empty() && self.dirs.values().all(|dir| dir.is_empty())
    }
}

fn write_tree(repo: &Repository, dir: &Dir) -> Result<Oid> {
    if let Some(tree) = dir.tree.get() {
        return Ok(*tree);
    }
    let mut builder = repo.treebuilder(None)?;
    for (name, blob) in &dir.files {
        builder.insert(name, *blob, FileMode::Blob.into())?;
    }
    // Папки отменённого кодекса в дереве быть не должно.
    for (name, child) in dir.dirs.iter().filter(|(_, d)| !d.is_empty()) {
        builder.insert(name, write_tree(repo, child)?, FileMode::Tree.into())?;
    }
    let tree = builder.write()?;
    Ok(*dir.tree.get_or_init(|| tree))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{Commit, Tag};

    fn commit(when: &str, text: &str, parents: &[usize]) -> Commit {
        let person = |name: &str| Person {
            name: name.into(),
            email: "a@laws.invalid".into(),
        };
        Commit {
            when: when.parse().unwrap(),
            author: person("Жогорку Кенеш"),
            committer: person("Президент"),
            message: "Закон\n".into(),
            parents: parents.to_vec(),
            dirs: BTreeMap::from([(
                "kg/a".to_string(),
                BTreeMap::from([("1.md".to_string(), text.to_string())]),
            )]),
        }
    }

    #[test]
    fn writes_reproducible_history() {
        let dir = tempfile::tempdir().unwrap();
        let tag = Tag {
            commit: 0,
            when: "2025-03-01T00:00:00".parse().unwrap(),
            author: commit("2025-03-01T00:00:00", "", &[]).author,
            message: "Прежний кодекс\n".into(),
        };
        let mut history = History {
            commits: vec![
                commit("2025-01-10T12:00:00", "старый", &[]),
                commit("2025-03-01T12:00:00", "новый", &[0]),
            ],
            tags: BTreeMap::from([("a-2025".to_string(), tag)]),
            main: 1,
            branches: BTreeMap::new(),
            warnings: Vec::new(),
        };
        let head = write(dir.path(), &history).unwrap();
        assert_eq!(write(dir.path(), &history).unwrap(), head);

        let repo = Repository::open(dir.path()).unwrap();
        let last = repo.head().unwrap().peel_to_commit().unwrap();
        assert_eq!(last.parent_count(), 1);
        let tag = repo.find_reference("refs/tags/a-2025").unwrap();
        let tag = tag.peel_to_tag().unwrap();
        assert_eq!(last.parent_id(0).unwrap(), tag.target_id());
        assert_eq!(tag.message(), Ok(Some("Прежний кодекс\n")));
        assert_eq!(last.author().name(), Ok("Жогорку Кенеш"));
        assert_eq!(last.committer().name(), Ok("Президент"));
        // Полдень в Бишкеке — 06:00 UTC.
        assert_eq!(last.time().seconds() % 86_400, 6 * 3600);
        assert_eq!(last.time().offset_minutes(), 360);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("kg/a/1.md")).unwrap(),
            "новый"
        );

        // Ветка от первого коммита и слияние.
        let side = commit("2025-02-01T12:00:00", "ветка", &[0]);
        let merge = commit("2025-04-01T12:00:00", "ветка", &[1, 2]);
        history.commits.extend([side, merge]);
        history.branches.insert("b".into(), 2);
        history.main = 3;
        write(dir.path(), &history).unwrap();
        let merge = repo.head().unwrap().peel_to_commit().unwrap();
        assert_eq!(merge.parent_id(0).unwrap(), head);
        let branch = repo.refname_to_id("refs/heads/b").unwrap();
        assert_eq!(merge.parent_id(1).unwrap(), branch);
        assert_eq!(merge.tree_id(), repo.find_commit(branch).unwrap().tree_id());
    }
}
