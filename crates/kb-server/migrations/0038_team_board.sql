-- 0038: Team-Board, ein Board für alle Konten.
--
-- Es liegt in einem eigenen geteilten Bereich (`team`), in dem jedes Konto Mitglied
-- ist. Schreiben darf dort genau eine Gruppe, alle anderen lesen. Die Rollen stehen
-- wie überall in `space_members`; nur diese Trigger ändern sie, nie ein Mensch.

ALTER TABLE spaces ADD COLUMN team INTEGER NOT NULL DEFAULT 0
    CHECK (team = 0 OR (team = 1 AND kind = 'shared' AND common = 0));
CREATE UNIQUE INDEX spaces_one_team ON spaces (team) WHERE team = 1;

-- Die Gruppe, die das Team-Board bearbeitet; höchstens eine.
ALTER TABLE groups ADD COLUMN team_board INTEGER NOT NULL DEFAULT 0 CHECK (team_board IN (0, 1));
CREATE UNIQUE INDEX groups_one_team_board ON groups (team_board) WHERE team_board = 1;

-- Liste für verliehene Geräte.
ALTER TABLE board_lists ADD COLUMN loans INTEGER NOT NULL DEFAULT 0 CHECK (loans IN (0, 1));

-- Im Archiv seit (Unix-Sekunden). Die Karte behält ihre Liste.
ALTER TABLE cards ADD COLUMN archived_at INTEGER;
CREATE INDEX cards_archived ON cards (archived_at, entry_id) WHERE archived_at IS NOT NULL;

-- Angaben zu einem verliehenen Gerät. Bis wann, steht als Termin an der Karte.
CREATE TABLE card_loans (
    card_id  INTEGER PRIMARY KEY REFERENCES cards (entry_id) ON DELETE CASCADE,
    kind     TEXT    NOT NULL CHECK (length(kind) BETWEEN 1 AND 90),
    number   TEXT    NOT NULL CHECK (length(number) BETWEEN 1 AND 90),
    borrower TEXT    NOT NULL CHECK (length(borrower) BETWEEN 1 AND 100),
    -- Tag und Uhrzeit, wie eingegeben.
    lent_on  TEXT    NOT NULL CHECK (length(lent_on) = 10),
    lent_at  TEXT    NOT NULL CHECK (length(lent_at) = 5),
    -- Geschätzte Dauer.
    amount   INTEGER NOT NULL CHECK (amount BETWEEN 1 AND 999),
    unit     TEXT    NOT NULL CHECK (unit IN ('days', 'weeks', 'months'))
) STRICT;

INSERT INTO spaces (id, kind, name, created_at, team)
VALUES ((SELECT id + 1 FROM last_ids WHERE name = 'spaces'),
        'shared', 'Für alle', unixepoch(), 1);

INSERT INTO space_members (space_id, user_id, role, added_at)
SELECT s.id, u.id, 'read', s.created_at FROM spaces s CROSS JOIN users u WHERE s.team = 1;

INSERT INTO boards (id, space_id, title, created_at, updated_at)
SELECT (SELECT id + 1 FROM last_ids WHERE name = 'boards'), id, 'Team-Board', created_at, created_at
FROM spaces WHERE team = 1;

INSERT INTO board_lists (id, board_id, title, position, loans)
SELECT (SELECT id + 1 FROM last_ids WHERE name = 'board_lists'), b.id, 'Kurzfristig', 1, 0
FROM boards b JOIN spaces s ON s.id = b.space_id WHERE s.team = 1;
INSERT INTO board_lists (id, board_id, title, position, loans)
SELECT (SELECT id + 1 FROM last_ids WHERE name = 'board_lists'), b.id, 'Langfristig', 2, 0
FROM boards b JOIN spaces s ON s.id = b.space_id WHERE s.team = 1;
INSERT INTO board_lists (id, board_id, title, position, loans)
SELECT (SELECT id + 1 FROM last_ids WHERE name = 'board_lists'), b.id, 'Verleih', 3, 1
FROM boards b JOIN spaces s ON s.id = b.space_id WHERE s.team = 1;

-- Neue Konten sehen das Team-Board sofort. In einer Gruppe sind sie noch nicht.
CREATE TRIGGER users_join_team AFTER INSERT ON users
BEGIN
    INSERT INTO space_members (space_id, user_id, role, added_at)
    SELECT id, NEW.id, 'read', NEW.created_at FROM spaces WHERE team = 1;
END;

-- Rollen folgen der Gruppe: Wer in ihr ist, schreibt, sonst niemand.
CREATE TRIGGER team_board_member_added AFTER INSERT ON group_members
BEGIN
    UPDATE space_members SET role = 'write'
    WHERE user_id = NEW.user_id AND space_id = (SELECT id FROM spaces WHERE team = 1)
      AND EXISTS (SELECT 1 FROM groups WHERE id = NEW.group_id AND team_board = 1);
END;
CREATE TRIGGER team_board_member_removed AFTER DELETE ON group_members
BEGIN
    UPDATE space_members SET role = 'read'
    WHERE user_id = OLD.user_id AND space_id = (SELECT id FROM spaces WHERE team = 1)
      AND EXISTS (SELECT 1 FROM groups WHERE id = OLD.group_id AND team_board = 1);
END;
CREATE TRIGGER team_board_group_changed AFTER UPDATE OF team_board ON groups
BEGIN
    UPDATE space_members SET role = CASE WHEN user_id IN
        (SELECT m.user_id FROM group_members m JOIN groups g ON g.id = m.group_id
         WHERE g.team_board = 1) THEN 'write' ELSE 'read' END
    WHERE space_id = (SELECT id FROM spaces WHERE team = 1);
END;
CREATE TRIGGER team_board_group_deleted BEFORE DELETE ON groups WHEN OLD.team_board = 1
BEGIN
    UPDATE space_members SET role = 'read'
    WHERE space_id = (SELECT id FROM spaces WHERE team = 1);
END;

-- Das Team-Board bleibt, wie es ist, auch bei einem Fehler im Code.
CREATE TRIGGER spaces_keep_team BEFORE DELETE ON spaces WHEN OLD.team = 1
BEGIN
    SELECT RAISE(ABORT, 'Das Team-Board bleibt');
END;
CREATE TRIGGER boards_keep_team BEFORE DELETE ON boards
WHEN EXISTS (SELECT 1 FROM spaces WHERE id = OLD.space_id AND team = 1)
BEGIN
    SELECT RAISE(ABORT, 'Das Team-Board bleibt');
END;
CREATE TRIGGER board_lists_keep_team BEFORE DELETE ON board_lists
WHEN EXISTS (SELECT 1 FROM boards b JOIN spaces s ON s.id = b.space_id
             WHERE b.id = OLD.board_id AND s.team = 1)
BEGIN
    SELECT RAISE(ABORT, 'Das Team-Board bleibt');
END;
CREATE TRIGGER boards_one_team BEFORE INSERT ON boards
WHEN EXISTS (SELECT 1 FROM spaces WHERE id = NEW.space_id AND team = 1)
BEGIN
    SELECT RAISE(ABORT, 'Es gibt nur ein Team-Board');
END;

-- In seinem Bereich liegen nur Karten, keine Dateien und Notizen.
CREATE TRIGGER entries_team_insert BEFORE INSERT ON entries
WHEN NEW.kind <> 'card' AND EXISTS (SELECT 1 FROM spaces WHERE id = NEW.space_id AND team = 1)
BEGIN
    SELECT RAISE(ABORT, 'Auf dem Team-Board liegen nur Karten');
END;
CREATE TRIGGER entries_team_update BEFORE UPDATE OF space_id ON entries
WHEN NEW.space_id IS NOT OLD.space_id
    AND EXISTS (SELECT 1 FROM spaces WHERE id = NEW.space_id AND team = 1)
BEGIN
    SELECT RAISE(ABORT, 'Auf dem Team-Board liegen nur Karten');
END;

-- Verliehenes und Aufgaben mischen sich nicht.
CREATE TRIGGER cards_same_loans_update BEFORE UPDATE OF list_id ON cards
WHEN (SELECT loans FROM board_lists WHERE id = NEW.list_id)
    IS NOT (SELECT loans FROM board_lists WHERE id = OLD.list_id)
BEGIN
    SELECT RAISE(ABORT, 'Verliehenes bleibt unter Verleih');
END;
