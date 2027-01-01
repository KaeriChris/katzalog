-- 0041: Kitty, die Helferin in der Kopfzeile.

-- Je Konto abschaltbar.
ALTER TABLE users ADD COLUMN kitty_off INTEGER NOT NULL DEFAULT 0 CHECK (kitty_off IN (0, 1));

-- Welche einmaligen Hinweise ein Konto schon gesehen hat.
CREATE TABLE kitty_seen (
    user_id INTEGER NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    topic   TEXT NOT NULL,
    PRIMARY KEY (user_id, topic)
) STRICT, WITHOUT ROWID;
