//! HTML из Word -> плоский список абзацев и таблиц. Остаётся только текст: оформление и ссылки
//! Минюст меняет между редакциями без всякого закона, и в `git blame` они давали бы ложные
//! строки. Исходный HTML лежит в базе, так что вернуть их можно.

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
}

pub fn parse(html: &str) -> Parsed {
    // Без doctype парсер работает в quirks mode, где <table> не закрывает <p>,
    // а Word закрывающие </p> не пишет.
    let html = Html::parse_document(&format!("<!DOCTYPE html>{html}"));
    let mut builder = Builder::default();
    builder.walk(html.root_element(), Style::default());
    builder.flush();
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
                name @ ("p" | "div" | "li" | "td" | "th" | "tr" | "h1" | "h2" | "h3" | "h4"
                | "h5" | "h6") => {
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
