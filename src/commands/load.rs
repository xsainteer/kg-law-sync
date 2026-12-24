//! Скачанные акты из базы -> данные для истории.

use anyhow::{Context, Result, bail};

use crate::api::Document;
use crate::convert::{Converted, NoArticles, convert, is_empty};
use crate::history::{ActHistory, EditionData, RelatedAct, has_own_history, kind};
use crate::parallel;
use crate::store::{Store, StoredAct, StoredEdition};

pub async fn load_histories(store: &Store, codes: &[String]) -> Result<Vec<ActHistory>> {
    let mut acts = store.acts().await?;
    if !codes.is_empty() {
        for code in codes {
            if !acts.iter().any(|a| a.code == *code) {
                bail!("нет русских текстов {code}, сначала: kg-law-sync fetch {code}");
            }
        }
        acts.retain(|a| codes.contains(&a.code));
    }
    let before = acts.len();
    acts.retain(|a| has_own_history(&a.code, &a.name));
    if acts.len() < before {
        println!(
            "Изменяющих законов без своей папки: {}",
            before - acts.len()
        );
    }
    if acts.is_empty() {
        bail!("в базе нет ни одного акта, сначала: kg-law-sync fetch <код>");
    }

    let mut histories = Vec::new();
    let mut skipped = Vec::new();
    for act in acts {
        let code = act.code.clone();
        let is_law = kind::of(&code).is_law();
        match load_history(store, act).await {
            Ok(history) => histories.push(history),
            // Названный явно акт пропускать нельзя. Среди всех скачанных бывают и не кодексы,
            // а законов тысячи: один непонятный не должен останавливать сборку.
            Err(err) if codes.is_empty() && (is_law || err.is::<NoArticles>()) => {
                println!("! {code} пропущен: {err:#}");
                skipped.push(code);
            }
            Err(err) => return Err(err),
        }
    }
    if !skipped.is_empty() {
        println!(
            "Пропущено актов ({}): {}",
            skipped.len(),
            skipped.join(", ")
        );
    }
    Ok(histories)
}

async fn load_history(store: &Store, act: StoredAct) -> Result<ActHistory> {
    let code = act.code;
    let mut editions = Vec::new();
    let stored = store.editions_with_text(&code, "ru").await?;
    let saved = stored.len();
    let converted = convert_editions(stored).with_context(|| code.clone())?;
    // Кодекс этики или указ без статей — не закон, в историю кодексов он не входит.
    if !kind::of(&code).is_law() && converted.iter().any(|(_, text)| !text.has_articles()) {
        bail!(NoArticles);
    }
    for (e, text) in converted {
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
    if saved != document.editions.len() {
        bail!(
            "{code}: скачано редакций {} из {}, сначала: kg-law-sync fetch {code}",
            saved,
            document.editions.len()
        );
    }
    if editions.is_empty() {
        bail!("{code}: все редакции на сайте пустые");
    }
    let seen_in_force = store.laws_seen_in_force().await?;
    let references = document.document_references.into_iter();
    let mut history = ActHistory {
        kind: kind::of(&code),
        // У кодексов Киргизской ССР номера нет, у законов 1991–1994 годов — «681-XII»,
        // бывает и «№ 274-XII».
        number: act.number.as_deref().map_or(Ok(0), |n| {
            let digits: String = n
                .chars()
                .skip_while(|c| !c.is_ascii_digit())
                .take_while(char::is_ascii_digit)
                .collect();
            let n = digits.parse();
            n.with_context(|| format!("{code}: непонятный номер акта {:?}", act.number))
        })?,
        adopted: editions[0].date,
        text_as_of: None,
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
    };
    history.date_first_text();
    for edition in &history.editions {
        for warning in &edition.text.warnings {
            println!("! {}, редакция {}: {warning}", history.code, edition.name);
        }
    }
    Ok(history)
}

/// Пустые редакции пропускаются: текст их закона виден в следующей. Предупреждение, которое уже
/// было у предыдущей редакции, не повторяется.
pub fn convert_editions(editions: Vec<StoredEdition>) -> Result<Vec<(StoredEdition, Converted)>> {
    let converted = parallel::map(editions, |e| {
        let text = if is_empty(&e.html) {
            None
        } else {
            Some(convert(&e.html))
        };
        (e, text)
    });
    let mut texts = Vec::with_capacity(converted.len());
    let mut seen: Vec<String> = Vec::new();
    for (e, text) in converted {
        let Some(text) = text else {
            println!(
                "! редакция {} ({}) на сайте пустая, пропущена",
                e.id, e.name
            );
            continue;
        };
        let mut text = text.with_context(|| format!("редакция {} ({})", e.id, e.name))?;
        let all = text.warnings.clone();
        text.warnings.retain(|warning| !seen.contains(warning));
        seen = all;
        texts.push((e, text));
    }
    Ok(texts)
}
