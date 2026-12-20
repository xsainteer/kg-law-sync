//! HTML редакции -> набор Markdown-файлов: README.md (шапка и оглавление), статьи, приложения.

mod html;
mod markdown;

use std::collections::BTreeMap;
use std::fmt;
use std::sync::LazyLock;

use anyhow::{Result, bail};
use chrono::NaiveDate;
use regex::Regex;

use crate::law::find_date;
use html::{Block, Content};

pub const README: &str = "README.md";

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

/// Номер статьи: `71` или `71¹` (на сайте пишут и `71-1`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct ArticleNumber {
    main: u32,
    sub: Option<u32>,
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
    fn file_name(self) -> String {
        match self.sub {
            Some(sub) => format!("statya-{:03}-{sub}.md", self.main),
            None => format!("statya-{:03}.md", self.main),
        }
    }

    fn follows(self, prev: Self) -> bool {
        if self.main == prev.main {
            self.sub == Some(prev.sub.unwrap_or(0) + 1)
        } else {
            self.main == prev.main + 1 && self.sub.is_none()
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum Level {
    Part,
    Section,
    Subsection,
    Chapter,
    Paragraph,
}

enum TocItem {
    Heading(Level, String),
    Text(Block),
    /// Индекс в `Act::articles`.
    Article(usize),
}

struct Article {
    number: ArticleNumber,
    title: String,
    body: Vec<Block>,
}

struct Appendix {
    title: String,
    body: Vec<Block>,
}

#[derive(Default)]
struct Act {
    preamble: Vec<Block>,
    toc: Vec<TocItem>,
    articles: Vec<Article>,
    signature: Vec<Block>,
    appendices: Vec<Appendix>,
    notes: Remarks,
    notices: Remarks,
    references: Remarks,
    warnings: Vec<String>,
}

/// Куда попадает очередной абзац.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Place {
    Preamble,
    Heading,
    Article,
    Signature,
    Appendix,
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

/// «(Глава утратила силу в соответствии с Законом ...)»
fn is_chapter_repeal(text: &str) -> bool {
    static REPEAL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^\(?(глава|раздел|параграф)?\s*(утратил|исключен)").unwrap()
    });
    REPEAL.is_match(text)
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

/// «Глава 12 Трудовой распорядок Статья 144. Уставы» или «РАЗДЕЛ II ПРЕСТУПЛЕНИЕ Глава 3 ...»
/// одним заголовком.
fn split_glued_headings(blocks: Vec<Block>) -> Vec<Block> {
    static GLUED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(Глава\s+\d.*?)\s+(Статья\s+\d+\S*\.\s.*)$").unwrap());
    static SECTION: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(РАЗДЕЛ\s+[IVXLC]+\s.*?)\s+(Глава\s+\d.*)$").unwrap());
    let blocks = split_blocks(blocks, &SECTION, |block| block.bold);
    split_blocks(blocks, &GLUED, |block| block.bold)
}

/// Делит абзац на две группы регулярного выражения.
fn split_blocks(blocks: Vec<Block>, glued: &Regex, when: fn(&Block) -> bool) -> Vec<Block> {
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

/// Отрезает пометку «(В редакции Закона ...)», стоящую в конце абзаца после текста нормы.
fn cut_trailing_note(block: &mut Block) -> Option<String> {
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

/// «(В редакции Закона ...) См. комментарий к статье 196» одним абзацем.
fn split_note_and_comment(blocks: Vec<Block>) -> Vec<Block> {
    static GLUED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(\(В редакции Закон[^)]*\))\s*(См\. комментарий.*)$").unwrap()
    });
    split_blocks(blocks, &GLUED, |_| true)
}

/// В старых редакциях перед текстом стоит оглавление, иногда вместе со статьями. Его первый
/// раздел встречается до первой статьи дважды; такое оглавление не нужно, README строит своё.
fn drop_source_toc(blocks: &mut Vec<Block>) {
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

fn split(blocks: Vec<Block>) -> Result<Act> {
    let mut act = Act::default();
    let mut place = Place::Preamble;
    let mut in_reference = false;
    // Абзацев подряд вне статьи: словарь терминов в конце кодекса — одно предупреждение.
    let mut outside = 0;
    let headings: Vec<Option<ArticleNumber>> = blocks
        .iter()
        .map(|b| Some(article_heading(b.text())?.0))
        .collect();

    let remarks: Vec<bool> = blocks
        .iter()
        .map(|b| remark_kind(b.text()).is_some())
        .collect();

    for (index, mut block) in blocks.into_iter().enumerate() {
        let trailing_note = cut_trailing_note(&mut block);
        let text = block.text();
        let file = match place {
            Place::Article => act.articles.last().map(|a| a.number.file_name()),
            Place::Appendix => Some(appendix_file(act.appendices.len())),
            _ => None,
        }
        .unwrap_or_else(|| README.to_string());

        if let Some(note) = trailing_note {
            act.notes.entry(file.clone()).or_default().push(note);
        }
        if is_notice(text) || (place == Place::Preamble && is_bare_notice(text)) {
            act.notices.entry(file).or_default().push(text.to_string());
            continue;
        }
        // «См.:» и сами ссылки — соседние абзацы курсивом.
        let remark = remark_kind(text);
        in_reference = is_court_practice(text)
            || (block.italic
                && remark.is_none()
                && (is_reference(text) || (in_reference && !is_kyrgyz_only_change(text))));
        if in_reference {
            act.references
                .entry(file)
                .or_default()
                .push(text.to_string());
            continue;
        }
        match remark {
            Some(Remark::Amendment) => {
                act.notes.entry(file).or_default().push(text.to_string());
                continue;
            }
            _ if place == Place::Preamble && is_law_list(text) => {
                act.notes.entry(file).or_default().push(text.to_string());
                continue;
            }
            Some(Remark::Repeal) => act.notes.entry(file).or_default().push(text.to_string()),
            None => {}
        }
        if matches!(place, Place::Signature | Place::Appendix) && is_appendix_title(text) {
            act.appendices.push(Appendix {
                title: text.to_string(),
                body: Vec::new(),
            });
            place = Place::Appendix;
            continue;
        }
        if place == Place::Article && is_signature_start(&block) {
            place = Place::Signature;
        }
        // Нежирную «Глава 41 Общие положения» узнаём по статье сразу после неё.
        let before_article = headings
            .iter()
            .zip(&remarks)
            .skip(index + 1)
            .find(|(_, remark)| !**remark)
            .is_some_and(|(heading, _)| heading.is_some());
        if matches!(place, Place::Preamble | Place::Heading | Place::Article) {
            if let Some(level) = heading_level(&block, before_article || place == Place::Heading) {
                // «Глава 4» бывает набрана дважды подряд.
                if let Some(TocItem::Heading(_, title)) = act.toc.last()
                    && title == text
                {
                    continue;
                }
                act.toc.push(TocItem::Heading(level, text.to_string()));
                place = Place::Heading;
                continue;
            }
            let previous = act.articles.last().map(|a| a.number);
            if let Some((number, title)) =
                article_heading(text).or_else(|| undotted_heading(text, previous?))
            {
                // Заголовки почти всегда жирные, но не во всех редакциях; нежирный узнаём
                // по тому, что его номер продолжает нумерацию. Исключённых глав в тексте нет,
                // поэтому пропуск номеров допустим, если дальше нумерация идёт подряд.
                let next = headings[index + 1..].iter().flatten().next();
                let goes_on = next.is_some_and(|next| next.follows(number) || *next == number);
                let expected = match act.articles.last() {
                    Some(prev) =>
                    // Вставленная глава (статьи 233-1 — 233-19) стоит не по порядку.
                    {
                        number.follows(prev.number)
                            || place == Place::Heading
                            || (goes_on && number > prev.number)
                    }
                    None => number.main == 1 || goes_on,
                };
                if block.bold || expected {
                    // «Статья 425. Исключена в редакции Закона ...»
                    if is_repealed_title(&title) {
                        act.notes
                            .entry(number.file_name())
                            .or_default()
                            .push(title.clone());
                    }
                    act.toc.push(TocItem::Article(act.articles.len()));
                    act.articles.push(Article {
                        number,
                        title,
                        body: Vec::new(),
                    });
                    place = Place::Article;
                    outside = 0;
                    continue;
                }
                act.warnings
                    .push(format!("похоже на заголовок статьи: {}", shorten(text)));
            }
        }

        match place {
            Place::Preamble => act.preamble.push(block),
            Place::Heading => {
                // Название раздела или главы часто продолжается в следующем абзаце.
                if let Some(TocItem::Heading(_, title)) = act.toc.last_mut()
                    && (block.centered || block.bold || (before_article && is_bare_chapter(title)))
                {
                    // «РАЗДЕЛ I» + «УГОЛОВНЫЙ ЗАКОН» -> «РАЗДЕЛ I. УГОЛОВНЫЙ ЗАКОН»
                    let is_bare = title.split(' ').count() == 2 && !title.ends_with('.');
                    title.push_str(if is_bare { ". " } else { " " });
                    title.push_str(text);
                } else {
                    // Примечание ко всей главе и отметка о её исключении стоят на своём месте.
                    if !text.starts_with("Примечание")
                        && !is_chapter_repeal(text)
                        && !before_article
                    {
                        outside += 1;
                        if outside == 1 {
                            act.warnings
                                .push(format!("текст вне статьи: {}", shorten(text)));
                        }
                    }
                    act.toc.push(TocItem::Text(block));
                }
            }
            Place::Article => {
                if let Some(article) = act.articles.last_mut() {
                    article.body.push(block);
                }
            }
            Place::Signature => act.signature.push(block),
            Place::Appendix => {
                if let Some(appendix) = act.appendices.last_mut() {
                    appendix.body.push(block);
                }
            }
        }
    }
    if act.articles.is_empty() {
        bail!(NoArticles);
    }
    Ok(act)
}

/// Баннеры и длинные пометки бывают разбиты на несколько абзацев; склеивает их обратно.
fn merge_broken_remarks(blocks: Vec<Block>) -> Vec<Block> {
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

/// Скобку в конце пометки иногда забывают, и дальше сразу идёт заголовок.
fn starts_heading(text: &str) -> bool {
    static HEADING: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^(статья|глава|раздел)\s+[\dIVXLC]").unwrap());
    HEADING.is_match(text)
}

fn is_notice(text: &str) -> bool {
    text.starts_with("Внимание!") || text.starts_with("ВНИМАНИЕ!")
}

/// Баннер над названием акта без слова «Внимание!».
fn is_bare_notice(text: &str) -> bool {
    static NOTICE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)^(изменения, внесенные закон.* вступают в силу|утратил силу|утрачивает силу)",
        )
        .unwrap()
    });
    NOTICE.is_match(text)
}

/// «УТРАТИЛ СИЛУ» и «в соответствии с Законом ...» двумя абзацами.
fn is_open_repeal(notice: &str, next: &str) -> bool {
    matches!(notice, "УТРАТИЛ СИЛУ" | "УТРАЧИВАЕТ СИЛУ") && next.starts_with(char::is_lowercase)
}

/// «Внимание!» отдельным абзацем или перечисление: «...с 1 января 2026 года;» «изменения, ...».
fn is_open_notice(notice: &str, next: &str) -> bool {
    notice == "Внимание!"
        || ((notice.starts_with("Внимание!") || notice.starts_with("Изменения, внесенные"))
            && next.starts_with(char::is_lowercase))
}

enum Remark {
    /// «(В редакции Закона КР от ... № ...)»: служебная пометка, в тексте не нужна.
    Amendment,
    /// «(Утратила силу в соответствии с Законом ...)»: всё, что осталось от нормы.
    Repeal,
}

fn is_reference(text: &str) -> bool {
    text.starts_with("См.")
        || text.starts_with("Решение Конституционной палаты")
        || text.starts_with("решение Конституционной палаты")
}

/// Хвост пометки в шапке, где скобку закрыли раньше времени: «15 декабря 2004 года № 191, от
/// 5 августа 2005 года №122,».
fn is_law_list(text: &str) -> bool {
    static LIST: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\d{1,2} [а-я]+ \d{4}( года)?\s*(№|N)\s*\d").unwrap());
    LIST.is_match(text)
}

/// «О судебной практике по делам о ... см. также Постановление Пленума Верховного суда КР ...».
fn is_court_practice(text: &str) -> bool {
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
fn is_kyrgyz_only_change(text: &str) -> bool {
    text.starts_with("Законом КР") && text.contains("внесены изменения")
}

fn is_repealed_title(title: &str) -> bool {
    static REPEALED: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^(исключен|утратил).*закон").unwrap());
    REPEALED.is_match(title)
}

fn remark_kind(text: &str) -> Option<Remark> {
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

fn is_appendix_title(text: &str) -> bool {
    static TITLE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?i:приложение)(\s*№?\s*\d+)?$").unwrap());
    TITLE.is_match(text)
}

fn is_signature_start(block: &Block) -> bool {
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

/// «Глава 10-1» без названия: оно в следующем абзаце.
fn is_bare_chapter(text: &str) -> bool {
    static BARE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(?i:глава)\s+\d+(-\d+|[⁰¹²³⁴⁵⁶⁷⁸⁹]+)?\.?$").unwrap());
    BARE.is_match(text)
}

fn heading_level(block: &Block, among_headings: bool) -> Option<Level> {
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

/// «Статья 27-1 Подсудность ...»: точку забыли. Так начинается и обычный текст, поэтому только
/// если номер продолжает нумерацию.
fn undotted_heading(text: &str, previous: ArticleNumber) -> Option<(ArticleNumber, String)> {
    static UNDOTTED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^(Статья\s*\d+(?:-\d+|[⁰¹²³⁴⁵⁶⁷⁸⁹]+)?)\s+(\p{Lu}\p{Ll}.*)$").unwrap()
    });
    let caps = UNDOTTED.captures(text)?;
    article_heading(&format!("{}. {}", &caps[1], &caps[2])).filter(|(n, _)| n.follows(previous))
}

/// Якоря `<a name=st_N>` есть не у всех статей, поэтому статьи узнаём по заголовку.
fn article_heading(text: &str) -> Option<(ArticleNumber, String)> {
    static HEADING: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^Статья\s*(\d+)\s?(?:-(\d+)|([⁰¹²³⁴⁵⁶⁷⁸⁹]+))?\s*\.\s*(.*)$").unwrap()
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
    Some((number, caps[4].to_string()))
}

fn render(act: Act) -> Converted {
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
    // Раньше названия бывают дата и строка «КОДЕКС КЫРГЫЗСКОЙ РЕСПУБЛИКИ».
    let mut preamble = act.preamble;
    if let Some(title) = preamble.iter().position(|b| b.text().contains(" КОДЕКС")) {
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
    let title = format!("Статья {}. {}", article.number, article.title);
    markdown::escape(title.trim_end())
}

fn appendix_file(number: usize) -> String {
    format!("prilozhenie-{number}.md")
}

fn shorten(text: &str) -> String {
    text.chars().take(80).collect()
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

    #[test]
    fn reads_article_numbers() {
        let number = |text| article_heading(text).map(|(n, _)| n.file_name());
        assert_eq!(number("Статья 5. А").as_deref(), Some("statya-005.md"));
        assert_eq!(number("Статья 71-1. А").as_deref(), Some("statya-071-1.md"));
        assert_eq!(number("Статья 240¹. А").as_deref(), Some("statya-240-1.md"));
        assert_eq!(number("Статья 291.А").as_deref(), Some("statya-291.md"));
        assert_eq!(number("Статья 5 настоящего Кодекса"), None);
    }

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
