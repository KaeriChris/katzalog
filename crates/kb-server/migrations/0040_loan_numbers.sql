-- 0040: Nummern für Ausleihen.

-- Jede Ausleihe bekommt eine eigene Nummer, die nie wiederkommt. So trifft eine
-- Rückgabe, die noch offen auf dem Schirm steht, nicht die nächste Ausleihe.
ALTER TABLE loans ADD COLUMN number INTEGER NOT NULL DEFAULT 0;
INSERT INTO last_ids (name, id) VALUES ('loans', 0);
