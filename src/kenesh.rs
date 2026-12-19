//! Источники имён: API законопроектов kenesh.kg и таблица голосований Kloop.

use std::time::Duration;

use anyhow::{Context, Result};
use chrono::NaiveDate;
use serde::Deserialize;

use crate::http::SlowClient;

const BASE_URL: &str = "https://kenesh.kg/api/sed/docs";
/// Больше ста проектов на страницу сайт не отдаёт.
const PAGE_SIZE: usize = 100;
/// Таблица из статьи https://kloop.kg/blog/2020/10/01/kyrgyz-deputies-calculation/
pub const VOTES_PAGE: &str =
    "https://docs.google.com/spreadsheets/d/1pw99W_Bbjb7mD_ZSkd6aJ221jjump1f723DYD988EnU";
/// Лист «Голосования».
const VOTES_GID: &str = "2139622725";

/// Законопроект, как он хранится в базе.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Bill {
    pub id: i64,
    pub name: String,
    pub initiator: String,
    pub signed: Option<NaiveDate>,
    pub card: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Vote {
    pub date: NaiveDate,
    pub description: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Page {
    content: Vec<ListedBill>,
    total_elements: usize,
}

#[derive(Deserialize)]
struct ListedBill {
    id: i64,
    #[serde(rename = "zpNameRus")]
    name: Option<String>,
    #[serde(rename = "zpInitiatorInfoRus")]
    initiator: Option<String>,
    #[serde(rename = "passing_conclusiondate")]
    concluded: Option<String>,
    #[serde(rename = "passing_conclusionresultid")]
    result: Option<u32>,
}

impl From<ListedBill> for Bill {
    fn from(listed: ListedBill) -> Self {
        /// «Подписан».
        const SIGNED: u32 = 11;
        let signed = listed.result == Some(SIGNED);
        Bill {
            id: listed.id,
            name: one_line(&listed.name.unwrap_or_default()),
            initiator: one_line(&listed.initiator.unwrap_or_default()),
            signed: iso_date(listed.concluded.filter(|_| signed)),
            card: None,
        }
    }
}

#[derive(Deserialize)]
struct Card {
    #[serde(default)]
    stages: Vec<Stage>,
}

#[derive(Deserialize)]
struct Stage {
    stageid: u32,
    conclusiondate: Option<String>,
    conclusionresultid: Option<u32>,
}

/// Даты заседаний, на которых проект приняли в очередном чтении.
pub fn readings(card: &str) -> Result<Vec<NaiveDate>> {
    const SESSION: u32 = 3;
    // «Принят», «в первом», «во втором», «в третьем», «в четвертом чтении»,
    // «в согласованной редакции».
    const PASSED: [u32; 6] = [1, 2, 3, 13, 34, 25];
    let card: Card = serde_json::from_str(card).context("не разобрал карточку законопроекта")?;
    let mut dates: Vec<NaiveDate> = card
        .stages
        .into_iter()
        .filter(|s| s.stageid == SESSION)
        .filter(|s| s.conclusionresultid.is_some_and(|r| PASSED.contains(&r)))
        .filter_map(|s| iso_date(s.conclusiondate))
        .collect();
    dates.sort();
    dates.dedup();
    Ok(dates)
}

fn iso_date(text: Option<String>) -> Option<NaiveDate> {
    text?.get(..10)?.parse().ok()
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub struct KeneshClient {
    http: SlowClient,
    base_url: String,
    votes_url: String,
}

impl KeneshClient {
    /// Адреса можно подменить переменными `KENESH_BASE_URL` и `VOTES_URL`.
    pub fn new(pause: Duration) -> Result<Self> {
        let env = |name: &str, default: &str| std::env::var(name).unwrap_or(default.to_string());
        Ok(Self {
            http: SlowClient::new(pause)?,
            base_url: env("KENESH_BASE_URL", BASE_URL),
            votes_url: env("VOTES_URL", &format!("{VOTES_PAGE}/export")),
        })
    }

    /// Страница списка и общее число проектов.
    pub async fn page(&self, page: usize) -> Result<(Vec<Bill>, usize)> {
        let (page, limit) = (page.to_string(), PAGE_SIZE.to_string());
        let query = [("page", page.as_str()), ("limit", limit.as_str())];
        let raw = self.http.get_text(&self.base_url, &query).await?;
        let parsed: Page =
            serde_json::from_str(&raw).with_context(|| format!("не разобрал страницу {page}"))?;
        let bills = parsed.content.into_iter().map(Bill::from).collect();
        Ok((bills, parsed.total_elements))
    }

    pub async fn card(&self, id: i64) -> Result<String> {
        let url = format!("{}/{id}", self.base_url);
        let raw = self.http.get_text(&url, &[]).await?;
        // Не сохранять страницу ошибки вместо карточки.
        readings(&raw).with_context(|| format!("законопроект {id}"))?;
        Ok(raw)
    }

    pub async fn votes(&self) -> Result<Vec<Vote>> {
        let query = [("format", "csv"), ("gid", VOTES_GID)];
        parse_votes(&self.http.get_text(&self.votes_url, &query).await?)
    }
}

fn parse_votes(csv: &str) -> Result<Vec<Vote>> {
    let mut reader = csv::Reader::from_reader(csv.as_bytes());
    let headers = reader.headers()?.clone();
    let column = |name: &str| {
        let found = headers.iter().position(|h| h.trim() == name);
        found.with_context(|| format!("в таблице голосований нет столбца «{name}»"))
    };
    let (date, description) = (column("Дата")?, column("Описание закона")?);
    let mut votes = Vec::new();
    for row in reader.records() {
        let row = row?;
        let text = one_line(&row[description]);
        if text.is_empty() {
            continue;
        }
        // «13-Oct-16» и «28-Nov-2018» вперемешку.
        let day = &row[date];
        let short_year = day.rsplit('-').next().is_some_and(|year| year.len() == 2);
        let format = if short_year { "%d-%b-%y" } else { "%d-%b-%Y" };
        votes.push(Vote {
            date: NaiveDate::parse_from_str(day, format)
                .with_context(|| format!("непонятная дата голосования {day:?}"))?,
            description: text,
        });
    }
    Ok(votes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_bill() {
        let bill: Bill = serde_json::from_str::<ListedBill>(
            r#"{"id": 7, "zpNameRus": "О проекте\n Закона", "zpInitiatorInfoRus": null,
                "passing_conclusiondate": "2026-11-06T00:00:00.000Z",
                "passing_conclusionresultid": 11}"#,
        )
        .unwrap()
        .into();
        assert_eq!(bill.name, "О проекте Закона");
        assert_eq!(bill.signed, "2026-11-06".parse().ok());
    }

    #[test]
    fn reads_readings() {
        let raw = include_str!("../tests/fixtures/kenesh_bill_674193.json");
        let dates: Vec<String> = readings(raw)
            .unwrap()
            .iter()
            .map(|d| d.to_string())
            .collect();
        insta::assert_debug_snapshot!(dates);
    }

    #[test]
    fn reads_votes() {
        let csv = "Номер закона,Описание закона,Дата\n1,\" О проекте\nЗакона\",3-Oct-16\n\
                   2, ,4-Oct-16\n3,Б,8-Nov-2018\n";
        let votes = parse_votes(csv).unwrap();
        assert_eq!(votes.len(), 2);
        assert_eq!(votes[0].description, "О проекте Закона");
        assert_eq!(votes[0].date.to_string(), "2016-10-03");
        assert_eq!(votes[1].date.to_string(), "2018-11-08");
    }
}
