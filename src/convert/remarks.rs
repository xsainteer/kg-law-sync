//! Служебные пометки сайта: «(В редакции Закона ...)», баннеры «Внимание!», справки редактора.

use std::sync::LazyLock;

use regex::Regex;

use super::html::{Block, Content, split_blocks};

/// Баннеры и длинные пометки бывают разбиты на несколько абзацев; склеивает их обратно.
pub fn merge_broken_remarks(blocks: Vec<Block>) -> Vec<Block> {
    static OPEN_NOTE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^\([^)]*в редакции закон[^)]*$").unwrap());

    let mut out: Vec<Block> = Vec::with_capacity(blocks.len());
    for block in blocks {
        if let Some(prev) = out.last_mut()
            && let Content::Text(prev_text) = &mut prev.content
            && let Content::Text(text) = &block.content
            && ((block.italic && is_open_notice(prev_text, text))
                || is_open_repeal(prev_text, text)
                || (OPEN_NOTE.is_match(prev_text) && !starts_heading(text)))
        {
            prev_text.push(' ');
            prev_text.push_str(text);
            continue;
        }
        out.push(block);
    }
    out
}

/// «(В редакции Закона ...) См. комментарий к статье 196» одним абзацем.
pub fn split_note_and_comment(blocks: Vec<Block>) -> Vec<Block> {
    static GLUED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(\(В редакции Закон[^)]*\))\s*(См\. комментарий.*)$").unwrap()
    });
    split_blocks(blocks, &GLUED, |_| true)
}

/// Отрезает пометку «(В редакции Закона ...)», стоящую в конце абзаца после текста нормы.
pub fn cut_trailing_note(block: &mut Block) -> Option<String> {
    static TRAILING: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\s*((?i:\(в редакции закон)[^)]*\)\s*\.?|\(?\s*В редакции Закон[^()]*\d{4}[^()]*\)?)$").unwrap()
    });
    let Content::Text(text) = &mut block.content else {
        return None;
    };
    let caps = TRAILING.captures(text)?;
    let note = caps[1].to_string();
    let start = caps.get(0)?.start();
    if start == 0 {
        return None;
    }
    text.truncate(start);
    Some(note)
}

pub enum Remark {
    /// «(В редакции Закона КР от ... № ...)»: служебная пометка, в тексте не нужна.
    Amendment,
    /// «(Утратила силу в соответствии с Законом ...)»: всё, что осталось от нормы.
    Repeal,
}

pub fn remark_kind(text: &str) -> Option<Remark> {
    static REPEAL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\(([^()]*\s)?(утрати|исключен).*(закон|декрет)").unwrap()
    });
    static AMENDMENT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?ix)^\(.*(в\ редакции|введен[аоы]?|дополнен[аоы]?|в\ новой\ редакции)\s.*
                (закон|декрет|решени\S*\ конституционного).*\)[.,]?$
            |^\(в\ редакции\ закон[^)]*$
            # Скобку забыли: «В редакции Закона КР от ... №168)».
            |^\(?\s*в\ редакции\ закон[^()]*\d{4}[^()]*\)?$
            # Закон дописали после скобки: «(В редакции Закона ... №73) 1 февраля 2006 года №32».
            |^\(в\ редакции\ закон[^)]*\)[\s,]*(от\s*)?(\d{1,2}\s[а-я]+\s\d{4}[^()]*)?$",
        )
        .unwrap()
    });
    if REPEAL.is_match(text) || is_kyrgyz_only_change(text) {
        Some(Remark::Repeal)
    } else if AMENDMENT.is_match(text) {
        Some(Remark::Amendment)
    } else {
        None
    }
}

pub fn is_notice(text: &str) -> bool {
    text.starts_with("Внимание!") || text.starts_with("ВНИМАНИЕ!")
}

/// Баннер над названием акта без слова «Внимание!». «УТРАТИЛО СИЛУ» — опечатка Минюста
/// у закона 4-534.
pub fn is_bare_notice(text: &str) -> bool {
    static NOTICE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)^(изменения, внесенные закон.* вступают в силу|утратил[аио]? силу|утрачивает силу)",
        )
        .unwrap()
    });
    NOTICE.is_match(text)
}

/// «Внимание!» отдельным абзацем или перечисление: «...с 1 января 2026 года;» «изменения, ...».
fn is_open_notice(notice: &str, next: &str) -> bool {
    notice == "Внимание!"
        || ((notice.starts_with("Внимание!") || notice.starts_with("Изменения, внесенные"))
            && next.starts_with(char::is_lowercase))
}

/// «УТРАТИЛ СИЛУ» и «в соответствии с Законом ...» двумя абзацами.
fn is_open_repeal(notice: &str, next: &str) -> bool {
    matches!(notice, "УТРАТИЛ СИЛУ" | "УТРАЧИВАЕТ СИЛУ") && next.starts_with(char::is_lowercase)
}

pub fn is_reference(text: &str) -> bool {
    text.starts_with("См.")
        || text.starts_with("Решение Конституционной палаты")
        || text.starts_with("решение Конституционной палаты")
}

/// «О судебной практике по делам о ... см. также Постановление Пленума Верховного суда КР ...».
pub fn is_court_practice(text: &str) -> bool {
    static PRACTICE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"^Об?\s.*\s[Сс]м\. (также )?([Пп]остановление|Положение)|^См\. (комментарий к|также )|^См\.:$",
        )
        .unwrap()
    });
    PRACTICE.is_match(text)
}

/// «Законом КР от ... внесены изменения в статью 7, изложенную на государственном языке».
/// Остаётся в тексте: объясняет, почему русский текст не изменился.
pub fn is_kyrgyz_only_change(text: &str) -> bool {
    text.starts_with("Законом КР") && text.contains("внесены изменения")
}

/// Хвост пометки в шапке, где скобку закрыли раньше времени: «15 декабря 2004 года № 191, от
/// 5 августа 2005 года №122,».
pub fn is_law_list(text: &str) -> bool {
    static LIST: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\d{1,2} [а-я]+ \d{4}( года)?\s*(№|N)\s*\d").unwrap());
    LIST.is_match(text)
}

pub fn is_repealed_title(title: &str) -> bool {
    static REPEALED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^(исключен|утратил).*закон").unwrap());
    REPEALED.is_match(title)
}

/// Скобку в конце пометки иногда забывают, и дальше сразу идёт заголовок.
fn starts_heading(text: &str) -> bool {
    static HEADING: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^(статья|глава|раздел)\s+[\dIVXLC]").unwrap());
    HEADING.is_match(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tells_amendment_notes_from_repeals() {
        let kind = |text| match remark_kind(text) {
            Some(Remark::Amendment) => "amendment",
            Some(Remark::Repeal) => "repeal",
            None => "text",
        };
        assert_eq!(
            kind("(В редакции Закона КР от 1 мая 2025 года № 1)"),
            "amendment"
        );
        assert_eq!(
            kind("(Введен в действие Законом КР от 1 мая 2025 года № 1)"),
            "amendment"
        );
        assert_eq!(
            kind("4. (Утратила силу в соответствии с Законом КР от 1 мая 2025 года № 1)"),
            "repeal"
        );
        assert_eq!(kind("(введен в заблуждение)"), "text");
    }
}
