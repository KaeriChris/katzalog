-- 0043: Kittys Fell, je Konto wählbar.

-- Welche Felle es gibt, steht in `kitty.rs`. Ein unbekannter Name gilt dort als Schwarz-Weiß.
ALTER TABLE users ADD COLUMN kitty_fur TEXT NOT NULL DEFAULT 'schwarz-weiss';
