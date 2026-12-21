//! Имена: папки и теги латиницей, авторы коммитов.

use super::exceptions::{self, current_title};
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
    let name = act.name.split_whitespace().collect::<Vec<_>>().join(" ");
    let title = match name.split_once(['"', '«']) {
        Some((_, rest)) => rest
            .rsplit_once(['"', '»'])
            .map_or(rest, |(title, _)| title),
        None => &name,
    };
    // «Уголовный кодекс Кыргызской Республики от 1 октября 1997 года № 68»
    let title = match title.rsplit_once(" от ") {
        Some((title, date)) if date.trim_start().starts_with(|c: char| c.is_ascii_digit()) => title,
        _ => title,
    };
    let mut title = title.to_string();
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

/// Одна папка — один кодекс, даже если новый назвали иначе.
pub fn act_dir(act: &ActHistory) -> String {
    if act.kind.single {
        return format!("kg/{}", act.kind.folder);
    }
    let title = short_title(act);
    format!("kg/{}/{}", act.kind.folder, slug(current_title(&title)))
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
pub const REFERENDUM: &str = "Референдум (всенародное голосование)";

/// Кто принял кодекс. Сайту здесь верить нельзя: у кодекса о выборах указано «Правительство»,
/// у Налогового 1996 года — «Президент», у советских — «Прочие органы».
pub fn adopting_body(act: &ActHistory) -> Person {
    body(if act.is_soviet() {
        "Верховный Совет Киргизской ССР"
    } else {
        exceptions::adopted_by(&act.code).unwrap_or(act.kind.adopted_by)
    })
}

/// Кто внёс изменение и кто его подписал.
pub fn amending_bodies(law: Law) -> (Person, Person) {
    match law.kind {
        Kind::Law if exceptions::referendum(law).is_some() => (body(REFERENDUM), president()),
        Kind::Law => (body(PARLIAMENT), president()),
        Kind::Decree => {
            let government = body("Временное Правительство Кыргызской Республики");
            (government.clone(), government)
        }
        Kind::Court => {
            let court = body("Конституционный суд Кыргызской Республики");
            (court.clone(), court)
        }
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
