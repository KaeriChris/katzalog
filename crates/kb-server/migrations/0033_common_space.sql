-- 0033: Gemeinsame Ablage für alle und Speicher je Bereich.
--
-- Genau ein geteilter Bereich ist die gemeinsame Ablage (`common`): der Standard
-- beim Hochladen, für Notizen und Boards. Er entsteht hier leer; vorhandene
-- Bereiche und Dateien bleiben, wo und für wen sie sind. Sonst ist er ein
-- geteilter Bereich wie jeder andere, die Rollen gelten auch hier.

ALTER TABLE spaces ADD COLUMN common INTEGER NOT NULL DEFAULT 0
    CHECK (common = 0 OR (common = 1 AND kind = 'shared'));
CREATE UNIQUE INDEX spaces_one_common ON spaces (common) WHERE common = 1;

INSERT INTO spaces (id, kind, name, created_at, common)
VALUES ((SELECT id + 1 FROM last_ids WHERE name = 'spaces'),
        'shared', 'Gemeinsame Ablage', unixepoch(), 1);

-- Bestehende Konten: Admins verwalten, alle anderen dürfen schreiben.
INSERT INTO space_members (space_id, user_id, role, added_at)
SELECT s.id, u.id, CASE WHEN u.is_admin = 1 THEN 'manage' ELSE 'write' END, s.created_at
FROM spaces s CROSS JOIN users u WHERE s.common = 1;

-- Neue Konten ebenso, im selben Schritt.
CREATE TRIGGER users_join_common AFTER INSERT ON users
BEGIN
    INSERT INTO space_members (space_id, user_id, role, added_at)
    SELECT id, NEW.id, CASE WHEN NEW.is_admin = 1 THEN 'manage' ELSE 'write' END, NEW.created_at
    FROM spaces WHERE common = 1;
END;

-- Wer Admin wird, verwaltet auch die gemeinsame Ablage. Sonst stünde sie ohne
-- Verwaltung da, wenn das erste Admin-Konto gelöscht wird. Nur für Mitglieder:
-- Wer entfernt wurde, kommt so nicht wieder hinein.
CREATE TRIGGER users_manage_common AFTER UPDATE OF is_admin ON users
WHEN NEW.is_admin = 1 AND OLD.is_admin = 0
BEGIN
    UPDATE space_members SET role = 'manage'
    WHERE user_id = NEW.id AND space_id IN (SELECT id FROM spaces WHERE common = 1);
END;

-- Und wer kein Admin mehr ist, schreibt dort wieder nur, außer es bliebe niemand
-- Aktives mit „Verwalten“ übrig.
CREATE TRIGGER users_unmanage_common AFTER UPDATE OF is_admin ON users
WHEN NEW.is_admin = 0 AND OLD.is_admin = 1
BEGIN
    UPDATE space_members SET role = 'write'
    WHERE user_id = NEW.id AND role = 'manage'
      AND space_id IN (SELECT id FROM spaces WHERE common = 1)
      AND EXISTS (SELECT 1 FROM space_members m JOIN users u ON u.id = m.user_id
                  WHERE m.space_id = space_members.space_id AND m.user_id <> NEW.id
                    AND m.role = 'manage' AND u.disabled = 0);
END;

-- Die gemeinsame Ablage bleibt, auch bei einem Fehler im Code.
CREATE TRIGGER spaces_keep_common BEFORE DELETE ON spaces
WHEN OLD.common = 1
BEGIN
    SELECT RAISE(ABORT, 'Die gemeinsame Ablage bleibt');
END;

-- Für `quota`: Größe je Bereich, ohne die Einträge und Texte zu lesen.
-- Die Bedingung gilt für alles, was zählt. Sie steht da, damit nur `quota` den
-- Index nimmt und andere Abfragen ihren behalten.
CREATE INDEX entries_sizes ON entries (space_id, kind, blob_id)
    WHERE kind IN ('file', 'note', 'card');
CREATE INDEX note_versions_sizes ON note_versions (entry_id, octet_length(body));
CREATE INDEX cards_sizes ON cards (entry_id, octet_length(body));
CREATE INDEX card_checks_sizes ON card_checks (card_id, octet_length(text));
CREATE INDEX card_comments_sizes ON card_comments (card_id, octet_length(body));
