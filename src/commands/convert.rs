//! Редакции одного акта -> папки с Markdown и отчёт о различиях между ними.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{Context, Result};

use super::load::convert_editions;
use crate::convert::{Converted, README};
use crate::store::{Store, StoredAct};

pub async fn convert_act(store: &Store, code: &str, out: &Path) -> Result<()> {
    let act = find_act(store.acts().await?, code)?;
    let editions = store.editions_with_text(code, "ru").await?;
    println!("{}", act.name);

    let mut previous: Option<Converted> = None;
    for (e, converted) in convert_editions(editions)? {
        let dir = out.join(format!("{:03}_{}", e.edition_code, e.id));
        write_files(&dir, &converted.files).await?;

        println!("[{}] {}", e.edition_code, e.name);
        match &previous {
            None => println!("  файлов: {}", converted.files.len()),
            Some(previous) => print_changes(previous, &converted),
        }
        for warning in &converted.warnings {
            println!("  ! {warning}");
        }
        previous = Some(converted);
    }
    println!("Готово: {}", out.display());
    Ok(())
}

fn find_act(acts: Vec<StoredAct>, code: &str) -> Result<StoredAct> {
    acts.into_iter()
        .find(|a| a.code == code)
        .with_context(|| format!("нет русских текстов {code}, сначала: kg-law-sync fetch {code}"))
}

/// Что изменилось по сравнению с прошлой редакцией. Файл, который изменился без новой пометки
/// «(В редакции ...)», — либо правка Минюста, либо шум конвертера; такие показываем отдельно.
fn print_changes(old: &Converted, new: &Converted) {
    let mut changed = Vec::new();
    let mut unmarked = Vec::new();
    for (name, text) in &new.files {
        if name == README || old.files.get(name) == Some(text) {
            continue;
        }
        if old.files.contains_key(name) && old.notes.get(name) == new.notes.get(name) {
            unmarked.push(name.as_str());
        } else {
            changed.push(name.as_str());
        }
    }
    let removed: Vec<&str> = old
        .files
        .keys()
        .filter(|name| !new.files.contains_key(*name))
        .map(String::as_str)
        .collect();
    for (label, names) in [
        ("изменены", changed),
        ("изменены без пометки", unmarked),
        ("удалены", removed),
    ] {
        if !names.is_empty() {
            println!("  {label} ({}): {}", names.len(), names.join(", "));
        }
    }
    // Один и тот же баннер повторяется у каждой затронутой статьи.
    let old_notices: BTreeSet<&String> = old.notices.values().flatten().collect();
    let new_notices: BTreeSet<&String> = new.notices.values().flatten().collect();
    for notice in new_notices.difference(&old_notices) {
        println!("  {notice}");
    }
    let old_references: BTreeSet<&String> = old.references.values().flatten().collect();
    let new_references: BTreeSet<&String> = new.references.values().flatten().collect();
    for reference in new_references.difference(&old_references) {
        println!("  убрана справка: {reference}");
    }
}

/// Записывает редакцию целиком: старая папка удаляется, чтобы не оставались лишние файлы.
async fn write_files(dir: &Path, files: &BTreeMap<String, String>) -> Result<()> {
    if tokio::fs::try_exists(dir).await? {
        tokio::fs::remove_dir_all(dir)
            .await
            .with_context(|| format!("не очистил {}", dir.display()))?;
    }
    tokio::fs::create_dir_all(dir)
        .await
        .with_context(|| format!("не создал {}", dir.display()))?;
    for (name, text) in files {
        let path = dir.join(name);
        tokio::fs::write(&path, text)
            .await
            .with_context(|| format!("не записал {}", path.display()))?;
    }
    Ok(())
}
