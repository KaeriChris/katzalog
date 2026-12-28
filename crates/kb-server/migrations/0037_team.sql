-- 0037: Gruppen, Vorgesetzte, Annehmen und Ablehnen, Erinnerungen.

-- Eigene Rolle neben dem Admin: sieht die Übersicht über alle Aufgaben, aber nur
-- aus Bereichen, die das Konto ohnehin lesen darf.
ALTER TABLE users ADD COLUMN is_lead INTEGER NOT NULL DEFAULT 0 CHECK (is_lead IN (0, 1));

-- Gruppen pflegt der Admin. Sie geben keine Rechte.
CREATE TABLE groups (
    id         INTEGER PRIMARY KEY,
    name       TEXT    NOT NULL COLLATE NOCASE UNIQUE CHECK (length(name) BETWEEN 1 AND 64),
    created_at INTEGER NOT NULL
) STRICT;

CREATE TABLE group_members (
    group_id INTEGER NOT NULL REFERENCES groups (id) ON DELETE CASCADE,
    user_id  INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    PRIMARY KEY (group_id, user_id)
) STRICT, WITHOUT ROWID;

CREATE INDEX group_members_by_user ON group_members (user_id);

-- Antwort der zuständigen Person. Wer schon zuständig war, bleibt es wie bisher.
ALTER TABLE card_members ADD COLUMN state TEXT NOT NULL DEFAULT 'accepted'
    CHECK (state IN ('open', 'accepted', 'declined'));
-- Wer zugewiesen hat; leer bei alten Zuweisungen und gelöschten Konten.
ALTER TABLE card_members ADD COLUMN assigned_by INTEGER REFERENCES users (id) ON DELETE SET NULL;
ALTER TABLE card_members ADD COLUMN assigned_at INTEGER;
ALTER TABLE card_members ADD COLUMN answered_at INTEGER;

CREATE INDEX card_members_by_assigner ON card_members (assigned_by) WHERE assigned_by IS NOT NULL;

CREATE TABLE reminders (
    id         INTEGER PRIMARY KEY,
    card_id    INTEGER NOT NULL REFERENCES cards (entry_id) ON DELETE CASCADE,
    created_by INTEGER REFERENCES users (id) ON DELETE SET NULL,
    -- 0: nur für das eigene Konto, 1: für alle Zuständigen der Karte.
    for_all    INTEGER NOT NULL DEFAULT 0 CHECK (for_all IN (0, 1)),
    -- Erster Tag und Uhrzeit in der eingestellten Zeitzone.
    start_on   TEXT    NOT NULL CHECK (length(start_on) = 10),
    at_time    TEXT    NOT NULL CHECK (length(at_time) = 5),
    repeat     TEXT    NOT NULL CHECK (repeat IN ('once', 'daily', 'weekly', 'monthly', 'yearly')),
    -- „alle N“ Tage, Wochen, Monate oder Jahre.
    every      INTEGER NOT NULL DEFAULT 1 CHECK (every BETWEEN 1 AND 99),
    -- Wochentage als Bits, Montag = 1; nur bei „weekly“ nicht 0.
    weekdays   INTEGER NOT NULL DEFAULT 0 CHECK (weekdays BETWEEN 0 AND 127),
    until_on   TEXT    CHECK (until_on IS NULL OR length(until_on) = 10),
    paused     INTEGER NOT NULL DEFAULT 0 CHECK (paused IN (0, 1)),
    -- Nächster Termin: Tag wie in `start_on` und Unix-Sekunden. Leer: keiner mehr.
    next_on    TEXT,
    next_at    INTEGER,
    CHECK ((repeat = 'weekly') = (weekdays <> 0)),
    CHECK ((next_on IS NULL) = (next_at IS NULL))
) STRICT;

CREATE INDEX reminders_by_card ON reminders (card_id);
CREATE INDEX reminders_by_user ON reminders (created_by);
CREATE INDEX reminders_next ON reminders (next_at) WHERE next_at IS NOT NULL AND paused = 0;

INSERT INTO last_ids (name, id) VALUES ('groups', 0), ('reminders', 0);

CREATE TRIGGER groups_new_id AFTER INSERT ON groups
BEGIN
    SELECT RAISE(ABORT, 'Nummer schon vergeben')
    WHERE NEW.id <= (SELECT id FROM last_ids WHERE name = 'groups');
    UPDATE last_ids SET id = NEW.id WHERE name = 'groups';
END;
CREATE TRIGGER reminders_new_id AFTER INSERT ON reminders
BEGIN
    SELECT RAISE(ABORT, 'Nummer schon vergeben')
    WHERE NEW.id <= (SELECT id FROM last_ids WHERE name = 'reminders');
    UPDATE last_ids SET id = NEW.id WHERE name = 'reminders';
END;

-- Fällige Erinnerungen je Person, bis sie abgehakt sind. Eine wiederkehrende
-- steht höchstens einmal da, auch wenn mehrere Termine vergangen sind.
CREATE TABLE reminder_hits (
    reminder_id INTEGER NOT NULL REFERENCES reminders (id) ON DELETE CASCADE,
    user_id     INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    -- Letzter Termin, der fällig wurde.
    due_at      INTEGER NOT NULL,
    -- Ab wann sie zählt: wie `due_at` oder später, wenn sie verschoben wurde.
    show_at     INTEGER NOT NULL,
    PRIMARY KEY (reminder_id, user_id)
) STRICT, WITHOUT ROWID;

CREATE INDEX reminder_hits_by_user ON reminder_hits (user_id, show_at);

-- Eigene Erinnerungen gehen mit dem Konto; die für alle Zuständigen bleiben.
CREATE TRIGGER reminders_user_gone BEFORE DELETE ON users
BEGIN
    DELETE FROM reminders WHERE created_by = OLD.id AND for_all = 0;
END;

-- Wer den Bereich verlässt, wird dort an nichts mehr erinnert.
CREATE TRIGGER reminders_leave AFTER DELETE ON space_members
BEGIN
    DELETE FROM reminders WHERE created_by = OLD.user_id AND for_all = 0 AND card_id IN
        (SELECT id FROM entries WHERE space_id = OLD.space_id AND kind = 'card');
    DELETE FROM reminder_hits WHERE user_id = OLD.user_id AND reminder_id IN
        (SELECT r.id FROM reminders r JOIN entries e ON e.id = r.card_id
         WHERE e.space_id = OLD.space_id);
END;
