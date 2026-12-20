//! kg-law-sync: законы Кыргызстана из cbd.minjust.gov.kg. Устройство и планы — в PLAN.md.

mod api;
mod cleanup;
mod convert;
mod git;
mod history;
mod http;
mod initiators;
mod kenesh;
mod law;
mod store;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};

use crate::api::{CbdClient, Document, Edition};
use crate::convert::{Converted, README, convert};
use crate::history::{ActHistory, EditionData, RelatedAct};
use crate::http::Blocked;
use crate::kenesh::KeneshClient;
use crate::store::{SavedText, Store, StoredAct, bishkek_today};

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
    /// Прочитать карту сайта: какие акты и редакции на нём есть
    Catalog {
        /// Пауза перед каждым запросом, секунд
        #[arg(long, default_value_t = 10)]
        pause: u64,
    },
    /// Скачать в базу все редакции акта
    Fetch {
        /// Код акта на сайте, например 3-45
        #[arg(required_unless_present = "all")]
        code: Option<String>,
        /// Скачать все акты из каталога (сначала нужна команда catalog)
        #[arg(long, conflicts_with_all = ["code", "refresh", "list"])]
        all: bool,
        /// Вместе с --all: только акты, код которых начинается так. 3- — кодексы, 4- — законы
        #[arg(long, requires = "all", default_value = "")]
        prefix: String,
        /// Язык: ru или kg
        #[arg(long, default_value = "ru", value_parser = ["ru", "kg"])]
        lang: String,
        /// Пауза перед каждым запросом, секунд
        #[arg(long, default_value_t = 10)]
        pause: u64,
        /// Скачать заново и уже имеющиеся редакции, чтобы найти правки задним числом
        #[arg(long)]
        refresh: bool,
        /// Только показать список редакций: один запрос, тексты не скачиваются
        #[arg(long, conflicts_with = "refresh")]
        list: bool,
    },
    /// Превратить скачанные редакции акта (русский текст) в Markdown по статьям
    Convert {
        /// Код акта на сайте, например 3-45
        code: String,
    },
    /// Скачать, кто внёс законы: законопроекты kenesh.kg и голосования 2016–2020 годов
    FetchInitiators {
        /// Пауза перед каждым запросом, секунд
        #[arg(long, default_value_t = 10)]
        pause: u64,
    },
    /// Показать, для каких законов найден инициатор и откуда
    Initiators,
    /// Собрать git-репозиторий законов из скачанных актов (история строится заново)
    Build {
        /// Коды актов; без них — все скачанные
        codes: Vec<String>,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let store = Store::open(&cli.data.join("kg-law-sync.db")).await?;
    match cli.command {
        Command::Catalog { pause } => {
            catalog(&store, &CbdClient::new(Duration::from_secs(pause))?).await
        }
        Command::Fetch {
            code,
            all,
            prefix,
            lang,
            pause,
            refresh,
            list,
        } => {
            let client = CbdClient::new(Duration::from_secs(pause))?;
            let Some(code) = code.filter(|_| !all) else {
                return fetch_all(&store, &client, &lang, &prefix).await;
            };
            if list {
                list_editions(&store, &client, &code, &lang).await
            } else {
                fetch(&store, &client, &code, &lang, refresh).await
            }
        }
        Command::Convert { code } => {
            convert_act(&store, &code, &cli.data.join("markdown").join(&code)).await
        }
        Command::FetchInitiators { pause } => {
            fetch_initiators(&store, &KeneshClient::new(Duration::from_secs(pause))?).await
        }
        Command::Initiators => print_initiators(&store).await,
        Command::Build { codes } => build(&store, &codes, &cli.data.join("laws")).await,
    }
}

/// Файлы карты идут по порядку id редакций, поэтому прочитанные, кроме последнего, не меняются.
async fn catalog(store: &Store, client: &CbdClient) -> Result<()> {
    let files = client.site_map().await?;
    let from = store.last_map_file().await?.unwrap_or(0);
    let last = files.last().copied().unwrap_or(0);
    for file in files.into_iter().filter(|file| *file >= from) {
        let editions = client.site_map_file(file).await?;
        store.save_catalog(file, &editions).await?;
        println!("Файл карты {file} из {last}: редакций {}", editions.len());
    }
    let (acts, editions) = store.catalog_size().await?;
    println!("В каталоге актов: {acts}, редакций: {editions}.");
    Ok(())
}

/// Сломанный акт пропускаем, но если ошибки идут подряд, дело, скорее всего, в сайте.
async fn fetch_all(store: &Store, client: &CbdClient, lang: &str, prefix: &str) -> Result<()> {
    const MAX_FAILURES_IN_ROW: usize = 5;
    let (acts, _) = store.catalog_size().await?;
    if acts == 0 {
        bail!("каталог пуст, сначала: kg-law-sync catalog");
    }
    let mut codes = store.acts_to_fetch(lang).await?;
    codes.retain(|code| code.starts_with(prefix));
    let mut failed: Vec<&str> = Vec::new();
    let mut in_row = 0;
    for (i, code) in codes.iter().enumerate() {
        println!("Акт {} из {}: {code}", i + 1, codes.len());
        let Err(err) = fetch(store, client, code, lang, false).await else {
            in_row = 0;
            continue;
        };
        in_row += 1;
        if err.is::<Blocked>() || in_row == MAX_FAILURES_IN_ROW {
            return Err(err);
        }
        eprintln!("  ! {code} пропущен: {err:#}");
        failed.push(code);
    }
    if !failed.is_empty() {
        println!("Не скачаны ({}): {}", failed.len(), failed.join(", "));
    }
    Ok(())
}

async fn fetch_card(
    store: &Store,
    client: &CbdClient,
    code: &str,
    lang: &str,
) -> Result<Vec<Edition>> {
    let (doc, raw) = client.get_document(code, lang).await?;
    store.save_act(code, &doc, &raw).await?;
    println!("{}", doc.name_rus.as_deref().unwrap_or(code));

    let mut editions = doc.editions;
    editions.sort_by_key(|e| e.edition_code);
    Ok(editions)
}

async fn list_editions(store: &Store, client: &CbdClient, code: &str, lang: &str) -> Result<()> {
    let editions = fetch_card(store, client, code, lang).await?;
    let mut saved = 0;
    for e in &editions {
        let has_text = store.has_text(e.id, lang).await?;
        saved += usize::from(has_text);
        let mark = if has_text { " (скачана)" } else { "" };
        println!("  [{}] {} id {}{mark}", e.edition_code, e.name_rus, e.id);
    }
    println!("Редакций: {}, скачано {saved}.", editions.len());
    Ok(())
}

async fn fetch(
    store: &Store,
    client: &CbdClient,
    code: &str,
    lang: &str,
    refresh: bool,
) -> Result<()> {
    let editions = fetch_card(store, client, code, lang).await?;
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
    let act = find_act(store.acts().await?, code)?;
    let editions = store.editions_with_text(code, "ru").await?;
    println!("{}", act.name);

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

fn find_act(acts: Vec<StoredAct>, code: &str) -> Result<StoredAct> {
    acts.into_iter()
        .find(|a| a.code == code)
        .with_context(|| format!("нет русских текстов {code}, сначала: kg-law-sync fetch {code}"))
}

/// Список проектов качается целиком: их статусы меняются. Карточки — только для наших законов.
async fn fetch_initiators(store: &Store, client: &KeneshClient) -> Result<()> {
    let laws = history::law_titles(&load_histories(store, &[]).await?)?;

    let mut count = 0;
    for page in 0.. {
        let (bills, total) = client.page(page).await?;
        store.save_bills(&bills).await?;
        count += bills.len();
        println!("Законопроекты: {count} из {total}");
        if bills.is_empty() || count >= total {
            break;
        }
    }
    // Таблица закончена в 2020 году, второй раз качать незачем.
    if store.votes().await?.is_empty() {
        let votes = client.votes().await?;
        store.save_votes(&votes).await?;
        println!("Голосования: {}", votes.len());
    }

    let bills = store.bills().await?;
    let missing: Vec<_> = initiators::match_bills(&laws, &bills)
        .into_iter()
        .filter(|(_, bill)| bill.card.is_none())
        .collect();
    for (i, (law, bill)) in missing.iter().enumerate() {
        let card = client.card(bill.id).await?;
        store.save_bill_card(bill.id, &card).await?;
        println!("Карточки: {} из {}, закон {law}", i + 1, missing.len());
    }
    Ok(())
}

async fn print_initiators(store: &Store) -> Result<()> {
    let laws = history::law_titles(&load_histories(store, &[]).await?)?;
    let found = initiators::find(&laws, &store.bills().await?, &store.votes().await?)?;
    for law in &laws {
        println!("Закон {}", law.law);
        println!(
            "  {}",
            law.title.as_deref().unwrap_or("название неизвестно")
        );
        match found.get(&law.law) {
            Some(i) => println!("  внёс: {}\n  источник: {}", i.initiator, i.source),
            None => println!("  инициатор не найден"),
        }
    }
    println!(
        "Инициатор найден у {} законов из {}.",
        found.len(),
        laws.len()
    );
    Ok(())
}

async fn load_histories(store: &Store, codes: &[String]) -> Result<Vec<ActHistory>> {
    let mut acts = store.acts().await?;
    if !codes.is_empty() {
        for code in codes {
            if !acts.iter().any(|a| a.code == *code) {
                bail!("нет русских текстов {code}, сначала: kg-law-sync fetch {code}");
            }
        }
        acts.retain(|a| codes.contains(&a.code));
    }
    if acts.is_empty() {
        bail!("в базе нет ни одного акта, сначала: kg-law-sync fetch <код>");
    }

    let mut histories = Vec::new();
    for act in acts {
        histories.push(load_history(store, act).await?);
    }
    Ok(histories)
}

async fn build(store: &Store, codes: &[String], out: &Path) -> Result<()> {
    let histories = load_histories(store, codes).await?;
    let laws = history::law_titles(&histories)?;
    let initiatives = initiators::find(&laws, &store.bills().await?, &store.votes().await?)?;
    // «Сегодня» — по Бишкеку: от него зависит, какие законы уже вступили в силу.
    let history = history::build(&histories, &initiatives, bishkek_today())?;
    for warning in &history.warnings {
        println!("! {warning}");
    }
    let head = git::write(out, &history)?;
    println!(
        "Коммитов: {}, main: {head}. Репозиторий: {}",
        history.commits.len(),
        out.display()
    );
    Ok(())
}

async fn load_history(store: &Store, act: StoredAct) -> Result<ActHistory> {
    let code = act.code;
    let mut editions = Vec::new();
    for e in store.editions_with_text(&code, "ru").await? {
        let text =
            convert(&e.html).with_context(|| format!("{code}, редакция {} ({})", e.id, e.name))?;
        for warning in &text.warnings {
            println!("! {code}, редакция {}: {warning}", e.name);
        }
        editions.push(EditionData {
            id: e.id,
            name: e.name,
            date: e.date,
            text,
        });
    }
    let document: Document = serde_json::from_str(&act.raw_json)
        .with_context(|| format!("не разобрал карточку {code}"))?;
    // Пропуск редакции приписал бы её изменения следующему закону.
    if editions.len() != document.editions.len() {
        bail!(
            "{code}: скачано редакций {} из {}, сначала: kg-law-sync fetch {code}",
            editions.len(),
            document.editions.len()
        );
    }
    let seen_in_force = store.laws_seen_in_force().await?;
    let references = document.document_references.into_iter();
    Ok(ActHistory {
        number: act
            .number
            .as_deref()
            .and_then(|n| n.trim().parse().ok())
            .with_context(|| format!("{code}: непонятный номер акта {:?}", act.number))?,
        authority: act
            .authority
            .with_context(|| format!("{code}: не указан принявший орган"))?,
        name: act.name,
        editions,
        references: references
            .map(|r| RelatedAct {
                document_code: r.document_code,
                in_force: r.in_force(),
                in_force_seen: i64::try_from(r.document_code)
                    .ok()
                    .and_then(|code| seen_in_force.get(&code).copied()),
                name: r.name_ru.unwrap_or_default(),
            })
            .collect(),
        code,
    })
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
