//! kg-law-sync, этап 1: скачать все редакции одного акта с cbd.minjust.gov.kg в файлы.
//!
//! Запуск:
//!   cargo run                   — Трудовой кодекс (3-45), русский текст
//!   cargo run -- 3-45 kg        — тот же кодекс, кыргызский текст
//!   cargo run -- 3-45 ru 5      — пауза 5 секунд между запросами
//!
//! Что получится на диске (папка data/ рядом с Cargo.toml):
//!   data/3-45/ru/document.json        — карточка акта (сырой ответ GetDocument)
//!   data/3-45/ru/010_25298.json       — сырой ответ GetEdition для редакции 10
//!   data/3-45/ru/010_25298.html       — HTML текста этой редакции (UTF-8)
//!   ...

// Подключаем файл src/api.rs как модуль `api`.
mod api;

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};

use crate::api::{CbdClient, Edition};

/// `#[tokio::main]` превращает `async fn main` в обычный `main`, который запускает
/// рантайм tokio и ждёт future до конца. В C# 7.1+ это просто `static async Task Main()`.
///
/// `-> Result<()>`: если main вернёт Err, программа напечатает ошибку и выйдет с кодом 1.
/// `()` — «пустой тип», аналог `void`.
#[tokio::main]
async fn main() -> Result<()> {
    // Аргументы командной строки. `collect()` собирает итератор в `Vec<String>`.
    let args: Vec<String> = std::env::args().collect();

    // `args.get(1)` возвращает `Option<&String>` — ссылку, если аргумент есть.
    // `map(String::as_str)` превращает `&String` в `&str`, `unwrap_or` даёт значение по умолчанию.
    let code: &str = args.get(1).map(String::as_str).unwrap_or("3-45");
    let lang: &str = args.get(2).map(String::as_str).unwrap_or("ru");
    // `parse::<u64>()` возвращает Result; `.ok()` превращает его в Option, ошибку выбрасываем.
    let pause_secs: u64 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(2);

    // Клиент создаём один раз и дальше только одалживаем (`&client`).
    let client = CbdClient::new(Duration::from_secs(pause_secs))?;

    // Папка вида data/3-45/ru. `PathBuf` — владеющий путь (как `String` для строк),
    // `Path` — его «заимствованная» версия (как `&str`).
    let out_dir: PathBuf = Path::new("data").join(code).join(lang);
    // Аналог `Directory.CreateDirectory`. Асинхронная версия из tokio, чтобы не блокировать поток.
    tokio::fs::create_dir_all(&out_dir)
        .await
        .with_context(|| format!("не смог создать папку {}", out_dir.display()))?;

    println!("Скачиваю карточку документа {code} ({lang})...");
    let (doc, raw_doc) = client.get_document(code, lang).await?;
    save(&out_dir.join("document.json"), &pretty_json(&raw_doc)).await?;

    // `as_deref().unwrap_or("?")`: если названия нет, печатаем "?".
    println!("Документ: {}", doc.name_rus.as_deref().unwrap_or("?"));
    println!("Внутренний код: {}", doc.document_code);
    println!("Принят: {}", doc.date_adopted.as_deref().unwrap_or("?"));
    println!("Редакций: {}", doc.editions.len());

    // Сортируем по editionCode, чтобы шли от старой к новой.
    // `doc.editions` перемещаем (move) в новую переменную: `doc` нам больше не нужен целиком.
    let mut editions: Vec<Edition> = doc.editions;
    editions.sort_by_key(|e| e.edition_code);

    let mut downloaded = 0;
    let mut skipped = 0;

    // `for e in &editions` — итерация по ссылкам (без копирования и без «поедания» вектора).
    // Если написать `for e in editions`, вектор будет перемещён в цикл и после него недоступен.
    for e in &editions {
        let base = format!("{:03}_{}", e.edition_code, e.id);
        let html_path = out_dir.join(format!("{base}.html"));
        let json_path = out_dir.join(format!("{base}.json"));

        // Уже скачано в прошлый запуск — пропускаем. Так можно прервать (Ctrl+C) и продолжить.
        if tokio::fs::try_exists(&html_path).await.unwrap_or(false) {
            println!(
                "  [{}] {} — уже есть, пропускаю",
                e.edition_code, e.name_rus
            );
            skipped += 1;
            continue;
        }

        println!(
            "  [{}] {} (id {}) — качаю...",
            e.edition_code, e.name_rus, e.id
        );
        let (text, raw) = client.get_edition(e.id, lang).await?;

        // Сырой JSON сохраняем всегда, даже если текста нет: пригодится для разбора.
        save(&json_path, &raw).await?;

        // `if let Some(x) = ...` — «если значение есть, назови его x». Аналог `if (x is not null)`.
        if let Some(html) = text.html() {
            // В HTML написано charset=windows-1251, но строка уже в Unicode
            // (JSON всегда UTF-8), и мы пишем файл в UTF-8. Чиним метатег,
            // иначе браузер покажет «кракозябры».
            let fixed = html.replacen("charset=windows-1251", "charset=utf-8", 1);
            save(&html_path, &fixed).await?;
            println!(
                "      сохранено: {} ({} КБ)",
                html_path.display(),
                fixed.len() / 1024
            );
            downloaded += 1;
        } else {
            eprintln!("      в ответе нет текста, сохранил только JSON");
        }
    }

    println!(
        "Готово: скачано {downloaded}, пропущено {skipped}. Папка: {}",
        out_dir.display()
    );
    Ok(())
}

/// Записать строку в файл. `&Path` и `&str` — берём взаймы, функция ничем не владеет.
async fn save(path: &Path, contents: &str) -> Result<()> {
    tokio::fs::write(path, contents)
        .await
        .with_context(|| format!("не смог записать {}", path.display()))
}

/// Переформатировать JSON с отступами, чтобы его было удобно читать глазами и в git diff.
/// Если вдруг не JSON — вернуть как есть.
fn pretty_json(raw: &str) -> String {
    // `serde_json::Value` — «любой JSON», аналог `JsonNode`/`JsonElement`.
    match serde_json::from_str::<serde_json::Value>(raw) {
        Ok(v) => serde_json::to_string_pretty(&v).unwrap_or_else(|_| raw.to_string()),
        Err(_) => raw.to_string(),
    }
}
