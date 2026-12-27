-- 0034: Bücher: Notizen als Kapitel in fester Reihenfolge.
--
-- Ein Buch gehört zu einem Bereich; die Rechte kommen nur von dort. Seine Kapitel
-- sind Notizen aus demselben Bereich, dafür sorgen die Trigger unten: Wer das Buch
-- lesen darf, darf also jedes Kapitel lesen. Eine Notiz steht in höchstens einem
-- Buch. Mit dem Buch verschwindet nur die Reihenfolge, die Notizen bleiben.

CREATE TABLE books (
    id         INTEGER PRIMARY KEY,
    space_id   INTEGER NOT NULL REFERENCES spaces (id) ON DELETE CASCADE,
    title      TEXT    NOT NULL CHECK (length(title) BETWEEN 1 AND 100),
    created_by INTEGER REFERENCES users (id) ON DELETE SET NULL,
    created_at INTEGER NOT NULL,
    -- Letzte Änderung an Name oder Reihenfolge.
    updated_at INTEGER NOT NULL,
    -- Zählt jede Änderung, die auf der Seite des Buchs zu sehen ist.
    revision   INTEGER NOT NULL DEFAULT 1
) STRICT;

CREATE INDEX books_by_space ON books (space_id);
CREATE INDEX books_by_user ON books (created_by);

CREATE TABLE book_chapters (
    note_id  INTEGER PRIMARY KEY REFERENCES notes (entry_id) ON DELETE CASCADE,
    book_id  INTEGER NOT NULL REFERENCES books (id) ON DELETE CASCADE,
    -- Reihenfolge; Lücken sind erlaubt.
    position INTEGER NOT NULL
) STRICT;

CREATE INDEX book_chapters_by_book ON book_chapters (book_id, position);

CREATE TRIGGER book_chapters_same_space_insert BEFORE INSERT ON book_chapters
WHEN (SELECT space_id FROM entries WHERE id = NEW.note_id)
    IS NOT (SELECT space_id FROM books WHERE id = NEW.book_id)
BEGIN
    SELECT RAISE(ABORT, 'Notiz und Buch müssen im selben Bereich liegen');
END;

CREATE TRIGGER book_chapters_same_space_update BEFORE UPDATE OF note_id, book_id ON book_chapters
WHEN (SELECT space_id FROM entries WHERE id = NEW.note_id)
    IS NOT (SELECT space_id FROM books WHERE id = NEW.book_id)
BEGIN
    SELECT RAISE(ABORT, 'Notiz und Buch müssen im selben Bereich liegen');
END;

CREATE TRIGGER book_chapters_keep_space BEFORE UPDATE OF space_id ON entries
WHEN OLD.kind = 'note' AND NEW.space_id IS NOT OLD.space_id
    AND EXISTS (SELECT 1 FROM book_chapters WHERE note_id = OLD.id)
BEGIN
    SELECT RAISE(ABORT, 'Kapitel bleiben im Bereich ihres Buchs');
END;

CREATE TRIGGER books_keep_space BEFORE UPDATE OF space_id ON books
WHEN NEW.space_id IS NOT OLD.space_id
BEGIN
    SELECT RAISE(ABORT, 'Bücher bleiben in ihrem Bereich');
END;

-- Offene Seiten erkennen am Zähler, dass sie veraltet sind.
CREATE TRIGGER books_revision AFTER UPDATE OF updated_at ON books
BEGIN
    UPDATE books SET revision = revision + 1 WHERE id = NEW.id;
END;
-- Auch, wenn die Notiz eines Kapitels gelöscht oder umbenannt wird.
CREATE TRIGGER book_chapters_gone AFTER DELETE ON book_chapters
BEGIN
    UPDATE books SET revision = revision + 1 WHERE id = OLD.book_id;
END;
CREATE TRIGGER book_chapters_renamed AFTER UPDATE OF title ON entries
WHEN NEW.kind = 'note' AND NEW.title IS NOT OLD.title
BEGIN
    UPDATE books SET revision = revision + 1 WHERE id =
        (SELECT book_id FROM book_chapters WHERE note_id = NEW.id);
END;

-- Nummern werden nie wieder vergeben (0025).
INSERT INTO last_ids (name, id) VALUES ('books', 0);
CREATE TRIGGER books_new_id AFTER INSERT ON books
BEGIN
    SELECT RAISE(ABORT, 'Nummer schon vergeben')
    WHERE NEW.id <= (SELECT id FROM last_ids WHERE name = 'books');
    UPDATE last_ids SET id = NEW.id WHERE name = 'books';
END;
