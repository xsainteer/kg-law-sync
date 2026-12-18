//! kg-law-sync: законы Кыргызстана из cbd.minjust.gov.kg. Устройство и планы — в PLAN.md.

mod api;
mod convert;
mod store;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};

use crate::api::CbdClient;
use crate::convert::{Converted, README, convert};
use crate::store::{SavedText, Store};

#[derive(Parser)]
#[command(version, about = "Законы Кыргызстана: cbd.minjust.gov.kg -> Markdown")]
struct Cli {
    /// Папка с базой и результатами
    #[arg(long, default_value = "data", global = true)]
    data: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Скачать в базу все редакции акта
    Fetch {
        /// Код акта на сайте, например 3-45
        code: String,
        /// Язык: ru или kg
        #[arg(long, default_value = "ru", value_parser = ["ru", "kg"])]
        lang: String,
        /// Пауза перед каждым запросом, секунд
        #[arg(long, default_value_t = 2)]
        pause: u64,
        /// Скачать заново и уже имеющиеся редакции, чтобы найти правки задним числом
        #[arg(long)]
        refresh: bool,
    },
    /// Превратить скачанные редакции акта (русский текст) в Markdown по статьям
    Convert {
        /// Код акта на сайте, например 3-45
        code: String,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let store = Store::open(&cli.data.join("kg-law-sync.db")).await?;
    match cli.command {
        Command::Fetch {
            code,
            lang,
            pause,
            refresh,
        } => fetch(&store, &code, &lang, Duration::from_secs(pause), refresh).await,
        Command::Convert { code } => {
            convert_act(&store, &code, &cli.data.join("markdown").join(&code)).await
        }
    }
}

async fn fetch(
    store: &Store,
    code: &str,
    lang: &str,
    pause: Duration,
    refresh: bool,
) -> Result<()> {
    let client = CbdClient::new(pause)?;
    let (doc, raw) = client.get_document(code, lang).await?;
    store.save_act(code, &doc, &raw).await?;
    println!("{}", doc.name_rus.as_deref().unwrap_or(code));

    let mut editions = doc.editions;
    editions.sort_by_key(|e| e.edition_code);
    let (mut new, mut changed, mut skipped) = (0, 0, 0);
    for e in &editions {
        if !refresh && store.has_text(e.id, lang).await? {
            skipped += 1;
            continue;
        }
        let title = format!("  [{}] {}", e.edition_code, e.name_rus);
        let Some(html) = client.get_edition(e.id, lang).await?.into_html() else {
            eprintln!("{title}: в ответе нет текста");
            continue;
        };
        match store.save_text(e.id, lang, &html).await? {
            SavedText::New => {
                new += 1;
                println!("{title}: скачано");
            }
            SavedText::Changed => {
                changed += 1;
                println!("{title}: текст на сайте изменился");
            }
            SavedText::Unchanged => skipped += 1,
        }
    }
    println!(
        "Редакций: {}. Новых {new}, изменившихся {changed}, без изменений {skipped}.",
        editions.len()
    );
    Ok(())
}

async fn convert_act(store: &Store, code: &str, out: &Path) -> Result<()> {
    let Some(name) = store.act_name(code).await? else {
        bail!("акта {code} нет в базе, сначала: kg-law-sync fetch {code}");
    };
    let editions = store.editions_with_text(code, "ru").await?;
    if editions.is_empty() {
        bail!("у акта {code} нет скачанных русских текстов, сначала: kg-law-sync fetch {code}");
    }
    println!("{name}");

    let mut previous: Option<Converted> = None;
    for e in &editions {
        let converted =
            convert(&e.html).with_context(|| format!("редакция {} ({})", e.id, e.name))?;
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
