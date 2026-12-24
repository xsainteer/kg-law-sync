//! HTML-страницы сайта. Все ссылки относительные: сайт лежит в подпапке
//! `xsainteer.github.io/kyrgyzstan-laws/`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use chrono::NaiveDate;
use regex::Regex;

use super::diff::{blame, changes_html, paragraphs, plain, split_front};
use super::{Entry, Site, Version};

const STYLE: &str = include_str!("style.css");
const SEARCH: &str = include_str!("search.js");
/// Сколько изменённых файлов и байт подсветки показывать на странице закона: у кодекса,
/// изложенного заново, сотни статей, у закона о таможенном тарифе — таблицы на тысячи строк.
const MAX_DIFFS: usize = 150;
const MAX_DIFF_BYTES: usize = 1_000_000;
/// Сколько законов в ленте на главной.
const FEED: usize = 40;
const TOO_MANY: &str = "<p class=\"note\">Изменений слишком много для одной страницы: \
                        откройте статью, там история с подсветкой.</p>\n";

/// Путь в папке сайта -> содержимое.
pub fn all(site: &Site) -> Vec<(String, String)> {
    let titles = act_titles(site);
    let mut pages = vec![
        ("style.css".to_string(), STYLE.to_string()),
        ("search.js".to_string(), SEARCH.to_string()),
        // Иначе GitHub Pages прогоняет все файлы через Jekyll.
        (".nojekyll".to_string(), String::new()),
        ("index.html".to_string(), index(site, &titles)),
        ("search.json".to_string(), search_index(site, &titles)),
    ];
    for act in &site.acts {
        pages.push((format!("{act}/index.html"), act_page(site, &titles, act)));
    }
    for path in site.current.keys() {
        if path.ends_with("/README.md") {
            continue;
        }
        pages.push((html_path(path), article(site, &titles, path)));
    }
    for (i, commit) in site.commits.iter().enumerate() {
        pages.push((commit.page(), change(site, &titles, i)));
    }
    pages
}

pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn layout(depth: usize, title: &str, body: &str) -> String {
    let root = "../".repeat(depth);
    format!(
        "<!DOCTYPE html>\n<html lang=\"ru\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>{title}</title>\n<link rel=\"stylesheet\" href=\"{root}style.css\">\n</head>\n<body>\n\
         <header><a href=\"{root}index.html\">Законы Кыргызстана: история изменений</a></header>\n\
         <main>\n{body}\n</main>\n\
         <footer>Тексты — <a href=\"https://cbd.minjust.gov.kg\">Централизованный банк данных \
         Минюста</a>. Это не официальное издание. Все данные — в \
         <a href=\"https://github.com/xsainteer/kyrgyzstan-laws\">репозитории законов</a>, \
         сайт собран из него автоматически.</footer>\n</body>\n</html>\n",
        title = escape(title)
    )
}

fn markdown(text: &str) -> String {
    let mut out = String::new();
    pulldown_cmark::html::push_html(&mut out, pulldown_cmark::Parser::new(text));
    out
}

fn date(day: NaiveDate) -> String {
    day.format("%d.%m.%Y").to_string()
}

fn depth(path: &str) -> usize {
    path.matches('/').count()
}

/// `kg/kodeksy/x/statya-001.md` -> `kg/kodeksy/x/statya-001.html`
fn html_path(path: &str) -> String {
    format!("{}.html", path.trim_end_matches(".md"))
}

fn act_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// Первая строка-заголовок файла: «Статья 58. Убийство».
fn file_title(text: &str) -> String {
    let (_, body) = split_front(text);
    body.lines()
        .find(|l| l.starts_with('#'))
        .map(plain)
        .unwrap_or_default()
}

/// «№ 257» из заголовка коммита, иначе первое слово: «Конституция», «Решение».
fn short_law(subject: &str) -> String {
    static NUMBER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"№\s*([0-9]+[^\s:]*)").unwrap());
    match NUMBER.captures(subject) {
        Some(caps) => format!("№ {}", &caps[1]),
        None => subject.split_whitespace().next().unwrap_or("").to_string(),
    }
}

/// Папка акта -> название: из коммита, которым акт появился (у переименованных кодексов —
/// последний такой коммит).
fn act_titles(site: &Site) -> BTreeMap<String, String> {
    static QUOTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""(.+)"\s*$"#).unwrap());
    let mut titles = BTreeMap::new();
    for (path, versions) in &site.files {
        let Some(dir) = path.strip_suffix("/README.md") else {
            continue;
        };
        let added = versions
            .iter()
            .enumerate()
            .rfind(|(i, v)| v.blob.is_some() && (*i == 0 || versions[i - 1].blob.is_none()));
        let Some((_, version)) = added else { continue };
        let subject = &site.commits[version.commit].subject;
        let title = if dir == "kg/konstitutsiya" {
            "Конституция".to_string()
        } else if let Some(caps) = QUOTED.captures(subject) {
            format!("Закон «{}»", caps[1].trim())
        } else if let Some((_, name)) = subject.split_once(": ") {
            name.to_string()
        } else {
            subject.clone()
        };
        titles.insert(dir.to_string(), title);
    }
    titles
}

fn title_of<'a>(titles: &'a BTreeMap<String, String>, dir: &'a str) -> &'a str {
    titles.get(dir).map_or(dir, String::as_str)
}

fn law_link(root: &str, commit: &Entry) -> String {
    format!(
        "<a href=\"{root}{}\">{}</a>",
        commit.page(),
        escape(&commit.subject)
    )
}

fn index(site: &Site, titles: &BTreeMap<String, String>) -> String {
    let mut body = String::from(
        "<h1>Законы Кыргызстана: история изменений</h1>\n\
         <p class=\"lead\">Конституция, кодексы и законы со всеми редакциями с сайта Минюста. \
         У каждой статьи видно, каким законом и когда менялся каждый её абзац, а у каждого \
         закона — что именно он изменил.</p>\n\
         <input id=\"q\" type=\"search\" placeholder=\"Найти кодекс, закон или статью\" \
         autocomplete=\"off\">\n<ul id=\"results\"></ul>\n",
    );
    body.push_str("<h2>Последние изменения</h2>\n<ul class=\"feed\">\n");
    let laws = site.commits.iter().rev().filter(|c| !c.is_technical());
    for commit in laws.take(FEED) {
        body.push_str(&format!(
            "<li><span class=\"date\">{}</span> {}</li>\n",
            date(commit.date),
            law_link("", commit)
        ));
    }
    body.push_str("</ul>\n");
    for (heading, folder) in [
        ("Конституция", "kg/konstitutsiya"),
        ("Кодексы", "kg/kodeksy/"),
        ("Законы", "kg/zakony/"),
    ] {
        let mut acts: Vec<(&str, &String)> = site
            .acts
            .iter()
            .filter(|a| a.starts_with(folder))
            .map(|a| (title_of(titles, a), a))
            .collect();
        if acts.is_empty() {
            continue;
        }
        acts.sort();
        body.push_str(&format!("<h2>{heading}</h2>\n<ul class=\"acts\">\n"));
        for (title, act) in acts {
            body.push_str(&format!(
                "<li><a href=\"{act}/index.html\">{}</a></li>\n",
                escape(title)
            ));
        }
        body.push_str("</ul>\n");
    }
    body.push_str("<script src=\"search.js\"></script>\n");
    layout(0, "Законы Кыргызстана: история изменений", &body)
}

/// `[["Уголовный кодекс — Статья 58. Убийство", "kg/.../statya-058.html"], ...]`
fn search_index(site: &Site, titles: &BTreeMap<String, String>) -> String {
    let mut items: Vec<(String, String)> = Vec::new();
    for act in &site.acts {
        items.push((
            title_of(titles, act).to_string(),
            format!("{act}/index.html"),
        ));
    }
    for (path, blob) in &site.current {
        if path.ends_with("/README.md") {
            continue;
        }
        let act = title_of(titles, act_of(path));
        let title = format!("{act} — {}", file_title(&site.text(*blob)));
        items.push((title, html_path(path)));
    }
    serde_json::to_string(&items).unwrap_or_else(|_| "[]".to_string())
}

/// Коммиты, менявшие файлы папки, от новых к старым.
fn commits_of(site: &Site, dir: &str) -> Vec<usize> {
    let prefix = format!("{dir}/");
    let mut found = BTreeSet::new();
    for (path, versions) in site.files.range(prefix.clone()..) {
        if !path.starts_with(&prefix) {
            break;
        }
        // Только файлы самой папки: у Конституции внутри нет подпапок, а у kg/kodeksy есть.
        if path[prefix.len()..].contains('/') {
            continue;
        }
        found.extend(versions.iter().map(|v| v.commit));
    }
    found.into_iter().rev().collect()
}

fn act_page(site: &Site, titles: &BTreeMap<String, String>, act: &str) -> String {
    static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\]\(([^)\s]+)\.md\)").unwrap());
    let root = "../".repeat(depth(act) + 1);
    let title = title_of(titles, act);
    let readme = site
        .current
        .get(&format!("{act}/README.md"))
        .map(|blob| site.text(*blob))
        .unwrap_or_default();
    let readme = LINK.replace_all(&readme, "]($1.html)");
    let mut body = format!(
        "<nav><a href=\"{root}index.html\">Главная</a> › {}</nav>\n<div class=\"text\">\n{}</div>\n",
        escape(title),
        markdown(&readme)
    );
    body.push_str("<h2>Все изменения</h2>\n<ul class=\"feed\">\n");
    for i in commits_of(site, act) {
        let commit = &site.commits[i];
        body.push_str(&format!(
            "<li><span class=\"date\">{}</span> {}</li>\n",
            date(commit.date),
            law_link(&root, commit)
        ));
    }
    body.push_str("</ul>\n");
    layout(depth(act) + 1, title, &body)
}

/// Версии файла с последнего его появления: кодекс, заменённый новым, — другой текст, хоть
/// файл и называется так же.
fn since_created(versions: &[Version]) -> &[Version] {
    let start = versions
        .iter()
        .rposition(|v| v.blob.is_none())
        .map_or(0, |i| i + 1);
    &versions[start..]
}

fn article(site: &Site, titles: &BTreeMap<String, String>, path: &str) -> String {
    let depth = depth(path);
    let root = "../".repeat(depth);
    let act = act_of(path);
    let act_title = title_of(titles, act);
    let current = site
        .current
        .get(path)
        .map(|b| site.text(*b))
        .unwrap_or_default();
    let title = file_title(&current);
    // У закона без статей весь текст в tekst.md, заголовка в нём нет.
    let title = if title.is_empty() {
        "Текст".to_string()
    } else {
        title
    };

    // Версии, где текст менялся; шапка `pending` не в счёт.
    let mut versions: Vec<(usize, Vec<String>)> = Vec::new();
    let all = site.files.get(path).map_or(&[][..], |v| since_created(v));
    for version in all {
        let Some(blob) = version.blob else { continue };
        let text = paragraphs(&site.text(blob));
        if versions.last().is_some_and(|(_, last)| *last == text) {
            continue;
        }
        versions.push((version.commit, text));
    }

    let mut body = format!(
        "<nav><a href=\"{root}index.html\">Главная</a> › \
         <a href=\"index.html\">{}</a></nav>\n<h1>{}</h1>\n",
        escape(act_title),
        escape(&title)
    );
    if let (Some(front), _) = split_front(&current) {
        body.push_str(&pending_box(front));
    }

    let texts: Vec<Vec<String>> = versions.iter().map(|(_, t)| t.clone()).collect();
    let owners = blame(&texts);
    let lines = texts.last().cloned().unwrap_or_default();
    body.push_str("<div class=\"blame\">\n");
    let mut previous = None;
    for (n, (line, owner)) in lines.iter().zip(&owners).enumerate() {
        // Заголовок статьи уже над текстом.
        // У исключённой статьи остался один заголовок: «(Исключена Законом ...)».
        if n == 0 && line.starts_with('#') && lines.len() > 1 {
            continue;
        }
        let commit = &site.commits[versions[*owner].0];
        let who = if previous == Some(*owner) {
            String::new()
        } else {
            format!(
                "<a href=\"{root}{}\" title=\"{}\">{}<br>{}</a>",
                commit.page(),
                escape(&commit.subject),
                date(commit.date),
                escape(&short_law(&commit.subject))
            )
        };
        previous = Some(*owner);
        body.push_str(&format!(
            "<div class=\"row\"><div class=\"who\">{who}</div><div class=\"para\">{}</div></div>\n",
            markdown(line)
        ));
    }
    body.push_str("</div>\n");

    body.push_str("<h2>История статьи</h2>\n");
    for (n, (commit, text)) in versions.iter().enumerate().rev() {
        let commit_entry = &site.commits[*commit];
        let open = if n + 1 == versions.len() { " open" } else { "" };
        let changes = if n == 0 {
            "<p class=\"note\">Первая редакция.</p>\n".to_string()
        } else {
            changes_html(&versions[n - 1].1, text)
        };
        body.push_str(&format!(
            "<details{open}><summary><span class=\"date\">{}</span> {} \
             <span class=\"author\">{}</span></summary>\n{changes}</details>\n",
            date(commit_entry.date),
            escape(&commit_entry.subject),
            escape(&commit_entry.author)
        ));
    }
    layout(depth, &format!("{title} — {act_title}"), &body)
}

/// «Изменения ещё не вступили в силу» по шапке `pending`.
fn pending_box(front: &str) -> String {
    let mut items = Vec::new();
    let mut law = String::new();
    for line in front.lines() {
        let line = line.trim().trim_start_matches("- ");
        if let Some(value) = line.strip_prefix("law: ") {
            law = value.to_string();
        } else if let Some(value) = line
            .strip_prefix("in_force: ")
            .or_else(|| line.strip_prefix("in_force_when: "))
        {
            let value = value.trim_matches('"');
            let term = match value.parse::<NaiveDate>() {
                Ok(day) => format!("с {}", date(day)),
                Err(_) => value.to_string(),
            };
            items.push(format!("<li>{} — {}</li>", escape(&law), escape(&term)));
        }
    }
    format!(
        "<div class=\"pending\"><b>Изменения ещё не вступили в силу.</b> Текст ниже — \
         с ними.<ul>{}</ul></div>\n",
        items.join("")
    )
}

fn change(site: &Site, titles: &BTreeMap<String, String>, index: usize) -> String {
    let commit = &site.commits[index];
    let root = "../";
    let mut body = format!(
        "<nav><a href=\"{root}index.html\">Главная</a></nav>\n<h1>{}</h1>\n\
         <p class=\"meta\">{} · {}</p>\n",
        escape(&commit.subject),
        date(commit.date),
        escape(&commit.author)
    );
    for paragraph in &commit.body {
        // Списки статей «Изменено: ...» ниже видны с подсветкой.
        if paragraph.contains("\nИзменено: ")
            || paragraph.contains("\nДобавлено: ")
            || paragraph.contains("\nУдалено: ")
        {
            continue;
        }
        body.push_str(&format!(
            "<p>{}</p>\n",
            escape(paragraph).replace('\n', "<br>")
        ));
    }
    let mut facts = Vec::new();
    for (key, value) in &commit.trailers {
        let label = match key.as_str() {
            "Source" => "Редакция на сайте Минюста",
            "Amending-Act" => "Изменяющий акт",
            "Initiated-by" => "Внёс",
            "Initiator-Source" => "Законопроект",
            "Readings" => "Чтения",
            "In-force" => "Вступает в силу",
            "Adopted" => "Принят парламентом",
            _ => key.as_str(),
        };
        let value = if value.starts_with("https://") {
            format!("<a href=\"{0}\">{0}</a>", escape(value))
        } else {
            escape(value)
        };
        facts.push(format!("<li>{label}: {value}</li>"));
    }
    if !facts.is_empty() {
        body.push_str(&format!("<ul class=\"facts\">{}</ul>\n", facts.join("")));
    }

    let mut by_act: BTreeMap<&str, Vec<&super::Change>> = BTreeMap::new();
    for change in &commit.changes {
        by_act.entry(act_of(&change.path)).or_default().push(change);
    }
    let modified = commit
        .changes
        .iter()
        .filter(|c| c.old.is_some() && c.new.is_some())
        .count();
    let mut shown = 0;
    for (act, changes) in by_act {
        body.push_str(&format!("<h2>{}</h2>\n", escape(title_of(titles, act))));
        for change in changes {
            let link = |text: &str| {
                if site.current.contains_key(&change.path) {
                    format!(
                        "<a href=\"{root}{}\">{}</a>",
                        html_path(&change.path),
                        escape(text)
                    )
                } else {
                    escape(text)
                }
            };
            let name = change.path.rsplit('/').next().unwrap_or_default();
            match (change.old, change.new) {
                (None, Some(new)) => {
                    let title = file_title(&site.text(new));
                    body.push_str(&format!(
                        "<p class=\"file\">{} — добавлено</p>\n",
                        link(&title)
                    ));
                }
                (Some(old), None) => {
                    let title = file_title(&site.text(old));
                    let title = if title.is_empty() {
                        name.to_string()
                    } else {
                        title
                    };
                    body.push_str(&format!(
                        "<p class=\"file\">{} — удалено</p>\n",
                        escape(&title)
                    ));
                }
                (Some(old), Some(new)) => {
                    let (old, new) = (site.text(old), site.text(new));
                    body.push_str(&format!("<h3>{}</h3>\n", link(&file_title(&new))));
                    if modified <= MAX_DIFFS && shown < MAX_DIFF_BYTES {
                        let html = changes_html(&paragraphs(&old), &paragraphs(&new));
                        shown += html.len();
                        body.push_str(&html);
                    } else {
                        body.push_str(TOO_MANY);
                    }
                }
                (None, None) => {}
            }
        }
    }
    layout(1, &commit.subject, &body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_law_names() {
        assert_eq!(
            short_law("Закон КР от 14 ноября 2025 года № 257: изменения"),
            "№ 257"
        );
        assert_eq!(
            short_law("Закон КР от 20 декабря 1991 года № 681-XII \"О\""),
            "№ 681-XII"
        );
        assert_eq!(
            short_law("Конституция КР от 27 июня 2010 года"),
            "Конституция"
        );
    }

    #[test]
    fn pending_box_lists_terms() {
        let front =
            "pending:\n  - law: Закон КР от 14 ноября 2025 года № 257\n    in_force: 2027-01-01";
        let html = pending_box(front);
        assert!(html.contains("№ 257 — с 01.01.2027"), "{html}");
    }
}
