//! Абзацы, «кто изменил абзац» и подсветка изменений. Абзац в файлах репозитория — одна
//! строка, поэтому сравнение идёт по строкам, а внутри изменённой строки — по словам.

use similar::{Algorithm, ChangeTag, DiffOp, TextDiff, capture_diff_slices};

use super::pages::escape;

/// Шапка `pending` в начале файла и сам текст.
pub fn split_front(text: &str) -> (Option<&str>, &str) {
    if let Some(rest) = text.strip_prefix("---\n")
        && let Some((front, body)) = rest.split_once("\n---\n")
    {
        return (Some(front), body);
    }
    (None, text)
}

/// Непустые строки текста без шапки.
pub fn paragraphs(text: &str) -> Vec<String> {
    let (_, body) = split_front(text);
    body.lines()
        .map(str::trim_end)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

/// Для каждого абзаца последней версии — номер версии, в которой он получил нынешний вид.
pub fn blame(versions: &[Vec<String>]) -> Vec<usize> {
    let Some(first) = versions.first() else {
        return Vec::new();
    };
    let mut owners = vec![0; first.len()];
    for (v, pair) in versions.windows(2).enumerate() {
        let (old, new) = (&pair[0], &pair[1]);
        let mut next = vec![v + 1; new.len()];
        for op in capture_diff_slices(Algorithm::Myers, old, new) {
            if let DiffOp::Equal {
                old_index,
                new_index,
                len,
            } = op
            {
                next[new_index..new_index + len]
                    .copy_from_slice(&owners[old_index..old_index + len]);
            }
        }
        owners = next;
    }
    owners
}

/// Изменения между версиями: только изменённые абзацы, внутри — удалённые и добавленные слова.
pub fn changes_html(old: &[String], new: &[String]) -> String {
    let mut out = String::new();
    let mut gap = false;
    for op in capture_diff_slices(Algorithm::Myers, old, new) {
        match op {
            DiffOp::Equal { len, .. } => gap |= len > 0,
            DiffOp::Delete {
                old_index, old_len, ..
            } => {
                skipped(&mut out, &mut gap);
                for line in &old[old_index..old_index + old_len] {
                    out.push_str(&format!("<p class=\"del\">{}</p>\n", escape(&plain(line))));
                }
            }
            DiffOp::Insert {
                new_index, new_len, ..
            } => {
                skipped(&mut out, &mut gap);
                for line in &new[new_index..new_index + new_len] {
                    out.push_str(&format!("<p class=\"ins\">{}</p>\n", escape(&plain(line))));
                }
            }
            DiffOp::Replace {
                old_index,
                old_len,
                new_index,
                new_len,
            } => {
                skipped(&mut out, &mut gap);
                let olds = &old[old_index..old_index + old_len];
                let news = &new[new_index..new_index + new_len];
                out.push_str(&replaced(olds, news));
            }
        }
    }
    if out.is_empty() {
        out.push_str("<p class=\"note\">Текст не изменился.</p>\n");
    }
    out
}

fn skipped(out: &mut String, gap: &mut bool) {
    if *gap && !out.is_empty() {
        out.push_str("<p class=\"gap\">…</p>\n");
    }
    *gap = false;
}

/// Абзацы, заменённые другими. Слова выделяются только в похожих парах: если закон вставил
/// абзац в середину, попарное сравнение сопоставило бы непохожие абзацы.
fn replaced(olds: &[String], news: &[String]) -> String {
    let mut out = String::new();
    let (mut i, mut j) = (0, 0);
    while i < olds.len() || j < news.len() {
        match (olds.get(i), news.get(j)) {
            (Some(a), Some(b)) if similar(a, b) => {
                out.push_str(&words(a, b));
                i += 1;
                j += 1;
            }
            (Some(a), _) if olds.len() - i >= news.len() - j => {
                out.push_str(&format!("<p class=\"del\">{}</p>\n", escape(&plain(a))));
                i += 1;
            }
            (_, Some(b)) => {
                out.push_str(&format!("<p class=\"ins\">{}</p>\n", escape(&plain(b))));
                j += 1;
            }
            (Some(a), None) => {
                out.push_str(&format!("<p class=\"del\">{}</p>\n", escape(&plain(a))));
                i += 1;
            }
            (None, None) => break,
        }
    }
    out
}

fn similar(a: &str, b: &str) -> bool {
    TextDiff::from_words(a, b).ratio() >= 0.5
}

/// Один абзац с выделенными словами: подряд идущие удаления и вставки собраны вместе, иначе
/// «200» и «500» слипаются в «200500».
fn words(old: &str, new: &str) -> String {
    let (old, new) = (plain(old), plain(new));
    let diff = TextDiff::from_words(old.as_str(), new.as_str());
    let mut out = String::from("<p class=\"mod\">");
    let (mut deleted, mut inserted) = (String::new(), String::new());
    let flush = |out: &mut String, deleted: &mut String, inserted: &mut String| {
        for (tag, text) in [("del", &mut *deleted), ("ins", &mut *inserted)] {
            let trimmed = text.trim_end();
            if !trimmed.is_empty() {
                out.push_str(&format!("<{tag}>{}</{tag}>", escape(trimmed)));
                out.push_str(&text[trimmed.len()..]);
            }
            text.clear();
        }
    };
    for change in diff.iter_all_changes() {
        let value = change.value();
        match change.tag() {
            ChangeTag::Equal
                if value.trim().is_empty() && !(deleted.is_empty() && inserted.is_empty()) =>
            {
                // Пробел между изменёнными словами — часть изменения.
                deleted.push_str(value);
                inserted.push_str(value);
            }
            ChangeTag::Equal => {
                flush(&mut out, &mut deleted, &mut inserted);
                out.push_str(&escape(value));
            }
            ChangeTag::Delete => deleted.push_str(value),
            ChangeTag::Insert => inserted.push_str(value),
        }
    }
    flush(&mut out, &mut deleted, &mut inserted);
    out.push_str("</p>\n");
    out
}

/// Строка Markdown как простой текст: без `#` заголовка и экранирования `1\.`.
pub fn plain(line: &str) -> String {
    let line = line.trim_start_matches('#').trim_start();
    let line = line.strip_prefix("- ").unwrap_or(line);
    line.replace('\\', "")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(text: &str) -> Vec<String> {
        text.split('|').map(str::to_string).collect()
    }

    #[test]
    fn blames_each_paragraph() {
        let versions = [
            lines("# А|один|два"),
            lines("# А|один|три"),
            lines("# А|ноль|один|три"),
        ];
        assert_eq!(blame(&versions), [0, 2, 0, 1]);
    }

    #[test]
    fn marks_changed_words() {
        let html = changes_html(
            &lines("# А|штраф 10|без изменений|старый"),
            &lines("# А|штраф 20|без изменений"),
        );
        assert!(html.contains("штраф <del>10</del><ins>20</ins>"), "{html}");
        assert!(html.contains("<p class=\"gap\">…</p>"), "{html}");
        assert!(html.contains("<p class=\"del\">старый</p>"), "{html}");
        let html = words(
            "штраф от 200 до 500 показателей",
            "штраф от 500 до 1000 показателей",
        );
        assert!(
            html.contains(
                "от <del>200</del> <ins>500</ins> до <del>500</del> <ins>1000</ins> показателей"
            ),
            "{html}"
        );
    }

    #[test]
    fn strips_pending_header() {
        let text = "---\npending:\n  - law: X\n---\n\n# Статья 1\n\nТекст.\n";
        assert_eq!(paragraphs(text), ["# Статья 1", "Текст."]);
    }
}
