//! Кто внёс закон. Общего номера у закона и законопроекта нет, поэтому сверяем дату подписания
//! и название. Если подходит несколько проектов, не выбираем ни одного: лучше без имени, чем
//! с чужим.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use anyhow::Result;
use chrono::{NaiveDate, TimeDelta};
use regex::Regex;

use crate::kenesh::{Bill, VOTES_PAGE, Vote, readings};
use crate::law::Law;

/// Закон из нашей истории.
#[derive(Debug, Clone)]
pub struct LawTitle {
    pub law: Law,
    /// «О внесении изменений в Трудовой кодекс Кыргызской Республики»; бывает неизвестно.
    pub title: Option<String>,
    /// Какие кодексы закон меняет: «Уголовный кодекс».
    pub codes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Initiative {
    pub initiator: String,
    /// Когда проект приняли в чтениях; известно только по kenesh.kg.
    pub readings: Vec<NaiveDate>,
    pub source: String,
}

/// Проекты, найденные на kenesh.kg: закон -> проект.
pub fn match_bills<'a>(laws: &[LawTitle], bills: &'a [Bill]) -> BTreeMap<Law, &'a Bill> {
    let mut found = BTreeMap::new();
    for law in laws {
        let signed: Vec<&Bill> = bills
            .iter()
            .filter(|b| b.signed == Some(law.law.date))
            .collect();
        if let Some(bill) = find_bill(law, &signed) {
            found.insert(law.law, bill);
        }
    }
    drop_shared(found, |bill| bill.id)
}

/// Инициаторы по обоим источникам; kenesh.kg точнее, поэтому он главнее.
pub fn find(
    laws: &[LawTitle],
    bills: &[Bill],
    votes: &[Vote],
) -> Result<BTreeMap<Law, Initiative>> {
    let mut found = match_votes(laws, votes);
    for (law, bill) in match_bills(laws, bills) {
        let Some(initiator) = clean_initiator(&bill.initiator) else {
            continue;
        };
        let readings = bill.card.as_deref().map(readings).transpose()?;
        found.insert(
            law,
            Initiative {
                initiator,
                readings: readings.unwrap_or_default(),
                source: format!("https://kenesh.kg/api/sed/docs/{}", bill.id),
            },
        );
    }
    Ok(found)
}

const SIMILAR: f64 = 0.85;
const MARGIN: f64 = 0.05;

fn find_bill<'a>(law: &LawTitle, signed: &[&'a Bill]) -> Option<&'a Bill> {
    let title = words(law.title.as_deref()?);
    if !is_generic(&title) {
        let mut scored: Vec<(f64, &Bill)> = signed
            .iter()
            .map(|b| (similarity(&title, &words(&b.name)), *b))
            .collect();
        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        let (best, bill) = *scored.first()?;
        let second = scored.get(1).map_or(0.0, |s| s.0);
        return (best >= SIMILAR && best - second >= MARGIN).then_some(bill);
    }
    // «О внесении изменений в некоторые законодательные акты» — так зовут десятки законов.
    // На kenesh.kg в скобках бывает список актов, ищем в нём свой кодекс.
    let same: Vec<&Bill> = signed
        .iter()
        .copied()
        .filter(|b| is_generic(&words(b.name.split('(').next().unwrap_or_default())))
        .collect();
    let ours: Vec<&Bill> = same
        .iter()
        .copied()
        .filter(|b| law.codes.iter().all(|code| mentions(&b.name, code)))
        .collect();
    // Проект без списка тоже мог быть нашим.
    let all_listed = same.iter().all(|b| b.name.contains('('));
    match ours[..] {
        [bill] if all_listed => Some(bill),
        _ => None,
    }
}

/// «О внесении дополнений и изменений в некоторые законодательные акты» и ничего больше.
fn is_generic(title: &BTreeSet<String>) -> bool {
    const STEMS: [&str; 6] = ["внесен", "измене", "дополн", "некото", "законо", "акты"];
    title.iter().all(|word| STEMS.contains(&word.as_str()))
}

/// Голосования за проект с тем же названием незадолго до подписания.
fn match_votes(laws: &[LawTitle], votes: &[Vote]) -> BTreeMap<Law, Initiative> {
    const LONGEST_WAY: TimeDelta = TimeDelta::days(200);
    static INITIATOR: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\(инициатор\p{L}*(?:\s+законопроекта)?\s*[–-]\s*([^()]+)\)").unwrap()
    });
    static DETAILS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\(\s*(первое|второе|третье|четвертое|инициатор|решение)").unwrap()
    });
    let mut found = BTreeMap::new();
    for law in laws {
        let Some(title) = &law.title else { continue };
        let title = words(title);
        if is_generic(&title) {
            continue;
        }
        let mut scored: Vec<(f64, String)> = Vec::new();
        for vote in votes {
            let before = law.law.date - vote.date;
            if before < TimeDelta::zero() || before > LONGEST_WAY {
                continue;
            }
            let name = DETAILS.splitn(&vote.description, 2).next();
            let initiator = INITIATOR.captures(&vote.description);
            if let Some(initiator) = initiator.and_then(|c| clean_initiator(&c[1])) {
                let score = similarity(&title, &words(name.unwrap_or_default()));
                scored.push((score, initiator));
            }
        }
        let best = scored.iter().map(|s| s.0).fold(0.0, f64::max);
        if best < SIMILAR {
            continue;
        }
        // Один проект голосуют несколько раз; разные инициаторы — значит, проекты разные.
        let initiators: BTreeSet<&String> = scored
            .iter()
            .filter(|s| best - s.0 < MARGIN)
            .map(|s| &s.1)
            .collect();
        if let [initiator] = initiators.into_iter().collect::<Vec<_>>()[..] {
            found.insert(
                law.law,
                Initiative {
                    initiator: initiator.clone(),
                    readings: Vec::new(),
                    source: VOTES_PAGE.to_string(),
                },
            );
        }
    }
    drop_shared(found, |i| i.initiator.clone())
}

/// Один проект у двух законов — хотя бы у одного он чужой, поэтому не берём оба.
fn drop_shared<T, K: Ord>(found: BTreeMap<Law, T>, key: impl Fn(&T) -> K) -> BTreeMap<Law, T> {
    let mut count: BTreeMap<K, usize> = BTreeMap::new();
    for item in found.values() {
        *count.entry(key(item)).or_default() += 1;
    }
    found
        .into_iter()
        .filter(|(_, item)| count[&key(item)] == 1)
        .collect()
}

/// До 2021 года у правительственных проектов вместо имени стоит постановление:
/// «795 от 26.11.2012г.».
fn clean_initiator(text: &str) -> Option<String> {
    static DECREE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)^(?:правительство\D*)?№?\s*(\d+(?:-\p{L}+)?)\s*от\s*(\d{1,2}\.\d{1,2}\.\d{2,4})\s*(?:г\.?)?$",
        )
        .unwrap()
    });
    let text = text.trim().trim_end_matches([',', ';']);
    if let Some(caps) = DECREE.captures(text) {
        return Some(format!(
            "Правительство Кыргызской Республики, постановление № {} от {}",
            &caps[1], &caps[2]
        ));
    }
    let names = ["депутаты ", "депутат "]
        .iter()
        .find_map(|prefix| text.strip_prefix(prefix))
        .unwrap_or(text)
        .trim();
    (!names.is_empty()).then(|| names.to_string())
}

/// Назван ли кодекс в любом падеже; «Уголовно-процессуальный кодекс» — не «Уголовный».
fn mentions(text: &str, code: &str) -> bool {
    let stems = code.split_whitespace().map(|word| {
        let stem: String = word.to_lowercase().chars().take(6).collect();
        format!(r"{}\p{{L}}*", regex::escape(&stem))
    });
    let pattern = stems.collect::<Vec<_>>().join(r"\s+");
    Regex::new(&pattern).is_ok_and(|re| re.is_match(&text.to_lowercase()))
}

/// Основы значимых слов названия: падежи, кавычки и «О проекте Закона» не мешают.
fn words(title: &str) -> BTreeSet<String> {
    static PREFIX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\W*(\d+\.\s*)?о\s+проекте\s+(конституционного\s+)?(закона|зкр)?").unwrap()
    });
    let title = title.to_lowercase().replace('ё', "е");
    PREFIX
        .replace(&title, "")
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() > 3)
        .filter(|w| !w.starts_with("кыргызск") && !w.starts_with("республик"))
        .map(|w| w.chars().take(6).collect())
        .collect()
}

fn similarity(a: &BTreeSet<String>, b: &BTreeSet<String>) -> f64 {
    let common = a.intersection(b).count() as f64;
    2.0 * common / (a.len() + b.len()).max(1) as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn law(date: &str, number: u32, title: &str, code: &str) -> LawTitle {
        LawTitle {
            law: Law {
                date: date.parse().unwrap(),
                number,
            },
            title: Some(title.into()),
            codes: vec![code.into()],
        }
    }

    fn bill(id: i64, date: &str, name: &str, initiator: &str) -> Bill {
        Bill {
            id,
            name: name.into(),
            initiator: initiator.into(),
            signed: date.parse().ok(),
            card: None,
        }
    }

    const SOME_ACTS: &str =
        "О внесении изменений в некоторые законодательные акты Кыргызской Республики";

    #[test]
    fn matches_by_date_and_title() {
        let day = "2026-11-06";
        let title = "О внесении изменения в Трудовой кодекс Кыргызской Республики";
        let laws = [law(day, 152, title, "Трудовой кодекс")];
        let ours = bill(
            1,
            day,
            "О проекте Закона «О внесении изменений в Трудовой кодекс КР»",
            "А",
        );
        let other = bill(
            2,
            day,
            "О проекте Закона «О внесении изменений в Уголовный кодекс КР»",
            "Б",
        );
        let late = bill(3, "2026-11-07", title, "В");
        let found = |bills: &[Bill]| find(&laws, bills, &[]).unwrap();
        let all = [ours.clone(), other.clone(), late.clone()];
        assert_eq!(found(&all)[&laws[0].law].initiator, "А");
        assert!(found(&[other, late]).is_empty());
        // Два одинаковых проекта за день не различить.
        assert!(found(&[ours.clone(), Bill { id: 4, ..ours }]).is_empty());
    }

    #[test]
    fn tells_generic_titles_by_listed_code() {
        let day = "2014-05-17";
        let laws = [law(day, 68, SOME_ACTS, "Уголовный кодекс")];
        let with = |id, acts: &str| bill(id, day, &format!("{SOME_ACTS} ({acts})"), "А");
        let procedural = with(1, "в Уголовно-процессуальный кодекс КР");
        let criminal = with(2, "в Уголовный кодекс КР, Закон КР «О милиции»");
        let ids = |bills: &[Bill]| -> Vec<i64> {
            match_bills(&laws, bills).values().map(|b| b.id).collect()
        };
        assert_eq!(ids(&[procedural.clone(), criminal.clone()]), [2]);
        assert!(ids(&[procedural, criminal, bill(3, day, SOME_ACTS, "Б")]).is_empty());
    }

    #[test]
    fn takes_initiator_from_votes_unless_ambiguous() {
        let title = "О внесении изменений в Трудовой кодекс Кыргызской Республики";
        let vote = |date: &str, initiator: &str| Vote {
            date: date.parse().unwrap(),
            description: format!("9. О проекте Закона «{title}» (второе чтение) ({initiator})"),
        };
        let decree = "инициатор – Правительство, постановление № 51 от 22.01.18";
        let one = law("2018-06-26", 62, title, "Трудовой кодекс");
        let laws = std::slice::from_ref(&one);
        let votes = [vote("2018-03-01", decree), vote("2018-04-18", decree)];
        assert_eq!(
            find(laws, &[], &votes).unwrap()[&one.law].initiator,
            "Правительство Кыргызской Республики, постановление № 51 от 22.01.18"
        );
        let deputies = vote(
            "2018-04-18",
            "инициаторы – депутаты Бекешев Д.Д., Алтыбаева А.Т.",
        );
        let mixed = [votes[0].clone(), deputies];
        assert!(find(laws, &[], &mixed).unwrap().is_empty());
        // Одно голосование не может относиться к двум законам.
        let two = law("2018-07-01", 70, title, "Трудовой кодекс");
        assert!(find(&[one.clone(), two], &[], &votes).unwrap().is_empty());
    }
}
