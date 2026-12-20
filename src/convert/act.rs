//! Акт, разобранный на статьи, и сам разбор: куда отнести каждый абзац.

use anyhow::{Result, bail};

use super::headings::{
    ArticleNumber, Level, article_heading, heading_level, is_appendix_title, is_bare_chapter,
    is_chapter_repeal, is_signature_start, undotted_heading,
};
use super::html::Block;
use super::remarks::{
    Remark, cut_trailing_note, is_bare_notice, is_court_practice, is_kyrgyz_only_change,
    is_law_list, is_notice, is_reference, is_repealed_title, remark_kind,
};
use super::{NoArticles, README, Remarks};

pub enum TocItem {
    Heading(Level, String),
    Text(Block),
    /// Индекс в `Act::articles`.
    Article(usize),
}

pub struct Article {
    pub number: ArticleNumber,
    pub title: String,
    pub body: Vec<Block>,
}

pub struct Appendix {
    pub title: String,
    pub body: Vec<Block>,
}

#[derive(Default)]
pub struct Act {
    pub preamble: Vec<Block>,
    pub toc: Vec<TocItem>,
    pub articles: Vec<Article>,
    pub signature: Vec<Block>,
    pub appendices: Vec<Appendix>,
    pub notes: Remarks,
    pub notices: Remarks,
    pub references: Remarks,
    pub warnings: Vec<String>,
}

pub fn appendix_file(number: usize) -> String {
    format!("prilozhenie-{number}.md")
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

/// Раскладывает абзацы по статьям и приложениям.
pub fn split(blocks: Vec<Block>) -> Result<Act> {
    let mut splitter = Splitter::new(&blocks);
    for (index, block) in blocks.into_iter().enumerate() {
        splitter.add(index, block);
    }
    if splitter.act.articles.is_empty() {
        bail!(NoArticles);
    }
    Ok(splitter.act)
}

struct Splitter {
    act: Act,
    place: Place,
    /// Предыдущий абзац — справка редактора: «См.:» и сами ссылки стоят соседними абзацами.
    in_reference: bool,
    /// Абзацев подряд вне статьи: словарь терминов в конце кодекса — одно предупреждение.
    outside: usize,
    /// Для каждого абзаца: номер, если он похож на заголовок статьи.
    headings: Vec<Option<ArticleNumber>>,
    /// Для каждого абзаца: служебная ли это пометка.
    remarks: Vec<bool>,
}

impl Splitter {
    fn new(blocks: &[Block]) -> Self {
        let number = |b: &Block| Some(article_heading(b.text())?.0);
        Self {
            act: Act::default(),
            place: Place::Preamble,
            in_reference: false,
            outside: 0,
            headings: blocks.iter().map(number).collect(),
            remarks: blocks
                .iter()
                .map(|b| remark_kind(b.text()).is_some())
                .collect(),
        }
    }

    fn add(&mut self, index: usize, mut block: Block) {
        let file = self.file();
        if let Some(note) = cut_trailing_note(&mut block) {
            remember(&mut self.act.notes, &file, &note);
        }
        if self.take_remark(&file, &block) || self.start_appendix(block.text()) {
            return;
        }
        if self.place == Place::Article && is_signature_start(&block) {
            self.place = Place::Signature;
        }
        let before_article = self.is_before_article(index);
        let in_text = matches!(
            self.place,
            Place::Preamble | Place::Heading | Place::Article
        );
        if in_text
            && (self.start_heading(&block, before_article) || self.start_article(index, &block))
        {
            return;
        }
        self.append(block, before_article);
    }

    /// Файл, к которому относится очередной абзац.
    fn file(&self) -> String {
        let file = match self.place {
            Place::Article => self.act.articles.last().map(|a| a.number.file_name()),
            Place::Appendix => Some(appendix_file(self.act.appendices.len())),
            _ => None,
        };
        file.unwrap_or_else(|| README.to_string())
    }

    /// Убирает из текста баннеры, пометки и справки. «(Утратила силу ...)» записывает, но
    /// оставляет в тексте.
    fn take_remark(&mut self, file: &str, block: &Block) -> bool {
        let text = block.text();
        let in_preamble = self.place == Place::Preamble;
        if is_notice(text) || (in_preamble && is_bare_notice(text)) {
            remember(&mut self.act.notices, file, text);
            return true;
        }
        let remark = remark_kind(text);
        self.in_reference = is_court_practice(text)
            || (block.italic
                && remark.is_none()
                && (is_reference(text) || (self.in_reference && !is_kyrgyz_only_change(text))));
        if self.in_reference {
            remember(&mut self.act.references, file, text);
            return true;
        }
        let is_list = in_preamble && is_law_list(text);
        if remark.is_some() || is_list {
            remember(&mut self.act.notes, file, text);
        }
        is_list || matches!(remark, Some(Remark::Amendment))
    }

    fn start_appendix(&mut self, text: &str) -> bool {
        if !matches!(self.place, Place::Signature | Place::Appendix) || !is_appendix_title(text) {
            return false;
        }
        self.act.appendices.push(Appendix {
            title: text.to_string(),
            body: Vec::new(),
        });
        self.place = Place::Appendix;
        true
    }

    /// Следующий абзац, не считая пометок, — заголовок статьи. Так узнаём нежирную
    /// «Глава 41 Общие положения».
    fn is_before_article(&self, index: usize) -> bool {
        let rest = self.headings.iter().zip(&self.remarks).skip(index + 1);
        rest.into_iter()
            .find(|(_, remark)| !**remark)
            .is_some_and(|(heading, _)| heading.is_some())
    }

    /// Часть, раздел, глава.
    fn start_heading(&mut self, block: &Block, before_article: bool) -> bool {
        let among_headings = before_article || self.place == Place::Heading;
        let Some(level) = heading_level(block, among_headings) else {
            return false;
        };
        // «Глава 4» бывает набрана дважды подряд.
        let last = self.act.toc.last();
        if matches!(last, Some(TocItem::Heading(_, title)) if title == block.text()) {
            return true;
        }
        let heading = TocItem::Heading(level, block.text().to_string());
        self.act.toc.push(heading);
        self.place = Place::Heading;
        true
    }

    fn start_article(&mut self, index: usize, block: &Block) -> bool {
        let text = block.text();
        let previous = self.act.articles.last().map(|a| a.number);
        let heading =
            article_heading(text).or_else(|| previous.and_then(|p| undotted_heading(text, p)));
        let Some((number, title)) = heading else {
            return false;
        };
        if !block.bold && !self.is_expected(index, number, previous) {
            let warning = format!("похоже на заголовок статьи: {}", shorten(text));
            self.act.warnings.push(warning);
            return false;
        }
        // «Статья 425. Исключена в редакции Закона ...»
        if is_repealed_title(&title) {
            remember(&mut self.act.notes, &number.file_name(), &title);
        }
        let item = TocItem::Article(self.act.articles.len());
        self.act.toc.push(item);
        self.act.articles.push(Article {
            number,
            title,
            body: Vec::new(),
        });
        self.place = Place::Article;
        self.outside = 0;
        true
    }

    /// Заголовки почти всегда жирные, но не во всех редакциях; нежирный узнаём по тому, что его
    /// номер продолжает нумерацию. Исключённых глав в тексте нет, поэтому пропуск номеров
    /// допустим, если дальше нумерация идёт подряд.
    fn is_expected(
        &self,
        index: usize,
        number: ArticleNumber,
        previous: Option<ArticleNumber>,
    ) -> bool {
        let next = self.headings[index + 1..].iter().flatten().next();
        let goes_on = next.is_some_and(|next| next.follows(number) || *next == number);
        match previous {
            // Вставленная глава (статьи 233-1 — 233-19) стоит не по порядку.
            Some(previous) => {
                number.follows(previous)
                    || self.place == Place::Heading
                    || (goes_on && number > previous)
            }
            None => number.main == 1 || goes_on,
        }
    }

    fn append(&mut self, block: Block, before_article: bool) {
        let body = match self.place {
            Place::Preamble => Some(&mut self.act.preamble),
            Place::Heading => return self.continue_heading(block, before_article),
            Place::Article => self.act.articles.last_mut().map(|a| &mut a.body),
            Place::Signature => Some(&mut self.act.signature),
            Place::Appendix => self.act.appendices.last_mut().map(|a| &mut a.body),
        };
        if let Some(body) = body {
            body.push(block);
        }
    }

    /// Название раздела или главы часто продолжается в следующем абзаце.
    fn continue_heading(&mut self, block: Block, before_article: bool) {
        let text = block.text();
        if let Some(TocItem::Heading(_, title)) = self.act.toc.last_mut()
            && (block.centered || block.bold || (before_article && is_bare_chapter(title)))
        {
            // «РАЗДЕЛ I» + «УГОЛОВНЫЙ ЗАКОН» -> «РАЗДЕЛ I. УГОЛОВНЫЙ ЗАКОН»
            let is_bare = title.split(' ').count() == 2 && !title.ends_with('.');
            title.push_str(if is_bare { ". " } else { " " });
            title.push_str(text);
            return;
        }
        // Примечание ко всей главе и отметка о её исключении стоят на своём месте.
        if !text.starts_with("Примечание") && !is_chapter_repeal(text) && !before_article
        {
            self.outside += 1;
            if self.outside == 1 {
                let warning = format!("текст вне статьи: {}", shorten(text));
                self.act.warnings.push(warning);
            }
        }
        self.act.toc.push(TocItem::Text(block));
    }
}

fn remember(remarks: &mut Remarks, file: &str, text: &str) {
    let texts = remarks.entry(file.to_string()).or_default();
    texts.push(text.to_string());
}

fn shorten(text: &str) -> String {
    text.chars().take(80).collect()
}
