-- Законопроекты с kenesh.kg: кто внёс закон и когда прошли чтения.
CREATE TABLE bills (
    id        INTEGER PRIMARY KEY,
    name      TEXT NOT NULL,
    initiator TEXT NOT NULL,
    signed    TEXT,                      -- ISO, если проект подписан Президентом
    card      TEXT                       -- ответ /api/sed/docs/{id} как есть; только для наших законов
) STRICT;

-- Голосования Жогорку Кенеша 2016-2020 годов, собранные Kloop: в описаниях назван инициатор.
CREATE TABLE votes (
    id          INTEGER PRIMARY KEY,
    date        TEXT NOT NULL,
    description TEXT NOT NULL
) STRICT;
