-- 0038: Geräte zum Verleihen und wer sie gerade hat, gemeinsam für alle Konten.

CREATE TABLE loan_devices (
    id     INTEGER PRIMARY KEY,
    number TEXT    NOT NULL CHECK (length(number) BETWEEN 1 AND 90),
    kind   TEXT    NOT NULL CHECK (length(kind) BETWEEN 1 AND 90),
    -- Ein Kommentar, leer: keiner.
    note   TEXT    NOT NULL DEFAULT '' CHECK (length(note) <= 300)
) STRICT;

-- Höchstens einer je Gerät. Nach der Rückgabe wird er gelöscht.
CREATE TABLE loans (
    device_id INTEGER PRIMARY KEY REFERENCES loan_devices (id) ON DELETE RESTRICT,
    borrower  TEXT NOT NULL CHECK (length(borrower) BETWEEN 1 AND 100),
    -- Tag und Uhrzeit, wie eingegeben.
    lent_on   TEXT NOT NULL CHECK (length(lent_on) = 10),
    lent_at   TEXT NOT NULL CHECK (length(lent_at) = 5),
    -- Geschätzte Dauer, frei eingegeben.
    duration  TEXT NOT NULL CHECK (length(duration) BETWEEN 1 AND 60)
) STRICT;

INSERT INTO last_ids (name, id) VALUES ('loan_devices', 0);
CREATE TRIGGER loan_devices_new_id AFTER INSERT ON loan_devices
BEGIN
    SELECT RAISE(ABORT, 'Nummer schon vergeben')
    WHERE NEW.id <= (SELECT id FROM last_ids WHERE name = 'loan_devices');
    UPDATE last_ids SET id = NEW.id WHERE name = 'loan_devices';
END;
