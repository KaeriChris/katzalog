//! Bücher: Notizen als Kapitel in fester Reihenfolge.
//!
//! Ein Buch gehört zu genau einem Bereich, und nur von dort kommen die Rechte:
//! ansehen mit „Lesen“, alles andere mit „Schreiben“. Kapitel sind Notizen aus
//! demselben Bereich (Migration 0034), deshalb gibt es für niemanden verborgene
//! Kapitel. Eine Notiz steht in höchstens einem Buch.

use rusqlite::{Connection, OptionalExtension, params};

use crate::{
    boards::{Outcome, Refused, place},
    db::{self, DbError},
    entries::{self, Kind},
    notes,
    spaces::{self, Denied, Role, Space},
    text, token,
};

/// Längster Name eines Buchs.
pub const MAX_TITLE: usize = 100;
/// Höchstzahl Bücher je Bereich.
pub const MAX_BOOKS: i64 = 200;
/// Höchstzahl Kapitel je Buch.
pub const MAX_CHAPTERS: usize = 500;

pub const BAD_TITLE: &str = "Der Name braucht 1 bis 100 Zeichen ohne Steuerzeichen.";
pub const TOO_MANY_BOOKS: &str =
    "Mehr als 200 Bücher je Bereich gehen nicht. Bitte zuerst eines löschen.";
pub const TOO_MANY_CHAPTERS: &str = "Mehr als 500 Kapitel je Buch gehen nicht.";
pub const BOOK_GONE: &str =
    "Dieses Buch gibt es nicht mehr, oder du darfst darin nicht mehr schreiben.";
pub const OTHER_SPACE: &str = "Notiz und Buch müssen im selben Bereich liegen.";
pub const NOT_FREE: &str = "Eine der Notizen gibt es nicht mehr, oder sie steht inzwischen in einem anderen Buch. Es wurde nichts geändert.";
pub const NOTHING_CHOSEN: &str = "Bitte mindestens eine Notiz auswählen.";
pub const CHAPTER_GONE: &str = "Die Notiz steht nicht mehr in diesem Buch. Es wurde nichts geändert, bitte die Seite neu laden.";
pub const PLACE_GONE: &str =
    "Das Buch hat sich inzwischen geändert. Bitte neu laden und noch einmal verschieben.";

/// Ein Buch.
#[derive(Debug, Clone)]
pub struct Book {
    /// ID.
    pub id: i64,
    /// Name.
    pub title: String,
    /// Bereich mit der eigenen Rolle.
    pub space: Space,
    /// Zählt jede Änderung, die auf der Seite des Buchs zu sehen ist.
    pub revision: i64,
}

/// Ein Kapitel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chapter {
    /// Notiz.
    pub id: i64,
    /// Titel der Notiz.
    pub title: String,
}

/// Wohin ein Kapitel kommt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum To {
    /// Vor dieses Kapitel; `None`: ans Ende.
    Before(Option<i64>),
    /// An diese Stelle, ab 1. Größere Zahlen: ans Ende.
    Number(usize),
}

/// Liest ein Buch (braucht mindestens `need`).
pub fn get(
    c: &Connection,
    user: i64,
    id: i64,
    need: Role,
) -> Result<Result<Book, Denied>, DbError> {
    let found: Option<(i64, String, i64)> = c
        .query_row(
            "SELECT space_id, title, revision FROM books WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((space, title, revision)) = found else {
        return Ok(Err(Denied::NotFound));
    };
    Ok(spaces::require(c, user, space, need)?.map(|space| Book {
        id,
        title,
        space,
        revision,
    }))
}

/// Kapitel in ihrer Reihenfolge. Rechte prüft der Aufrufer mit [`get`].
pub fn chapters(c: &Connection, book: i64) -> Result<Vec<Chapter>, DbError> {
    let mut stmt = c.prepare(
        "SELECT e.id, e.title FROM book_chapters x JOIN entries e ON e.id = x.note_id \
         WHERE x.book_id = ?1 ORDER BY x.position, x.note_id",
    )?;
    let rows = stmt.query_map([book], |r| {
        Ok(Chapter {
            id: r.get(0)?,
            title: r.get(1)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Buch, in dem die Notiz steht. Rechte an der Notiz prüft der Aufrufer; am Buch
/// sind es dieselben.
pub fn of_note(c: &Connection, note: i64) -> Result<Option<(i64, String)>, DbError> {
    Ok(c.query_row(
        "SELECT b.id, b.title FROM book_chapters x JOIN books b ON b.id = x.book_id \
         WHERE x.note_id = ?1",
        [note],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()?)
}

fn touch(c: &Connection, book: i64) -> Result<(), DbError> {
    c.execute(
        "UPDATE books SET updated_at = ?2 WHERE id = ?1",
        params![book, token::now()],
    )?;
    Ok(())
}

fn normalize_title(raw: &str) -> Option<String> {
    text::line(raw, 1, MAX_TITLE)
}

/// Legt ein leeres Buch an (braucht „Schreiben“ im Bereich).
pub fn create(c: &mut Connection, user: i64, space: i64, title: &str) -> Outcome<i64> {
    let tx = c.transaction()?;
    if let Err(d) = spaces::require(&tx, user, space, Role::Write)? {
        return Ok(Err(d.into()));
    }
    let Some(title) = normalize_title(title) else {
        return Ok(Err(Refused::No(BAD_TITLE)));
    };
    let have: i64 = tx.query_row(
        "SELECT count(*) FROM books WHERE space_id = ?1",
        [space],
        |r| r.get(0),
    )?;
    if have >= MAX_BOOKS {
        return Ok(Err(Refused::No(TOO_MANY_BOOKS)));
    }
    tx.execute(
        "INSERT INTO books (id, space_id, title, created_by, created_at, updated_at) \
         VALUES ((SELECT id + 1 FROM last_ids WHERE name = 'books'), ?1, ?2, ?3, ?4, ?4)",
        params![space, title, user, token::now()],
    )?;
    let id = tx.last_insert_rowid();
    tx.commit()?;
    Ok(Ok(id))
}

/// Benennt ein Buch um (braucht „Schreiben“).
pub fn rename(c: &mut Connection, user: i64, id: i64, title: &str) -> Outcome<()> {
    let tx = c.transaction()?;
    if let Err(d) = get(&tx, user, id, Role::Write)? {
        return Ok(Err(d.into()));
    }
    let Some(title) = normalize_title(title) else {
        return Ok(Err(Refused::No(BAD_TITLE)));
    };
    tx.execute(
        "UPDATE books SET title = ?2, updated_at = ?3 WHERE id = ?1",
        params![id, title, token::now()],
    )?;
    tx.commit()?;
    Ok(Ok(()))
}

/// Löscht ein Buch (braucht „Schreiben“). Die Notizen bleiben.
pub fn delete(c: &mut Connection, user: i64, id: i64) -> Outcome<()> {
    let tx = c.transaction()?;
    if let Err(d) = get(&tx, user, id, Role::Write)? {
        return Ok(Err(d.into()));
    }
    tx.execute("DELETE FROM books WHERE id = ?1", [id])?;
    tx.commit()?;
    db::flush_deleted(c);
    Ok(Ok(()))
}

/// Stellt die Notiz ans Ende des Buchs, auch aus einem anderen Buch heraus.
/// `false`: Das Buch ist voll.
fn append(c: &Connection, book: i64, note: i64) -> Result<bool, DbError> {
    let (have, last): (i64, i64) = c.query_row(
        "SELECT count(*), coalesce(max(position), 0) FROM book_chapters WHERE book_id = ?1",
        [book],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if usize::try_from(have).unwrap_or(usize::MAX) >= MAX_CHAPTERS {
        return Ok(false);
    }
    c.execute(
        "INSERT INTO book_chapters (note_id, book_id, position) VALUES (?1, ?2, ?3) \
         ON CONFLICT (note_id) DO UPDATE SET book_id = excluded.book_id, \
         position = excluded.position",
        [note, book, last + 1],
    )?;
    Ok(true)
}

/// Legt eine Notiz als letztes Kapitel an (braucht „Schreiben“).
pub fn create_chapter(
    c: &mut Connection,
    user: i64,
    book: i64,
    title: &str,
    body: &str,
) -> Outcome<i64> {
    let tx = c.transaction()?;
    let Ok(b) = get(&tx, user, book, Role::Write)? else {
        return Ok(Err(Refused::No(BOOK_GONE)));
    };
    let id = notes::insert(&tx, user, b.space.id, title, body)?;
    if !append(&tx, book, id)? {
        return Ok(Err(Refused::No(TOO_MANY_CHAPTERS)));
    }
    touch(&tx, book)?;
    tx.commit()?;
    Ok(Ok(id))
}

/// Stellt Notizen des Bereichs, die noch in keinem Buch stehen, nach Titel
/// geordnet ans Ende (braucht „Schreiben“). Alle oder keine; was schon in diesem
/// Buch steht, bleibt an seiner Stelle.
pub fn add(c: &mut Connection, user: i64, book: i64, notes: &[i64]) -> Outcome<()> {
    let tx = c.transaction()?;
    let b = match get(&tx, user, book, Role::Write)? {
        Ok(b) => b,
        Err(d) => return Ok(Err(d.into())),
    };
    let mut new = Vec::new();
    for &id in notes {
        let entry = match entries::get(&tx, user, id, Role::Write)? {
            Ok(e) if e.kind == Kind::Note && e.space_id == b.space.id => e,
            _ => return Ok(Err(Refused::No(NOT_FREE))),
        };
        match of_note(&tx, id)? {
            Some((other, _)) if other != book => return Ok(Err(Refused::No(NOT_FREE))),
            Some(_) => {}
            None => new.push((entry.title.to_lowercase(), id)),
        }
    }
    new.sort_unstable();
    new.dedup();
    for (_, id) in &new {
        if !append(&tx, book, *id)? {
            return Ok(Err(Refused::No(TOO_MANY_CHAPTERS)));
        }
    }
    if !new.is_empty() {
        touch(&tx, book)?;
    }
    tx.commit()?;
    Ok(Ok(()))
}

/// Stellt eine Notiz ans Ende von `book` oder nimmt sie mit `None` aus ihrem Buch
/// (braucht „Schreiben“). Steht sie schon dort, ändert sich nichts. `from` ist das
/// Buch, dessen Seite die Notiz gezeigt hat; steht sie nicht mehr darin, passiert
/// nichts.
pub fn assign(
    c: &mut Connection,
    user: i64,
    note: i64,
    from: Option<i64>,
    book: Option<i64>,
) -> Outcome<()> {
    let tx = c.transaction()?;
    let entry = match entries::get(&tx, user, note, Role::Write)? {
        Ok(e) if e.kind == Kind::Note => e,
        Ok(_) => return Ok(Err(Denied::NotFound.into())),
        Err(d) => return Ok(Err(d.into())),
    };
    let before = of_note(&tx, note)?.map(|(id, _)| id);
    if from.is_some() && before != from {
        return Ok(Err(Refused::No(CHAPTER_GONE)));
    }
    if before == book {
        return Ok(Ok(()));
    }
    match book {
        Some(id) => {
            let Ok(b) = get(&tx, user, id, Role::Write)? else {
                return Ok(Err(Refused::No(BOOK_GONE)));
            };
            if b.space.id != entry.space_id {
                return Ok(Err(Refused::No(OTHER_SPACE)));
            }
            if !append(&tx, id, note)? {
                return Ok(Err(Refused::No(TOO_MANY_CHAPTERS)));
            }
        }
        None => {
            tx.execute("DELETE FROM book_chapters WHERE note_id = ?1", [note])?;
        }
    }
    for id in [before, book].into_iter().flatten() {
        touch(&tx, id)?;
    }
    tx.commit()?;
    Ok(Ok(()))
}

/// Verschiebt ein Kapitel in seinem Buch (braucht „Schreiben“). `book` ist das
/// Buch, das die Seite gezeigt hat; steht die Notiz nicht mehr darin, passiert
/// nichts.
pub fn move_chapter(c: &mut Connection, user: i64, book: i64, note: i64, to: To) -> Outcome<()> {
    let tx = c.transaction()?;
    if let Err(d) = get(&tx, user, book, Role::Write)? {
        return Ok(Err(d.into()));
    }
    let old: Vec<i64> = chapters(&tx, book)?.into_iter().map(|k| k.id).collect();
    if !old.contains(&note) {
        return Ok(Err(Refused::No(PLACE_GONE)));
    }
    let mut order = old.clone();
    let before = match to {
        To::Before(b) => b,
        To::Number(n) => {
            order.retain(|x| *x != note);
            order.get(n.saturating_sub(1)).copied()
        }
    };
    if place(&mut order, note, before).is_none() {
        return Ok(Err(Refused::No(PLACE_GONE)));
    }
    if order != old {
        let mut stmt = tx.prepare(
            "UPDATE book_chapters SET position = ?2 WHERE note_id = ?1 AND position <> ?2",
        )?;
        for (i, id) in (1_i64..).zip(&order) {
            stmt.execute([*id, i])?;
        }
        drop(stmt);
        touch(&tx, book)?;
    }
    tx.commit()?;
    Ok(Ok(()))
}

/// Buch in der Übersicht.
#[derive(Debug, Clone)]
pub struct Listed {
    /// ID.
    pub id: i64,
    /// Name.
    pub title: String,
    /// Bereich.
    pub space_name: String,
    /// Privater Bereich?
    pub private: bool,
    /// Zahl der Kapitel.
    pub chapters: i64,
}

/// Bücher nach Name aus allen lesbaren Bereichen oder nur aus `space`.
pub fn list(
    c: &Connection,
    user: i64,
    space: Option<i64>,
    limit: i64,
) -> Result<Vec<Listed>, DbError> {
    let mut stmt = c.prepare(&format!(
        "SELECT b.id, b.title, s.name, s.kind = 'private', \
                (SELECT count(*) FROM book_chapters x WHERE x.book_id = b.id) \
         FROM books b JOIN spaces s ON s.id = b.space_id \
         WHERE b.space_id IN ({}) AND (?3 IS NULL OR b.space_id = ?3) \
         ORDER BY b.title COLLATE NOCASE, b.id LIMIT ?2",
        spaces::READABLE_IDS_SQL
    ))?;
    let rows = stmt.query_map(params![user, limit, space], |r| {
        Ok(Listed {
            id: r.get(0)?,
            title: r.get(1)?,
            space_name: r.get(2)?,
            private: r.get(3)?,
            chapters: r.get(4)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        cards::tests::{World, with_board},
        search::{self, Filter},
        spaces::{Change, tests::private_of},
    };

    fn note(c: &mut Connection, w: &World, title: &str) -> i64 {
        notes::create(c, w.anna, w.space, title, "Text")
            .unwrap()
            .unwrap()
    }

    /// Buch mit Kapiteln „A“, „B“ und „C“.
    fn book(c: &mut Connection, w: &World) -> (i64, [i64; 3]) {
        let id = create(c, w.anna, w.space, "Handbuch").unwrap().unwrap();
        let ids =
            ["A", "B", "C"].map(|t| create_chapter(c, w.anna, id, t, "Text").unwrap().unwrap());
        (id, ids)
    }

    fn order(c: &Connection, book: i64) -> String {
        let all = chapters(c, book).unwrap();
        all.into_iter().map(|k| k.title).collect()
    }

    fn revision(c: &Connection, w: &World, book: i64) -> i64 {
        get(c, w.anna, book, Role::Read).unwrap().unwrap().revision
    }

    #[tokio::test]
    async fn rights_follow_the_space() {
        with_board(|c, w| {
            let (b, [a, ..]) = book(c, &w);
            let free = note(c, &w, "Frei");
            // Bob liest nur.
            assert!(get(c, w.bob, b, Role::Read)?.is_ok());
            assert_eq!(list(c, w.bob, None, 9)?.len(), 1);
            // Eve gehört nicht dazu.
            assert_eq!(get(c, w.eve, b, Role::Read)?.unwrap_err(), Denied::NotFound);
            assert!(list(c, w.eve, None, 9)?.is_empty());
            for (who, denied) in [(w.bob, Denied::Forbidden), (w.eve, Denied::NotFound)] {
                let no = Refused::Denied(denied);
                assert_eq!(create(c, who, w.space, "x")?.unwrap_err(), no);
                assert_eq!(rename(c, who, b, "x")?.unwrap_err(), no);
                assert_eq!(delete(c, who, b)?.unwrap_err(), no);
                assert_eq!(add(c, who, b, &[free])?.unwrap_err(), no);
                assert_eq!(assign(c, who, a, None, None)?.unwrap_err(), no);
                let to = To::Before(None);
                assert_eq!(move_chapter(c, who, b, a, to)?.unwrap_err(), no);
                let gone = Refused::No(BOOK_GONE);
                assert_eq!(create_chapter(c, who, b, "x", "x")?.unwrap_err(), gone);
            }
            assert_eq!(order(c, b), "ABC");
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn chapters_keep_their_order() {
        with_board(|c, w| {
            let (b, [a, bb, cc]) = book(c, &w);
            let go = |c: &mut Connection, id, to| {
                move_chapter(c, w.anna, b, id, to).unwrap().unwrap();
                order(c, b)
            };
            assert_eq!(go(c, cc, To::Before(Some(a))), "CAB");
            assert_eq!(go(c, cc, To::Before(None)), "ABC");
            assert_eq!(go(c, a, To::Number(2)), "BAC");
            assert_eq!(go(c, a, To::Number(3)), "BCA");
            assert_eq!(go(c, a, To::Number(1)), "ABC");
            assert_eq!(go(c, bb, To::Number(99)), "ACB");
            let same = revision(c, &w, b);
            assert_eq!(go(c, bb, To::Number(3)), "ACB");
            assert_eq!(revision(c, &w, b), same, "nichts geändert");

            // Der Nachbar steht nicht mehr im Buch, oder das Kapitel selbst.
            let gone = Refused::No(PLACE_GONE);
            assign(c, w.anna, cc, Some(b), None)?.unwrap();
            let to = To::Before(Some(cc));
            assert_eq!(move_chapter(c, w.anna, b, a, to)?.unwrap_err(), gone);
            let to = To::Before(None);
            assert_eq!(move_chapter(c, w.anna, b, cc, to)?.unwrap_err(), gone);
            assert_eq!(order(c, b), "AB");
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn a_note_is_in_one_book_of_its_space() {
        with_board(|c, w| {
            let (b, [a, ..]) = book(c, &w);
            let two = create(c, w.anna, w.space, "Zweites")?.unwrap();
            let (z, y) = (note(c, &w, "Z"), note(c, &w, "y"));
            // Nach Titel, doppelt Genanntes und Vorhandenes zählt nicht.
            add(c, w.anna, b, &[z, y, z, a])?.unwrap();
            assert_eq!(order(c, b), "ABCyZ");
            // Aus einem anderen Buch holt `add` nichts heraus, auch nicht teilweise.
            let free = note(c, &w, "Frei");
            let not_free = Refused::No(NOT_FREE);
            assert_eq!(add(c, w.anna, two, &[free, a])?.unwrap_err(), not_free);
            assert_eq!(order(c, two), "");
            // Umziehen geht ausdrücklich.
            let before = revision(c, &w, b);
            assign(c, w.anna, a, None, Some(two))?.unwrap();
            // Eine veraltete Seite von `b` nimmt sie nicht aus dem neuen Buch.
            let gone = Refused::No(CHAPTER_GONE);
            assert_eq!(assign(c, w.anna, a, Some(b), None)?.unwrap_err(), gone);
            assert_eq!((&*order(c, b), &*order(c, two)), ("BCyZ", "A"));
            assert!(revision(c, &w, b) > before);
            assert_eq!(of_note(c, a)?, Some((two, "Zweites".into())));

            // Andere Bereiche, Karten und Erfundenes bleiben draußen.
            let own = private_of(c, w.anna);
            let private = notes::create(c, w.anna, own, "Privat", "")?.unwrap();
            let card = crate::cards::tests::card(c, &w, 0, "Karte");
            for id in [private, card, 9999] {
                assert_eq!(add(c, w.anna, b, &[id])?.unwrap_err(), not_free);
            }
            let other = Refused::No(OTHER_SPACE);
            assert_eq!(
                assign(c, w.anna, private, None, Some(b))?.unwrap_err(),
                other
            );
            // Auch die Datenbank lässt es nicht zu.
            let sql = "INSERT INTO book_chapters (note_id, book_id, position) VALUES (?1, ?2, 1)";
            assert!(c.execute(sql, [private, b]).is_err());
            let sql = "UPDATE entries SET space_id = ?2 WHERE id = ?1";
            assert!(c.execute(sql, [a, own]).is_err());
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn notes_outlive_the_book_but_not_the_other_way() {
        with_board(|c, w| {
            let (b, [a, bb, cc]) = book(c, &w);
            let mut last = revision(c, &w, b);
            let mut raised = |c: &Connection| {
                let now = revision(c, &w, b);
                std::mem::replace(&mut last, now) < now
            };
            notes::update(c, w.anna, a, 1, "Neu", "Text")?.unwrap();
            assert!(raised(c), "umbenannt");
            notes::update(c, w.anna, a, 2, "Neu", "Nur der Text")?.unwrap();
            assert!(!raised(c), "Text steht nicht auf der Seite des Buchs");
            notes::delete(c, w.anna, bb)?.unwrap();
            assert!(raised(c), "gelöscht");
            assert_eq!(order(c, b), "NeuC");
            delete(c, w.anna, b)?.unwrap();
            for id in [a, cc] {
                assert!(notes::get(c, w.bob, id, Role::Read)?.is_ok());
                assert_eq!(of_note(c, id)?, None);
            }
            // Mit dem Bereich geht beides.
            let (b, _) = book(c, &w);
            c.execute("DELETE FROM spaces WHERE id = ?1", [w.space])?;
            assert_eq!(
                get(c, w.anna, b, Role::Read)?.unwrap_err(),
                Denied::NotFound
            );
            let left: i64 = c.query_row("SELECT count(*) FROM book_chapters", [], |r| r.get(0))?;
            assert_eq!(left, 0);
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn limits_and_names() {
        with_board(|c, w| {
            let (b, _) = book(c, &w);
            for bad in ["", "  ", "a\nb"] {
                assert_eq!(
                    create(c, w.anna, w.space, bad)?.unwrap_err(),
                    Refused::No(BAD_TITLE)
                );
            }
            rename(c, w.anna, b, " Neu ")?.unwrap();
            assert_eq!(list(c, w.anna, Some(w.space), 9)?[0].title, "Neu");
            for _ in 3..MAX_CHAPTERS {
                create_chapter(c, w.anna, b, "x", "")?.unwrap();
            }
            let full = Refused::No(TOO_MANY_CHAPTERS);
            let count = |c: &Connection| -> i64 {
                c.query_row("SELECT count(*) FROM notes", [], |r| r.get(0))
                    .unwrap()
            };
            let before = count(c);
            assert_eq!(create_chapter(c, w.anna, b, "x", "")?.unwrap_err(), full);
            assert_eq!(count(c), before, "keine Notiz ohne ihr Buch");
            let free = note(c, &w, "Frei");
            assert_eq!(add(c, w.anna, b, &[free])?.unwrap_err(), full);
            assert_eq!(assign(c, w.anna, free, None, Some(b))?.unwrap_err(), full);
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn search_offers_only_notes_without_a_book() {
        with_board(|c, w| {
            book(c, &w);
            let free = note(c, &w, "Frei");
            let filter = Filter {
                form: Some(search::Form::Note),
                space: Some(w.space),
                no_book: true,
                ..Filter::default()
            };
            let hits = |c: &Connection, who| -> Vec<i64> {
                let found = search::find(c, who, &[], &filter, 0).unwrap();
                found.hits.into_iter().map(|h| h.id).collect()
            };
            assert_eq!(hits(c, w.anna), [free]);
            assert!(hits(c, w.eve).is_empty());
            spaces::change_member(c, w.space, Change::Remove(w.bob))?.unwrap();
            assert!(hits(c, w.bob).is_empty());
            Ok(())
        })
        .await;
    }
}
