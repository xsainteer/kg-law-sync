//! Клиент JSON API сайта cbd.minjust.gov.kg.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

const BASE_URL: &str = "https://cbd.minjust.gov.kg/api/v1";
const MAX_ATTEMPTS: u32 = 5;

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
    http: reqwest::Client,
    /// Пауза перед каждым запросом, чтобы не нагружать сайт.
    pause: Duration,
    base_url: String,
}

impl CbdClient {
    /// Адрес API можно подменить переменной окружения `CBD_BASE_URL`.
    pub fn new(pause: Duration) -> Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent("kg-law-sync/0.2 (pet project; slow, polite crawler)")
            .timeout(Duration::from_secs(120))
            .build()
            .context("не удалось создать HTTP-клиент")?;
        let base_url = std::env::var("CBD_BASE_URL").unwrap_or_else(|_| BASE_URL.to_string());
        Ok(Self {
            http,
            pause,
            base_url,
        })
    }

    /// Карточка акта: разобранная и сырой JSON.
    pub async fn get_document(&self, code: &str, lang: &str) -> Result<(Document, String)> {
        let url = format!("{}/GetDocument", self.base_url);
        let raw = self
            .get_text_with_retry(&url, &[("DocumentCode", code), ("lang", lang)])
            .await?;
        let doc = serde_json::from_str(&raw)
            .with_context(|| format!("не разобрал JSON GetDocument для {code}"))?;
        Ok((doc, raw))
    }

    pub async fn get_edition(&self, edition_id: u64, lang: &str) -> Result<EditionText> {
        let url = format!("{}/GetEdition", self.base_url);
        let id = edition_id.to_string();
        let raw = self
            .get_text_with_retry(&url, &[("editionId", id.as_str()), ("lang", lang)])
            .await?;
        serde_json::from_str(&raw)
            .with_context(|| format!("не разобрал JSON GetEdition для {edition_id}"))
    }

    /// GET с повторами на 5xx, 429 и сетевых сбоях. Ожидание растёт: pause, 2*pause, 4*pause...
    async fn get_text_with_retry(&self, url: &str, query: &[(&str, &str)]) -> Result<String> {
        let mut attempt: u32 = 0;
        loop {
            attempt += 1;
            tokio::time::sleep(self.pause).await;

            match self.try_get(url, query).await {
                Ok((status, text)) if status.is_success() => return Ok(text),
                Ok((status, _)) => {
                    let retryable = status.is_server_error() || status.as_u16() == 429;
                    if !retryable || attempt >= MAX_ATTEMPTS {
                        bail!("{url}: HTTP {status} (попытка {attempt}/{MAX_ATTEMPTS})");
                    }
                    eprintln!("  {url}: HTTP {status}, повторю ({attempt}/{MAX_ATTEMPTS})");
                }
                Err(err) => {
                    if attempt >= MAX_ATTEMPTS {
                        return Err(err).context(format!("{url}: сеть не отвечает"));
                    }
                    eprintln!("  {url}: ошибка сети: {err}, повторю ({attempt}/{MAX_ATTEMPTS})");
                }
            }

            tokio::time::sleep(self.pause * 2u32.pow(attempt - 1)).await;
        }
    }

    /// Тело читаем здесь же, чтобы обрыв посреди ответа тоже приводил к повтору.
    async fn try_get(
        &self,
        url: &str,
        query: &[(&str, &str)],
    ) -> reqwest::Result<(reqwest::StatusCode, String)> {
        let response = self.http.get(url).query(query).send().await?;
        let status = response.status();
        Ok((status, response.text().await?))
    }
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
    fn parses_edition_text() {
        let raw = include_str!("../tests/fixtures/get_edition_sample.json");
        let edition: EditionText = serde_json::from_str(raw).unwrap();
        assert!(edition.into_html().unwrap().contains("Статья 1"));
    }
}
