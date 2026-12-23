//! HTML редакции -> набор Markdown-файлов: README.md (шапка и оглавление), статьи, приложения.

mod act;
mod headings;
mod html;
mod markdown;
mod remarks;
mod render;

use std::collections::BTreeMap;
use std::fmt;
use std::sync::LazyLock;

use anyhow::Result;
use chrono::NaiveDate;
use regex::Regex;

use crate::law::find_date;
use act::{Act, TocItem, split};
use headings::{ArticleNumber, Level, drop_source_toc, is_chapter_repeal, split_glued_headings};
use remarks::{merge_broken_remarks, split_note_and_comment};
use render::render;

pub const README: &str = "README.md";
/// Весь текст акта без статей: ратификации, законы из одних пунктов.
pub const TEXT: &str = "tekst.md";

/// Акт не разделён на статьи: ратификация, указ, кодекс этики.
#[derive(Debug)]
pub struct NoArticles;

impl fmt::Display for NoArticles {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("в тексте не нашлось ни одной статьи")
    }
}

impl std::error::Error for NoArticles {}

/// Имя файла -> абзацы, относящиеся к нему.
pub type Remarks = BTreeMap<String, Vec<String>>;

#[derive(Clone)]
pub struct Converted {
    /// Имя файла -> содержимое.
    pub files: BTreeMap<String, String>,
    /// Пометки об изменяющих законах: «(В редакции Закона ...)» из текста убраны,
    /// «(Утратила силу ...)» в нём остаются. Из них на этапе git получится описание коммита.
    pub notes: Remarks,
    /// Убранные баннеры «Внимание! Изменения ... вступают в силу с ...».
    pub notices: Remarks,
    /// Убранные справки редактора: «См.: Закон КР ...», решения Конституционной палаты.
    pub references: Remarks,
    /// Когда акт принят парламентом: «Принят Жогорку Кенешем ... 22 сентября 2021 года».
    pub adopted: Option<NaiveDate>,
    /// Места, которые стоит проверить глазами.
    pub warnings: Vec<String>,
}

impl Converted {
    pub fn has_articles(&self) -> bool {
        !self.files.contains_key(TEXT)
    }

    /// «(По состоянию на 1 июля 1996 года)» в шапке кодексов Киргизской ССР.
    pub fn as_of(&self) -> Option<NaiveDate> {
        static AS_OF: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(?i)\(по состоянию на ([^)]*)\)").unwrap());
        find_date(&AS_OF.captures(self.files.get(README)?)?[1])
    }
}

/// `statya-071-1.md` -> «71¹», `prilozhenie-1.md` -> «приложение 1».
pub fn file_label(name: &str) -> String {
    let stem = name.trim_end_matches(".md");
    if let Some(number) = stem.strip_prefix("prilozhenie-") {
        return format!("приложение {number}");
    }
    let mut parts = stem.trim_start_matches("statya-").split('-');
    let main = parts.next().and_then(|n| n.parse().ok());
    let sub = parts.next().and_then(|n| n.parse().ok());
    match main {
        Some(main) => ArticleNumber { main, sub }.to_string(),
        None => stem.to_string(),
    }
}

/// На сайте бывают пустые редакции: страница есть, а текста в ней нет.
pub fn is_empty(source: &str) -> bool {
    // Пустая страница Word — несколько сотен байт; большие ради этого не разбираем.
    source.len() < 5000 && html::parse(source).blocks.is_empty()
}

pub fn convert(source: &str) -> Result<Converted> {
    let parsed = html::parse(source);
    let mut blocks =
        split_glued_headings(split_note_and_comment(merge_broken_remarks(parsed.blocks)));
    drop_source_toc(&mut blocks);
    let mut act = split(blocks)?;
    // Одна картинка — герб в шапке. Остальные были бы частью текста.
    if parsed.images > 1 {
        act.warnings
            .push(format!("картинок в тексте: {}", parsed.images - 1));
    }
    check_articles(&mut act);
    check_chapters(&mut act);
    Ok(render(act))
}

/// Пропуск или повтор номера почти всегда значит, что заголовок статьи не узнан. Исключение —
/// «(Глава утратила силу ...)»: её статей в тексте уже нет.
fn check_articles(act: &mut Act) {
    let mut previous: Option<ArticleNumber> = None;
    let mut chapter_repealed = false;
    for item in &act.toc {
        match item {
            TocItem::Heading(_, title) => {
                let title = title.to_lowercase();
                chapter_repealed |= title.contains("утратила силу") || title.contains("исключена");
            }
            TocItem::Text(block) => chapter_repealed |= is_chapter_repeal(block.text()),
            TocItem::Article(index) => {
                let number = act.articles[*index].number;
                if let Some(prev) = previous
                    && !number.follows(prev)
                    && !(chapter_repealed && number > prev)
                {
                    act.warnings
                        .push(format!("после статьи {prev} идёт статья {number}"));
                }
                previous = Some(number);
                chapter_repealed = false;
            }
        }
    }
}

/// Нумерация глав сквозная; пропуск значит, что заголовок главы не узнан и остался
/// в тексте предыдущей статьи.
fn check_chapters(act: &mut Act) {
    static CHAPTER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^глава\s+(\d+)").unwrap());
    let numbers = act.toc.iter().filter_map(|item| match item {
        TocItem::Heading(Level::Chapter, title) => CHAPTER.captures(title)?[1].parse::<u32>().ok(),
        _ => None,
    });
    let numbers: Vec<u32> = numbers.collect();
    for pair in numbers.windows(2) {
        // Повтор допустим: «Глава 12» и «Глава 12¹».
        if pair[1] != pair[0] && pair[1] != pair[0] + 1 {
            act.warnings
                .push(format!("после главы {} идёт глава {}", pair[0], pair[1]));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Куски настоящих редакций Уголовного кодекса (3-38): баннер, разделы, статья 57
    /// с нежирным заголовком, `71-1`, верхние индексы, утратившая силу статья 219, подпись,
    /// приложение. Номера идут с пропусками, поэтому в снимке есть предупреждения о них.
    #[test]
    fn converts_criminal_code_sample() {
        let source = include_str!("../../tests/fixtures/edition_3-38_sample.html");
        let converted = convert(source).unwrap();
        for (name, text) in &converted.files {
            insta::assert_snapshot!(name.trim_end_matches(".md"), text);
        }
        assert_eq!(converted.adopted, NaiveDate::from_ymd_opt(2021, 9, 22));
        insta::assert_debug_snapshot!(
            "remarks",
            (&converted.notes, &converted.notices, &converted.warnings)
        );
    }

    #[test]
    fn joins_notice_split_into_paragraphs() {
        let source = "<p><i>Внимание!</i><p><i>Изменения вступают в силу с 2026 года;</i>\
                      <p><i>изменения Закона N 253 – позже</i><p><b>КОДЕКС</b>\
                      <p><b>Статья 1. Цели</b><p>Текст.";
        let converted = convert(source).unwrap();
        assert_eq!(
            converted.notices[README],
            ["Внимание! Изменения вступают в силу с 2026 года; изменения Закона N 253 – позже"]
        );
        assert!(converted.files[README].starts_with("# КОДЕКС\n"));
    }

    #[test]
    fn puts_act_without_articles_into_text_file() {
        let source = "<p><b>О ратификации Соглашения</b>\
                      <p>1. Ратифицировать Соглашение.\
                      <p>(В редакции Закона КР от 6 мая 2016 года № 54)\
                      <p>2. Настоящий Закон вступает в силу со дня опубликования.";
        let converted = convert(source).unwrap();
        assert!(!converted.has_articles());
        assert_eq!(
            converted.files[README],
            "# О ратификации Соглашения\n\n[Текст](tekst.md)\n"
        );
        assert!(converted.files[TEXT].contains("Ратифицировать"));
        assert!(!converted.files[TEXT].contains("В редакции"));
        assert_eq!(converted.notes.keys().collect::<Vec<_>>(), [TEXT]);
    }

    #[test]
    fn recognizes_uncentered_chapter_and_reports_gaps() {
        let source = "<p>КОДЕКС<p align=center>Глава 1. А<p><b>Статья 1. Б</b><p>Текст.\
                      <p><b>Глава 2. В</b><p><b>Статья 2. Г</b>\
                      <p align=center>Глава 4. Д<p><b>Статья 3. Е</b>";
        let converted = convert(source).unwrap();
        assert!(converted.files[README].contains("##### Глава 2. В"));
        assert_eq!(converted.warnings, ["после главы 2 идёт глава 4"]);
    }

    /// Особенности редакций Трудового кодекса 2004 года (3-22).
    #[test]
    fn reads_old_editions() {
        let source = "<p>КОДЕКС<p>РАЗДЕЛ I. ОБЩАЯ<p>Глава 1. А\
                      <p>(В редакции Законов КР от 8 октября 2004 года № 181,\
                      <h2>РАЗДЕЛ I<br>ОБЩАЯ</h2><h2>Глава 1<br>А<br>Статья 1. Б</h2>\
                      <p>Текст. (В редакции Закона КР от 8 октября 2004 года № 181)\
                      <p>Принят Законодательным собранием 25 мая 2004 года<p>Президент";
        let converted = convert(source).unwrap();
        assert_eq!(
            converted.files["statya-001.md"],
            "# Статья 1. Б\n\nТекст.\n"
        );
        assert_eq!(converted.notes["statya-001.md"].len(), 1);
        assert_eq!(converted.files[README].matches("РАЗДЕЛ I").count(), 1);
        assert_eq!(converted.adopted, NaiveDate::from_ymd_opt(2004, 5, 25));
        assert!(converted.warnings.is_empty());
    }

    /// Оглавление со статьями, пропуск номеров, глава не по порядку, забытая точка и повтор статьи.
    #[test]
    fn reads_unusual_numbering() {
        let source = "<p>КОДЕКС<p>РАЗДЕЛ I. ОБЩИЕ<p>Статья 1. А<p>Статья 2. Б<p>Статья 4. В\
                      <p>РАЗДЕЛ I. ОБЩИЕ<p>Статья 1. А<p>Один.<p>Статья 2. Б<p>Два.\
                      <p align=center>Глава 2. (Утратила силу в соответствии с Законом)\
                      <p>Статья 4. В<p>Четыре.<p>Статья 5. Г<p>Пять.\
                      <p>Глава 1-1<p>Вставка<p>Статья 2-1. Д<p>А.<p>Статья 2-2 Еще<p>Б.\
                      <p>Статья 6. Ж<p>Шесть.<p><b>Статья 6. Ж</b><p>Снова.";
        let converted = convert(source).unwrap();
        let names: Vec<&str> = converted.files.keys().map(String::as_str).collect();
        assert_eq!(
            names,
            [
                "README.md",
                "statya-001.md",
                "statya-002-1.md",
                "statya-002-2.md",
                "statya-002.md",
                "statya-004.md",
                "statya-005.md",
                "statya-006.md"
            ]
        );
        assert_eq!(
            converted.files["statya-006.md"],
            "# Статья 6. Ж\n\nШесть.\n\n# Статья 6. Ж\n\nСнова.\n"
        );
        assert!(converted.files[README].contains("Глава 1-1. Вставка"));
    }

    #[test]
    fn labels_files() {
        assert_eq!(file_label("statya-005.md"), "5");
        assert_eq!(file_label("statya-071-1.md"), "71¹");
        assert_eq!(file_label("prilozhenie-1.md"), "приложение 1");
    }
}
