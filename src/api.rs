//! Клиент JSON API сайта cbd.minjust.gov.kg.

use std::sync::LazyLock;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use regex::Regex;
use serde::Deserialize;

use crate::http::SlowClient;

const BASE_URL: &str = "https://cbd.minjust.gov.kg/api/v1";

/// Ответ `GetDocument?DocumentCode=3-45&lang=ru`: карточка акта.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Document {
    pub document_code: u64,
    pub name_rus: Option<String>,
    pub name_kyr: Option<String>,
    pub number: Option<String>,
    pub date_adopted: Option<String>,
    #[serde(rename = "refTypeId")]
    pub kind: Option<Reference>,
    #[serde(rename = "authoritiesId")]
    pub authority: Option<Reference>,
    pub status: Option<Reference>,
    #[serde(default)]
    pub editions: Vec<Edition>,
    /// Связанные акты, в том числе изменяющие законы. Список на сайте неполный.
    #[serde(default)]
    pub document_references: Vec<DocumentReference>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DocumentReference {
    pub document_code: u64,
    pub name_ru: Option<String>,
    pub status: Option<Reference>,
}

impl DocumentReference {
    pub fn in_force(&self) -> bool {
        let status = self.status.as_ref().and_then(|s| s.name_rus.as_deref());
        status != Some("Не вступил в силу")
    }
}

/// Значение из справочника сайта (вид акта, орган, статус).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Reference {
    pub name_rus: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Edition {
    pub id: u64,
    /// Порядковый код: 10, 20, 30...
    pub edition_code: u32,
    /// Дата, иногда с номером закона: "23.01.2025" или "14.11.2025 № 257".
    pub name_rus: String,
    /// То же на кыргызском. Бывает, что русское название пустое, а это — нет (4-937).
    #[serde(default)]
    pub name_kyr: Option<String>,
}

impl Edition {
    /// Название редакции: русское, а если его нет — кыргызское.
    pub fn name(&self) -> &str {
        match self.name_rus.trim() {
            "" => self.name_kyr.as_deref().unwrap_or("").trim(),
            name => name,
        }
    }
}

/// Ответ `GetEdition?editionId=...&lang=...`.
///
/// Поля `id` и `nameRus` в нём всегда описывают ПОСЛЕДНЮЮ редакцию акта, какую бы ни
/// запросили, поэтому здесь их нет: id и дату берём из `Document::editions`.
/// Кыргызский текст при `lang=kg` тоже приходит в `contentRu`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditionText {
    content_ru: Option<String>,
    content_kg: Option<String>,
}

impl EditionText {
    pub fn into_html(self) -> Option<String> {
        self.content_ru
            .or(self.content_kg)
            .filter(|html| !html.trim().is_empty())
    }
}

pub struct CbdClient {
    http: SlowClient,
    base_url: String,
}

impl CbdClient {
    /// Адрес API можно подменить переменной окружения `CBD_BASE_URL`.
    pub fn new(pause: Duration) -> Result<Self> {
        let base_url = std::env::var("CBD_BASE_URL").unwrap_or_else(|_| BASE_URL.to_string());
        Ok(Self {
            http: SlowClient::new(pause)?,
            base_url,
        })
    }

    /// Подбор паузы, см. `SlowClient::adaptive`.
    pub fn adaptive(pause: Duration, min: Duration, log: std::path::PathBuf) -> Result<Self> {
        let base_url = std::env::var("CBD_BASE_URL").unwrap_or_else(|_| BASE_URL.to_string());
        Ok(Self {
            http: SlowClient::adaptive(pause, min, log)?,
            base_url,
        })
    }

    /// Карточка акта: разобранная и сырой JSON.
    pub async fn get_document(&self, code: &str, lang: &str) -> Result<(Document, String)> {
        let url = format!("{}/GetDocument", self.base_url);
        let raw = self
            .http
            .get_text(&url, &[("DocumentCode", code), ("lang", lang)])
            .await?;
        let doc = serde_json::from_str(&raw)
            .with_context(|| format!("не разобрал JSON GetDocument для {code}"))?;
        Ok((doc, raw))
    }

    /// Номера файлов карты сайта.
    pub async fn site_map(&self) -> Result<Vec<u32>> {
        let url = format!("{}/SiteMap/v1-docs-main-sitemap.xml", self.base_url);
        let files = map_files(&self.http.get_text(&url, &[]).await?);
        if files.is_empty() {
            bail!("{url}: в карте сайта нет файлов");
        }
        Ok(files)
    }

    /// Редакции из одного файла карты: id и код акта.
    pub async fn site_map_file(&self, file: u32) -> Result<Vec<(i64, String)>> {
        let url = format!("{}/SiteMap/{file}.xml", self.base_url);
        Ok(map_editions(&self.http.get_text(&url, &[]).await?))
    }

    pub async fn get_edition(&self, edition_id: u64, lang: &str) -> Result<EditionText> {
        let url = format!("{}/GetEdition", self.base_url);
        let id = edition_id.to_string();
        let raw = self
            .http
            .get_text(&url, &[("editionId", id.as_str()), ("lang", lang)])
            .await?;
        serde_json::from_str(&raw)
            .with_context(|| format!("не разобрал JSON GetEdition для {edition_id}"))
    }
}

/// Номера файлов из оглавления карты сайта: `.../SiteMap/376.xml`.
fn map_files(index: &str) -> Vec<u32> {
    static FILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"/SiteMap/(\d+)\.xml").unwrap());
    let mut files: Vec<u32> = FILE
        .captures_iter(index)
        .filter_map(|caps| caps[1].parse().ok())
        .collect();
    files.sort();
    files.dedup();
    files
}

/// Редакции из файла карты: `/3-38/edition/62179/ru` -> (62179, 3-38).
fn map_editions(file: &str) -> Vec<(i64, String)> {
    static EDITION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"/([\w-]+)/edition/(\d+)/ru\b").unwrap());
    EDITION
        .captures_iter(file)
        .filter_map(|caps| Some((caps[2].parse().ok()?, caps[1].to_string())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_document_with_editions() {
        let raw = include_str!("../tests/fixtures/get_document_3-45.json");
        let doc: Document = serde_json::from_str(raw).unwrap();
        assert_eq!(doc.document_code, 230021083);
        assert_eq!(doc.editions.len(), 8);
        assert_eq!(doc.editions[0].id, 25298);
        assert_eq!(doc.editions[0].edition_code, 10);
        assert_eq!(doc.editions[7].name_rus, "06.11.2026");
    }

    #[test]
    fn reads_site_map() {
        let index = "<loc>https://cbd.minjust.gov.kg/api/v1/SiteMap/2.xml</loc>\
                     <loc>https://cbd.minjust.gov.kg/api/v1/SiteMap/10.xml</loc>";
        assert_eq!(map_files(index), [2, 10]);
        let file = "<loc>https://cbd.minjust.gov.kg/3-38/edition/62179/ru</loc>\
                    <loc>https://cbd.minjust.gov.kg/3-38/edition/62179/kg</loc>\
                    <loc>https://cbd.minjust.gov.kg/111527/edition/5/ru</loc>";
        let expected = [(62179, "3-38".to_string()), (5, "111527".to_string())];
        assert_eq!(map_editions(file), expected);
    }

    #[test]
    fn parses_edition_text() {
        let raw = include_str!("../tests/fixtures/get_edition_sample.json");
        let edition: EditionText = serde_json::from_str(raw).unwrap();
        assert!(edition.into_html().unwrap().contains("Статья 1"));
    }
}
