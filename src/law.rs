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

/// Порядок — по дате, в один день — по номеру.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Law {
    pub date: NaiveDate,
    pub number: u32,
}

impl fmt::Display for Law {
    /// «от 11 июня 2026 года № 87»
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let month = MONTHS[self.date.month0() as usize];
        let (day, year) = (self.date.day(), self.date.year());
        write!(f, "от {day} {month} {year} года № {}", self.number)
    }
}

/// Все законы, названные в тексте датой и номером.
pub fn find_laws(text: &str) -> Vec<Law> {
    // Пишут по-разному: «года № 87», «года N 87», «№4», иногда без слова «года».
    static LAW: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(&format!(r"{DATE}[\s-]*(?:года|г\.)?\s*(?:№|N)\s*(\d+)")).unwrap()
    });
    // В русский текст попадают и кыргызские ссылки: «2022-жылдын 18-январындагы №4».
    static KYRGYZ_LAW: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(\d{4})-жылдын\s+(\d{1,2})-([а-я]+)ындагы\s*(?:№|N)\s*(\d+)").unwrap()
    });
    let russian = LAW.captures_iter(text).filter_map(|caps| {
        Some(Law {
            date: date(&caps)?,
            number: caps[4].parse().ok()?,
        })
    });
    let kyrgyz = KYRGYZ_LAW.captures_iter(text).filter_map(|caps| {
        // «январь» -> «январында», «март» -> «мартында»: сравниваем без окончания.
        let month = MONTHS
            .iter()
            .position(|m| m.trim_end_matches(['а', 'я']) == &caps[3])?;
        Some(Law {
            date: NaiveDate::from_ymd_opt(
                caps[1].parse().ok()?,
                month as u32 + 1,
                caps[2].parse().ok()?,
            )?,
            number: caps[4].parse().ok()?,
        })
    });
    russian.chain(kyrgyz).collect()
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
}
