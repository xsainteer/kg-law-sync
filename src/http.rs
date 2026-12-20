//! HTTP-клиент с паузой перед каждым запросом и повторами.

use std::time::Duration;

use anyhow::{Context, Result, bail};

const MAX_ATTEMPTS: u32 = 5;

/// Сайт отказал нам самим (403, 429), а не одному запросу: продолжать нельзя.
#[derive(Debug)]
pub struct Blocked(String);

impl std::fmt::Display for Blocked {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for Blocked {}

/// Такого документа на сайте нет.
#[derive(Debug)]
pub struct NotFound(String);

impl std::fmt::Display for NotFound {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for NotFound {}

pub struct SlowClient {
    http: reqwest::Client,
    /// Пауза перед каждым запросом, чтобы не нагружать сайт.
    pause: Duration,
}

impl SlowClient {
    pub fn new(pause: Duration) -> Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent("kg-law-sync/0.2 (pet project; slow, polite crawler)")
            .timeout(Duration::from_secs(120))
            // С серверов GitHub сайт обрывал ответы по HTTP/2 (INTERNAL_ERROR). Запросы идут
            // по одному, поэтому HTTP/1.1 ничем не хуже.
            .http1_only()
            .build()
            .context("не удалось создать HTTP-клиент")?;
        Ok(Self { http, pause })
    }

    /// GET с повторами на 5xx, 429 и сетевых сбоях. Ожидание растёт: pause, 2*pause, 4*pause...
    pub async fn get_text(&self, url: &str, query: &[(&str, &str)]) -> Result<String> {
        let mut attempt: u32 = 0;
        loop {
            attempt += 1;
            tokio::time::sleep(self.pause).await;

            match self.try_get(url, query).await {
                Ok((status, text)) if status.is_success() => return Ok(text),
                Ok((status, _)) => {
                    let retryable = status.is_server_error() || status.as_u16() == 429;
                    if !retryable || attempt >= MAX_ATTEMPTS {
                        let text =
                            format!("{url}: HTTP {status} (попытка {attempt}/{MAX_ATTEMPTS})");
                        if matches!(status.as_u16(), 403 | 429) {
                            return Err(Blocked(text).into());
                        }
                        if status.as_u16() == 404 {
                            return Err(NotFound(text).into());
                        }
                        bail!(text);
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
