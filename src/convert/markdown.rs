//! Абзацы -> Markdown.

use super::html::{Block, Content, Row};

pub fn blocks(blocks: &[Block]) -> String {
    blocks
        .iter()
        .map(|b| match &b.content {
            Content::Text(text) => escape_line_start(&escape(text)),
            Content::Table(rows) => table(rows),
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn table(rows: &[Row]) -> String {
    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut lines: Vec<String> = rows
        .iter()
        .map(|row| {
            let cells = (0..width).map(|i| {
                let paragraphs = row.get(i).map(Vec::as_slice).unwrap_or_default();
                let parts: Vec<String> = paragraphs.iter().map(|p| escape(p)).collect();
                parts.join("<br>").replace('|', "\\|")
            });
            format!("| {} |", cells.collect::<Vec<_>>().join(" | "))
        })
        .collect();
    if !lines.is_empty() {
        lines.insert(1, format!("|{}", " --- |".repeat(width)));
    }
    lines.join("\n")
}

pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if matches!(c, '\\' | '`' | '*' | '_' | '[' | ']' | '<') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// «1. ...» и «2) ...» Markdown считает списком и перенумеровывает: после утратившей силу
/// части 3 часть 4 показалась бы третьей. Экранируем, чтобы номера остались как в законе.
fn escape_line_start(line: &str) -> String {
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    let (number, rest) = line.split_at(digits);
    if digits > 0 {
        let is_item = rest
            .strip_prefix(['.', ')'])
            .is_some_and(|after| after.is_empty() || after.starts_with(' '));
        if is_item {
            return format!("{number}\\{rest}");
        }
    } else if line.starts_with(['-', '+', '#', '>', '=']) {
        return format!("\\{line}");
    }
    line.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_law_numbering() {
        for (line, want) in [
            ("1. Часть", "1\\. Часть"),
            ("2) пункт", "2\\) пункт"),
            ("1¹. Часть", "1¹. Часть"),
            ("4.1. Часть", "4.1. Часть"),
            ("2025 года", "2025 года"),
            ("# решётка", "\\# решётка"),
        ] {
            assert_eq!(escape_line_start(line), want);
        }
    }

    #[test]
    fn renders_table() {
        let cell = |text: &str| vec![text.to_string()];
        let rows = [
            vec![cell("Код"), cell("А|Б")],
            vec![vec!["1".into(), "2".into()]],
        ];
        assert_eq!(
            table(&rows),
            "| Код | А\\|Б |\n| --- | --- |\n| 1<br>2 |  |"
        );
    }
}
