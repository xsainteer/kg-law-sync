//! SQLite-хранилище сырых данных: акты, редакции, тексты редакций.

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result};
use chrono::{NaiveDate, TimeDelta, Utc};
use sha2::{Digest, Sha256};
use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode};

use crate::api::{Document, Edition};
use crate::kenesh::{Bill, Vote};

pub struct Store {
    pool: SqlitePool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SavedText {
    New,
    Unchanged,
    /// Текст уже скачанной редакции на сайте изменился.
    Changed,
}

#[derive(Debug, sqlx::FromRow)]
pub struct StoredAct {
    pub code: String,
    pub name: String,
    pub number: Option<String>,
    pub raw_json: String,
}

#[derive(Debug, sqlx::FromRow)]
pub struct StoredEdition {
    pub id: i64,
    pub edition_code: i64,
    pub name: String,
    pub date: NaiveDate,
    pub html: String,
}

impl Store {
    pub async fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            tokio::fs::create_dir_all(dir)
                .await
                .with_context(|| format!("не создал папку {}", dir.display()))?;
        }
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .foreign_keys(true)
            .journal_mode(SqliteJournalMode::Wal);
        let pool = SqlitePool::connect_with(options)
            .await
            .with_context(|| format!("не открыл базу {}", path.display()))?;
        Self::migrated(pool).await
    }

    async fn migrated(pool: SqlitePool) -> Result<Self> {
        sqlx::migrate!()
            .run(&pool)
            .await
            .context("не применил миграции")?;
        Ok(Self { pool })
    }

    /// Сохраняет карточку акта и список его редакций одной транзакцией.
    pub async fn save_act(&self, code: &str, doc: &Document, raw: &str) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(
            "INSERT INTO acts (code, document_code, kind, number, name_ru, name_ky, authority,
                               date_adopted, status, raw_json, fetched_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT (code) DO UPDATE SET
                document_code = excluded.document_code, kind = excluded.kind,
                number = excluded.number, name_ru = excluded.name_ru,
                name_ky = excluded.name_ky, authority = excluded.authority,
                date_adopted = excluded.date_adopted, status = excluded.status,
                raw_json = excluded.raw_json, fetched_at = excluded.fetched_at",
        )
        .bind(code)
        .bind(i64::try_from(doc.document_code)?)
        .bind(doc.kind.as_ref().and_then(|r| r.name_rus.as_deref()))
        .bind(doc.number.as_deref())
        .bind(doc.name_rus.as_deref())
        .bind(doc.name_kyr.as_deref())
        .bind(doc.authority.as_ref().and_then(|r| r.name_rus.as_deref()))
        // "2025-01-23T00:00:00" -> "2025-01-23"
        .bind(doc.date_adopted.as_deref().and_then(|d| d.get(..10)))
        .bind(doc.status.as_ref().and_then(|r| r.name_rus.as_deref()))
        .bind(raw)
        .bind(now())
        .execute(&mut *tx)
        .await?;

        for e in &doc.editions {
            let date = edition_date(e)?;
            sqlx::query(
                "INSERT INTO editions (id, act_code, edition_code, name, date)
                 VALUES (?, ?, ?, ?, ?)
                 ON CONFLICT (id) DO UPDATE SET
                    edition_code = excluded.edition_code, name = excluded.name,
                    date = excluded.date",
            )
            .bind(i64::try_from(e.id)?)
            .bind(code)
            .bind(e.edition_code)
            .bind(e.name())
            .bind(date.to_string())
            .execute(&mut *tx)
            .await
            .with_context(|| format!("не сохранил редакцию {}", e.id))?;
        }
        for r in &doc.document_references {
            let code = i64::try_from(r.document_code)?;
            if r.in_force() {
                sqlx::query(
                    "UPDATE awaited_laws SET in_force_seen = ?
                     WHERE document_code = ? AND in_force_seen IS NULL",
                )
                .bind(bishkek_today())
                .bind(code)
                .execute(&mut *tx)
                .await?;
            } else if let Some(name) = &r.name_ru {
                sqlx::query(
                    "INSERT OR IGNORE INTO awaited_laws (document_code, name) VALUES (?, ?)",
                )
                .bind(code)
                .bind(name)
                .execute(&mut *tx)
                .await?;
            }
        }
        tx.commit().await?;
        Ok(())
    }

    /// Законы, которые были «не вступившими», а потом сменили статус: код -> когда заметили.
    pub async fn laws_seen_in_force(&self) -> Result<HashMap<i64, NaiveDate>> {
        let rows: Vec<(i64, NaiveDate)> = sqlx::query_as(
            "SELECT document_code, in_force_seen FROM awaited_laws
             WHERE in_force_seen IS NOT NULL",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().collect())
    }

    pub async fn has_text(&self, edition_id: u64, lang: &str) -> Result<bool> {
        Ok(self.latest_hash(edition_id, lang).await?.is_some())
    }

    pub async fn save_text(&self, edition_id: u64, lang: &str, html: &str) -> Result<SavedText> {
        let hash = sha256_hex(html);
        let saved = match self.latest_hash(edition_id, lang).await? {
            Some(old) if old == hash => return Ok(SavedText::Unchanged),
            Some(_) => SavedText::Changed,
            None => SavedText::New,
        };
        sqlx::query(
            "INSERT INTO edition_texts (edition_id, lang, sha256, html, fetched_at)
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(i64::try_from(edition_id)?)
        .bind(lang)
        .bind(hash)
        .bind(html)
        .bind(now())
        .execute(&self.pool)
        .await?;
        Ok(saved)
    }

    /// Акты, у которых есть хотя бы один русский текст.
    pub async fn acts(&self) -> Result<Vec<StoredAct>> {
        Ok(sqlx::query_as(
            "SELECT code, coalesce(name_ru, code) AS name, number, raw_json
             FROM acts
             WHERE EXISTS (
                SELECT 1 FROM editions e
                JOIN edition_texts t ON t.edition_id = e.id AND t.lang = 'ru'
                WHERE e.act_code = acts.code)
             ORDER BY code",
        )
        .fetch_all(&self.pool)
        .await?)
    }

    /// Коды актов, у которых ещё могут появиться редакции.
    /// Действующие кодексы и Конституции. Законов тысячи, их новые редакции ищутся по карте
    /// сайта, а не по карточкам.
    pub async fn acts_in_use(&self) -> Result<Vec<String>> {
        let query =
            "SELECT code FROM acts WHERE status IS NOT 'Утратил силу' AND code NOT LIKE '4-%'
                     ORDER BY code";
        Ok(sqlx::query_scalar(query).fetch_all(&self.pool).await?)
    }

    /// Код -> полное название всех актов с карточкой.
    pub async fn act_names(&self) -> Result<std::collections::HashMap<String, String>> {
        let rows: Vec<(String, Option<String>)> = sqlx::query_as("SELECT code, name_ru FROM acts")
            .fetch_all(&self.pool)
            .await?;
        Ok(rows
            .into_iter()
            .map(|(code, name)| (code, name.unwrap_or_default()))
            .collect())
    }

    pub async fn has_laws(&self) -> Result<bool> {
        let query = "SELECT EXISTS (SELECT 1 FROM acts WHERE code LIKE '4-%')";
        Ok(sqlx::query_scalar(query).fetch_one(&self.pool).await?)
    }

    pub async fn has_act(&self, code: &str) -> Result<bool> {
        let query = "SELECT count(*) FROM acts WHERE code = ?";
        let count: i64 = sqlx::query_scalar(query)
            .bind(code)
            .fetch_one(&self.pool)
            .await?;
        Ok(count > 0)
    }

    /// 50 для `3-50`.
    pub async fn last_code_number(&self) -> Result<Option<i64>> {
        let query = "SELECT max(CAST(substr(code, 3) AS INTEGER)) FROM acts WHERE code LIKE '3-%'";
        Ok(sqlx::query_scalar(query).fetch_one(&self.pool).await?)
    }

    /// Редакции акта с последней версией текста, от старой к новой.
    pub async fn editions_with_text(&self, code: &str, lang: &str) -> Result<Vec<StoredEdition>> {
        Ok(sqlx::query_as(
            "SELECT e.id, e.edition_code, e.name, e.date, t.html
             FROM editions e
             JOIN edition_texts t ON t.id = (
                SELECT max(id) FROM edition_texts WHERE edition_id = e.id AND lang = ?)
             WHERE e.act_code = ?
             ORDER BY e.edition_code",
        )
        .bind(lang)
        .bind(code)
        .fetch_all(&self.pool)
        .await?)
    }

    pub async fn save_catalog(&self, file: u32, editions: &[(i64, String)]) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        for (edition, act) in editions {
            sqlx::query(
                "INSERT INTO catalog (edition_id, act_code, map_file) VALUES (?, ?, ?)
                 ON CONFLICT (edition_id) DO UPDATE SET
                    act_code = excluded.act_code, map_file = excluded.map_file",
            )
            .bind(edition)
            .bind(act)
            .bind(file)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Последний прочитанный файл карты: он ещё мог пополниться.
    pub async fn last_map_file(&self) -> Result<Option<u32>> {
        Ok(sqlx::query_scalar("SELECT max(map_file) FROM catalog")
            .fetch_one(&self.pool)
            .await?)
    }

    /// Число актов и редакций в каталоге.
    pub async fn catalog_size(&self) -> Result<(i64, i64)> {
        Ok(
            sqlx::query_as("SELECT count(DISTINCT act_code), count(*) FROM catalog")
                .fetch_one(&self.pool)
                .await?,
        )
    }

    /// Акты каталога, у которых скачаны не все тексты.
    /// У изменяющего закона одна редакция: он уже есть в истории коммитом, своя папка ему не нужна.
    pub async fn acts_to_fetch(&self, lang: &str, min_editions: u32) -> Result<Vec<String>> {
        Ok(sqlx::query_scalar(
            "SELECT act_code FROM catalog c
             GROUP BY act_code
             HAVING count(*) >= ? AND sum(NOT EXISTS (
                SELECT 1 FROM edition_texts t WHERE t.edition_id = c.edition_id AND t.lang = ?)) > 0
             ORDER BY min(edition_id)",
        )
        .bind(min_editions)
        .bind(lang)
        .fetch_all(&self.pool)
        .await?)
    }

    /// Карточка сохраняется отдельно и при обновлении списка остаётся.
    pub async fn save_bills(&self, bills: &[Bill]) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        for bill in bills {
            sqlx::query(
                "INSERT INTO bills (id, name, initiator, signed) VALUES (?, ?, ?, ?)
                 ON CONFLICT (id) DO UPDATE SET name = excluded.name,
                    initiator = excluded.initiator, signed = excluded.signed",
            )
            .bind(bill.id)
            .bind(&bill.name)
            .bind(&bill.initiator)
            .bind(bill.signed)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn save_bill_card(&self, id: i64, card: &str) -> Result<()> {
        sqlx::query("UPDATE bills SET card = ? WHERE id = ?")
            .bind(card)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn bills(&self) -> Result<Vec<Bill>> {
        Ok(
            sqlx::query_as("SELECT id, name, initiator, signed, card FROM bills ORDER BY id")
                .fetch_all(&self.pool)
                .await?,
        )
    }

    pub async fn save_votes(&self, votes: &[Vote]) -> Result<()> {
        let mut tx = self.pool.begin().await?;
        for vote in votes {
            sqlx::query("INSERT INTO votes (date, description) VALUES (?, ?)")
                .bind(vote.date)
                .bind(&vote.description)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn votes(&self) -> Result<Vec<Vote>> {
        Ok(
            sqlx::query_as("SELECT date, description FROM votes ORDER BY id")
                .fetch_all(&self.pool)
                .await?,
        )
    }

    async fn latest_hash(&self, edition_id: u64, lang: &str) -> Result<Option<String>> {
        Ok(sqlx::query_scalar(
            "SELECT sha256 FROM edition_texts WHERE edition_id = ? AND lang = ?
             ORDER BY id DESC LIMIT 1",
        )
        .bind(i64::try_from(edition_id)?)
        .bind(lang)
        .fetch_optional(&self.pool)
        .await?)
    }
}

/// Дата из названия редакции: "14.11.2025 № 257" -> 2025-11-14. В русском названии бывают
/// опечатки ("189.01.2022", "03.30.2023"), тогда дата берётся из кыргызского.
fn edition_date(e: &Edition) -> Result<NaiveDate> {
    let kyrgyz = e.name_kyr.as_deref().unwrap_or("");
    date_in(&e.name_rus)
        .or_else(|| date_in(kyrgyz))
        .with_context(|| {
            format!(
                "редакция {}: нет даты в названии {:?} / {kyrgyz:?}",
                e.id, e.name_rus
            )
        })
}

fn date_in(name: &str) -> Option<NaiveDate> {
    // Вокруг чисел бывает что угодно: "05/01/2006", "02,08,2018", "02 .12.2024", "17.02.2003/".
    let numbers: Vec<&str> = name
        .split(|c: char| !c.is_ascii_digit())
        .filter(|n| !n.is_empty())
        .take(3)
        .collect();
    let date = NaiveDate::parse_from_str(&numbers.join("."), "%d.%m.%Y");
    // Без точки: "04.081998" у закона 4-4976.
    let glued = || match numbers[..] {
        [day, month_year] if day.len() == 2 && month_year.len() == 6 => {
            NaiveDate::parse_from_str(&format!("{day}{month_year}"), "%d%m%Y").ok()
        }
        _ => None,
    };
    date.ok().or_else(glued).or_else(|| typo(&numbers))
}

/// Опечатки в датах редакций, в обоих названиях сразу: "189.01.2022", "18.01.20221",
/// "03.30.2023". Если угадан не тот день, сборка возьмёт закон по новой пометке и предупредит
/// «дата редакции неверна».
fn typo(numbers: &[&str]) -> Option<NaiveDate> {
    let [day, month, year] = numbers else {
        return None;
    };
    let cut = |n: &str, len: usize| n.get(..len.min(n.len()))?.parse::<u32>().ok();
    let (day, month, year) = (cut(day, 2)?, cut(month, 2)?, cut(year, 4)?);
    NaiveDate::from_ymd_opt(i32::try_from(year).ok()?, month, day)
        .or_else(|| NaiveDate::from_ymd_opt(i32::try_from(year).ok()?, day, month))
}

fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Сегодня по Бишкеку (UTC+6).
pub fn bishkek_today() -> NaiveDate {
    (Utc::now() + TimeDelta::hours(6)).date_naive()
}

fn now() -> String {
    Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

#[cfg(test)]
mod tests {
    use sqlx::sqlite::SqlitePoolOptions;

    use super::*;

    const RAW: &str = include_str!("../tests/fixtures/get_document_3-45.json");

    async fn in_memory() -> Store {
        // Одно соединение: у каждого нового соединения :memory: своя пустая база.
        let options = SqliteConnectOptions::new()
            .in_memory(true)
            .foreign_keys(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .unwrap();
        Store::migrated(pool).await.unwrap()
    }

    #[tokio::test]
    async fn stores_act_and_detects_changed_text() {
        let store = in_memory().await;
        let doc: Document = serde_json::from_str(RAW).unwrap();
        store.save_act("3-45", &doc, RAW).await.unwrap();
        // Повторная загрузка карточки не должна падать или плодить строки.
        store.save_act("3-45", &doc, RAW).await.unwrap();
        assert!(store.acts().await.unwrap().is_empty());
        assert!(!store.has_text(25298, "ru").await.unwrap());
        let save = |html| store.save_text(25298, "ru", html);
        assert_eq!(save("a").await.unwrap(), SavedText::New);
        assert_eq!(save("a").await.unwrap(), SavedText::Unchanged);
        assert_eq!(save("b").await.unwrap(), SavedText::Changed);
        // Возврат к прежнему тексту — тоже изменение.
        assert_eq!(save("a").await.unwrap(), SavedText::Changed);

        let editions = store.editions_with_text("3-45", "ru").await.unwrap();
        assert_eq!(editions.len(), 1);
        assert_eq!(editions[0].html, "a");
        assert_eq!(editions[0].date.to_string(), "2025-01-23");
        let acts = store.acts().await.unwrap();
        assert_eq!(acts.len(), 1);
        assert!(acts[0].name.contains("Трудовой кодекс"));
    }

    #[tokio::test]
    async fn remembers_when_law_came_into_force() {
        let store = in_memory().await;
        let card = |status: &str| -> Document {
            serde_json::from_value(serde_json::json!({
                "documentCode": 1,
                "documentReferences": [
                    {"documentCode": 7, "nameRu": "Закон", "status": {"nameRus": status}},
                    {"documentCode": 8, "nameRu": "Другой", "status": {"nameRus": "Действует"}},
                ],
            }))
            .unwrap()
        };
        for (status, seen) in [("Не вступил в силу", 0), ("Действует", 1)] {
            store.save_act("3-1", &card(status), "{}").await.unwrap();
            assert_eq!(store.laws_seen_in_force().await.unwrap().len(), seen);
        }
        let seen = store.laws_seen_in_force().await.unwrap();
        assert_eq!(seen[&7], bishkek_today());
    }

    #[test]
    fn parses_edition_dates() {
        let edition = |name: &str| Edition {
            id: 1,
            edition_code: 10,
            name_rus: name.into(),
            name_kyr: Some("01.02.2003".into()),
        };
        for (name, want) in [
            ("06.11.2026", "2026-11-06"),
            ("14.11.2025 № 257", "2025-11-14"),
            ("04.081998", "1998-08-04"),
            ("", "2003-02-01"),
            ("189.01.2022", "2022-01-18"),
            ("18.01.20221", "2022-01-18"),
            ("03.30.2023", "2023-03-30"),
        ] {
            assert_eq!(edition_date(&edition(name)).unwrap().to_string(), want);
        }
        let mut undated = edition("31.31.2023");
        undated.name_kyr = None;
        assert!(edition_date(&undated).is_err());
    }

    #[test]
    fn reads_edition_dates() {
        for name in [
            "05.01.2006",
            "05/01/2006",
            "05,01,2006 № 1",
            "05 .01.2006",
            "05.01.2006/",
        ] {
            let json = format!(r#"{{"id": 1, "editionCode": 10, "nameRus": "{name}"}}"#);
            let edition: Edition = serde_json::from_str(&json).unwrap();
            assert_eq!(edition_date(&edition).unwrap().to_string(), "2006-01-05");
        }
    }
}
