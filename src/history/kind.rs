//! Вид акта: папка и слова для сообщений. Чтобы собирать историю законов или указов, нужно
//! описать здесь их вид и выбрать его в `commands/load.rs`.

#[derive(Debug)]
pub struct ActKind {
    /// «Кодекс КР от ...», «Кодекс о ...»
    pub title: &'static str,
    /// Папка внутри `kg/`.
    pub folder: &'static str,
    /// Кто принимает такие акты.
    pub adopted_by: &'static str,
    /// «Заменяет прежний кодекс», «действует прежний кодекс».
    pub previous: &'static str,
    /// «Отменён, нового кодекса вместо него нет».
    pub no_successor: &'static str,
    /// «Сам коммит может быть о другом кодексе».
    pub about_another: &'static str,
}

pub static CODE: ActKind = ActKind {
    title: "Кодекс",
    folder: "kodeksy",
    adopted_by: super::names::PARLIAMENT,
    previous: "прежний кодекс",
    no_successor: "нового кодекса вместо него нет",
    about_another: "о другом кодексе",
};
