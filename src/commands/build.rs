//! Сборка git-репозитория законов.

use std::path::Path;

use anyhow::Result;
use git2::Oid;

use super::load::load_histories;
use crate::store::{Store, bishkek_today};
use crate::{git, history, initiators};

pub async fn build(store: &Store, codes: &[String], out: &Path) -> Result<Oid> {
    let plan = history::plan(load_histories(store, codes).await?)?;
    let laws = history::law_titles(&plan);
    let initiatives = initiators::find(&laws, &store.bills().await?, &store.votes().await?)?;
    // «Сегодня» — по Бишкеку: от него зависит, какие законы уже вступили в силу.
    let history = history::build(&plan, &initiatives, bishkek_today())?;
    for warning in &history.warnings {
        println!("! {warning}");
    }
    let head = git::write(out, &history)?;
    println!(
        "Коммитов: {}, main: {head}. Репозиторий: {}",
        history.commits.len(),
        out.display()
    );
    Ok(head)
}
