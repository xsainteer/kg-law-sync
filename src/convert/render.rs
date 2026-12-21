//! Разобранный акт -> Markdown-файлы.

use std::collections::BTreeMap;

use super::act::{Act, Article, TocItem, appendix_file};
use super::html::Block;
use super::{Converted, README, markdown};
use crate::law::find_date;

pub fn render(act: Act) -> Converted {
    let mut warnings = act.warnings;
    let mut files = BTreeMap::new();

    for article in &act.articles {
        let name = article.number.file_name();
        let text = page(&article_title(article), &article.body);
        if text.contains("В редакции Закон") {
            warnings.push(format!("{name}: пометка о редакции осталась в тексте"));
        }
        // Сайт иногда оставляет рядом старый и новый текст статьи; выбирать между ними нельзя.
        let Some(first) = files.get_mut(&name) else {
            files.insert(name, text);
            continue;
        };
        let title_only = |text: &str| text.trim_end().lines().count() == 1;
        if *first == text || title_only(&text) {
            continue;
        }
        if title_only(first) {
            *first = text;
            continue;
        }
        warnings.push(format!(
            "{name}: статья стоит в тексте дважды, оставлены обе"
        ));
        first.push('\n');
        first.push_str(&text);
    }
    for (i, appendix) in act.appendices.iter().enumerate() {
        let title = markdown::escape(&appendix.title);
        files.insert(appendix_file(i + 1), page(&title, &appendix.body));
    }

    // README: секции, разделённые пустой строкой.
    let mut sections = Vec::new();
    // Раньше названия бывают дата и строка «КОДЕКС КЫРГЫЗСКОЙ РЕСПУБЛИКИ», у Конституций —
    // «Принята референдумом ...».
    let mut preamble = act.preamble;
    let is_title = |(i, b): &(usize, &Block)| {
        b.text().contains(" КОДЕКС")
            || (*i < 3 && b.text().to_uppercase().starts_with("КОНСТИТУЦИЯ"))
    };
    if let Some((title, _)) = preamble.iter().enumerate().find(is_title) {
        preamble[..=title].rotate_right(1);
    }
    if let Some((title, intro)) = preamble.split_first() {
        sections.push(format!("# {}", markdown::escape(title.text())));
        sections.push(markdown::blocks(intro));
    }
    sections.extend(render_toc(&act.toc, &act.articles));
    sections.push(markdown::blocks(&act.signature));
    if !act.appendices.is_empty() {
        sections.push("## Приложения".to_string());
        let links = act.appendices.iter().enumerate().map(|(i, a)| {
            let title = markdown::escape(&a.title);
            format!("- [{title}]({})", appendix_file(i + 1))
        });
        sections.push(links.collect::<Vec<_>>().join("\n"));
    }
    sections.retain(|s| !s.is_empty());
    files.insert(README.to_string(), sections.join("\n\n") + "\n");

    let adopted = act
        .signature
        .iter()
        .skip_while(|b| !b.text().starts_with("Принят"))
        .find_map(|b| find_date(b.text()));
    Converted {
        files,
        adopted,
        notes: act.notes,
        notices: act.notices,
        references: act.references,
        warnings,
    }
}

fn render_toc(toc: &[TocItem], articles: &[Article]) -> Vec<String> {
    let mut sections: Vec<String> = Vec::new();
    let mut in_list = false;
    for item in toc {
        let (section, is_article) = match item {
            TocItem::Heading(level, title) => {
                // Часть — `##`, раздел — `###` и так далее.
                let marks = "#".repeat(*level as usize + 2);
                (format!("{marks} {}", markdown::escape(title)), false)
            }
            TocItem::Text(block) => (markdown::blocks(std::slice::from_ref(block)), false),
            TocItem::Article(index) => {
                let article = &articles[*index];
                let file = article.number.file_name();
                (format!("- [{}]({file})", article_title(article)), true)
            }
        };
        match sections.last_mut() {
            Some(list) if in_list && is_article => {
                list.push('\n');
                list.push_str(&section);
            }
            _ => sections.push(section),
        }
        in_list = is_article;
    }
    sections
}

fn page(title: &str, body: &[Block]) -> String {
    if body.is_empty() {
        return format!("# {title}\n");
    }
    format!("# {title}\n\n{}\n", markdown::blocks(body))
}

/// Номер всегда верхним индексом, хотя на сайте `71-1` и `71¹` чередуются.
fn article_title(article: &Article) -> String {
    let title = match article.title.as_str() {
        "" => format!("Статья {}", article.number),
        title => format!("Статья {}. {title}", article.number),
    };
    markdown::escape(title.trim_end())
}
