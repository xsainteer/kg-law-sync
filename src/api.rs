//! Модуль работы с API сайта cbd.minjust.gov.kg.
//!
//! В C# это был бы отдельный класс `CbdClient` + DTO-классы в папке `Models`.
//! В Rust модуль = файл. `mod api;` в main.rs подключает этот файл,
//! а `pub` делает элементы видимыми снаружи (по умолчанию всё private, как `internal`/`private` в C#).

use std::time::Duration;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

/// Базовый адрес API. `&str` со временем жизни `'static` — строка, зашитая в бинарник
/// (аналог `const string` в C#). Она никому не принадлежит, её можно только читать.
pub const BASE_URL: &str = "https://cbd.minjust.gov.kg/api/v1";

/// Сколько раз пробовать запрос, прежде чем сдаться.
const MAX_ATTEMPTS: u32 = 5;

// ---------------------------------------------------------------------------
// DTO: что приходит от сервера
// ---------------------------------------------------------------------------

/// Ответ `GetDocument?DocumentCode=3-45&lang=ru`.
///
/// `#[derive(Deserialize)]` — макрос, который на этапе компиляции генерирует код разбора JSON
/// (в C# это делает рефлексия System.Text.Json в рантайме; здесь — кодогенерация, без рефлексии).
/// `rename_all = "camelCase"` — поле `name_rus` читается из JSON-ключа `nameRus`.
/// Поля, которых нет в структуре, serde просто пропускает (как `JsonSerializer` по умолчанию).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Document {
    /// Внутренний числовой код документа (у Трудового кодекса 230021083).
    pub document_code: u64,
    /// `Option<String>` — аналог `string?`: значения может не быть (JSON null или нет ключа).
    pub name_rus: Option<String>,
    pub date_adopted: Option<String>,
    /// Список редакций. `Vec<T>` — аналог `List<T>`.
    /// `#[serde(default)]` — если ключа нет, будет пустой список, а не ошибка.
    #[serde(default)]
    pub editions: Vec<Edition>,
}

/// Одна редакция из `editions[]`.
/// `Clone` нужен, чтобы при желании скопировать значение (в Rust копии делаются только явно).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Edition {
    /// Id редакции, его передаём в GetEdition.
    pub id: u64,
    /// Порядковый код: 10, 20, 30... Удобен для сортировки и имён файлов.
    pub edition_code: u32,
    /// Название редакции, обычно дата: "23.01.2025" или "14.11.2025 № 257".
    pub name_rus: String,
}

/// Ответ `GetEdition?editionId=...&lang=...`.
///
/// ВНИМАНИЕ, особенность сайта (проверено 16.12.2026): поля `id` и `nameRus` в этом ответе
/// всегда показывают ПОСЛЕДНЮЮ редакцию, какой бы editionId мы ни просили.
/// Текст при этом правильный. Поэтому id и дату берём из списка GetDocument, а не отсюда.
/// Ещё одна особенность: при lang=kg кыргызский текст тоже лежит в поле `contentRu`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EditionText {
    pub content_ru: Option<String>,
    pub content_kg: Option<String>,
}

impl EditionText {
    /// Возвращает HTML текста, если он есть.
    ///
    /// `&self` — метод берёт структуру «взаймы» только для чтения (как обычный метод в C#,
    /// но компилятор гарантирует, что мы её не меняем).
    /// Возвращаем `Option<&str>` — ссылку на строку внутри `self`, без копирования.
    /// Компилятор следит, чтобы эта ссылка не пережила сам `self` (это и есть borrow checker).
    pub fn html(&self) -> Option<&str> {
        // `as_deref()` превращает `&Option<String>` в `Option<&str>`.
        // `.or(...)` — «если первого нет, возьми второе», как `a ?? b` в C#.
        self.content_ru.as_deref().or(self.content_kg.as_deref())
    }
}

// ---------------------------------------------------------------------------
// Клиент
// ---------------------------------------------------------------------------

/// Обёртка над `reqwest::Client`.
/// `reqwest::Client` внутри уже держит пул соединений, его надо создать один раз
/// и переиспользовать (как `HttpClient` в .NET — не создавать на каждый запрос).
pub struct CbdClient {
    http: reqwest::Client,
    /// Пауза между запросами, чтобы не нагружать сайт.
    pause: Duration,
    /// Адрес API. `String` — владеющая строка: структура хранит свою копию,
    /// в отличие от `&str`, которая лишь ссылается на чужие данные.
    base_url: String,
}

impl CbdClient {
    /// «Конструктор». В Rust нет `new` как ключевого слова: это обычная функция,
    /// по соглашению называемая `new`. Возвращает `Result`, потому что сборка клиента может упасть.
    pub fn new(pause: Duration) -> Result<Self> {
        let http = reqwest::Client::builder()
            .user_agent("kg-law-sync/0.1 (pet project; slow, polite crawler)")
            .timeout(Duration::from_secs(120))
            .build()
            // `.context(...)` из anyhow добавляет к ошибке понятное сообщение,
            // похоже на `throw new Exception("...", inner)`.
            .context("не удалось создать HTTP-клиент")?;
        // `?` в конце строки: если слева Err — сразу вернуть его из функции,
        // если Ok — достать значение. Это замена try/catch + throw в одну букву.
        // Адрес можно подменить переменной окружения CBD_BASE_URL (например, на локальный
        // тестовый сервер). `unwrap_or_else` вызывает замыкание, только если переменной нет.
        let base_url = std::env::var("CBD_BASE_URL").unwrap_or_else(|_| BASE_URL.to_string());
        // Короткая запись `Self { http, pause, base_url }` = `http: http, pause: pause, ...`
        Ok(Self {
            http,
            pause,
            base_url,
        })
    }

    /// Скачивает карточку документа. Возвращает пару: разобранную структуру и сырой JSON
    /// (сырой сохраняем на диск как есть, чтобы ничего не потерять).
    ///
    /// `&self` — клиент берём взаймы; `code: &str` — строку тоже взаймы, без копирования.
    /// `async fn` возвращает future (аналог `Task<T>`), который ничего не делает, пока его не `await`-нут.
    pub async fn get_document(&self, code: &str, lang: &str) -> Result<(Document, String)> {
        let url = format!("{}/GetDocument", self.base_url);
        let raw = self
            .get_text_with_retry(&url, &[("DocumentCode", code), ("lang", lang)])
            .await?;
        let doc: Document = serde_json::from_str(&raw)
            .with_context(|| format!("не разобрал JSON GetDocument для {code}"))?;
        Ok((doc, raw))
    }

    /// Скачивает текст одной редакции.
    pub async fn get_edition(&self, edition_id: u64, lang: &str) -> Result<(EditionText, String)> {
        let url = format!("{}/GetEdition", self.base_url);
        // `to_string()` создаёт новую `String` (владеющую строку) из числа.
        // Её надо где-то держать, пока жив массив параметров, поэтому — отдельная переменная.
        let id = edition_id.to_string();
        let raw = self
            .get_text_with_retry(&url, &[("editionId", id.as_str()), ("lang", lang)])
            .await?;
        let text: EditionText = serde_json::from_str(&raw)
            .with_context(|| format!("не разобрал JSON GetEdition для {edition_id}"))?;
        Ok((text, raw))
    }

    /// GET-запрос с повторами на 5xx (в том числе 504), 429 и сетевых сбоях.
    /// Между попытками ждём всё дольше: pause, 2*pause, 4*pause... (exponential backoff).
    ///
    /// `query: &[(&str, &str)]` — срез (slice) пар строк: ссылка на чужой массив,
    /// аналог `ReadOnlySpan<(string, string)>`.
    async fn get_text_with_retry(&self, url: &str, query: &[(&str, &str)]) -> Result<String> {
        // `mut` — переменная изменяемая. По умолчанию всё в Rust неизменяемо (как `readonly`).
        let mut attempt: u32 = 0;
        loop {
            attempt += 1;
            // Вежливая пауза перед КАЖДЫМ запросом, включая первый.
            // `tokio::time::sleep(...).await` — аналог `await Task.Delay(...)`, поток не блокируется.
            tokio::time::sleep(self.pause).await;

            let result = self.http.get(url).query(query).send().await;

            // `match` — как switch-выражение в C#, но компилятор требует разобрать ВСЕ варианты.
            match result {
                Ok(resp) if resp.status().is_success() => {
                    // `resp` здесь «перемещается» (move) в `text()`: после этой строки
                    // пользоваться `resp` нельзя — он уже отдан. Компилятор это проверит.
                    return resp.text().await.context("не дочитал тело ответа");
                }
                Ok(resp) => {
                    let status = resp.status();
                    let retryable = status.is_server_error() || status.as_u16() == 429;
                    if !retryable || attempt >= MAX_ATTEMPTS {
                        // `bail!` = `return Err(anyhow!(...))`, т.е. «throw».
                        bail!("{url}: HTTP {status} (попытка {attempt}/{MAX_ATTEMPTS})");
                    }
                    eprintln!("  {url}: HTTP {status}, повторю (попытка {attempt}/{MAX_ATTEMPTS})");
                }
                Err(err) => {
                    // Сетевые ошибки и таймауты тоже пробуем повторить.
                    if attempt >= MAX_ATTEMPTS {
                        // `Err(err.into())` превращает ошибку reqwest в anyhow::Error.
                        return Err(err).context(format!("{url}: сеть не отвечает"));
                    }
                    eprintln!(
                        "  {url}: ошибка сети: {err}, повторю (попытка {attempt}/{MAX_ATTEMPTS})"
                    );
                }
            }

            // Дополнительное ожидание перед следующей попыткой: pause * 2^(attempt-1).
            let backoff = self.pause * 2u32.pow(attempt - 1);
            tokio::time::sleep(backoff).await;
        }
    }
}

// ---------------------------------------------------------------------------
// Тесты (запуск: cargo test). Работают без сети, на сохранённых образцах JSON.
// `#[cfg(test)]` — модуль компилируется только для тестов (как отдельный тестовый проект в .NET).
// ---------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_document_with_editions() {
        // `include_str!` вшивает файл в бинарник на этапе компиляции.
        let raw = include_str!("../tests/fixtures/get_document_3-45.json");
        let doc: Document = serde_json::from_str(raw).expect("JSON должен разбираться");
        assert_eq!(doc.document_code, 230021083);
        assert_eq!(doc.editions.len(), 8);
        assert_eq!(doc.editions[0].id, 25298);
        assert_eq!(doc.editions[0].edition_code, 10);
        assert_eq!(doc.editions[7].name_rus, "06.11.2026");
    }

    #[test]
    fn parses_edition_text() {
        let raw = include_str!("../tests/fixtures/get_edition_sample.json");
        let ed: EditionText = serde_json::from_str(raw).unwrap();
        let html = ed.html().expect("текст должен быть");
        assert!(html.contains("Статья 1"));
    }
}
