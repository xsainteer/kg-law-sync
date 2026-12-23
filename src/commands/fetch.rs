//! Скачивание с cbd.minjust.gov.kg: карта сайта, карточки актов, тексты редакций.

use anyhow::{Result, bail};

use crate::api::{CbdClient, Edition};
use crate::history::has_own_history;
use crate::http::Blocked;
use crate::store::{SavedText, Store};

/// Файлы карты идут по порядку id редакций, поэтому прочитанные, кроме последнего, не меняются.
pub async fn catalog(store: &Store, client: &CbdClient) -> Result<()> {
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
pub async fn fetch_all(
    store: &Store,
    client: &CbdClient,
    lang: &str,
    prefix: &str,
    min_editions: u32,
) -> Result<()> {
    const MAX_FAILURES_IN_ROW: usize = 5;
    let (acts, _) = store.catalog_size().await?;
    if acts == 0 {
        bail!("каталог пуст, сначала: kg-law-sync catalog");
    }
    let mut codes = store.acts_to_fetch(lang, min_editions).await?;
    codes.retain(|code| code.starts_with(prefix));
    // Карточка уже показала, что это изменяющий закон: его тексты не нужны.
    let names = store.act_names().await?;
    codes.retain(|code| {
        names
            .get(code)
            .is_none_or(|name| has_own_history(code, name))
    });
    let mut failed: Vec<&str> = Vec::new();
    let mut in_row = 0;
    for (i, code) in codes.iter().enumerate() {
        println!("Акт {} из {}: {code}", i + 1, codes.len());
        let Err(err) = fetch(store, client, code, lang, false, true).await else {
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

pub async fn list_editions(
    store: &Store,
    client: &CbdClient,
    code: &str,
    lang: &str,
) -> Result<()> {
    let (_, editions) = fetch_card(store, client, code, lang).await?;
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

pub async fn fetch(
    store: &Store,
    client: &CbdClient,
    code: &str,
    lang: &str,
    refresh: bool,
    only_own_history: bool,
) -> Result<()> {
    let (name, editions) = fetch_card(store, client, code, lang).await?;
    if only_own_history && !has_own_history(code, &name) {
        println!("  изменяющий закон: уже есть в истории коммитом, тексты не нужны");
        return Ok(());
    }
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

async fn fetch_card(
    store: &Store,
    client: &CbdClient,
    code: &str,
    lang: &str,
) -> Result<(String, Vec<Edition>)> {
    let (doc, raw) = client.get_document(code, lang).await?;
    store.save_act(code, &doc, &raw).await?;
    let name = doc.name_rus.clone().unwrap_or_default();
    println!("{}", if name.is_empty() { code } else { &name });

    let mut editions = doc.editions;
    editions.sort_by_key(|e| e.edition_code);
    Ok((name, editions))
}
