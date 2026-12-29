-- 0039: Team-Board, ein festes Board für alle Konten.
--
-- Es liegt in der gemeinsamen Ablage, also dürfen alle dort alles an den Karten
-- ändern. Name und Listen stehen fest.

-- Rollen in der gemeinsamen Ablage ändert niemand mehr von Hand. Wer früher
-- entfernt oder auf „Lesen“ gesetzt wurde, käme sonst nie wieder hinein.
INSERT INTO space_members (space_id, user_id, role, added_at)
SELECT s.id, u.id, CASE WHEN u.is_admin = 1 THEN 'manage' ELSE 'write' END, unixepoch()
FROM spaces s CROSS JOIN users u WHERE s.common = 1
ON CONFLICT (space_id, user_id) DO UPDATE SET role = excluded.role;

ALTER TABLE boards ADD COLUMN team INTEGER NOT NULL DEFAULT 0 CHECK (team IN (0, 1));
CREATE UNIQUE INDEX boards_one_team ON boards (team) WHERE team = 1;

INSERT INTO boards (id, space_id, title, created_at, updated_at, team)
SELECT (SELECT id + 1 FROM last_ids WHERE name = 'boards'), id, 'Team-Board', unixepoch(), unixepoch(), 1
FROM spaces WHERE common = 1;

INSERT INTO board_lists (id, board_id, title, position)
SELECT (SELECT id + 1 FROM last_ids WHERE name = 'board_lists'), id, 'Kurzfristig', 1
FROM boards WHERE team = 1;
INSERT INTO board_lists (id, board_id, title, position)
SELECT (SELECT id + 1 FROM last_ids WHERE name = 'board_lists'), id, 'Langfristig', 2
FROM boards WHERE team = 1;

-- Archiv: Seit wann die Karte abgelegt ist (Unix-Sekunden).
ALTER TABLE cards ADD COLUMN archived_at INTEGER;
CREATE INDEX cards_archived ON cards (archived_at, entry_id) WHERE archived_at IS NOT NULL;

-- Es bleibt, auch bei einem Fehler im Code.
CREATE TRIGGER boards_keep_team BEFORE DELETE ON boards WHEN OLD.team = 1
BEGIN
    SELECT RAISE(ABORT, 'Das Team-Board bleibt');
END;
CREATE TRIGGER board_lists_keep_team BEFORE DELETE ON board_lists
WHEN EXISTS (SELECT 1 FROM boards WHERE id = OLD.board_id AND team = 1)
BEGIN
    SELECT RAISE(ABORT, 'Das Team-Board bleibt');
END;
