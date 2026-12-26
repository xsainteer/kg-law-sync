//! Имена: папки и теги латиницей, авторы коммитов.

use chrono::NaiveDate;

use super::exceptions::{self, current_title, former_parliament};
use super::{ActHistory, Person};
use crate::law::{Kind, Law};

/// `trudovoy-kodeks-2004`
pub fn version_tag(act: &ActHistory) -> String {
    let year = act.adopted.format("%Y");
    format!("{}-{year}", slug(&short_title(act)))
}

/// `Кодекс КР ... "Уголовный кодекс Кыргызской Республики"` -> «Уголовный кодекс»,
/// `Кодекс КР ... "О неналоговых доходах"` -> «Кодекс о неналоговых доходах».
pub fn short_title(act: &ActHistory) -> String {
    if act.kind.single {
        return act.kind.title.to_string();
    }
    let title = quoted_title(&act.name);
    let title = title.as_str();
    // «Уголовный кодекс Кыргызской Республики от 1 октября 1997 года № 68»
    let title = match title.rsplit_once(" от ") {
        Some((title, date)) if date.trim_start().starts_with(|c: char| c.is_ascii_digit()) => title,
        _ => title,
    };
    let mut title = title.to_string();
    // «О внутренней миграции в Кыргызской Республике». У кодексов не убирается: папка
    // kodeks-o-vyborakh-v-kyrgyzskoy-respublike уже опубликована.
    if act.kind.is_law() {
        for suffix in [" в Кыргызской Республике", " в Республике Кыргызстан"]
        {
            title = title.trim_end_matches(suffix).to_string();
        }
    }
    for country in [
        "Кыргызской Республики",
        "Киргизской ССР",
        "Республики Кыргызстан",
    ] {
        title = title.replace(&format!(" {country}"), "");
    }
    let title = title
        .trim_end_matches(" КР")
        .replace(" Кодекс", " кодекс")
        .replace(", Часть", " Часть")
        .replace(" Часть", ", часть");
    match title.strip_prefix("О") {
        Some(rest) if rest.starts_with([' ', 'б']) => format!("{} о{rest}", act.kind.title),
        _ => title.trim().to_string(),
    }
}

/// Название в кавычках из полного: `Закон КР от ... "О внутренней миграции"`. Пробелы
/// на сайте бывают двойными и стоят внутри кавычек.
pub fn quoted_title(name: &str) -> String {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let title = match name.split_once(['"', '«']) {
        Some((_, rest)) => rest
            .rsplit_once(['"', '»'])
            .map_or(rest, |(title, _)| title),
        None => &name,
    };
    title.trim().to_string()
}

/// Одна папка — один кодекс, даже если новый назвали иначе. Закон того же названия тоже
/// занимает папку прежнего.
pub fn act_dir(act: &ActHistory) -> String {
    if act.kind.single {
        return format!("kg/{}", act.kind.folder);
    }
    let title = short_title(act);
    let mut title = current_title(&title);
    // «Закон о внутренней миграции» лежит в kg/zakony/o-vnutrenney-migratsii
    if act.kind.is_law() {
        title = title
            .strip_prefix(act.kind.title)
            .map_or(title, str::trim_start);
    }
    format!("kg/{}/{}", act.kind.folder, shortened(&slug(title)))
}

/// Длинные названия обрезаются по целым словам: Windows не открывает пути длиннее 260 знаков.
fn shortened(slug: &str) -> String {
    const MAX: usize = 80;
    if slug.len() <= MAX {
        return slug.to_string();
    }
    let cut = slug[..=MAX].rfind('-').unwrap_or(MAX);
    slug[..cut].to_string()
}

fn slug(text: &str) -> String {
    let mut out = String::new();
    for c in text.to_lowercase().chars() {
        match transliterate(c) {
            Some(latin) => out.push_str(latin),
            None if c.is_ascii_alphanumeric() => out.push(c),
            None if !out.is_empty() && !out.ends_with('-') => out.push('-'),
            None => {}
        }
    }
    out.trim_end_matches('-').to_string()
}

fn transliterate(c: char) -> Option<&'static str> {
    Some(match c {
        'а' => "a",
        'б' => "b",
        'в' => "v",
        'г' => "g",
        'д' => "d",
        'е' | 'э' => "e",
        'ё' => "yo",
        'ж' => "zh",
        'з' => "z",
        'и' => "i",
        'й' | 'ы' => "y",
        'к' => "k",
        'л' => "l",
        'м' => "m",
        'н' | 'ң' => "n",
        'о' | 'ө' => "o",
        'п' => "p",
        'р' => "r",
        'с' => "s",
        'т' => "t",
        'у' | 'ү' => "u",
        'ф' => "f",
        'х' => "kh",
        'ц' => "ts",
        'ч' => "ch",
        'ш' => "sh",
        'щ' => "shch",
        'ю' => "yu",
        'я' => "ya",
        'ь' | 'ъ' => "",
        _ => return None,
    })
}

pub const PARLIAMENT: &str = "Жогорку Кенеш Кыргызской Республики";

/// Название парламента на день закона: до 5 мая 1993 года — прежнее, см. `exceptions.rs`.
fn parliament(date: NaiveDate) -> &'static str {
    former_parliament(date).map_or(PARLIAMENT, |former| former.name)
}
pub const REFERENDUM: &str = "Референдум (всенародное голосование)";

/// Кто принял кодекс. Сайту здесь верить нельзя: у кодекса о выборах указано «Правительство»,
/// у Налогового 1996 года — «Президент», у советских — «Прочие органы».
pub fn adopting_body(act: &ActHistory) -> Person {
    body(if act.is_soviet() {
        "Верховный Совет Киргизской ССР"
    } else {
        exceptions::adopted_by(&act.code).unwrap_or(match act.kind.adopted_by {
            PARLIAMENT => parliament(act.adopted),
            body => body,
        })
    })
}

/// Кто внёс изменение и кто его подписал.
pub fn amending_bodies(law: Law) -> (Person, Person) {
    match law.kind {
        Kind::Law if exceptions::referendum(law).is_some() => (body(REFERENDUM), president()),
        Kind::Law => (body(parliament(law.date)), president()),
        Kind::Decree => {
            let government = body("Временное Правительство Кыргызской Республики");
            (government.clone(), government)
        }
        Kind::Court => {
            let court = body("Конституционный суд Кыргызской Республики");
            (court.clone(), court)
        }
        Kind::PresidentDecree => (president(), president()),
    }
}

/// Домен .invalid не может существовать, поэтому GitHub не привяжет коммиты к чужому аккаунту.
pub fn body(name: &str) -> Person {
    let short = name.trim().trim_end_matches("Кыргызской Республики");
    Person {
        name: name.trim().to_string(),
        email: format!("{}@laws.invalid", slug(short)),
    }
}

pub fn president() -> Person {
    body("Президент Кыргызской Республики")
}

pub fn robot() -> Person {
    Person {
        name: "kg-law-sync".to_string(),
        email: "kg-law-sync@laws.invalid".to_string(),
    }
}
