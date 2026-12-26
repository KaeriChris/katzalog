-- 0030: Welche Notiz zeigt welche Datei als Bild?
--
-- Abgeleitet aus dem Text der Notiz und nur über Trigger gepflegt. `kb_images`
-- (search.rs) liefert die Nummern als JSON-Liste und liest den Text genauso wie die
-- Anzeige. Eine Zeile gibt keine Rechte: Jede Seite prüft beide Einträge selbst.

CREATE TABLE note_images (
    note_id  INTEGER NOT NULL REFERENCES notes (entry_id) ON DELETE CASCADE,
    entry_id INTEGER NOT NULL REFERENCES entries (id) ON DELETE CASCADE,
    PRIMARY KEY (note_id, entry_id)
) STRICT, WITHOUT ROWID;

CREATE INDEX note_images_by_entry ON note_images (entry_id);

CREATE TRIGGER note_images_insert AFTER INSERT ON notes
BEGIN
    INSERT INTO note_images (note_id, entry_id)
    SELECT NEW.entry_id, e.id FROM json_each(kb_images(NEW.body)) j
    JOIN entries e ON e.id = j.value AND e.kind = 'file';
END;

CREATE TRIGGER note_images_update AFTER UPDATE OF body ON notes
BEGIN
    DELETE FROM note_images WHERE note_id = NEW.entry_id;
    INSERT INTO note_images (note_id, entry_id)
    SELECT NEW.entry_id, e.id FROM json_each(kb_images(NEW.body)) j
    JOIN entries e ON e.id = j.value AND e.kind = 'file';
END;

-- Bestand aufnehmen: Solche Verweise gab es schon, bisher als Link gezeigt.
INSERT INTO note_images (note_id, entry_id)
SELECT n.entry_id, e.id FROM notes n, json_each(kb_images(n.body)) j
JOIN entries e ON e.id = j.value AND e.kind = 'file';
