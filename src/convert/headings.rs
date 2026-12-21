//! Заголовки: статьи, главы, разделы, приложения, подпись; оглавление из исходного текста.

use std::fmt;
use std::sync::LazyLock;

use regex::Regex;

use super::html::{self, Block, split_blocks};

/// Номер статьи: `71` или `71¹` (на сайте пишут и `71-1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ArticleNumber {
    pub main: u32,
    pub sub: Option<u32>,
}

impl fmt::Display for ArticleNumber {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}", self.main)?;
        match self.sub {
            Some(sub) => f.write_str(&html::superscript_number(sub)),
            None => Ok(()),
        }
    }
}

impl ArticleNumber {
    pub fn file_name(self) -> String {
        match self.sub {
            Some(sub) => format!("statya-{:03}-{sub}.md", self.main),
            None => format!("statya-{:03}.md", self.main),
        }
    }

    pub fn follows(self, prev: Self) -> bool {
        if self.main == prev.main {
            self.sub == Some(prev.sub.unwrap_or(0) + 1)
        } else {
            self.main == prev.main + 1 && self.sub.is_none()
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Level {
    Part,
    Section,
    Subsection,
    Chapter,
    Paragraph,
}

/// Якоря `<a name=st_N>` есть не у всех статей, поэтому статьи узнаём по заголовку.
/// У статей Конституций 1993 и 2021 годов названий нет: абзац — одно «Статья 1».
pub fn article_heading(text: &str) -> Option<(ArticleNumber, String)> {
    static HEADING: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^Статья\s*(\d+)\s?(?:-(\d+)|([⁰¹²³⁴⁵⁶⁷⁸⁹]+))?(?:\s*\.\s*(.*)|\s*)$").unwrap()
    });
    static DOT_BEFORE_SUB: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(Статья\s*\d+)\.-(\d+)\.?\s").unwrap());
    // «"Статья 246. ...»: кавычка осталась от текста изменяющего закона. «Статья 204.-2 ...».
    let text = DOT_BEFORE_SUB.replace(text.trim_start_matches(['"', '«']), "$1-$2. ");
    let caps = HEADING.captures(&text)?;
    let sub = match (caps.get(2), caps.get(3)) {
        (Some(sub), _) => Some(sub.as_str().parse().ok()?),
        (_, Some(sub)) => Some(html::parse_superscript(sub.as_str())?),
        _ => None,
    };
    let number = ArticleNumber {
        main: caps[1].parse().ok()?,
        sub,
    };
    Some((number, caps.get(4).map_or("", |t| t.as_str()).to_string()))
}

/// «Статья 27-1 Подсудность ...»: точку забыли. Так начинается и обычный текст, поэтому только
/// если номер продолжает нумерацию.
pub fn undotted_heading(text: &str, previous: ArticleNumber) -> Option<(ArticleNumber, String)> {
    static UNDOTTED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(Статья\s*\d+(?:-\d+|[⁰¹²³⁴⁵⁶⁷⁸⁹]+)?)\s+(\p{Lu}\p{Ll}.*)$").unwrap()
    });
    let caps = UNDOTTED.captures(text)?;
    article_heading(&format!("{}. {}", &caps[1], &caps[2])).filter(|(n, _)| n.follows(previous))
}

pub fn heading_level(block: &Block, among_headings: bool) -> Option<Level> {
    // Обычно заголовки по центру, но «Глава 24. ...» бывает и просто жирной.
    static NUMBERED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(глава|раздел|подраздел)\s+([\dIVXLC]+(-\d+|[⁰¹²³⁴⁵⁶⁷⁸⁹]+)?|перв|втор|трет|четверт|пят)\p{L}*(\.|\s|$)").unwrap()
    });
    if matches!(block.text(), "ОБЩАЯ ЧАСТЬ" | "ОСОБЕННАЯ ЧАСТЬ") {
        return Some(Level::Part);
    }
    if !block.centered
        && !((block.bold || among_headings) && NUMBERED.is_match(block.text()))
        && !is_bare_chapter(block.text())
    {
        return None;
    }
    let upper = block.text().to_uppercase();
    match upper.split([' ', '.']).next().unwrap_or_default() {
        "ЧАСТЬ" => Some(Level::Part),
        "РАЗДЕЛ" => Some(Level::Section),
        "ПОДРАЗДЕЛ" => Some(Level::Subsection),
        "ГЛАВА" => Some(Level::Chapter),
        "ПАРАГРАФ" | "§" => Some(Level::Paragraph),
        // «ОБЩАЯ ЧАСТЬ», «ОСОБЕННАЯ ЧАСТЬ»
        _ if upper.ends_with(" ЧАСТЬ") && upper.split(' ').count() == 2 => Some(Level::Part),
        _ => None,
    }
}

/// «Глава 10-1» без названия: оно в следующем абзаце.
pub fn is_bare_chapter(text: &str) -> bool {
    static BARE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?i:глава)\s+\d+(-\d+|[⁰¹²³⁴⁵⁶⁷⁸⁹]+)?\.?$").unwrap());
    BARE.is_match(text)
}

/// «(Глава утратила силу в соответствии с Законом ...)»
pub fn is_chapter_repeal(text: &str) -> bool {
    static REPEAL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^\(?(глава|раздел|параграф)?\s*(утратил|исключен)").unwrap()
    });
    REPEAL.is_match(text)
}

pub fn is_appendix_title(text: &str) -> bool {
    static TITLE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?i:приложение)(\s*№?\s*\d+)?$").unwrap());
    TITLE.is_match(text)
}

pub fn is_signature_start(block: &Block) -> bool {
    static PUBLISHED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^\(?(опубликован|газета)").unwrap());
    static ADOPTED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^Принят\s+(Законодательн|Жогорку)").unwrap());
    matches!(
        block.text(),
        "Президент" | "Президент Кыргызской Республики"
    ) || ADOPTED.is_match(block.text())
        || (block.italic && PUBLISHED.is_match(block.text()))
}

/// «Глава 12 Трудовой распорядок Статья 144. Уставы» или «РАЗДЕЛ II ПРЕСТУПЛЕНИЕ Глава 3 ...»
/// одним заголовком.
pub fn split_glued_headings(blocks: Vec<Block>) -> Vec<Block> {
    static GLUED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(Глава\s+\d.*?)\s+(Статья\s+\d+\S*\.\s.*)$").unwrap());
    static SECTION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(РАЗДЕЛ\s+[IVXLC]+\s.*?)\s+(Глава\s+\d.*)$").unwrap());
    let blocks = split_blocks(blocks, &SECTION, |block| block.bold);
    split_blocks(blocks, &GLUED, |block| block.bold)
}

/// В старых редакциях перед текстом стоит оглавление, иногда вместе со статьями. Его первый
/// раздел встречается до первой статьи дважды; такое оглавление не нужно, README строит своё.
pub fn drop_source_toc(blocks: &mut Vec<Block>) {
    static SECTION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^(?:общая часть )?раздел ([ivxlc]+)(?:\W|$)").unwrap());
    let first_article = first_article(blocks);
    let sections: Vec<(usize, String)> = (0..first_article)
        .filter_map(|i| {
            let caps = SECTION.captures(blocks[i].text())?;
            Some((i, caps[1].to_lowercase()))
        })
        .collect();
    let Some((toc, number)) = sections.first() else {
        return;
    };
    let parts: Vec<usize> = (0..first_article)
        .filter(|&i| blocks[i].text() == "ОБЩАЯ ЧАСТЬ")
        .collect();
    if let [toc, body] = parts[..]
        && sections.iter().all(|(i, _)| (toc..body).contains(i))
    {
        blocks.drain(toc..body);
        return;
    }
    let same: Vec<usize> = sections
        .iter()
        .filter(|(_, n)| n == number)
        .map(|(i, _)| *i)
        .collect();
    if let [_, mut body] = same[..] {
        // В оглавлении «ОБЩАЯ ЧАСТЬ РАЗДЕЛ I» одним абзацем, в тексте — двумя.
        if blocks[body - 1].text() == "ОБЩАЯ ЧАСТЬ" && blocks[*toc].text().starts_with("ОБЩАЯ")
        {
            body -= 1;
        }
        blocks.drain(*toc..body);
    }
}

/// Где начинается первая статья текста, а не оглавления: там заголовки статей идут подряд.
fn first_article(blocks: &[Block]) -> usize {
    let articles: Vec<(usize, ArticleNumber)> = blocks
        .iter()
        .enumerate()
        .filter_map(|(i, b)| Some((i, article_heading(b.text())?.0)))
        .collect();
    let Some((first, number)) = articles.first() else {
        return blocks.len();
    };
    let repeat = articles.iter().skip(1).position(|(_, n)| n == number);
    match repeat.map(|i| i + 1) {
        Some(i) if i > 1 && i * 3 > articles[i].0 - first => articles[i].0,
        _ => *first,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_article_numbers() {
        let number = |text| article_heading(text).map(|(n, _)| n.file_name());
        assert_eq!(number("Статья 5. А").as_deref(), Some("statya-005.md"));
        assert_eq!(number("Статья 71-1. А").as_deref(), Some("statya-071-1.md"));
        assert_eq!(number("Статья 240¹. А").as_deref(), Some("statya-240-1.md"));
        assert_eq!(number("Статья 291.А").as_deref(), Some("statya-291.md"));
        assert_eq!(number("Статья 5 настоящего Кодекса"), None);
        assert_eq!(number("Статья 12").as_deref(), Some("statya-012.md"));
    }
}
