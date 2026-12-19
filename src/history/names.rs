//! Имена: папки и теги латиницей, авторы коммитов.

use super::{ActHistory, Person};

/// `trudovoy-kodeks-2004`
pub fn version_tag(act: &ActHistory) -> String {
    let year = act.editions[0].date.format("%Y");
    format!("{}-{year}", slug(&short_title(act)))
}

/// `Кодекс КР ... "Уголовный кодекс Кыргызской Республики"` -> «Уголовный кодекс».
pub fn short_title(act: &ActHistory) -> String {
    let quoted = act
        .name
        .split_once(['"', '«'])
        .map(|(_, rest)| rest.trim_end().trim_end_matches(['"', '»']));
    let title = quoted.unwrap_or(&act.name);
    // «Уголовный кодекс Кыргызской Республики от 1 октября 1997 года № 68»
    let title = match title.rsplit_once(" от ") {
        Some((title, date)) if date.starts_with(|c: char| c.is_ascii_digit()) => title,
        _ => title,
    };
    title
        .trim_end_matches("Кыргызской Республики")
        .trim_end_matches(" КР")
        .trim()
        .to_string()
}

pub fn act_dir(act: &ActHistory) -> String {
    format!("kg/kodeksy/{}", slug(&short_title(act)))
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
