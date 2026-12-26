-- 0031: „Später sortieren“.
--
-- Die Liste ergibt sich aus den Einträgen (sorting.rs). Gespeichert wird nur, welche
-- Dateien absichtlich ohne Dokumentart bleiben („passt so“).

ALTER TABLE entries ADD COLUMN sort_accepted INTEGER NOT NULL DEFAULT 0
    CHECK (sort_accepted IN (0, 1));

-- Für die Zahl im Menü, die jede Seite zeigt. Die Bedingung steht wortgleich in
-- sorting.rs, sonst nutzt SQLite den Index nicht.
CREATE INDEX entries_unsorted ON entries (space_id, id)
    WHERE kind = 'file' AND (filed_at IS NULL OR doc_type_id IS NULL);
DROP INDEX entries_unfiled;
