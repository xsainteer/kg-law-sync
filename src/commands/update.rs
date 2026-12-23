//! Ежедневное обновление: новые редакции действующих кодексов и законов -> история -> проверка,
//! можно ли её публиковать. Отправляет историю не программа, а `.github/workflows/update.yml`.

use std::path::Path;

use anyhow::{Result, bail};

use super::build::build;
use super::fetch::{catalog, fetch, fetch_all};
use super::initiators::fetch_initiators;
use crate::api::CbdClient;
use crate::guard;
use crate::http::NotFound;
use crate::kenesh::KeneshClient;
use crate::store::{Store, bishkek_today};

const LANG: &str = "ru";

/// Все Конституции: Киргизской ССР 1978 года, 1993, 2010 и 2021 годов. Отменённые после
/// первого скачивания не обновляются, как и прежние кодексы.
const CONSTITUTIONS: [&str; 4] = ["1-4", "1-1", "1-3", "1-2"];

pub async fn update(
    store: &Store,
    cbd: &CbdClient,
    kenesh: &KeneshClient,
    out: &Path,
    force: bool,
) -> Result<()> {
    // В пустой базе обновлять нечего, а история из одного нового кодекса стёрла бы остальные.
    let codes = store.acts_in_use().await?;
    if codes.is_empty() {
        bail!("в базе нет ни одного акта, сначала: kg-law-sync fetch <код>");
    }
    for code in &codes {
        fetch(store, cbd, code, LANG, false, false).await?;
    }
    for code in CONSTITUTIONS {
        if !store.has_act(code).await? {
            println!("Нет в базе: {code}");
            fetch(store, cbd, code, LANG, false, false).await?;
        }
    }
    fetch_new_codes(store, cbd).await?;
    // Новые редакции законов — в последних файлах карты сайта: она идёт по порядку id редакций.
    // Пока законов в базе нет, их первое скачивание (дни) делается вручную: `fetch --all`.
    if store.has_laws().await? {
        catalog(store, cbd).await?;
        fetch_all(store, cbd, LANG, "4-", 2).await?;
    }
    // Без имён история верна, поэтому сбой kenesh.kg новые законы не задерживает.
    if let Err(err) = fetch_initiators(store, kenesh).await {
        println!("! инициаторы не обновлены: {err:#}");
    }

    let published = guard::published(out);
    let head = build(store, &[], out).await?;
    let Some(published) = published else {
        println!("Опубликованной истории рядом нет, сравнивать не с чем.");
        return Ok(());
    };
    if published == head {
        println!("История не изменилась.");
        return Ok(());
    }
    let problems = guard::problems(out, published, head, bishkek_today())?;
    for problem in &problems {
        println!("! {problem}");
    }
    if !problems.is_empty() && !force {
        bail!("историю нужно проверить вручную; если она верна, запустить update --force");
    }
    println!("Историю можно публиковать.");
    Ok(())
}

/// В карте сайта новых кодексов нет, но коды идут подряд: 3-49, 3-50. Кодексы этики и подобные
/// принимает не парламент, это не законы.
async fn fetch_new_codes(store: &Store, cbd: &CbdClient) -> Result<()> {
    let Some(last) = store.last_code_number().await? else {
        return Ok(());
    };
    for number in last + 1.. {
        let code = format!("3-{number}");
        let document = match cbd.get_document(&code, LANG).await {
            Ok((document, _)) => document,
            Err(err) if err.is::<NotFound>() => break,
            Err(err) => return Err(err),
        };
        let authority = document.authority.and_then(|a| a.name_rus);
        if authority.is_some_and(|name| name.contains("Жогорку Кенеш")) {
            println!("Новый кодекс: {code}");
            fetch(store, cbd, &code, LANG, false, false).await?;
        } else {
            println!("! {code} принял не парламент, пропущен");
        }
    }
    Ok(())
}
