-- Все акты и редакции сайта по его карте. Вид акта в ней не указан, он есть только в карточке.
CREATE TABLE catalog (
    edition_id INTEGER PRIMARY KEY,
    act_code   TEXT NOT NULL,
    map_file   INTEGER NOT NULL          -- номер файла карты, чтобы не качать прочитанные снова
) STRICT;

CREATE INDEX catalog_act ON catalog (act_code);
