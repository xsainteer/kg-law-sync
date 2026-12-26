//! Упоминания законов в русском тексте: «Законом КР от 11 июня 2026 года № 87».

use std::fmt;
use std::sync::LazyLock;

use chrono::{Datelike, NaiveDate};
use regex::{Captures, Regex};

const MONTHS: [&str; 12] = [
    "января",
    "февраля",
    "марта",
    "апреля",
    "мая",
    "июня",
    "июля",
    "августа",
    "сентября",
    "октября",
    "ноября",
    "декабря",
];

/// Чем изменён кодекс.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Law,
    /// С апреля по декабрь 2010 года парламента не было, вместо законов — декреты.
    Decree,
    /// Решение Конституционного суда: в пометках у него есть только дата.
    Court,
    /// Указ Президента, имеющий силу закона: «от 23 октября 2007 года УП № 467». Осенью 2007
    /// года парламент был распущен, и законы меняли указами.
    PresidentDecree,
}

/// Порядок — по дате, в один день — по номеру.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Law {
    pub date: NaiveDate,
    pub kind: Kind,
    /// 0 — номера нет: решения суда и кодексы Киргизской ССР.
    pub number: u32,
}

impl Law {
    pub fn new(date: NaiveDate, number: u32) -> Self {
        let first = NaiveDate::from_ymd_opt(2010, 4, 7).expect("дата верна");
        let last = NaiveDate::from_ymd_opt(2010, 12, 9).expect("дата верна");
        let kind = if (first..=last).contains(&date) {
            Kind::Decree
        } else {
            Kind::Law
        };
        Self { date, kind, number }
    }

    pub fn court(date: NaiveDate) -> Self {
        Self {
            date,
            kind: Kind::Court,
            number: 0,
        }
    }

    /// «Закон КР от 11 июня 2026 года № 87»
    pub fn title(&self) -> String {
        let kind = match self.kind {
            Kind::Law => "Закон КР",
            Kind::Decree => "Декрет Временного Правительства КР",
            Kind::Court => "Решение Конституционного суда КР",
            Kind::PresidentDecree => "Указ Президента КР, имеющий силу закона,",
        };
        format!("{kind} {self}")
    }
}

impl fmt::Display for Law {
    /// «от 11 июня 2026 года № 87»
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("от ")?;
        f.write_str(&russian_date(self.date))?;
        match self.number {
            0 => Ok(()),
            number => write!(f, " № {number}"),
        }
    }
}

/// «11 июня 2026 года»
/// «О внесении изменений в ...», «О признании утратившими силу ...», «О новой редакции
/// Конституции»: такой закон меняет другие акты и уже есть в истории коммитом, своя папка ему
/// не нужна.
pub fn is_amending(title: &str) -> bool {
    let title = title.to_lowercase();
    ["о внесении", "о признании утратив", "о новой редакции"]
        .iter()
        .any(|start| title.starts_with(start))
}

pub fn russian_date(date: NaiveDate) -> String {
    let month = MONTHS[date.month0() as usize];
    format!("{} {month} {} года", date.day(), date.year())
}

/// Все законы, названные в тексте датой и номером.
pub fn find_laws(text: &str) -> Vec<Law> {
    // Пишут по-разному: «года № 87», «года N 87», «№4», иногда без слова «года».
    static LAW: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(
            r"{DATE}[\s-]*(?:года|г\.)?\s*(ВП|УП)?\s*(?:№|N)\s*(\d+)"
        ))
        .unwrap()
    });
    // В русский текст попадают и кыргызские ссылки: «2022-жылдын 18-январындагы №4».
    static KYRGYZ_LAW: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(\d{4})-жылдын\s+(\d{1,2})-([а-я]+)ындагы\s*(?:№|N)\s*(\d+)").unwrap()
    });
    // «Решения Конституционного суда КР от 11 июля 1997 года, 4 декабря 2000 года»
    static COURT: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(&format!(r"{DATE}\s*года?\s*([,).;]|$)")).unwrap());
    let russian = LAW.captures_iter(text).filter_map(|caps| {
        let mut law = Law::new(date(&caps)?, caps[5].parse().ok()?);
        if caps.get(4).is_some_and(|m| m.as_str() == "УП") {
            law.kind = Kind::PresidentDecree;
        }
        Some(law)
    });
    let court_from = text.find("Конституционного суда").unwrap_or(text.len());
    let court = COURT
        .captures_iter(&text[court_from..])
        .filter_map(|caps| Some(Law::court(date(&caps)?)));
    let kyrgyz = KYRGYZ_LAW.captures_iter(text).filter_map(|caps| {
        // «январь» -> «январында», «март» -> «мартында»: сравниваем без окончания.
        let month = MONTHS
            .iter()
            .position(|m| m.trim_end_matches(['а', 'я']) == &caps[3])?;
        let date = NaiveDate::from_ymd_opt(
            caps[1].parse().ok()?,
            month as u32 + 1,
            caps[2].parse().ok()?,
        )?;
        Some(Law::new(date, caps[4].parse().ok()?))
    });
    russian.chain(kyrgyz).chain(court).collect()
}

/// Первая дата в тексте.
pub fn find_date(text: &str) -> Option<NaiveDate> {
    static ANY: LazyLock<Regex> = LazyLock::new(|| Regex::new(DATE).unwrap());
    ANY.captures(text).and_then(|caps| date(&caps))
}

const DATE: &str = r"(\d{1,2})\s+([а-я]+)\s+(\d{4})";

fn date(caps: &Captures) -> Option<NaiveDate> {
    let month = MONTHS.iter().position(|m| *m == &caps[2])? as u32 + 1;
    NaiveDate::from_ymd_opt(caps[3].parse().ok()?, month, caps[1].parse().ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_laws_in_notes() {
        let note = "(В редакции Законов КР от 18 января 2022 года №4, 9 августа 2022 года N 89 , \
                    25 июля 2023 № 147, 31 февраля 2023 года № 1, 18 мая 2012-года № 59, \
                    2022-жылдын 18-январындагы №4)";
        let laws: Vec<String> = find_laws(note).iter().map(Law::to_string).collect();
        assert_eq!(
            laws,
            [
                "от 18 января 2022 года № 4",
                "от 9 августа 2022 года № 89",
                "от 25 июля 2023 года № 147",
                "от 18 мая 2012 года № 59",
                "от 18 января 2022 года № 4"
            ]
        );
    }

    #[test]
    fn finds_decrees_and_court_decisions() {
        let titles = |text| -> Vec<String> { find_laws(text).iter().map(Law::title).collect() };
        assert_eq!(
            titles(
                "(В редакции Закона КР от 1 марта 2010 года № 1, Декрета КР от 21 апреля 2010 года ВП №17)"
            ),
            [
                "Закон КР от 1 марта 2010 года № 1",
                "Декрет Временного Правительства КР от 21 апреля 2010 года № 17"
            ]
        );
        assert_eq!(
            find_laws("(В редакции Указа Президента КР, имеющего силу закона, от 23 октября 2007 года УП № 467 )")[0].title(),
            "Указ Президента КР, имеющий силу закона, от 23 октября 2007 года № 467"
        );
        assert_eq!(
            titles(
                "(В редакции Закона КР от 1 июля 2005 года № 2, Решения Конституционного суда КР от13 января 2006 года)"
            ),
            [
                "Закон КР от 1 июля 2005 года № 2",
                "Решение Конституционного суда КР от 13 января 2006 года"
            ]
        );
    }
}
