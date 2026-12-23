//! Исключения, которых нельзя вывести из текстов сайта. Новое исключение добавляется сюда.

use chrono::NaiveDate;

use crate::law::Law;

/// Кодекс, который назвали иначе, остаётся в папке нынешнего: прежнее название -> нынешнее.
const RENAMED: [(&str, &str); 4] = [
    (
        "Кодекс об административных правонарушениях",
        "Кодекс о правонарушениях",
    ),
    (
        "Кодекс об административной ответственности",
        "Кодекс о правонарушениях",
    ),
    ("Кодекс о нарушениях", "Кодекс о правонарушениях"),
    ("Кодекс о браке и семье", "Семейный кодекс"),
];

/// Дни вступления в силу, которых нет в шапке: код акта -> год, месяц, день.
const IN_FORCE: [(&str, (i32, u32, u32)); 1] = [
    // Налоговый кодекс 2008 года: срок в статье 1 закона № 231 от 17.10.2008.
    ("3-40", (2009, 1, 1)),
];

/// Кто принял акт, если не тот, кто обычно принимает акты этого вида.
const ADOPTED_BY: [(&str, &str); 1] = [
    // Конституция 1993 года: «Принята на двенадцатой сессии Верховного Совета».
    ("1-1", "Верховный Совет Республики Кыргызстан"),
];

/// Прежнее название парламента. Сайт в карточках законов пишет нынешнее, «Жогорку Кенеш»,
/// даже у законов 1991 года, а в их тексте: «Введен в действие постановлением Верховного
/// Совета Республики Кыргызстан». Переименовала его Конституция 5 мая 1993 года; созыв тот же,
/// поэтому номера законов и в 1994 году вида `1372-XII`.
pub struct FormerName {
    pub name: &'static str,
    /// С этого дня название другое.
    pub until: NaiveDate,
    /// Абзац в сообщении коммита.
    pub explanation: &'static str,
}

pub const FORMER_PARLIAMENT: FormerName = FormerName {
    name: "Верховный Совет Республики Кыргызстан",
    until: NaiveDate::from_ymd_opt(1993, 5, 5).unwrap(),
    explanation: "Автор — Верховный Совет Республики Кыргызстан: так назывался парламент \
                  до Конституции 5 мая 1993 года \
                  (https://cbd.minjust.gov.kg/1-1/edition/989117/ru), так он назван и \
                  в законах того времени. В карточке закона на сайте указано нынешнее \
                  название, Жогорку Кенеш.",
};

/// Прежнее название парламента, если закон принят до переименования.
pub fn former_parliament(date: NaiveDate) -> Option<&'static FormerName> {
    (date < FORMER_PARLIAMENT.until).then_some(&FORMER_PARLIAMENT)
}

/// Конституции и их изменения, принятые референдумом: закон -> день голосования. У самих
/// Конституций 2010 и 2021 годов номера нет. 2003, 2007, 2010, 2016 и 2021 годы — по шапкам
/// редакций. О 1996 и 1998 годах на сайте не сказано; референдумы прошли 10.02.1996 и
/// 17.10.1998.
type Ymd = (i32, u32, u32);

const REFERENDUMS: [(Ymd, u32, Ymd); 7] = [
    ((1996, 2, 16), 1, (1996, 2, 10)),
    ((1998, 10, 21), 134, (1998, 10, 17)),
    ((2003, 2, 18), 40, (2003, 2, 2)),
    ((2007, 10, 23), 157, (2007, 10, 21)),
    ((2010, 6, 27), 0, (2010, 6, 27)),
    ((2016, 12, 28), 218, (2016, 12, 11)),
    ((2021, 5, 5), 0, (2021, 4, 11)),
];

/// Решение суда, которое вернуло прежнюю редакцию. Своей редакции на сайте у него нет.
pub struct Restoration {
    pub code: &'static str,
    pub decided: Ymd,
    /// Дата редакции, текст которой снова действует.
    pub restored: Ymd,
    pub explanation: &'static str,
    pub source: &'static str,
}

const RESTORATIONS: [Restoration; 1] = [Restoration {
    code: "1-1",
    decided: (2007, 9, 14),
    restored: (2003, 2, 18),
    explanation: "Отменено действие законов «О новой редакции Конституции Кыргызской Республики» \
        от 9 ноября 2006 года № 180 и от 15 января 2007 года № 2 (принят Жогорку Кенешем \
        30 декабря 2006 года): Жогорку Кенеш принял их без заключения Конституционного суда, \
        а Конституцию, принятую референдумом, можно менять только референдумом. \
        Снова действует редакция от 18 февраля 2003 года.\n\
        Отдельной редакции на сайте Минюста нет, текст взят из редакции 2003 года.",
    source: "https://constsot.kg/wp-content/uploads/2026/03/ot-14-sentyabrya-2007-goda.pdf",
}];

pub fn restorations(code: &str) -> impl Iterator<Item = (NaiveDate, NaiveDate)> + '_ {
    let ymd = |(y, m, d): Ymd| NaiveDate::from_ymd_opt(y, m, d);
    RESTORATIONS
        .iter()
        .filter(move |r| r.code == code)
        .filter_map(move |r| Some((ymd(r.decided)?, ymd(r.restored)?)))
}

/// Решение суда о возврате прежней редакции, если `law` — оно.
pub fn restoration(law: Law) -> Option<&'static Restoration> {
    let ymd = |(y, m, d): Ymd| NaiveDate::from_ymd_opt(y, m, d);
    let court = law.kind == crate::law::Kind::Court;
    RESTORATIONS
        .iter()
        .find(|r| court && ymd(r.decided) == Some(law.date))
}

pub fn adopted_by(code: &str) -> Option<&'static str> {
    let found = ADOPTED_BY.iter().find(|(act, _)| *act == code);
    found.map(|(_, body)| *body)
}

/// День референдума, которым принят закон.
pub fn referendum(law: Law) -> Option<NaiveDate> {
    let ymd = |(y, m, d): Ymd| NaiveDate::from_ymd_opt(y, m, d);
    REFERENDUMS
        .iter()
        .find(|(date, number, _)| ymd(*date) == Some(law.date) && *number == law.number)
        .and_then(|(_, _, voted)| ymd(*voted))
}

pub fn current_title(title: &str) -> &str {
    let renamed = RENAMED.iter().find(|(old, _)| *old == title);
    renamed.map_or(title, |(_, new)| new)
}

pub fn in_force(code: &str) -> Option<NaiveDate> {
    let (_, (year, month, day)) = IN_FORCE.iter().find(|(act, _)| *act == code)?;
    NaiveDate::from_ymd_opt(*year, *month, *day)
}
