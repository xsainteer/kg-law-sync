//! HTML из Word -> плоский список абзацев и таблиц. Остаётся только текст: оформление и ссылки
//! Минюст меняет между редакциями без всякого закона, и в `git blame` они давали бы ложные
//! строки. Исходный HTML лежит в базе, так что вернуть их можно.

use std::collections::HashSet;
use std::sync::LazyLock;

use regex::Regex;
use scraper::{ElementRef, Html, Node};

/// Строка таблицы: ячейки, каждая — список абзацев.
pub type Row = Vec<Vec<String>>;

#[derive(Debug, Clone)]
pub enum Content {
    Text(String),
    Table(Vec<Row>),
}

#[derive(Debug, Clone)]
pub struct Block {
    pub content: Content,
    pub centered: bool,
    /// Жирность и курсив первого символа: по ним узнаём заголовки и пометки.
    pub bold: bool,
    pub italic: bool,
}

impl Block {
    /// Текст абзаца; для таблицы — пустая строка.
    pub fn text(&self) -> &str {
        match &self.content {
            Content::Text(text) => text,
            Content::Table(_) => "",
        }
    }
}

pub struct Parsed {
    pub blocks: Vec<Block>,
    pub images: usize,
}

#[derive(Clone, Copy, Default)]
struct Style {
    bold: bool,
    italic: bool,
    centered: bool,
    script: Option<Script>,
}

#[derive(Clone, Copy)]
enum Script {
    Sup,
    Sub,
}

#[derive(Default)]
struct Builder {
    blocks: Vec<Block>,
    text: String,
    /// centered, bold, italic первого символа текущего абзаца.
    first: Option<(bool, bool, bool)>,
    images: usize,
    /// Каждый `<p>` — одна строка фиксированной ширины.
    line_paragraphs: bool,
}

/// Дефис в конце строки фиксированной ширины, пока неизвестно, перенос это или часть слова.
const LINE_HYPHEN: char = '\u{ad}';

pub fn parse(html: &str) -> Parsed {
    // Без doctype парсер работает в quirks mode, где <table> не закрывает <p>,
    // а Word закрывающие </p> не пишет.
    let html = Html::parse_document(&format!("<!DOCTYPE html>{html}"));
    let mut builder = Builder {
        line_paragraphs: has_line_paragraphs(&html),
        ..Builder::default()
    };
    builder.walk(html.root_element(), Style::default());
    builder.flush();
    resolve_line_hyphens(&mut builder.blocks);
    Parsed {
        blocks: builder.blocks,
        images: builder.images,
    }
}

impl Builder {
    fn walk(&mut self, parent: ElementRef, style: Style) {
        for child in parent.children() {
            if let Node::Text(text) = child.value() {
                self.push(text, style);
                continue;
            }
            let Some(el) = ElementRef::wrap(child) else {
                continue;
            };
            let mut style = style;
            match el.value().name() {
                "head" | "style" | "script" => {}
                "img" => self.images += 1,
                "br" => self.push(" ", style),
                "b" | "strong" => {
                    style.bold = true;
                    self.walk(el, style);
                }
                "i" | "em" => {
                    style.italic = true;
                    self.walk(el, style);
                }
                "sup" => {
                    style.script = Some(Script::Sup);
                    self.walk(el, style);
                }
                "sub" => {
                    style.script = Some(Script::Sub);
                    self.walk(el, style);
                }
                "table" => {
                    self.flush();
                    self.table(el, style);
                }
                // Тексты до 2009 года набраны строками фиксированной ширины, каждая в своём
                // <pre>. Если у <pre> есть оформление, это обычный абзац.
                name @ ("pre" | "p")
                    if (name == "pre" && el.value().attrs().next().is_none())
                        || (name == "p" && self.line_paragraphs) =>
                {
                    let mut lines = String::new();
                    raw_text(el, &mut lines);
                    for line in lines.lines().flat_map(split_heading) {
                        self.fixed_width_line(line, style);
                    }
                }
                name @ ("p" | "pre" | "div" | "li" | "td" | "th" | "tr" | "h1" | "h2" | "h3"
                | "h4" | "h5" | "h6") => {
                    self.flush();
                    style.bold |= name.starts_with('h');
                    style.centered |= is_centered(el);
                    self.walk(el, style);
                    self.flush();
                }
                _ => self.walk(el, style),
            }
        }
    }

    /// Собирает абзац из строк фиксированной ширины. Абзац начинается с отступа в два пробела,
    /// заголовок — с большого отступа, и его следующие строки сдвинуты ещё дальше.
    fn fixed_width_line(&mut self, line: &str, style: Style) {
        const TITLE_INDENT: usize = 7;
        static HEADING: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(?i)^(статья|глава|раздел)\s+[\dIVXLC]").unwrap());

        let text = line.trim();
        if text.is_empty() {
            self.flush();
            return;
        }
        let indent = line.chars().take_while(|c| c.is_whitespace()).count();
        let continues = !self.text.is_empty()
            && (indent == 0 || indent >= TITLE_INDENT)
            && !(indent > 0 && HEADING.is_match(text))
            && !text.starts_with("(В редакции Закон")
            && !(self.text.starts_with("(В редакции Закон") && self.text.ends_with(')'));
        if !continues {
            self.flush();
            // Пустая строка бывает и посреди предложения.
            let torn = indent == 0 && text.starts_with(char::is_lowercase);
            if torn
                && !text.starts_with("от ")
                && let Some(Block {
                    content: Content::Text(prev),
                    ..
                }) = self.blocks.last_mut()
            {
                prev.push(' ');
                prev.push_str(&normalize_dashes(text));
                return;
            }
        }
        // «гражданско-» + «правовой»
        if self.text.ends_with('-') && !self.text.ends_with(" -") {
            self.text.pop();
            self.text.push(LINE_HYPHEN);
        } else {
            self.push(" ", style);
        }
        let centered = style.centered || indent >= TITLE_INDENT;
        self.push(text, Style { centered, ..style });
    }

    /// Word верстает таблицами и подписи («Президент ... С.Н. Жапаров»), и настоящие данные.
    /// Подписи и однострочные таблицы разворачиваем в абзацы.
    fn table(&mut self, table: ElementRef, style: Style) {
        let mut inner = Builder::default();
        inner.walk(table, style);
        inner.flush();
        self.images += inner.images;

        let rows = table_rows(table, style);
        let is_signature = inner
            .blocks
            .iter()
            .any(|b| b.text().starts_with("Президент") || b.text().starts_with("Принят"));
        let is_data = rows.len() > 1 && rows.iter().any(|row| row.len() > 1) && !is_signature;
        if is_data {
            self.blocks.push(Block {
                content: Content::Table(rows),
                centered: false,
                bold: false,
                italic: false,
            });
        } else {
            self.blocks.append(&mut inner.blocks);
        }
    }

    /// Добавляет текст, схлопывая пробелы (в том числе неразрывные) и на стыках кусков.
    fn push(&mut self, text: &str, style: Style) {
        for c in text.chars() {
            match c {
                '\u{ad}' | '\u{200b}' | '\u{feff}' => {}
                c if c.is_whitespace() => {
                    if !self.text.is_empty() && !self.text.ends_with(' ') {
                        self.text.push(' ');
                    }
                }
                c => {
                    self.first
                        .get_or_insert((style.centered, style.bold, style.italic));
                    self.text.push(match style.script {
                        Some(Script::Sup) => superscript(c),
                        Some(Script::Sub) => subscript(c),
                        None => c,
                    });
                }
            }
        }
    }

    fn flush(&mut self) {
        let text = normalize_dashes(std::mem::take(&mut self.text).trim_end());
        let first = self.first.take();
        if let Some((centered, bold, italic)) = first {
            self.blocks.push(Block {
                content: Content::Text(text),
                centered,
                bold,
                italic,
            });
        }
    }
}

/// «долж-» + «ности» — перенос, «гражданско-» + «правовой» — нет. Решаем по тому, как слово
/// написано в остальном тексте; если его больше нигде нет, дефис остаётся.
fn resolve_line_hyphens(blocks: &mut [Block]) {
    let is_word = |c: char| c.is_alphanumeric() || c == '-' || c == LINE_HYPHEN;
    if !blocks.iter().any(|b| b.text().contains(LINE_HYPHEN)) {
        return;
    }
    let known: HashSet<String> = blocks
        .iter()
        .flat_map(|b| b.text().split(|c| !is_word(c)))
        .filter(|word| !word.contains(LINE_HYPHEN))
        .map(str::to_lowercase)
        .collect();
    for block in blocks {
        let Content::Text(text) = &mut block.content else {
            continue;
        };
        while let Some(at) = text.find(LINE_HYPHEN) {
            let after = at + LINE_HYPHEN.len_utf8();
            let start = text[..at].rfind(|c| !is_word(c)).map_or(0, |i| {
                i + text[i..].chars().next().map_or(0, char::len_utf8)
            });
            let end = text[after..]
                .find(|c| !is_word(c))
                .map_or(text.len(), |i| after + i);
            let (left, right) = (&text[start..at], &text[after..end]);
            let is_wrap = !known.contains(&format!("{left}-{right}").to_lowercase())
                && known.contains(&format!("{left}{right}").to_lowercase());
            text.replace_range(at..after, if is_wrap { "" } else { "-" });
        }
    }
}

/// Часть текстов 2008–2012 годов — те же строки фиксированной ширины, но каждая в своём `<p>`.
/// Выдаёт их моноширинный шрифт почти у каждого абзаца.
fn has_line_paragraphs(html: &Html) -> bool {
    let (mut paragraphs, mut monospace) = (0, 0);
    for el in html.root_element().descendent_elements() {
        match el.value().name() {
            "p" => paragraphs += 1,
            "span" if el.attr("style").is_some_and(|s| s.contains("Courier New")) => monospace += 1,
            _ => {}
        }
    }
    // В текстах из <pre> бывают отдельные вставки такими же абзацами, их не трогаем.
    paragraphs > 1000 && monospace * 2 > paragraphs
}

/// «(В редакции Закона ...)          Глава 4» в одной строке.
fn split_heading(line: &str) -> Vec<&str> {
    static GLUED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\S(\s{7,})(?:Глава|РАЗДЕЛ|Раздел)\s+[\dIVXLC]+\s*$").unwrap()
    });
    match GLUED.captures(line).and_then(|caps| caps.get(1)) {
        Some(gap) => vec![&line[..gap.start()], &line[gap.start()..]],
        None => vec![line],
    }
}

/// Текст с исходными пробелами; `<br>` и вложенный абзац — перевод строки.
fn raw_text(el: ElementRef, out: &mut String) {
    for child in el.children() {
        if let Node::Text(text) = child.value() {
            out.push_str(text);
        } else if let Some(child) = ElementRef::wrap(child) {
            if matches!(child.value().name(), "br" | "pre" | "p") {
                out.push('\n');
            }
            raw_text(child, out);
        }
    }
}

/// Word ставит то дефис, то тире. Тире — то, что отделено пробелом хотя бы с одной стороны
/// или стоит с краю абзаца, остальное — дефис.
fn normalize_dashes(text: &str) -> String {
    let is_dash = |c: char| matches!(c, '-' | '\u{2010}'..='\u{2015}' | '\u{2212}');
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if !is_dash(c) {
            out.push(c);
            continue;
        }
        let spaced = out.is_empty()
            || out.ends_with(' ')
            || chars.peek().is_none_or(|next| next.is_whitespace());
        out.push(if spaced { '–' } else { '-' });
    }
    out
}

/// Строки таблицы; объединённые по горизонтали ячейки дополняются пустыми.
fn table_rows(table: ElementRef, style: Style) -> Vec<Row> {
    let mut rows = Vec::new();
    for tr in table.descendent_elements() {
        if tr.value().name() != "tr" {
            continue;
        }
        let mut row = Row::new();
        for td in tr.child_elements() {
            let mut cell = Builder::default();
            cell.walk(td, style);
            cell.flush();
            row.push(
                cell.blocks
                    .into_iter()
                    .filter_map(|b| match b.content {
                        Content::Text(text) => Some(text),
                        Content::Table(_) => None,
                    })
                    .collect(),
            );
            let span: usize = td.attr("colspan").and_then(|s| s.parse().ok()).unwrap_or(1);
            row.resize(row.len() + span.clamp(1, 50) - 1, Vec::new());
        }
        if row.iter().any(|cell| !cell.is_empty()) {
            rows.push(row);
        }
    }
    rows
}

fn is_centered(el: ElementRef) -> bool {
    el.attr("align") == Some("center")
        || el
            .attr("style")
            .is_some_and(|s| s.replace(' ', "").contains("text-align:center"))
}

const SUPERSCRIPTS: [char; 10] = ['⁰', '¹', '²', '³', '⁴', '⁵', '⁶', '⁷', '⁸', '⁹'];

fn superscript(c: char) -> char {
    c.to_digit(10).map_or(c, |d| SUPERSCRIPTS[d as usize])
}

pub fn superscript_number(n: u32) -> String {
    n.to_string().chars().map(superscript).collect()
}

/// `¹²` -> 12.
pub fn parse_superscript(text: &str) -> Option<u32> {
    text.chars().try_fold(0u32, |n, c| {
        let digit = SUPERSCRIPTS.iter().position(|s| *s == c)?;
        n.checked_mul(10)?.checked_add(digit as u32)
    })
}

fn subscript(c: char) -> char {
    c.to_digit(10)
        .and_then(|d| char::from_u32('₀' as u32 + d))
        .unwrap_or(c)
}

/// Делит абзац на две группы регулярного выражения.
pub fn split_blocks(blocks: Vec<Block>, glued: &Regex, when: fn(&Block) -> bool) -> Vec<Block> {
    let mut out = Vec::with_capacity(blocks.len());
    for block in blocks {
        match glued.captures(block.text()) {
            Some(caps) if when(&block) => {
                for part in [&caps[1], &caps[2]] {
                    out.push(Block {
                        content: Content::Text(part.to_string()),
                        ..block
                    });
                }
            }
            _ => out.push(block),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(html: &str) -> Vec<String> {
        parse(html)
            .blocks
            .iter()
            .map(|b| b.text().to_string())
            .collect()
    }

    #[test]
    fn reads_unclosed_word_paragraphs() {
        let html = "<body><p>Раз&nbsp;&nbsp; <b>два </b> <p>&nbsp;\
                    <p>21<sup><span>1</span></sup>. три<table><tr><td><p>четыре</table>";
        assert_eq!(texts(html), ["Раз два", "21¹. три", "четыре"]);
    }

    #[test]
    fn joins_fixed_width_lines_in_paragraphs() {
        let line =
            |text: &str| format!("<p><span style='font-family:\"Courier New\"'>{text}</span>");
        let mut html = line("&nbsp;&nbsp;&nbsp; Нака-") + &line("зание или") + &line("наказание");
        assert_eq!(texts(&html).len(), 3);
        // Построчным считается только документ, набранный так целиком.
        html.push_str(&line("&nbsp;&nbsp;&nbsp; Абзац").repeat(1000));
        assert_eq!(texts(&html)[0], "Наказание или наказание");
    }

    #[test]
    fn separates_note_from_chapter_and_nested_lines() {
        let html = "<pre>(В редакции Закона КР № 36)          Глава 4</pre>\
                    <pre>   Раз</pre><pre>   (В редакции <span>2007</span><pre>года № 91)</pre>\
                    <pre>   Два</pre>";
        assert_eq!(
            texts(html),
            [
                "(В редакции Закона КР № 36)",
                "Глава 4",
                "Раз",
                "(В редакции 2007 года № 91)",
                "Два"
            ]
        );
    }

    #[test]
    fn keeps_data_tables_and_unfolds_signatures() {
        let data = "<table><tr><td>Код<td>Ставка<tr><td colspan=2>Итого</table>";
        let Content::Table(rows) = &parse(data).blocks[0].content else {
            panic!("ожидалась таблица");
        };
        assert_eq!(rows.iter().map(Vec::len).collect::<Vec<_>>(), [2, 2]);

        let signature = "<table><tr><td>Президент<td>С.Н. Жапаров<tr><td>КР<td></table>";
        assert_eq!(texts(signature), ["Президент", "С.Н. Жапаров", "КР"]);
    }

    #[test]
    fn unwraps_fixed_width_lines() {
        let html = "<pre>          Глава 5. Органы социального партнерства.</pre>\
                    <pre>                 Коллективные переговоры</pre><pre>&nbsp;</pre>\
                    <pre>  Статья 35. Органы</pre><pre> </pre>\
                    <pre>  Для   обеспечения  гражданско-</pre><pre>правовой работы</pre>\
                    <pre>  образуются комис-</pre><pre>сии, комиссии:</pre><pre>&nbsp;</pre><pre>трёх сторон.</pre>\
                    <pre style=text-align:center>    Абзац</pre>";
        let parsed = parse(html);
        assert_eq!(
            texts(html),
            [
                "Глава 5. Органы социального партнерства. Коллективные переговоры",
                "Статья 35. Органы",
                "Для обеспечения гражданско-правовой работы",
                "образуются комиссии, комиссии: трёх сторон.",
                "Абзац",
            ]
        );
        let centered: Vec<bool> = parsed.blocks.iter().map(|b| b.centered).collect();
        assert_eq!(centered, [true, false, false, false, true]);
    }

    #[test]
    fn normalizes_dashes() {
        for (text, want) in [
            ("свобода - право", "свобода – право"),
            ("информационно–правовой", "информационно-правовой"),
            ("статьи 342–345", "статьи 342-345"),
            ("наказывается -", "наказывается –"),
            ("- пункт", "– пункт"),
        ] {
            assert_eq!(normalize_dashes(text), want);
        }
    }
}
