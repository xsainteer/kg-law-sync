//! Сайт для тех, кто не пользуется git: текст актов, история каждой статьи, каким законом
//! получил нынешний вид каждый абзац, страницы изменяющих законов. Собирается из готового
//! репозитория законов, поэтому всегда совпадает с ним; публикуется на GitHub Pages.

mod diff;
mod pages;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use chrono::{DateTime, NaiveDate};
use git2::{Oid, Repository, Sort, Tree};

/// Коммит репозитория законов.
pub struct Entry {
    pub oid: Oid,
    pub date: NaiveDate,
    pub author: String,
    pub subject: String,
    /// Абзацы сообщения между заголовком и трейлерами.
    pub body: Vec<String>,
    /// «Source: https://...»
    pub trailers: Vec<(String, String)>,
    pub changes: Vec<Change>,
}

impl Entry {
    /// Технические коммиты: README, удаление прежнего кодекса, «Вступил в силу».
    pub fn is_technical(&self) -> bool {
        self.author == "kg-law-sync"
    }

    pub fn page(&self) -> String {
        format!("izmeneniya/{}.html", &self.oid.to_string()[..10])
    }
}

pub struct Change {
    pub path: String,
    pub old: Option<Oid>,
    pub new: Option<Oid>,
}

/// Версия файла: номер коммита и содержимое, `None` — файл удалён.
#[derive(Clone, Copy)]
pub struct Version {
    pub commit: usize,
    pub blob: Option<Oid>,
}

pub struct Site {
    repo: Repository,
    /// От старых к новым, родители раньше детей.
    pub commits: Vec<Entry>,
    /// Путь -> версии от старой к новой.
    pub files: BTreeMap<String, Vec<Version>>,
    /// Папки актов в `main`: `kg/kodeksy/ugolovnyy-kodeks`.
    pub acts: Vec<String>,
    /// Файлы в `main` (только `kg/`).
    pub current: BTreeMap<String, Oid>,
}

impl Site {
    pub fn text(&self, blob: Oid) -> String {
        self.repo
            .find_blob(blob)
            .map(|b| String::from_utf8_lossy(b.content()).into_owned())
            .unwrap_or_default()
    }
}

/// Собирает сайт из ветки `main` репозитория `repo` в папку `out` (прежнее содержимое
/// удаляется).
pub fn generate(repo: &Path, out: &Path) -> Result<()> {
    let repo =
        Repository::open(repo).with_context(|| format!("нет репозитория {}", repo.display()))?;
    let site = read(repo)?;
    if out.exists() {
        fs::remove_dir_all(out).with_context(|| format!("не удалил {}", out.display()))?;
    }
    let pages = pages::all(&site);
    for (path, html) in &pages {
        let path = out.join(path);
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::write(&path, html).with_context(|| format!("не записал {}", path.display()))?;
    }
    println!(
        "Сайт: страниц {}, актов {}, коммитов {}. Папка: {}",
        pages.len(),
        site.acts.len(),
        site.commits.len(),
        out.display()
    );
    Ok(())
}

fn read(repo: Repository) -> Result<Site> {
    let mut walk = repo.revwalk()?;
    walk.push_ref("refs/heads/main")
        .context("в репозитории нет ветки main")?;
    walk.set_sorting(Sort::TOPOLOGICAL | Sort::REVERSE)?;
    let mut commits = Vec::new();
    let mut files: BTreeMap<String, Vec<Version>> = BTreeMap::new();
    for oid in walk {
        let commit = repo.find_commit(oid?)?;
        let tree = commit.tree()?;
        let parents: Vec<Tree> = commit
            .parents()
            .map(|p| p.tree())
            .collect::<Result<_, _>>()?;
        let diff = repo.diff_tree_to_tree(parents.first(), Some(&tree), None)?;
        let mut changes = Vec::new();
        for delta in diff.deltas() {
            let file = delta.new_file().path().or(delta.old_file().path());
            let Some(path) = file.and_then(|p| p.to_str()) else {
                continue;
            };
            if !path.starts_with("kg/") || !path.ends_with(".md") {
                continue;
            }
            let id = |id: Oid| (!id.is_zero()).then_some(id);
            let (old, new) = (id(delta.old_file().id()), id(delta.new_file().id()));
            // Слияние ветки нового кодекса: файл, уже бывший в ветке, — не новое изменение.
            let in_branch = parents.iter().skip(1).any(|p| blob_at(p, path) == new);
            if in_branch {
                continue;
            }
            changes.push(Change {
                path: path.to_string(),
                old,
                new,
            });
        }
        let index = commits.len();
        for change in &changes {
            files.entry(change.path.clone()).or_default().push(Version {
                commit: index,
                blob: change.new,
            });
        }
        let author = commit.author();
        let when = author.when();
        let seconds = when.seconds() + i64::from(when.offset_minutes()) * 60;
        let date = DateTime::from_timestamp(seconds, 0)
            .context("неверное время коммита")?
            .date_naive();
        let (subject, body, trailers) = parse_message(commit.message().unwrap_or_default());
        commits.push(Entry {
            oid: commit.id(),
            date,
            author: author.name().unwrap_or_default().to_string(),
            subject,
            body,
            trailers,
            changes,
        });
    }

    let head = repo.find_reference("refs/heads/main")?.peel_to_tree()?;
    let mut current = BTreeMap::new();
    head.walk(git2::TreeWalkMode::PreOrder, |dir, entry| {
        let path = format!("{dir}{}", entry.name().unwrap_or_default());
        if path.starts_with("kg/") && path.ends_with(".md") {
            current.insert(path, entry.id());
        }
        git2::TreeWalkResult::Ok
    })?;
    let acts = current
        .keys()
        .filter_map(|path| path.strip_suffix("/README.md"))
        .map(str::to_string)
        .collect();
    drop(head);
    Ok(Site {
        repo,
        commits,
        files,
        acts,
        current,
    })
}

fn blob_at(tree: &Tree, path: &str) -> Option<Oid> {
    tree.get_path(Path::new(path)).ok().map(|e| e.id())
}

/// Заголовок, абзацы и трейлеры: последний абзац, если все его строки вида «Key: value».
fn parse_message(message: &str) -> (String, Vec<String>, Vec<(String, String)>) {
    let mut paragraphs: Vec<String> = message
        .trim()
        .split("\n\n")
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect();
    let subject = if paragraphs.is_empty() {
        String::new()
    } else {
        paragraphs.remove(0)
    };
    let trailer = |line: &str| {
        let (key, value) = line.split_once(": ")?;
        let is_key = key.starts_with(|c: char| c.is_ascii_uppercase())
            && key.chars().all(|c| c.is_ascii_alphabetic() || c == '-');
        is_key.then(|| (key.to_string(), value.trim().to_string()))
    };
    let mut trailers = Vec::new();
    if let Some(last) = paragraphs.last() {
        let parsed: Option<Vec<_>> = last.lines().map(trailer).collect();
        if let Some(parsed) = parsed {
            trailers = parsed;
            paragraphs.pop();
        }
    }
    (subject, paragraphs, trailers)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_message_into_parts() {
        let message = "Закон КР от 1 марта 2025 года № 7: изменения в Уголовный кодекс\n\n\
                       Закон КР ... \"О внесении изменений\"\n\nУголовный кодекс\nИзменено: статья 1\n\n\
                       In-force: 2025-07-01\nSource: https://cbd.minjust.gov.kg/3-1/edition/2/ru\n";
        let (subject, body, trailers) = parse_message(message);
        assert_eq!(
            subject,
            "Закон КР от 1 марта 2025 года № 7: изменения в Уголовный кодекс"
        );
        assert_eq!(body.len(), 2);
        assert_eq!(
            trailers[0],
            ("In-force".to_string(), "2025-07-01".to_string())
        );
        assert_eq!(trailers.len(), 2);
    }
}
