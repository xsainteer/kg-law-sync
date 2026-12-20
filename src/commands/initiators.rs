//! Кто внёс законы: скачивание законопроектов и отчёт о найденном.

use anyhow::Result;

use super::load::load_histories;
use crate::kenesh::KeneshClient;
use crate::store::Store;
use crate::{history, initiators};

/// Список проектов качается целиком: их статусы меняются. Карточки — только для наших законов.
pub async fn fetch_initiators(store: &Store, client: &KeneshClient) -> Result<()> {
    let plan = history::plan(load_histories(store, &[]).await?)?;
    let laws = history::law_titles(&plan);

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

pub async fn print_initiators(store: &Store) -> Result<()> {
    let plan = history::plan(load_histories(store, &[]).await?)?;
    let laws = history::law_titles(&plan);
    let found = initiators::find(&laws, &store.bills().await?, &store.votes().await?)?;
    for law in &laws {
        println!("{}", law.law.title());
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
