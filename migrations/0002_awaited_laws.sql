-- Законы, которые мы застали со статусом «Не вступил в силу». Сайт хранит только текущий
-- статус; без этой таблицы после его смены пометки pending исчезли бы и из старых коммитов.
CREATE TABLE awaited_laws (
    document_code INTEGER PRIMARY KEY,
    name          TEXT NOT NULL,
    in_force_seen TEXT                   -- день, когда впервые увидели другой статус
) STRICT;

INSERT OR IGNORE INTO awaited_laws (document_code, name)
SELECT r.value ->> 'documentCode', r.value ->> 'nameRu'
FROM acts, json_each(acts.raw_json, '$.documentReferences') AS r
WHERE r.value ->> '$.status.nameRus' = 'Не вступил в силу' AND r.value ->> 'nameRu' IS NOT NULL;
