-- 0032: Welche Notiz verlinkt welche andere?
--
-- Abgeleitet aus dem Text der Notiz und nur über Trigger gepflegt, wie die Bilder
-- (0030). `kb_note_links` (search.rs) liefert die Nummern als JSON-Liste und liest den
-- Text genauso wie die Anzeige. Eine Zeile gibt keine Rechte: Jede Seite prüft beide
-- Notizen selbst. Verweise auf sich selbst zählen nicht.

CREATE TABLE note_links (
    note_id   INTEGER NOT NULL REFERENCES notes (entry_id) ON DELETE CASCADE,
    target_id INTEGER NOT NULL REFERENCES entries (id) ON DELETE CASCADE,
    PRIMARY KEY (note_id, target_id)
) STRICT, WITHOUT ROWID;

CREATE INDEX note_links_by_target ON note_links (target_id);

CREATE TRIGGER note_links_insert AFTER INSERT ON notes
BEGIN
    INSERT INTO note_links (note_id, target_id)
    SELECT NEW.entry_id, e.id FROM json_each(kb_note_links(NEW.body)) j
    JOIN entries e ON e.id = j.value AND e.kind = 'note' AND e.id <> NEW.entry_id;
END;

CREATE TRIGGER note_links_update AFTER UPDATE OF body ON notes
BEGIN
    DELETE FROM note_links WHERE note_id = NEW.entry_id;
    INSERT INTO note_links (note_id, target_id)
    SELECT NEW.entry_id, e.id FROM json_each(kb_note_links(NEW.body)) j
    JOIN entries e ON e.id = j.value AND e.kind = 'note' AND e.id <> NEW.entry_id;
END;

-- Bestand aufnehmen: Von Hand geschriebene Links auf Notizen gab es schon.
INSERT INTO note_links (note_id, target_id)
SELECT n.entry_id, e.id FROM notes n, json_each(kb_note_links(n.body)) j
JOIN entries e ON e.id = j.value AND e.kind = 'note' AND e.id <> n.entry_id;
