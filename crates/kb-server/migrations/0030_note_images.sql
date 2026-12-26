-- 0030: Welche Notiz zeigt welche Datei als Bild?
--
-- Abgeleitet aus dem Text der Notiz und bei jedem Speichern neu geschrieben
-- (notes.rs). Ältere Notizen konnten keine Bilder zeigen, also fehlt hier nichts.
-- Eine Zeile gibt keine Rechte: Jede Seite prüft beide Einträge selbst.

CREATE TABLE note_images (
    note_id  INTEGER NOT NULL REFERENCES notes (entry_id) ON DELETE CASCADE,
    entry_id INTEGER NOT NULL REFERENCES entries (id) ON DELETE CASCADE,
    PRIMARY KEY (note_id, entry_id)
) STRICT, WITHOUT ROWID;

CREATE INDEX note_images_by_entry ON note_images (entry_id);
