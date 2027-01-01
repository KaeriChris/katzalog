//! Verleih: Geräte und wer sie gerade hat, eine gemeinsame Liste des ganzen Teams.
//!
//! Wer ausleiht, ist freier Text und braucht kein Konto. **Rechte:** Die Liste
//! gehört allen; jedes angemeldete Konto sieht und pflegt alles darin. Mit der
//! Rückgabe wird der Eintrag gelöscht, das Gerät ist wieder da.

use rusqlite::{Connection, OptionalExtension, params};

use crate::{
    boards::{Outcome, Refused},
    db::{self, DbError},
    schedule,
    spaces::Denied,
    text,
};

/// Längste Gerätenummer und längste Art.
pub const MAX_DEVICE: usize = 90;
/// Längster Name der ausleihenden Person.
pub const MAX_BORROWER: usize = 100;
/// Längste Angabe zur Dauer.
pub const MAX_DURATION: usize = 60;
/// Längster Kommentar zu einem Gerät.
pub const MAX_NOTE: usize = 300;
/// So viele Geräte gibt es höchstens.
pub const MAX_DEVICES: i64 = 1000;

pub const BAD_DEVICE: &str =
    "Gerätenummer und Art brauchen je 1 bis 90 Zeichen ohne Steuerzeichen.";
pub const BAD_NOTE: &str =
    "Der Kommentar darf höchstens 300 Zeichen haben und keine unsichtbaren Zeichen.";
pub const TAKEN: &str = "Ein Gerät mit dieser Nummer gibt es schon.";
pub const TOO_MANY: &str = "Mehr als 1000 Geräte gehen nicht.";
pub const BAD_BORROWER: &str = "Der Name braucht 1 bis 100 Zeichen ohne Steuerzeichen.";
pub const BAD_START: &str = "Bitte einen gültigen Tag und eine gültige Uhrzeit eingeben.";
pub const BAD_DURATION: &str =
    "Die geschätzte Dauer braucht 1 bis 60 Zeichen, zum Beispiel „2 Wochen“.";
pub const OTHER_LOAN: &str =
    "Das Gerät wurde inzwischen zurückgegeben und neu verliehen. Der neue Verleih bleibt bestehen.";
pub const NOTE_CHANGED: &str = "Noch nicht gespeichert: Jemand hat diesen Kommentar inzwischen geändert. Dein Text steht noch im Formular.";
pub const LENT: &str = "Dieses Gerät ist gerade verliehen. Bitte zuerst zurückgeben.";

/// Wer ein Gerät hat.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loan {
    /// Name der ausleihenden Person.
    pub borrower: String,
    /// Verliehen am `JJJJ-MM-TT`.
    pub lent_on: String,
    /// Verliehen um `HH:MM`.
    pub lent_at: String,
    /// Geschätzte Dauer.
    pub duration: String,
}

/// Ein Gerät; ohne `loan` ist es da.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// ID.
    pub id: i64,
    /// Gerätenummer.
    pub number: String,
    /// Art, etwa „Laptop“.
    pub kind: String,
    /// Kommentar; leer, wenn es keinen gibt.
    pub note: String,
    /// Verleih, wenn es unterwegs ist.
    pub loan: Option<Loan>,
    /// Nummer dieses Verleihs für die Rückgabe, 0 ohne Verleih.
    pub loan_number: i64,
}

/// Alle Geräte nach Art und Nummer.
pub fn list(c: &Connection) -> Result<Vec<Device>, DbError> {
    let mut stmt = c.prepare(
        "SELECT d.id, d.number, d.kind, l.borrower, l.lent_on, l.lent_at, l.duration, d.note, \
                coalesce(l.number, 0) \
         FROM loan_devices d LEFT JOIN loans l ON l.device_id = d.id \
         ORDER BY d.kind COLLATE NOCASE, d.number COLLATE NOCASE, d.id",
    )?;
    let rows = stmt.query_map([], |r| {
        let loan = match r.get::<_, Option<String>>(3)? {
            Some(borrower) => Some(Loan {
                borrower,
                lent_on: r.get(4)?,
                lent_at: r.get(5)?,
                duration: r.get(6)?,
            }),
            None => None,
        };
        Ok(Device {
            id: r.get(0)?,
            number: r.get(1)?,
            kind: r.get(2)?,
            note: r.get(7)?,
            loan,
            loan_number: r.get(8)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Trägt ein Gerät ein.
pub fn add_device(c: &mut Connection, number: &str, kind: &str) -> Outcome<()> {
    let (Some(number), Some(kind)) = (
        text::line(number, 1, MAX_DEVICE),
        text::line(kind, 1, MAX_DEVICE),
    ) else {
        return Ok(Err(Refused::No(BAD_DEVICE)));
    };
    let tx = c.transaction()?;
    let all = list(&tx)?;
    // In Rust verglichen: NOCASE in der Datenbank kennt keine Umlaute.
    let key = number.to_lowercase();
    if all.iter().any(|d| d.number.to_lowercase() == key) {
        return Ok(Err(Refused::No(TAKEN)));
    }
    if i64::try_from(all.len()).unwrap_or(i64::MAX) >= MAX_DEVICES {
        return Ok(Err(Refused::No(TOO_MANY)));
    }
    tx.execute(
        "INSERT INTO loan_devices (id, number, kind) \
         VALUES ((SELECT id + 1 FROM last_ids WHERE name = 'loan_devices'), ?1, ?2)",
        params![number, kind],
    )?;
    tx.commit()?;
    Ok(Ok(()))
}

/// Setzt den einen Kommentar zu einem Gerät, auch wenn es verliehen ist. Leer
/// löscht ihn. `before` ist der Kommentar, den das Formular gezeigt hat; steht dort
/// inzwischen ein anderer, bleibt er.
pub fn set_note(c: &mut Connection, id: i64, before: &str, raw: &str) -> Outcome<()> {
    // Der Browser schickt Zeilenumbrüche als zwei Zeichen, zählt aber eines.
    let raw = raw.replace("\r\n", "\n");
    let before = before.replace("\r\n", "\n");
    let note = text::nfc(raw.trim());
    let bad = |ch: char| ch != '\n' && (ch.is_control() || text::is_hidden(ch));
    if note.chars().count() > MAX_NOTE || note.contains(bad) {
        return Ok(Err(Refused::No(BAD_NOTE)));
    }
    let tx = c.transaction()?;
    let now: Option<String> = tx
        .query_row("SELECT note FROM loan_devices WHERE id = ?1", [id], |r| {
            r.get(0)
        })
        .optional()?;
    match now {
        None => return Ok(Err(Refused::Denied(Denied::NotFound))),
        Some(n) if n != before && n != note => return Ok(Err(Refused::No(NOTE_CHANGED))),
        Some(_) => {}
    }
    tx.execute(
        "UPDATE loan_devices SET note = ?2 WHERE id = ?1",
        params![id, note],
    )?;
    tx.commit()?;
    db::flush_deleted(c);
    Ok(Ok(()))
}

/// Ist das Gerät verliehen? `None`, wenn es das Gerät nicht gibt.
fn is_lent(c: &Connection, id: i64) -> Result<Option<bool>, DbError> {
    Ok(c.query_row(
        "SELECT EXISTS (SELECT 1 FROM loans WHERE device_id = d.id) \
         FROM loan_devices d WHERE d.id = ?1",
        [id],
        |r| r.get(0),
    )
    .optional()?)
}

/// Nur für Geräte, die da sind.
fn require_free(c: &Connection, id: i64) -> Outcome<()> {
    Ok(match is_lent(c, id)? {
        None => Err(Refused::Denied(Denied::NotFound)),
        Some(true) => Err(Refused::No(LENT)),
        Some(false) => Ok(()),
    })
}

/// Löscht ein Gerät, das gerade nicht verliehen ist.
pub fn delete_device(c: &mut Connection, id: i64) -> Outcome<()> {
    let tx = c.transaction()?;
    if let Err(r) = require_free(&tx, id)? {
        return Ok(Err(r));
    }
    tx.execute("DELETE FROM loan_devices WHERE id = ?1", [id])?;
    tx.commit()?;
    db::flush_deleted(c);
    Ok(Ok(()))
}

/// Verleiht ein Gerät. Die Angaben sind noch ungeprüft.
pub fn lend(c: &mut Connection, id: i64, raw: &Loan) -> Outcome<()> {
    let Some(borrower) = text::line(&raw.borrower, 1, MAX_BORROWER) else {
        return Ok(Err(Refused::No(BAD_BORROWER)));
    };
    let (Some(day), Some(time)) = (
        schedule::parse_date(&raw.lent_on),
        schedule::parse_time(&raw.lent_at),
    ) else {
        return Ok(Err(Refused::No(BAD_START)));
    };
    let Some(duration) = text::line(&raw.duration, 1, MAX_DURATION) else {
        return Ok(Err(Refused::No(BAD_DURATION)));
    };
    let tx = c.transaction()?;
    if let Err(r) = require_free(&tx, id)? {
        return Ok(Err(r));
    }
    tx.execute("UPDATE last_ids SET id = id + 1 WHERE name = 'loans'", [])?;
    tx.execute(
        "INSERT INTO loans (device_id, borrower, lent_on, lent_at, duration, number) \
         VALUES (?1, ?2, ?3, ?4, ?5, (SELECT id FROM last_ids WHERE name = 'loans'))",
        params![
            id,
            borrower,
            day.to_string(),
            format!("{:02}:{:02}", time.hour(), time.minute()),
            duration
        ],
    )?;
    tx.commit()?;
    Ok(Ok(()))
}

/// Rückgabe: löscht den Eintrag, das Gerät ist wieder da. `number` ist der Verleih,
/// den die Seite gezeigt hat; ein neuerer bleibt.
pub fn give_back(c: &Connection, id: i64, number: i64) -> Outcome<()> {
    let gone = c.execute(
        "DELETE FROM loans WHERE device_id = ?1 AND number = ?2",
        [id, number],
    )?;
    if gone == 0 {
        return Ok(Err(match is_lent(c, id)? {
            Some(true) => Refused::No(OTHER_LOAN),
            _ => Refused::Denied(Denied::NotFound),
        }));
    }
    db::flush_deleted(c);
    Ok(Ok(()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{db::Db, keys::MasterKey};

    fn loan() -> Loan {
        Loan {
            borrower: " Bob ".into(),
            lent_on: "2026-01-30".into(),
            lent_at: "09:30".into(),
            duration: "2 Wochen".into(),
        }
    }

    #[tokio::test]
    async fn a_device_is_lent_once_and_free_after_its_return() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path(), &MasterKey::from_derived(&[2; 32])).unwrap();
        db.call(|c| {
            let gone = Err(Refused::Denied(Denied::NotFound));
            add_device(c, " Ü-1 ", "Laptop")?.unwrap();
            add_device(c, "K-2", "Kamera")?.unwrap();
            assert_eq!(add_device(c, "ü-1", "x")?, Err(Refused::No(TAKEN)));
            for (n, k) in [("", "x"), ("x", " "), ("a\u{202E}b", "x")] {
                assert_eq!(add_device(c, n, k)?, Err(Refused::No(BAD_DEVICE)));
            }
            let all = list(c)?;
            let names: Vec<_> = all.iter().map(|d| d.number.as_str()).collect();
            assert_eq!(names, ["K-2", "Ü-1"]);
            let id = all[1].id;

            lend(c, id, &loan())?.unwrap();
            let l = list(c)?[1].loan.clone().unwrap();
            assert_eq!((l.borrower.as_str(), l.lent_at.as_str()), ("Bob", "09:30"));
            assert!(list(c)?[0].loan.is_none());
            // Verliehen: nicht noch einmal, und löschen geht auch nicht.
            assert_eq!(lend(c, id, &loan())?, Err(Refused::No(LENT)));
            assert_eq!(delete_device(c, id)?, Err(Refused::No(LENT)));

            // Ein Kommentar je Gerät, auch während es verliehen ist.
            let full = "ü".repeat(MAX_NOTE - 2) + "\r\nx";
            set_note(c, id, "", &full)?.unwrap();
            assert_eq!(list(c)?[1].note.chars().count(), MAX_NOTE);
            for bad in ["x".repeat(MAX_NOTE + 1), "a\u{202E}b".into()] {
                assert_eq!(set_note(c, id, "", &bad)?, Err(Refused::No(BAD_NOTE)));
            }
            set_note(c, id, &full, " Netzteil fehlt ")?.unwrap();
            assert_eq!(list(c)?[1].note, "Netzteil fehlt");
            // Zwei offene Formulare: Der erste Text bleibt, derselbe geht durch.
            let changed = Err(Refused::No(NOTE_CHANGED));
            assert_eq!(set_note(c, id, &full, "Akku schwach")?, changed);
            assert_eq!(set_note(c, id, "", "")?, changed);
            set_note(c, id, "", "Netzteil fehlt")?.unwrap();
            assert_eq!(list(c)?[1].note, "Netzteil fehlt");
            set_note(c, id, "Netzteil fehlt", "  ")?.unwrap();
            assert_eq!(list(c)?[1].note, "");
            assert_eq!(set_note(c, 999, "", "x")?, gone);

            let first = list(c)?[1].loan_number;
            give_back(c, id, first)?.unwrap();
            assert_eq!(give_back(c, id, first)?, gone);
            // Die alte Bestätigung trifft den nächsten Verleih nicht.
            lend(c, id, &loan())?.unwrap();
            assert_eq!(give_back(c, id, first)?, Err(Refused::No(OTHER_LOAN)));
            let second = list(c)?[1].loan_number;
            assert!(second > first && list(c)?[1].loan.is_some());
            give_back(c, id, second)?.unwrap();
            assert!(list(c)?[1].loan.is_none());
            delete_device(c, id)?.unwrap();
            assert_eq!(delete_device(c, id)?, gone);
            assert_eq!(lend(c, id, &loan())?, gone);
            Ok(())
        })
        .await
        .unwrap();
    }

    /// Macht aus gültigen Angaben ungültige.
    type Break = fn(&mut Loan);

    #[tokio::test]
    async fn bad_loans_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path(), &MasterKey::from_derived(&[2; 32])).unwrap();
        db.call(|c| {
            add_device(c, "1", "Laptop")?.unwrap();
            let id = list(c)?[0].id;
            let cases: [(Break, &str); 5] = [
                (|l| l.borrower.clear(), BAD_BORROWER),
                (|l| l.borrower = "x".repeat(101), BAD_BORROWER),
                (|l| l.lent_on = "2026-02-30".into(), BAD_START),
                (|l| l.lent_at = "9:30".into(), BAD_START),
                (|l| l.duration = "x".repeat(61), BAD_DURATION),
            ];
            for (change, message) in cases {
                let mut l = loan();
                change(&mut l);
                assert_eq!(lend(c, id, &l)?, Err(Refused::No(message)));
            }
            assert!(list(c)?[0].loan.is_none());
            Ok(())
        })
        .await
        .unwrap();
    }
}
