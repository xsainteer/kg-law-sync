//! Вид акта: папка и слова для сообщений. Чтобы собирать историю указов, нужно описать здесь
//! их вид и выбрать его в `of`.

#[derive(Debug)]
pub struct ActKind {
    /// «Кодекс КР от ...», «Кодекс о ...»
    pub title: &'static str,
    /// Папка внутри `kg/`.
    pub folder: &'static str,
    /// Конституция одна, поэтому лежит прямо в своей папке, без подпапки по названию.
    pub single: bool,
    /// Тег на последнюю версию прежнего акта. У законов их были бы сотни, поэтому только у
    /// кодексов и Конституций.
    pub tagged: bool,
    /// Кто принимает такие акты.
    pub adopted_by: &'static str,
    /// «Отменён, нового кодекса вместо него нет».
    pub no_successor: &'static str,
    /// «Сам коммит может быть о другом кодексе».
    pub about_another: &'static str,
    /// Формы слов: у кодекса мужской род, у Конституции женский.
    pub words: Words,
}

#[derive(Debug)]
pub struct Words {
    /// «изменения в Уголовный кодекс», «изменения в Конституцию»; у кодексов — само название.
    pub title_acc: Option<&'static str>,
    /// «действует прежний кодекс», «удалён прежний кодекс»
    pub previous: &'static str,
    /// «заменяет прежний кодекс»
    pub previous_acc: &'static str,
    /// «последняя версия прежнего кодекса»
    pub previous_gen: &'static str,
    /// «не приписывал прежнему совпадающие строки»
    pub previous_dat: &'static str,
    /// «`git blame` нового кодекса»
    pub new_gen: &'static str,
    pub removed: &'static str,
    pub replaced: &'static str,
    pub repealed: &'static str,
    /// «прежний кодекс, утративший силу»
    pub repealed_participle: &'static str,
    pub it: &'static str,
}

pub static CODE: ActKind = ActKind {
    title: "Кодекс",
    folder: "kodeksy",
    single: false,
    tagged: true,
    adopted_by: super::names::PARLIAMENT,
    no_successor: "нового кодекса вместо него нет",
    about_another: "о другом кодексе",
    words: Words {
        title_acc: None,
        previous: "прежний кодекс",
        previous_acc: "прежний кодекс",
        previous_gen: "прежнего кодекса",
        previous_dat: "прежнему",
        new_gen: "нового кодекса",
        removed: "удалён",
        replaced: "заменён",
        repealed: "отменён",
        repealed_participle: "утративший",
        it: "его",
    },
};

/// Новые Конституции 2010 и 2021 годов приняты референдумом. Кто принял прежние, указано
/// в `exceptions.rs`.
pub static CONSTITUTION: ActKind = ActKind {
    title: "Конституция",
    folder: "konstitutsiya",
    single: true,
    tagged: true,
    adopted_by: super::names::REFERENDUM,
    no_successor: "новой Конституции вместо неё нет",
    about_another: "о другом акте",
    words: Words {
        title_acc: Some("Конституцию"),
        previous: "прежняя Конституция",
        previous_acc: "прежнюю Конституцию",
        previous_gen: "прежней Конституции",
        previous_dat: "прежней",
        new_gen: "новой Конституции",
        removed: "удалена",
        replaced: "заменена",
        repealed: "отменена",
        repealed_participle: "утратившую",
        it: "её",
    },
};

pub static LAW: ActKind = ActKind {
    title: "Закон",
    folder: "zakony",
    single: false,
    tagged: false,
    adopted_by: super::names::PARLIAMENT,
    no_successor: "нового закона вместо него нет",
    about_another: "о другом законе",
    words: Words {
        title_acc: None,
        previous: "прежний закон",
        previous_acc: "прежний закон",
        previous_gen: "прежнего закона",
        previous_dat: "прежнему",
        new_gen: "нового закона",
        removed: "удалён",
        replaced: "заменён",
        repealed: "отменён",
        repealed_participle: "утративший",
        it: "его",
    },
};

/// Вид акта по коду на сайте: `1-` — Конституции, `4-` — законы, `3-` и старые числовые —
/// кодексы.
pub fn of(code: &str) -> &'static ActKind {
    if code.starts_with("1-") {
        &CONSTITUTION
    } else if code.starts_with("4-") {
        &LAW
    } else {
        &CODE
    }
}

impl ActKind {
    pub fn is_law(&self) -> bool {
        std::ptr::eq(self, &LAW)
    }
}

/// «удалён» -> «Удалён»
pub fn capitalized(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}
