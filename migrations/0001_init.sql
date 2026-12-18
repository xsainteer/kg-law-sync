CREATE TABLE acts (
    code          TEXT PRIMARY KEY,      -- код на сайте: 3-45
    document_code INTEGER NOT NULL,      -- внутренний числовой код: 230021083
    kind          TEXT,
    number        TEXT,
    name_ru       TEXT,
    name_ky       TEXT,
    authority     TEXT,
    date_adopted  TEXT,                  -- ISO, YYYY-MM-DD
    status        TEXT,
    raw_json      TEXT NOT NULL,         -- ответ GetDocument как есть
    fetched_at    TEXT NOT NULL
) STRICT;

CREATE TABLE editions (
    id           INTEGER PRIMARY KEY,    -- editionId на сайте
    act_code     TEXT NOT NULL REFERENCES acts (code),
    edition_code INTEGER NOT NULL,       -- порядок редакций: 10, 20, 30...
    name         TEXT NOT NULL,          -- "14.11.2025 № 257"
    date         TEXT NOT NULL,          -- ISO, из name
    UNIQUE (act_code, edition_code)
) STRICT;

-- Версии текста одной редакции. Обычно строка одна; новая появляется, если Минюст
-- поправил текст старой редакции задним числом. Действует строка с наибольшим id.
CREATE TABLE edition_texts (
    id         INTEGER PRIMARY KEY,
    edition_id INTEGER NOT NULL REFERENCES editions (id),
    lang       TEXT NOT NULL,
    -- Хэш именно HTML, а не ответа целиком: в ответ сайт подставляет id последней
    -- редакции акта, поэтому сырой JSON старых редакций меняется с каждой новой.
    sha256     TEXT NOT NULL,
    html       TEXT NOT NULL,
    fetched_at TEXT NOT NULL
) STRICT;

CREATE INDEX edition_texts_lookup ON edition_texts (edition_id, lang, id);
