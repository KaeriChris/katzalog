//! Karten auf Boards: Beschreibung, Termin, Zuständige und Checkliste.
//!
//! Eine Karte ist ein Eintrag der Art `card`; Titel, Tags und Rechte liegen
//! dort. Sie bleibt immer auf ihrem Board und damit in dessen Bereich.

use std::collections::HashMap;

use rusqlite::{Connection, OptionalExtension, params};

use crate::{
    boards::{self, Board, Outcome, PLACE_GONE, Refused},
    db::{self, DbError},
    entries::{self, Entry, Kind},
    folders,
    loans::{self, Loan},
    notes,
    quota::Usage,
    spaces::{self, Denied, Role},
    text, token,
};

/// Längste Beschreibung in Zeichen.
pub const MAX_BODY: usize = 20_000;
/// Höchstzahl Karten je Board.
pub const MAX_CARDS: i64 = 2000;
/// Höchstzahl Punkte je Checkliste.
pub const MAX_CHECKS: i64 = 100;
/// Längster Punkt einer Checkliste.
pub const MAX_CHECK: usize = 200;

pub const BAD_TITLE: &str = "Der Titel braucht 1 bis 200 Zeichen ohne Steuerzeichen.";
pub const BAD_BODY: &str = "Die Beschreibung ist zu lang (höchstens 20 000 Zeichen).";
pub const BAD_CHECK: &str = "Ein Punkt braucht 1 bis 200 Zeichen ohne Steuerzeichen.";
pub const BAD_DATE: &str = "Bitte ein gültiges Datum eingeben.";
pub const TOO_MANY_CARDS: &str =
    "Mehr als 2000 Karten je Board gehen nicht. Bitte zuerst alte Karten löschen.";
pub const TOO_MANY_CHECKS: &str = "Mehr als 100 Punkte je Checkliste gehen nicht.";
pub const NOT_A_MEMBER: &str = "Diese Person hat keinen Zugriff auf den Bereich.";
pub const NOBODY_NEW: &str = "Aus dieser Gruppe gibt es niemanden zum Zuweisen: Alle stehen schon an der Karte oder haben keinen Zugriff auf den Bereich.";
pub const ARCHIVED: &str = "Die Karte liegt im Archiv. Hole sie zuerst zurück.";
pub const NOT_ASSIGNED: &str = "Du bist dieser Karte nicht (mehr) zugewiesen.";

/// Eine Karte mit Text.
#[derive(Debug, Clone)]
pub struct Card {
    /// Eintrag.
    pub entry: Entry,
    /// Board mit der eigenen Rolle.
    pub board: Board,
    /// Liste.
    pub list_id: i64,
    /// Fällig am `JJJJ-MM-TT`.
    pub due: Option<String>,
    /// Termin vorbei und nicht erledigt?
    pub overdue: bool,
    /// Erledigt seit (Unix-Sekunden).
    pub done_at: Option<i64>,
    /// Stand von Titel und Beschreibung.
    pub version: i64,
    /// Markdown.
    pub body: String,
    /// Zählt jede Änderung an der Karte.
    pub revision: i64,
    /// Im Archiv seit (Unix-Sekunden).
    pub archived_at: Option<i64>,
    /// Verliehenes Gerät, sonst eine Aufgabe.
    pub loan: Option<Loan>,
    /// Ist das Konto selbst zuständig (nicht abgelehnt)?
    pub mine: bool,
    /// Ist niemand zuständig?
    pub free: bool,
}

impl Card {
    /// Darf das Konto alles an der Karte ändern? Im Archiv ändert sich nichts.
    pub fn can_edit(&self) -> bool {
        self.board.space.role >= Role::Write && self.archived_at.is_none()
    }

    /// Darf das Konto kommentieren, Punkte abhaken und die Karte als erledigt
    /// markieren? Auf dem Team-Board auch, wer dort nur liest, aber zuständig ist.
    pub fn can_work(&self) -> bool {
        self.can_edit() || (self.board.space.team && self.mine && self.archived_at.is_none())
    }

    /// Darf das Konto die Karte selbst übernehmen, obwohl es dort nur liest? Das
    /// geht auf dem Team-Board bei Aufgaben, für die niemand zuständig ist.
    pub fn can_take(&self) -> bool {
        self.board.space.team
            && self.free
            && self.archived_at.is_none()
            && self.done_at.is_none()
            && self.loan.is_none()
    }
}

/// Offen ist eine Karte, die weder erledigt ist noch im Archiv liegt.
pub const OPEN: &str = "(k.done_at IS NULL AND k.archived_at IS NULL)";

/// Überfällig ist eine offene Karte ab dem Tag nach dem Termin (UTC).
pub const OVERDUE: &str = "coalesce(k.due_date < date('now') AND k.done_at IS NULL \
     AND k.archived_at IS NULL, 0)";

/// Liest eine Karte (braucht mindestens `need`).
pub fn get(
    c: &Connection,
    user: i64,
    id: i64,
    need: Role,
) -> Result<Result<Card, Denied>, DbError> {
    let entry = match entries::get(c, user, id, need)? {
        Ok(e) if e.kind == Kind::Card => e,
        Ok(_) => return Ok(Err(Denied::NotFound)),
        Err(d) => return Ok(Err(d)),
    };
    let row = c
        .query_row(
            &format!(
                "SELECT l.board_id, k.list_id, k.due_date, {OVERDUE}, k.done_at, k.version, k.body, \
                        k.revision, k.archived_at, \
                        EXISTS (SELECT 1 FROM card_members m WHERE m.card_id = k.entry_id \
                                AND m.user_id = ?2 AND m.state <> 'declined'), \
                        {FREE} \
                 FROM cards k JOIN board_lists l ON l.id = k.list_id WHERE k.entry_id = ?1"
            ),
            [id, user],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    (r.get(8)?, r.get(9)?, r.get(10)?),
                ))
            },
        )
        .optional()?;
    let Some((board, list_id, due, overdue, done_at, version, body, revision, more)) = row else {
        return Ok(Err(Denied::NotFound));
    };
    let (archived_at, mine, free) = more;
    let loan = loans::of_card(c, id)?;
    Ok(boards::get(c, user, board, need)?.map(|board| Card {
        entry,
        board,
        list_id,
        due,
        overdue,
        done_at,
        version,
        body,
        revision,
        archived_at,
        loan,
        mine,
        free,
    }))
}

/// Merkt sich eine Änderung an der Karte und an ihrem Board.
pub fn touch(c: &Connection, card: &Card) -> Result<(), DbError> {
    c.execute(
        "UPDATE entries SET updated_at = ?2 WHERE id = ?1",
        params![card.entry.id, token::now()],
    )?;
    boards::touch(c, card.board.id)
}

/// Hängt unten an eine Liste eine Karte an (braucht „Schreiben“).
pub fn create(c: &mut Connection, user: i64, list: i64, title: &str) -> Outcome<(i64, i64)> {
    let tx = c.transaction()?;
    let board = match boards::of_list(&tx, user, list, Role::Write)? {
        Ok(b) => b,
        Err(d) => return Ok(Err(d.into())),
    };
    if boards::lists(&tx, board.id)?
        .iter()
        .any(|l| l.id == list && l.loans)
    {
        return Ok(Err(Refused::No(loans::NEEDS_DETAILS)));
    }
    let id = match insert(&tx, user, &board, list, title)? {
        Ok(id) => id,
        Err(r) => return Ok(Err(r)),
    };
    tx.commit()?;
    Ok(Ok((board.id, id)))
}

/// Ist auf dem Board Platz für eine weitere Karte? Das Archiv zählt nicht mit.
pub fn has_room(c: &Connection, board: i64) -> Result<bool, DbError> {
    let have: i64 = c.query_row(
        "SELECT count(*) FROM cards k JOIN board_lists l ON l.id = k.list_id \
         WHERE l.board_id = ?1 AND k.archived_at IS NULL",
        [board],
        |r| r.get(0),
    )?;
    Ok(have < MAX_CARDS)
}

/// Schreibt eine neue Karte. Rechte an `board` und dass `list` dazugehört, prüft
/// der Aufrufer in derselben Transaktion.
pub fn insert(tx: &Connection, user: i64, board: &Board, list: i64, title: &str) -> Outcome<i64> {
    let Some(title) = entries::normalize_title(title) else {
        return Ok(Err(Refused::No(BAD_TITLE)));
    };
    if !has_room(tx, board.id)? {
        return Ok(Err(Refused::No(TOO_MANY_CARDS)));
    }
    tx.execute(
        "INSERT INTO entries (id, space_id, kind, title, created_by, created_at, updated_at, filed_at) \
         VALUES ((SELECT id + 1 FROM last_ids WHERE name = 'entries'), \
         ?1, 'card', ?2, ?3, ?4, ?4, ?4)",
        params![board.space.id, title, user, token::now()],
    )?;
    let id = tx.last_insert_rowid();
    tx.execute(
        "INSERT INTO cards (entry_id, list_id, position) VALUES (?1, ?2, \
         1 + coalesce((SELECT max(position) FROM cards WHERE list_id = ?2), 0))",
        params![id, list],
    )?;
    boards::touch(tx, board.id)?;
    Ok(Ok(id))
}

/// Wie viel Platz [`update`] mit `body` dazu braucht. Es gibt nur eine Fassung,
/// der bisherige Text fällt also weg.
pub fn growth(c: &Connection, user: i64, id: i64, body: &str) -> Result<Usage, DbError> {
    let (Ok(card), Some(body)) = (get(c, user, id, Role::Write)?, notes::normalize_body(body))
    else {
        // Lehnt `update` ab.
        return Ok(Usage::default());
    };
    if card.body == body {
        return Ok(Usage::default());
    }
    Ok(Usage {
        bytes: body.len().saturating_sub(card.body.len()) as u64,
        entries: 0,
    })
}

/// Ändert Titel und Beschreibung (braucht „Schreiben“). `base` ist der Stand,
/// auf dem die Änderung beruht; ist er veraltet, bleibt alles, wie es ist.
pub fn update(
    c: &mut Connection,
    user: i64,
    id: i64,
    base: i64,
    title: &str,
    body: &str,
) -> Outcome<notes::Saved> {
    let tx = c.transaction()?;
    let card = match get(&tx, user, id, Role::Write)? {
        Ok(k) => k,
        Err(d) => return Ok(Err(d.into())),
    };
    if card.archived_at.is_some() {
        return Ok(Err(Refused::No(ARCHIVED)));
    }
    // Bei Verliehenem steht der Titel für Art und Nummer des Geräts.
    let title = if card.loan.is_some() {
        &card.entry.title
    } else {
        title
    };
    let Some(title) = entries::normalize_title(title) else {
        return Ok(Err(Refused::No(BAD_TITLE)));
    };
    let Some(body) = notes::normalize_body(body).filter(|b| b.chars().count() <= MAX_BODY) else {
        return Ok(Err(Refused::No(BAD_BODY)));
    };
    if card.entry.title == title && card.body == body {
        return Ok(Ok(notes::Saved::Unchanged));
    }
    if card.version != base {
        return Ok(Ok(notes::Saved::Conflict));
    }
    tx.execute(
        "UPDATE entries SET title = ?2 WHERE id = ?1",
        params![id, title],
    )?;
    tx.execute(
        "UPDATE cards SET body = ?2, version = version + 1, \
                body_by = CASE WHEN body = ?2 THEN body_by ELSE ?3 END \
         WHERE entry_id = ?1",
        params![id, body, user],
    )?;
    touch(&tx, &card)?;
    tx.commit()?;
    db::flush_deleted(c);
    Ok(Ok(notes::Saved::Done))
}

/// Führt `f` an einer Karte aus, die `user` ändern darf ([`Card::can_edit`]).
pub fn change(
    c: &mut Connection,
    user: i64,
    id: i64,
    f: impl FnOnce(&Connection, &Card) -> Outcome<()>,
) -> Outcome<()> {
    change_if(c, user, id, Card::can_edit, f)
}

/// Wie [`change`], aber es reicht, daran mitzuarbeiten ([`Card::can_work`]).
pub fn work(
    c: &mut Connection,
    user: i64,
    id: i64,
    f: impl FnOnce(&Connection, &Card) -> Outcome<()>,
) -> Outcome<()> {
    change_if(c, user, id, Card::can_work, f)
}

fn change_if(
    c: &mut Connection,
    user: i64,
    id: i64,
    allowed: impl FnOnce(&Card) -> bool,
    f: impl FnOnce(&Connection, &Card) -> Outcome<()>,
) -> Outcome<()> {
    let tx = c.transaction()?;
    let card = match get(&tx, user, id, Role::Read)? {
        Ok(k) => k,
        Err(d) => return Ok(Err(d.into())),
    };
    if !allowed(&card) {
        // Nur wer hier schreibt, erfährt, dass es am Archiv liegt.
        return Ok(Err(
            if card.archived_at.is_some() && card.board.space.role >= Role::Write {
                Refused::No(ARCHIVED)
            } else {
                Denied::Forbidden.into()
            },
        ));
    }
    if let Err(r) = f(&tx, &card)? {
        return Ok(Err(r));
    }
    touch(&tx, &card)?;
    tx.commit()?;
    Ok(Ok(()))
}

/// Setzt oder entfernt (leer) den Termin.
pub fn set_due(c: &mut Connection, user: i64, id: i64, date: &str) -> Outcome<()> {
    change(c, user, id, |c, card| {
        if card.loan.is_some() {
            return Ok(Err(Refused::No(loans::HAS_DURATION)));
        }
        let Ok(date) = folders::parse_date(date) else {
            return Ok(Err(Refused::No(BAD_DATE)));
        };
        c.execute(
            "UPDATE cards SET due_date = ?2 WHERE entry_id = ?1",
            params![id, date],
        )?;
        Ok(Ok(()))
    })
}

/// Markiert eine Karte als erledigt oder wieder offen. Ein verliehenes Gerät ist
/// damit zurück und kommt gleich ins Archiv.
pub fn set_done(c: &mut Connection, user: i64, id: i64, done: bool) -> Outcome<()> {
    work(c, user, id, |c, card| {
        c.execute(
            "UPDATE cards SET done_at = CASE WHEN ?2 THEN coalesce(done_at, ?3) END, \
                    archived_at = CASE WHEN ?2 AND ?4 THEN ?3 END \
             WHERE entry_id = ?1",
            params![id, done, token::now(), card.loan.is_some()],
        )?;
        Ok(Ok(()))
    })
}

/// Wohin eine Karte in der Liste kommt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// Vor diese Karte.
    Before(i64),
    /// Ganz oben.
    Top,
    /// Ganz unten.
    Bottom,
}

/// Verschiebt eine Karte in eine Liste desselben Boards.
pub fn move_to(c: &mut Connection, user: i64, id: i64, list: i64, place: Place) -> Outcome<()> {
    change(c, user, id, |c, card| {
        let lists = boards::lists(c, card.board.id)?;
        let Some(to) = lists.iter().find(|l| l.id == list) else {
            return Ok(Err(Refused::No(PLACE_GONE)));
        };
        if to.loans != card.loan.is_some() {
            return Ok(Err(Refused::No(loans::STAYS)));
        }
        let mut order = {
            let mut stmt = c.prepare(
                "SELECT entry_id FROM cards WHERE list_id = ?1 AND entry_id <> ?2 \
                 AND archived_at IS NULL \
                 ORDER BY position, entry_id",
            )?;
            let rows = stmt.query_map([list, id], |r| r.get(0))?;
            rows.collect::<Result<Vec<i64>, _>>()?
        };
        let before = match place {
            Place::Before(b) => Some(b),
            Place::Top => order.first().copied(),
            Place::Bottom => None,
        };
        if boards::place(&mut order, id, before).is_none() {
            return Ok(Err(Refused::No(PLACE_GONE)));
        }
        for (i, k) in (1_i64..).zip(&order) {
            c.execute(
                "UPDATE cards SET list_id = ?2, position = ?3 \
                 WHERE entry_id = ?1 AND (list_id, position) IS NOT (?2, ?3)",
                params![k, list, i],
            )?;
        }
        Ok(Ok(()))
    })
}

/// Löscht eine Karte (braucht „Schreiben“). Liefert das Board.
pub fn delete(c: &mut Connection, user: i64, id: i64) -> Outcome<i64> {
    let tx = c.transaction()?;
    let card = match get(&tx, user, id, Role::Write)? {
        Ok(k) => k,
        Err(d) => return Ok(Err(d.into())),
    };
    tx.execute("DELETE FROM entries WHERE id = ?1", [id])?;
    boards::touch(&tx, card.board.id)?;
    tx.commit()?;
    db::flush_deleted(c);
    Ok(Ok(card.board.id))
}

// ------------------------------------------------------- Zuständige

/// Person an einer Karte.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    /// Konto.
    pub id: i64,
    /// Anzeigename.
    pub name: String,
    /// Stand des Profilbilds, falls es eines gibt.
    pub avatar: Option<i64>,
}

impl Person {
    /// Anfangsbuchstabe für das Platzhalter-Bild.
    pub fn initial(&self) -> String {
        let first = self.name.chars().next();
        first
            .map(|c| c.to_uppercase().collect())
            .unwrap_or_default()
    }
}

pub const PERSON_COLS: &str =
    "u.id, u.display_name, (SELECT updated_at FROM avatars v WHERE v.user_id = u.id)";

pub fn person(r: &rusqlite::Row<'_>) -> rusqlite::Result<Person> {
    Ok(Person {
        id: r.get(0)?,
        name: r.get(1)?,
        avatar: r.get(2)?,
    })
}

/// Antwort einer zuständigen Person. Zuständig ist sie, bis sie ablehnt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    /// Noch keine.
    Open,
    /// Angenommen oder selbst übernommen.
    Accepted,
    /// Abgelehnt: steht nur noch zur Übersicht da.
    Declined,
}

impl Answer {
    /// Wert in Formularen und in der DB.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Accepted => "accepted",
            Self::Declined => "declined",
        }
    }

    /// Liest einen Wert aus Formular oder DB.
    pub fn parse(s: &str) -> Option<Self> {
        [Self::Open, Self::Accepted, Self::Declined]
            .into_iter()
            .find(|a| a.as_str() == s)
    }

    /// Anzeigename.
    pub fn label(self) -> &'static str {
        match self {
            Self::Open => "noch keine Antwort",
            Self::Accepted => "angenommen",
            Self::Declined => "abgelehnt",
        }
    }
}

impl rusqlite::types::FromSql for Answer {
    fn column_result(v: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
        Self::parse(v.as_str()?).ok_or(rusqlite::types::FromSqlError::InvalidType)
    }
}

/// Wer einer Karte zugewiesen ist, mit Antwort.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    /// Person.
    pub person: Person,
    /// Ihre Antwort.
    pub answer: Answer,
    /// Wer sie zugewiesen hat; leer bei sich selbst und bei alten Zuweisungen.
    pub by: Option<String>,
}

/// Zugewiesene einer Karte, auch mit „abgelehnt“. Rechte prüft der Aufrufer mit
/// [`get`].
pub fn members(c: &Connection, id: i64) -> Result<Vec<Member>, DbError> {
    let mut stmt = c.prepare(&format!(
        "SELECT {PERSON_COLS}, m.state, b.display_name FROM card_members m \
         JOIN users u ON u.id = m.user_id \
         LEFT JOIN users b ON b.id = m.assigned_by AND b.id <> m.user_id \
         WHERE m.card_id = ?1 ORDER BY u.display_name COLLATE NOCASE, u.id"
    ))?;
    let rows = stmt.query_map([id], |r| {
        Ok(Member {
            person: person(r)?,
            answer: r.get(3)?,
            by: r.get(4)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Wer an einer Karte des Bereichs zuständig sein kann: alle mit Zugriff.
/// Rechte prüft der Aufrufer.
pub fn assignable(c: &Connection, space: i64) -> Result<Vec<Person>, DbError> {
    let mut stmt = c.prepare(&format!(
        "SELECT {PERSON_COLS} FROM users u WHERE u.disabled = 0 AND (\
         u.id IN (SELECT user_id FROM space_members WHERE space_id = ?1) \
         OR u.id = (SELECT owner_id FROM spaces WHERE id = ?1)) \
         ORDER BY u.display_name COLLATE NOCASE, u.id"
    ))?;
    let rows = stmt.query_map([space], person)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Weist `who` zu. Wer sich selbst einträgt, hat damit angenommen; wer schon
/// zugewiesen ist, bleibt es mit seiner Antwort, nach „abgelehnt“ wird neu gefragt.
fn put_member(c: &Connection, user: i64, id: i64, who: i64) -> Result<(), DbError> {
    let now = token::now();
    if who == user {
        c.execute(
            "INSERT INTO card_members (card_id, user_id, state, assigned_by, assigned_at, answered_at) \
             VALUES (?1, ?2, 'accepted', ?2, ?3, ?3) \
             ON CONFLICT DO UPDATE SET state = 'accepted', answered_at = excluded.answered_at \
             WHERE state <> 'accepted'",
            [id, who, now],
        )?;
    } else {
        c.execute(
            "INSERT INTO card_members (card_id, user_id, state, assigned_by, assigned_at) \
             VALUES (?1, ?2, 'open', ?3, ?4) \
             ON CONFLICT DO UPDATE SET state = 'open', assigned_by = excluded.assigned_by, \
                 assigned_at = excluded.assigned_at, answered_at = NULL \
             WHERE state = 'declined'",
            [id, who, user, now],
        )?;
    }
    Ok(())
}

/// Macht `who` zuständig oder nimmt es zurück. Zuständig wird nur, wer den
/// Bereich lesen darf; wer ihn verlässt, fällt durch einen Trigger heraus. Freie
/// Aufgaben auf dem Team-Board nimmt sich jeder selbst ([`Card::can_take`]).
pub fn assign(c: &mut Connection, user: i64, id: i64, who: i64, on: bool) -> Outcome<()> {
    let takes = on && who == user;
    let allowed = |k: &Card| k.can_edit() || (takes && k.can_take());
    change_if(c, user, id, allowed, |c, card| {
        if !on {
            crate::reminders::forget_shared(c, who, id)?;
            c.execute(
                "DELETE FROM card_members WHERE card_id = ?1 AND user_id = ?2",
                [id, who],
            )?;
            return Ok(Ok(()));
        }
        if spaces::require(c, who, card.board.space.id, Role::Read)?.is_err() {
            return Ok(Err(Refused::No(NOT_A_MEMBER)));
        }
        put_member(c, user, id, who)?;
        Ok(Ok(()))
    })
}

/// Weist alle aus einer Gruppe zu, die den Bereich lesen dürfen und noch nicht an
/// der Karte stehen. Wer schon abgelehnt hat, wird so nicht noch einmal gefragt.
/// Wer später in die Gruppe kommt, ist nicht dabei.
pub fn assign_group(c: &mut Connection, user: i64, id: i64, group: i64) -> Outcome<()> {
    change(c, user, id, |c, card| {
        let there: Vec<i64> = members(c, id)?.iter().map(|m| m.person.id).collect();
        let mut new: Vec<i64> = assignable(c, card.board.space.id)?
            .iter()
            .map(|p| p.id)
            .filter(|p| !there.contains(p))
            .collect();
        let in_group = crate::groups::member_ids(c, group)?;
        new.retain(|p| in_group.contains(p));
        if new.is_empty() {
            return Ok(Err(Refused::No(NOBODY_NEW)));
        }
        for who in new {
            put_member(c, user, id, who)?;
        }
        Ok(Ok(()))
    })
}

/// Nimmt eine Zuweisung an oder lehnt sie ab. Das darf nur die Person selbst,
/// dafür reicht „Lesen“. Die Antwort lässt sich später ändern.
pub fn answer(c: &mut Connection, user: i64, id: i64, accept: bool) -> Outcome<()> {
    let tx = c.transaction()?;
    let card = match get(&tx, user, id, Role::Read)? {
        Ok(k) => k,
        Err(d) => return Ok(Err(d.into())),
    };
    if card.archived_at.is_some() {
        return Ok(Err(Refused::No(ARCHIVED)));
    }
    let to = if accept {
        Answer::Accepted
    } else {
        Answer::Declined
    };
    let there: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM card_members WHERE card_id = ?1 AND user_id = ?2)",
        [id, user],
        |r| r.get(0),
    )?;
    if !there {
        return Ok(Err(Refused::No(NOT_ASSIGNED)));
    }
    let changed = tx.execute(
        "UPDATE card_members SET state = ?3, answered_at = ?4 \
         WHERE card_id = ?1 AND user_id = ?2 AND state <> ?3",
        params![id, user, to.as_str(), token::now()],
    )?;
    if changed > 0 {
        if !accept {
            crate::reminders::forget_shared(&tx, user, id)?;
        }
        touch(&tx, &card)?;
    }
    tx.commit()?;
    Ok(Ok(()))
}

// ------------------------------------------------------- Checkliste

/// Punkt einer Checkliste.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    /// ID.
    pub id: i64,
    /// Text.
    pub text: String,
    /// Abgehakt?
    pub done: bool,
}

/// Checkliste einer Karte. Rechte prüft der Aufrufer mit [`get`].
pub fn checks(c: &Connection, id: i64) -> Result<Vec<Check>, DbError> {
    let mut stmt =
        c.prepare("SELECT id, text, done FROM card_checks WHERE card_id = ?1 ORDER BY id")?;
    let rows = stmt.query_map([id], |r| {
        Ok(Check {
            id: r.get(0)?,
            text: r.get(1)?,
            done: r.get(2)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Hängt einen Punkt an die Checkliste.
pub fn add_check(c: &mut Connection, user: i64, id: i64, raw: &str) -> Outcome<()> {
    change(c, user, id, |c, _| {
        let Some(t) = text::line(raw, 1, MAX_CHECK) else {
            return Ok(Err(Refused::No(BAD_CHECK)));
        };
        let have: i64 = c.query_row(
            "SELECT count(*) FROM card_checks WHERE card_id = ?1",
            [id],
            |r| r.get(0),
        )?;
        if have >= MAX_CHECKS {
            return Ok(Err(Refused::No(TOO_MANY_CHECKS)));
        }
        c.execute(
            "INSERT INTO card_checks (id, card_id, text, created_by) \
             VALUES ((SELECT id + 1 FROM last_ids WHERE name = 'card_checks'), \
             ?1, ?2, ?3)",
            params![id, t, user],
        )?;
        Ok(Ok(()))
    })
}

/// Änderung an einem Punkt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckChange {
    /// Abhaken oder wieder öffnen.
    Done(bool),
    /// Löschen.
    Delete,
}

/// Ändert einen Punkt der Karte `id`; Punkte anderer Karten gibt es hier nicht.
pub fn change_check(
    c: &mut Connection,
    user: i64,
    id: i64,
    check: i64,
    what: CheckChange,
) -> Outcome<()> {
    let run = |c: &Connection, _: &Card| {
        let hit = match what {
            CheckChange::Done(done) => c.execute(
                "UPDATE card_checks SET done = ?3 WHERE id = ?1 AND card_id = ?2",
                params![check, id, done],
            )?,
            CheckChange::Delete => c.execute(
                "DELETE FROM card_checks WHERE id = ?1 AND card_id = ?2",
                [check, id],
            )?,
        };
        Ok(if hit == 0 {
            Err(Denied::NotFound.into())
        } else {
            Ok(())
        })
    };
    let res = match what {
        CheckChange::Done(_) => work(c, user, id, run)?,
        CheckChange::Delete => change(c, user, id, run)?,
    };
    if res.is_ok() && what == CheckChange::Delete {
        db::flush_deleted(c);
    }
    Ok(res)
}

// ------------------------------------------------------- Board-Ansicht

/// Niemand ist zuständig: keiner zugewiesen, oder alle haben abgelehnt.
pub const FREE: &str = "NOT EXISTS (SELECT 1 FROM card_members m \
     WHERE m.card_id = k.entry_id AND m.state <> 'declined')";

/// Karte auf dem Board.
#[derive(Debug, Clone)]
pub struct Row {
    /// ID.
    pub id: i64,
    /// Liste.
    pub list_id: i64,
    /// Titel.
    pub title: String,
    /// Fällig am `JJJJ-MM-TT`.
    pub due: Option<String>,
    /// Termin vorbei und nicht erledigt?
    pub overdue: bool,
    /// Erledigt?
    pub done: bool,
    /// Hat eine Beschreibung.
    pub has_body: bool,
    /// Abgehakte Punkte.
    pub checked: i64,
    /// Punkte insgesamt.
    pub checks: i64,
    /// Kommentare.
    pub comments: i64,
    /// Verknüpfte Notizen und Dateien, die das Konto lesen darf.
    pub links: i64,
    /// Tags.
    pub tags: Vec<String>,
    /// Zuständige, ohne die, die abgelehnt haben.
    pub members: Vec<Person>,
    /// Bei einem verliehenen Gerät: wer es hat.
    pub borrower: Option<String>,
}

/// Alle Karten eines Boards ohne das Archiv, je Liste von oben nach unten. Rechte prüft der
/// Aufrufer mit [`boards::get`]; `user` zählt nur bei den Verknüpfungen.
pub fn on_board(c: &Connection, user: i64, board: i64) -> Result<Vec<Row>, DbError> {
    const CARDS: &str = "cards k JOIN board_lists l ON l.id = k.list_id AND l.board_id = ?1";
    let mut tags: HashMap<i64, Vec<String>> = HashMap::new();
    let mut stmt = c.prepare(&format!(
        "SELECT k.entry_id, t.tag FROM {CARDS} JOIN entry_tags t ON t.entry_id = k.entry_id \
         ORDER BY t.key"
    ))?;
    for row in stmt.query_map([board], |r| Ok((r.get(0)?, r.get(1)?)))? {
        let (id, tag) = row?;
        tags.entry(id).or_default().push(tag);
    }
    let mut members: HashMap<i64, Vec<Person>> = HashMap::new();
    let mut stmt = c.prepare(&format!(
        "SELECT {PERSON_COLS}, k.entry_id FROM {CARDS} \
         JOIN card_members m ON m.card_id = k.entry_id AND m.state <> 'declined' \
         JOIN users u ON u.id = m.user_id \
         ORDER BY u.display_name COLLATE NOCASE, u.id"
    ))?;
    for row in stmt.query_map([board], |r| Ok((r.get(3)?, person(r)?)))? {
        let (id, p) = row?;
        members.entry(id).or_default().push(p);
    }
    let mut links: HashMap<i64, i64> = HashMap::new();
    let mut stmt = c.prepare(&format!(
        "SELECT x.card_id, count(*) FROM board_lists l JOIN cards k ON k.list_id = l.id \
         JOIN card_links x ON x.card_id = k.entry_id JOIN entries e ON e.id = x.entry_id \
         WHERE l.board_id = ?2 AND e.space_id IN ({}) GROUP BY x.card_id",
        spaces::READABLE_IDS_SQL
    ))?;
    for row in stmt.query_map([user, board], |r| Ok((r.get(0)?, r.get(1)?)))? {
        let (id, n) = row?;
        links.insert(id, n);
    }
    let mut stmt = c.prepare(&format!(
        "SELECT k.entry_id, k.list_id, e.title, k.due_date, {OVERDUE}, k.done_at IS NOT NULL, \
                k.body <> '', \
                (SELECT count(*) FROM card_checks x WHERE x.card_id = k.entry_id AND x.done = 1), \
                (SELECT count(*) FROM card_checks x WHERE x.card_id = k.entry_id), \
                (SELECT count(*) FROM card_comments x WHERE x.card_id = k.entry_id), v.borrower \
         FROM {CARDS} JOIN entries e ON e.id = k.entry_id \
         LEFT JOIN card_loans v ON v.card_id = k.entry_id WHERE k.archived_at IS NULL \
         ORDER BY k.list_id, k.position, k.entry_id"
    ))?;
    let rows = stmt.query_map([board], |r| {
        let id = r.get(0)?;
        Ok(Row {
            id,
            list_id: r.get(1)?,
            title: r.get(2)?,
            due: r.get(3)?,
            overdue: r.get(4)?,
            done: r.get(5)?,
            has_body: r.get(6)?,
            checked: r.get(7)?,
            checks: r.get(8)?,
            comments: r.get(9)?,
            borrower: r.get(10)?,
            links: links.remove(&id).unwrap_or_default(),
            tags: tags.remove(&id).unwrap_or_default(),
            members: members.remove(&id).unwrap_or_default(),
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{
        boards::{LIST_CHANGED, List},
        db::Db,
        keys::MasterKey,
        notes::Saved,
        search::{self, Filter, Form},
        spaces::Change,
        users,
    };

    pub(crate) struct World {
        pub anna: i64,
        pub bob: i64,
        pub eve: i64,
        pub space: i64,
        pub board: i64,
        /// Offen, In Arbeit, Erledigt.
        pub lists: Vec<i64>,
    }

    /// Anna verwaltet den Bereich, Bob liest mit, Eve gehört nicht dazu.
    pub(crate) async fn with_board(
        f: impl FnOnce(&mut Connection, World) -> Result<(), DbError> + Send + 'static,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path(), &MasterKey::from_derived(&[8; 32])).unwrap();
        db.call(|c| {
            let user = |n: &str| users::create(c, n, n, "$argon2id$dummy-hash-xx", false);
            let (anna, bob, eve) = (user("anna")?, user("bob")?, user("eve")?);
            let space = spaces::create_shared(c, anna, "Team")?.unwrap();
            spaces::change_member(c, space, Change::Add(bob, Role::Read))?.unwrap();
            let board = boards::create(c, anna, space, "Plan", &boards::DEFAULT_LISTS)?.unwrap();
            let lists = boards::lists(c, board)?.into_iter().map(|l| l.id).collect();
            f(
                c,
                World {
                    anna,
                    bob,
                    eve,
                    space,
                    board,
                    lists,
                },
            )
        })
        .await
        .unwrap();
    }

    pub(crate) fn card(c: &mut Connection, w: &World, list: usize, title: &str) -> i64 {
        create(c, w.anna, w.lists[list], title).unwrap().unwrap().1
    }

    /// Titel je Liste.
    fn layout(c: &Connection, w: &World) -> Vec<Vec<String>> {
        let rows = on_board(c, w.anna, w.board).unwrap();
        let of = |l: i64| {
            let cards = rows.iter().filter(|r| r.list_id == l);
            cards.map(|r| r.title.clone()).collect()
        };
        w.lists.iter().map(|l| of(*l)).collect()
    }

    fn count(c: &Connection, table: &str) -> i64 {
        c.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }

    #[tokio::test]
    async fn rights_follow_the_space() {
        with_board(|c, w| {
            let k = card(c, &w, 0, "Karte");
            add_check(c, w.anna, k, "Punkt")?.unwrap();
            let check = checks(c, k)?[0].id;
            assert!(get(c, w.bob, k, Role::Read)?.is_ok());
            assert!(boards::get(c, w.bob, w.board, Role::Read)?.is_ok());
            assert_eq!(boards::recent(c, w.bob, None, 9)?.len(), 1);
            assert!(boards::recent(c, w.eve, None, 9)?.is_empty());
            for (who, want) in [(w.bob, Denied::Forbidden), (w.eve, Denied::NotFound)] {
                let no = Err(Refused::Denied(want));
                let (l, b) = (w.lists[0], w.board);
                assert_eq!(boards::create(c, who, w.space, "x", &[])?, no.map(|()| 0));
                assert_eq!(boards::rename(c, who, b, "x")?, no);
                assert_eq!(boards::delete(c, who, b)?, no);
                assert_eq!(boards::add_list(c, who, b, "x")?, no.map(|()| 0));
                assert_eq!(boards::rename_list(c, who, l, "x")?, no.map(|()| 0));
                assert_eq!(boards::move_list(c, who, l, None)?, no.map(|()| 0));
                assert_eq!(boards::delete_list(c, who, l, &[k])?, no.map(|()| 0));
                assert_eq!(create(c, who, l, "x")?, no.map(|()| (0, 0)));
                assert_eq!(update(c, who, k, 1, "x", "")?, no.map(|()| Saved::Done));
                assert_eq!(set_due(c, who, k, "2026-01-01")?, no);
                assert_eq!(set_done(c, who, k, true)?, no);
                assert_eq!(move_to(c, who, k, l, Place::Top)?, no);
                assert_eq!(assign(c, who, k, who, true)?, no);
                assert_eq!(add_check(c, who, k, "x")?, no);
                assert_eq!(change_check(c, who, k, check, CheckChange::Delete)?, no);
                assert_eq!(delete(c, who, k)?, no.map(|()| 0));
            }
            assert_eq!(
                get(c, w.eve, k, Role::Read)?.map(|_| ()),
                Err(Denied::NotFound)
            );
            assert_eq!(layout(c, &w), [vec!["Karte"], vec![], vec![]]);
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn only_growth_counts_against_the_quota() {
        with_board(|c, w| {
            spaces::change_member(c, w.space, Change::SetRole(w.bob, Role::Write))?.unwrap();
            let k = card(c, &w, 0, "Karte");
            let grow = |c: &Connection, who, body: &str| growth(c, who, k, body).unwrap().bytes;
            assert_eq!(grow(c, w.anna, "abcdef"), 6);
            update(c, w.anna, k, 1, "Karte", "abcdef")?.unwrap();
            assert_eq!(grow(c, w.anna, "abcdefgh"), 2);
            assert_eq!(grow(c, w.anna, "abc"), 0);
            // Wer schreibt, ist egal: Der Text liegt im selben Bereich.
            assert_eq!(grow(c, w.bob, "abc"), 0);
            assert_eq!(grow(c, w.bob, "abcdefg"), 1);
            assert_eq!(grow(c, w.bob, "abcdef"), 0);
            update(c, w.bob, k, 2, "Neu", "abcdef")?.unwrap();
            assert_eq!(crate::quota::shared_bytes(c)?, 6);
            assert_eq!(crate::quota::usage(c, w.anna)?.bytes, 0);
            // Wer nicht zugreifen darf, erfährt auch hier nichts.
            assert_eq!(grow(c, w.eve, "x"), 0);
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn cards_move_within_their_board() {
        with_board(|c, w| {
            let (a, b, d) = (
                card(c, &w, 0, "a"),
                card(c, &w, 0, "b"),
                card(c, &w, 0, "d"),
            );
            let to = |c: &mut Connection, k, l: usize, p| move_to(c, w.anna, k, w.lists[l], p);
            to(c, d, 0, Place::Before(b))?.unwrap();
            assert_eq!(layout(c, &w), [vec!["a", "d", "b"], vec![], vec![]]);
            to(c, a, 0, Place::Bottom)?.unwrap();
            to(c, b, 0, Place::Top)?.unwrap();
            assert_eq!(layout(c, &w), [vec!["b", "d", "a"], vec![], vec![]]);
            to(c, a, 1, Place::Top)?.unwrap();
            to(c, b, 1, Place::Before(a))?.unwrap();
            assert_eq!(layout(c, &w), [vec!["d"], vec!["b", "a"], vec![]]);
            // Der Nachbar liegt inzwischen woanders, oder es ist die Karte selbst.
            let gone = Err(Refused::No(PLACE_GONE));
            assert_eq!(to(c, d, 0, Place::Before(a))?, gone);
            assert_eq!(to(c, d, 0, Place::Before(d))?, gone);
            // Auch mit Schreibrecht auf beiden geht es nicht auf ein anderes Board.
            let other = boards::create(c, w.anna, w.space, "B", &["x"])?.unwrap();
            let foreign = boards::lists(c, other)?[0].id;
            assert_eq!(move_to(c, w.anna, d, foreign, Place::Top)?, gone);
            assert_eq!(
                boards::move_list(c, w.anna, w.lists[0], Some(foreign))?,
                Err(Refused::No(PLACE_GONE))
            );
            assert_eq!(layout(c, &w), [vec!["d"], vec!["b", "a"], vec![]]);
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn lists_move_and_go_with_their_cards() {
        with_board(|c, w| {
            let names = |c: &Connection| -> Vec<String> {
                let all: Vec<List> = boards::lists(c, w.board).unwrap();
                all.into_iter().map(|l| l.title).collect()
            };
            let [open, _, done] = w.lists[..] else {
                unreachable!()
            };
            boards::move_list(c, w.anna, done, Some(open))?.unwrap();
            assert_eq!(names(c), ["Erledigt", "Offen", "In Arbeit"]);
            boards::move_list(c, w.anna, open, None)?.unwrap();
            assert_eq!(names(c), ["Erledigt", "In Arbeit", "Offen"]);
            let (a, b) = (card(c, &w, 0, "a"), card(c, &w, 0, "b"));
            // Seit dem Laden der Seite kam eine Karte dazu, ging weg oder wurde
            // gegen eine andere getauscht.
            for seen in [&[a][..], &[a, b, b + 1], &[a, b + 1]] {
                assert_eq!(
                    boards::delete_list(c, w.anna, open, seen)?,
                    Err(Refused::No(LIST_CHANGED))
                );
            }
            boards::delete_list(c, w.anna, open, &[b, a])?.unwrap();
            assert_eq!(names(c), ["Erledigt", "In Arbeit"]);
            assert_eq!(count(c, "entries"), 0);
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn nothing_is_left_behind() {
        with_board(|c, w| {
            let fill = |c: &mut Connection, list: i64| {
                let k = create(c, w.anna, list, "Karte").unwrap().unwrap().1;
                update(c, w.anna, k, 1, "Karte", "Text").unwrap().unwrap();
                add_check(c, w.anna, k, "Punkt").unwrap().unwrap();
                crate::comments::add(c, w.anna, k, "eins").unwrap().unwrap();
                crate::comments::add(c, w.anna, k, "zwei").unwrap().unwrap();
                assign(c, w.anna, k, w.bob, true).unwrap().unwrap();
                crate::tags::add_all(c, k, &["t".into()]).unwrap();
                k
            };
            let empty = |c: &Connection| {
                for t in [
                    "entries",
                    "cards",
                    "card_checks",
                    "card_comments",
                    "card_members",
                    "entry_tags",
                ] {
                    assert_eq!(count(c, t), 0, "{t}");
                }
                for t in ["search_notes", "search_entries"] {
                    assert_eq!(count(c, t), 0, "{t}");
                }
            };
            let k = fill(c, w.lists[0]);
            assert_eq!(delete(c, w.anna, k)?, Ok(w.board));
            empty(c);
            // Nur so: Der Weg für Dateien ließe das offene Board veraltet stehen.
            let k = fill(c, w.lists[0]);
            assert_eq!(entries::delete(c, w.anna, k)?, Err(Denied::NotFound));
            delete(c, w.anna, k)?.unwrap();
            empty(c);
            fill(c, w.lists[1]);
            boards::delete(c, w.anna, w.board)?.unwrap();
            empty(c);
            // Nur das Team-Board bleibt.
            assert_eq!(count(c, "board_lists"), 3);
            let board = boards::create(c, w.anna, w.space, "Neu", &["x"])?.unwrap();
            let list = boards::lists(c, board)?[0].id;
            fill(c, list);
            spaces::delete_shared(c, w.space)?.unwrap();
            empty(c);
            assert_eq!(count(c, "boards"), 1);
            // Privater Bereich: geht mit dem Konto.
            let own = spaces::tests::private_of(c, w.eve);
            let board = boards::create(c, w.eve, own, "Privat", &["x"])?.unwrap();
            let list = boards::lists(c, board)?[0].id;
            create(c, w.eve, list, "Karte")?.unwrap();
            users::delete(c, w.eve)?;
            empty(c);
            assert_eq!(count(c, "boards"), 1);
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn cards_never_leave_the_space_of_their_board() {
        with_board(|c, w| {
            let k = card(c, &w, 0, "Karte");
            let own = spaces::tests::private_of(c, w.anna);
            let gone = Err(Denied::NotFound);
            assert_eq!(
                entries::move_to(c, w.anna, k, own, crate::quota::Quota::default())?,
                Err(Denied::NotFound.into())
            );
            let details = entries::Details::default();
            assert_eq!(entries::classify(c, w.anna, k, &details)?.map(|_| ()), gone);
            assert_eq!(entries::move_to_fixed(c, w.anna, k)?.map(|_| ()), gone);
            assert_eq!(
                entries::move_to_folder(c, w.anna, k, None)?.map(|_| ()),
                gone
            );
            // Selbst ein Fehler im Code käme an der Datenbank nicht vorbei.
            let moved = c.execute("UPDATE entries SET space_id = ?2 WHERE id = ?1", [k, own]);
            assert!(moved.is_err());
            let other = boards::create(c, w.anna, own, "Privat", &["x"])?.unwrap();
            let list = boards::lists(c, other)?[0].id;
            let moved = c.execute(
                "UPDATE cards SET list_id = ?2 WHERE entry_id = ?1",
                [k, list],
            );
            assert!(moved.is_err());
            // In der Ablage tauchen Karten nicht auf.
            assert!(entries::in_folder(c, w.space, None, true, 9)?.is_empty());
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn text_is_never_overwritten_silently() {
        with_board(|c, w| {
            let k = card(c, &w, 0, "Karte");
            let save = |c: &mut Connection, base, title: &str, body: &str| {
                update(c, w.anna, k, base, title, body).unwrap()
            };
            assert_eq!(save(c, 1, "Karte", "eins\r\nzwei"), Ok(Saved::Done));
            assert_eq!(save(c, 1, "Karte", "drei"), Ok(Saved::Conflict));
            assert_eq!(save(c, 1, "Karte", "eins\nzwei"), Ok(Saved::Unchanged));
            assert_eq!(get(c, w.anna, k, Role::Read)?.unwrap().body, "eins\nzwei");
            let long = "ä".repeat(MAX_BODY);
            assert_eq!(save(c, 2, "Karte", &long), Ok(Saved::Done));
            let refused = |m| Err(Refused::No(m));
            assert_eq!(save(c, 3, "Karte", &(long + "x")), refused(BAD_BODY));
            assert_eq!(save(c, 3, "a\u{202E}b", ""), refused(BAD_TITLE));
            // Verschieben und Termin ändern den Text nicht und stören niemanden.
            set_due(c, w.anna, k, "2020-02-29")?.unwrap();
            let now = get(c, w.anna, k, Role::Read)?.unwrap();
            assert_eq!((now.version, now.overdue), (3, true));
            set_done(c, w.anna, k, true)?.unwrap();
            assert!(!on_board(c, w.anna, w.board)?[0].overdue);
            assert_eq!(
                set_due(c, w.anna, k, "2021-02-29")?,
                Err(Refused::No(BAD_DATE))
            );
            set_due(c, w.anna, k, "")?.unwrap();
            assert_eq!(get(c, w.anna, k, Role::Read)?.unwrap().due, None);
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn only_people_of_the_space_are_responsible() {
        with_board(|c, w| {
            let k = card(c, &w, 0, "Karte");
            let names = |c: &Connection| -> Vec<String> {
                let all = members(c, k).unwrap();
                all.into_iter().map(|m| m.person.name).collect()
            };
            assert_eq!(
                assign(c, w.anna, k, w.eve, true)?,
                Err(Refused::No(NOT_A_MEMBER))
            );
            assign(c, w.anna, k, w.bob, true)?.unwrap();
            assign(c, w.anna, k, w.bob, true)?.unwrap();
            assign(c, w.anna, k, w.anna, true)?.unwrap();
            assert_eq!(names(c), ["anna", "bob"]);
            assert_eq!(on_board(c, w.anna, w.board)?[0].members.len(), 2);
            assign(c, w.anna, k, w.anna, false)?.unwrap();
            let can: Vec<_> = assignable(c, w.space)?.into_iter().map(|p| p.id).collect();
            assert_eq!(can, [w.anna, w.bob]);
            // Wer den Bereich verlässt, ist auch nicht mehr zuständig.
            spaces::change_member(c, w.space, Change::Remove(w.bob))?.unwrap();
            assert!(names(c).is_empty());
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn people_answer_for_themselves() {
        with_board(|c, w| {
            let k = card(c, &w, 0, "Karte");
            let state = |c: &Connection| -> Vec<(String, Answer, Option<String>)> {
                let all = members(c, k).unwrap();
                all.into_iter()
                    .map(|m| (m.person.name, m.answer, m.by))
                    .collect()
            };
            let bob = |a, by: &str| vec![("bob".to_owned(), a, Some(by.to_owned()))];
            assert_eq!(answer(c, w.bob, k, true)?, Err(Refused::No(NOT_ASSIGNED)));
            assign(c, w.anna, k, w.bob, true)?.unwrap();
            assert_eq!(state(c), bob(Answer::Open, "anna"));
            // „Lesen“ reicht zum Antworten; ohne Zugriff gibt es die Karte nicht.
            assert_eq!(
                answer(c, w.eve, k, true)?,
                Err(Refused::Denied(Denied::NotFound))
            );
            let before = get(c, w.anna, k, Role::Read)?.unwrap().revision;
            answer(c, w.bob, k, false)?.unwrap();
            assert_eq!(state(c), bob(Answer::Declined, "anna"));
            assert!(get(c, w.anna, k, Role::Read)?.unwrap().revision > before);
            assert!(on_board(c, w.anna, w.board)?[0].members.is_empty());
            // Noch einmal zuweisen fragt neu.
            assign(c, w.anna, k, w.bob, true)?.unwrap();
            assert_eq!(state(c), bob(Answer::Open, "anna"));
            answer(c, w.bob, k, true)?.unwrap();
            assign(c, w.anna, k, w.bob, true)?.unwrap();
            assert_eq!(state(c), bob(Answer::Accepted, "anna"));
            // Sich selbst eintragen gilt als angenommen.
            assign(c, w.anna, k, w.anna, true)?.unwrap();
            assert_eq!(state(c)[0], ("anna".into(), Answer::Accepted, None));
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn groups_bring_only_people_with_access() {
        with_board(|c, w| {
            use crate::groups;
            let k = card(c, &w, 0, "Karte");
            let g = groups::create(c, "Garten")?.unwrap();
            assert_eq!(assign_group(c, w.anna, k, g)?, Err(Refused::No(NOBODY_NEW)));
            for who in [w.anna, w.bob, w.eve] {
                assert!(groups::add(c, g, who)?);
            }
            assert_eq!(
                assign_group(c, w.bob, k, g)?,
                Err(Refused::Denied(Denied::Forbidden))
            );
            assign_group(c, w.anna, k, g)?.unwrap();
            let all: Vec<_> = members(c, k)?
                .into_iter()
                .map(|m| (m.person.id, m.answer))
                .collect();
            assert_eq!(all, [(w.anna, Answer::Accepted), (w.bob, Answer::Open)]);
            answer(c, w.bob, k, false)?.unwrap();
            assert_eq!(assign_group(c, w.anna, k, g)?, Err(Refused::No(NOBODY_NEW)));
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn checklists_belong_to_one_card() {
        with_board(|c, w| {
            let (a, b) = (card(c, &w, 0, "a"), card(c, &w, 0, "b"));
            add_check(c, w.anna, a, " eins ")?.unwrap();
            add_check(c, w.anna, a, "zwei")?.unwrap();
            let id = checks(c, a)?[0].id;
            let done = CheckChange::Done(true);
            let not_found = Err(Refused::Denied(Denied::NotFound));
            assert_eq!(change_check(c, w.anna, b, id, done)?, not_found);
            assert_eq!(
                change_check(c, w.anna, b, id, CheckChange::Delete)?,
                not_found
            );
            change_check(c, w.anna, a, id, done)?.unwrap();
            let row = &on_board(c, w.anna, w.board)?[0];
            assert_eq!((row.checked, row.checks), (1, 2));
            assert_eq!(add_check(c, w.anna, a, "")?, Err(Refused::No(BAD_CHECK)));
            for _ in 2..MAX_CHECKS {
                add_check(c, w.anna, a, "x")?.unwrap();
            }
            assert_eq!(
                add_check(c, w.anna, a, "x")?,
                Err(Refused::No(TOO_MANY_CHECKS))
            );
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn search_and_quota_know_cards() {
        with_board(|c, w| {
            let k = card(c, &w, 0, "Zaun");
            update(c, w.anna, k, 1, "Zaun", "Lasur für außen")?.unwrap();
            add_check(c, w.anna, k, "Pinsel")?.unwrap();
            let find = |c: &Connection, who, q: &str, form| {
                let filter = Filter {
                    form,
                    ..Filter::default()
                };
                let words = search::parse(q).unwrap();
                search::run(c, who, &words, &filter, 0).unwrap().hits
            };
            let hits = find(c, w.bob, "lasur", None);
            assert_eq!((hits[0].id, hits[0].kind), (k, Kind::Card));
            assert_eq!(hits[0].body.as_deref(), Some("Lasur für außen"));
            assert_eq!(find(c, w.bob, "zaun", Some(Form::Card)).len(), 1);
            assert!(find(c, w.bob, "zaun", Some(Form::Note)).is_empty());
            assert!(find(c, w.eve, "lasur", None).is_empty());
            update(c, w.anna, k, 2, "Zaun", "anders")?.unwrap();
            assert!(find(c, w.bob, "lasur", None).is_empty());
            let used = crate::quota::usage(c, w.anna)?;
            assert_eq!((used.entries, used.bytes), (1, 0));
            assert_eq!(crate::quota::shared_bytes(c)?, 6 + 6);
            Ok(())
        })
        .await;
    }
}
