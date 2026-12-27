-- 0035: Eigene Felder je Dokumentart.
--
-- Welche Felder es gibt, legt der Admin fest. Ein Wert hängt am Eintrag und am
-- Feld, nicht an der Dokumentart des Eintrags: Ändert sich die, geht nichts
-- verloren, die Seite zeigt den Wert weiter. Wer den Eintrag lesen darf, sieht
-- alle seine Werte.

CREATE TABLE type_fields (
    id          INTEGER PRIMARY KEY,
    doc_type_id INTEGER NOT NULL REFERENCES doc_types (id) ON DELETE CASCADE,
    name        TEXT    NOT NULL COLLATE NOCASE CHECK (length(name) BETWEEN 1 AND 64),
    -- Steht mit dem Anlegen fest, sonst passten vorhandene Werte nicht mehr.
    kind        TEXT    NOT NULL CHECK (kind IN ('text', 'amount', 'number', 'date', 'choice')),
    -- Auswahl, je Zeile eine Möglichkeit; sonst leer.
    options     TEXT    NOT NULL DEFAULT '' CHECK ((kind = 'choice') = (options <> '')),
    -- Reihenfolge; Lücken sind erlaubt.
    position    INTEGER NOT NULL,
    created_at  INTEGER NOT NULL,
    UNIQUE (doc_type_id, name)
) STRICT;

CREATE TABLE entry_fields (
    entry_id INTEGER NOT NULL REFERENCES entries (id) ON DELETE CASCADE,
    field_id INTEGER NOT NULL REFERENCES type_fields (id) ON DELETE CASCADE,
    -- Einheitliche Schreibweise (fields.rs): Zahlen als 1234.56, Datum als JJJJ-MM-TT.
    value    TEXT    NOT NULL CHECK (length(value) BETWEEN 1 AND 200),
    PRIMARY KEY (entry_id, field_id)
) STRICT, WITHOUT ROWID;
CREATE INDEX entry_fields_by_field ON entry_fields (field_id);

-- Nummern werden nie wieder vergeben (0025).
INSERT INTO last_ids (name, id) VALUES ('type_fields', 0);
CREATE TRIGGER type_fields_new_id AFTER INSERT ON type_fields
BEGIN
    SELECT RAISE(ABORT, 'Nummer schon vergeben')
    WHERE NEW.id <= (SELECT id FROM last_ids WHERE name = 'type_fields');
    UPDATE last_ids SET id = NEW.id WHERE name = 'type_fields';
END;

-- Vorschläge zum Start, vom Admin änderbar.
INSERT INTO type_fields (id, doc_type_id, name, kind, position, created_at)
SELECT row_number() OVER (ORDER BY f.position), d.id, f.name, f.kind, f.position, unixepoch()
FROM (SELECT 1 AS position, 'Rechnung' AS art, 'Betrag' AS name, 'amount' AS kind
      UNION ALL SELECT 2, 'Rechnung', 'Firma', 'text'
      UNION ALL SELECT 3, 'Rechnung', 'Rechnungsnummer', 'text'
      UNION ALL SELECT 4, 'Vertrag', 'Vertragspartner', 'text'
      UNION ALL SELECT 5, 'Vertrag', 'Läuft bis', 'date') f
JOIN doc_types d ON d.name = f.art
ORDER BY f.position;

-- Suche: Die Werte zählen zu den Angaben (0017). Einträge ohne Werte behalten
-- genau den Text, der schon im Index steht.
DROP VIEW search_source;
CREATE VIEW search_source AS
SELECT e.id AS entry_id,
       kb_fold(e.title) AS title,
       coalesce((SELECT group_concat(kb_fold(t.tag), ' ' || char(10) || ' ')
                 FROM entry_tags t WHERE t.entry_id = e.id), '') AS tags,
       kb_fold(coalesce(e.file_name, '')) || ' ' || char(10) || ' '
           || kb_fold(coalesce(e.sender, '')) || ' ' || char(10) || ' '
           || kb_date(coalesce(e.doc_date, date(e.created_at, 'unixepoch')))
           || coalesce((SELECT group_concat(' ' || char(10) || ' ' || kb_field(f.kind, v.value), '')
                        FROM entry_fields v JOIN type_fields f ON f.id = v.field_id
                        WHERE v.entry_id = e.id), '') AS details,
       kb_fold(coalesce(e.note, '')) AS note
FROM entries e;

CREATE TRIGGER search_fields_insert AFTER INSERT ON entry_fields
BEGIN
  UPDATE search_entries SET details = (SELECT details FROM search_source WHERE entry_id = NEW.entry_id)
  WHERE rowid = NEW.entry_id;
END;
CREATE TRIGGER search_fields_update AFTER UPDATE ON entry_fields
BEGIN
  UPDATE search_entries SET details = (SELECT details FROM search_source WHERE entry_id = NEW.entry_id)
  WHERE rowid = NEW.entry_id;
END;
-- Beim Löschen eines Eintrags gibt es ihn hier schon nicht mehr.
CREATE TRIGGER search_fields_delete AFTER DELETE ON entry_fields
WHEN EXISTS (SELECT 1 FROM entries WHERE id = OLD.entry_id)
BEGIN
  UPDATE search_entries SET details = (SELECT details FROM search_source WHERE entry_id = OLD.entry_id)
  WHERE rowid = OLD.entry_id;
END;

-- „Ähnliche Inhalte“ (0029): neue Angaben, neuer Vektor.
CREATE TRIGGER similar_fields_insert AFTER INSERT ON entry_fields
BEGIN
    DELETE FROM similar_entries WHERE entry_id = NEW.entry_id;
END;
CREATE TRIGGER similar_fields_update AFTER UPDATE ON entry_fields
BEGIN
    DELETE FROM similar_entries WHERE entry_id = NEW.entry_id;
END;
CREATE TRIGGER similar_fields_delete AFTER DELETE ON entry_fields
BEGIN
    DELETE FROM similar_entries WHERE entry_id = OLD.entry_id;
END;
