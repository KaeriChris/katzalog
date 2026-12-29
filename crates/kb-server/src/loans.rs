//! Verliehene Geräte auf dem Team-Board.
//!
//! Ein verliehenes Gerät ist eine Karte in der Liste „Verleih“ mit Angaben dazu,
//! wer es hat. Ihr Titel sind Art und Nummer des Geräts, ihr Termin der Tag, an
//! dem es voraussichtlich zurück ist. Zurückgegeben heißt erledigt und im Archiv
//! ([`cards::set_done`]). Die Rechte sind die der Karte.

use jiff::{Span, ToSpan as _, civil::Date};
use rusqlite::{Connection, OptionalExtension, params};

use crate::{
    boards::{self, Outcome, Refused},
    cards,
    db::DbError,
    schedule,
    spaces::Role,
    text,
};

/// Längste Art und längste Nummer; beide zusammen sind der Titel der Karte.
pub const MAX_DEVICE: usize = 90;
/// Längster Name der ausleihenden Person.
pub const MAX_BORROWER: usize = 100;
/// Größte Dauer.
pub const MAX_AMOUNT: i64 = 999;

pub const BAD_DEVICE: &str =
    "Art und Nummer des Geräts brauchen je 1 bis 90 Zeichen ohne Steuerzeichen.";
pub const BAD_BORROWER: &str =
    "Der Name der ausleihenden Person braucht 1 bis 100 Zeichen ohne Steuerzeichen.";
pub const BAD_START: &str = "Bitte einen gültigen Tag und eine gültige Uhrzeit eingeben.";
pub const BAD_DURATION: &str = "Bitte als Dauer eine Zahl von 1 bis 999 eingeben.";
pub const NEEDS_DETAILS: &str = "Unter „Verleih“ gehört zu jedem Gerät, wer es hat. Bitte „Gerät verleihen“ auf dem Team-Board benutzen.";
pub const HAS_DURATION: &str = "Bei einem verliehenen Gerät ergibt sich der Termin aus der Dauer. Bitte die Angaben zum Verleih ändern.";
pub const STAYS: &str =
    "Verliehene Geräte bleiben unter „Verleih“, Aufgaben in den anderen Listen.";
pub const NOT_A_LOAN: &str = "Das ist kein verliehenes Gerät.";

/// Einheit der Dauer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Days,
    Weeks,
    Months,
}

impl Unit {
    /// Alle, in der Reihenfolge der Auswahl.
    pub const ALL: [Self; 3] = [Self::Days, Self::Weeks, Self::Months];

    /// Wert in Formularen und in der DB.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Days => "days",
            Self::Weeks => "weeks",
            Self::Months => "months",
        }
    }

    /// Liest einen Wert aus Formular oder DB.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|u| u.as_str() == s)
    }

    /// Anzeigename.
    pub fn label(self) -> &'static str {
        match self {
            Self::Days => "Tage",
            Self::Weeks => "Wochen",
            Self::Months => "Monate",
        }
    }

    fn span(self, n: i64) -> Span {
        match self {
            Self::Days => n.days(),
            Self::Weeks => n.weeks(),
            Self::Months => n.months(),
        }
    }
}

impl rusqlite::types::FromSql for Unit {
    fn column_result(v: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
        Self::parse(v.as_str()?).ok_or(rusqlite::types::FromSqlError::InvalidType)
    }
}

/// Angaben zu einem verliehenen Gerät.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loan {
    /// Art, etwa „Laptop“.
    pub kind: String,
    /// Gerätenummer.
    pub number: String,
    /// Wer es ausgeliehen hat. Frei eingegeben, das muss kein Konto sein.
    pub borrower: String,
    /// Verliehen am `JJJJ-MM-TT`.
    pub lent_on: String,
    /// Verliehen um `HH:MM`.
    pub lent_at: String,
    /// Geschätzte Dauer.
    pub amount: i64,
    /// Einheit der Dauer.
    pub unit: Unit,
}

/// Eingaben aus dem Formular, noch ungeprüft.
#[derive(Debug, Clone, Default)]
pub struct Raw {
    pub kind: String,
    pub number: String,
    pub borrower: String,
    pub date: String,
    pub time: String,
    pub amount: String,
    pub unit: String,
}

/// Prüft die Eingaben. Liefert die Angaben und den Tag, an dem das Gerät
/// voraussichtlich zurück ist.
pub fn check(raw: &Raw) -> Result<(Loan, Date), &'static str> {
    let device = |s: &str| text::line(s, 1, MAX_DEVICE).ok_or(BAD_DEVICE);
    let (kind, number) = (device(&raw.kind)?, device(&raw.number)?);
    let borrower = text::line(&raw.borrower, 1, MAX_BORROWER).ok_or(BAD_BORROWER)?;
    let from = schedule::parse_date(&raw.date).ok_or(BAD_START)?;
    let time = schedule::parse_time(&raw.time).ok_or(BAD_START)?;
    let amount = raw.amount.trim().parse().ok();
    let amount = amount
        .filter(|n| (1..=MAX_AMOUNT).contains(n))
        .ok_or(BAD_DURATION)?;
    let unit = Unit::parse(&raw.unit).ok_or(BAD_DURATION)?;
    let due = from
        .checked_add(unit.span(amount))
        .ok()
        .filter(|d| d.year() <= 9998)
        .ok_or(BAD_DURATION)?;
    let loan = Loan {
        kind,
        number,
        borrower,
        lent_on: from.to_string(),
        lent_at: format!("{:02}:{:02}", time.hour(), time.minute()),
        amount,
        unit,
    };
    Ok((loan, due))
}

/// Angaben zur Karte, wenn sie ein verliehenes Gerät ist. Rechte prüft der
/// Aufrufer.
pub fn of_card(c: &Connection, card: i64) -> Result<Option<Loan>, DbError> {
    Ok(c.query_row(
        "SELECT kind, number, borrower, lent_on, lent_at, amount, unit \
         FROM card_loans WHERE card_id = ?1",
        [card],
        |r| {
            Ok(Loan {
                kind: r.get(0)?,
                number: r.get(1)?,
                borrower: r.get(2)?,
                lent_on: r.get(3)?,
                lent_at: r.get(4)?,
                amount: r.get(5)?,
                unit: r.get(6)?,
            })
        },
    )
    .optional()?)
}

fn title(l: &Loan) -> String {
    format!("{} {}", l.kind, l.number)
}

fn store(c: &Connection, card: i64, l: &Loan, due: Date) -> Result<(), DbError> {
    c.execute(
        "INSERT INTO card_loans (card_id, kind, number, borrower, lent_on, lent_at, amount, unit) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
         ON CONFLICT DO UPDATE SET kind = excluded.kind, number = excluded.number, \
             borrower = excluded.borrower, lent_on = excluded.lent_on, \
             lent_at = excluded.lent_at, amount = excluded.amount, unit = excluded.unit",
        params![
            card,
            l.kind,
            l.number,
            l.borrower,
            l.lent_on,
            l.lent_at,
            l.amount,
            l.unit.as_str()
        ],
    )?;
    c.execute(
        "UPDATE cards SET due_date = ?2 WHERE entry_id = ?1",
        params![card, due.to_string()],
    )?;
    Ok(())
}

/// Trägt ein verliehenes Gerät in die Liste `list` ein (braucht „Schreiben“).
/// Liefert das Board.
pub fn lend(c: &mut Connection, user: i64, list: i64, raw: &Raw) -> Outcome<i64> {
    let tx = c.transaction()?;
    let board = match boards::of_list(&tx, user, list, Role::Write)? {
        Ok(b) => b,
        Err(d) => return Ok(Err(d.into())),
    };
    if !boards::lists(&tx, board.id)?
        .iter()
        .any(|l| l.id == list && l.loans)
    {
        return Ok(Err(Refused::No(NOT_A_LOAN)));
    }
    let (loan, due) = match check(raw) {
        Ok(v) => v,
        Err(m) => return Ok(Err(Refused::No(m))),
    };
    let id = match cards::insert(&tx, user, &board, list, &title(&loan))? {
        Ok(id) => id,
        Err(r) => return Ok(Err(r)),
    };
    store(&tx, id, &loan, due)?;
    tx.commit()?;
    Ok(Ok(board.id))
}

/// Ändert die Angaben, etwa um die Dauer zu verlängern (braucht „Schreiben“).
pub fn update(c: &mut Connection, user: i64, id: i64, raw: &Raw) -> Outcome<()> {
    cards::change(c, user, id, |c, card| {
        if card.loan.is_none() {
            return Ok(Err(Refused::No(NOT_A_LOAN)));
        }
        let (loan, due) = match check(raw) {
            Ok(v) => v,
            Err(m) => return Ok(Err(Refused::No(m))),
        };
        store(c, id, &loan, due)?;
        c.execute(
            "UPDATE entries SET title = ?2 WHERE id = ?1",
            params![id, title(&loan)],
        )?;
        Ok(Ok(()))
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Gültige Eingaben; Bob hat das Gerät für zwei Wochen.
    pub(crate) fn raw() -> Raw {
        Raw {
            kind: " Laptop ".into(),
            number: "0815".into(),
            borrower: "Bob".into(),
            date: "2026-01-30".into(),
            time: "09:30".into(),
            amount: "2".into(),
            unit: "weeks".into(),
        }
    }

    #[test]
    fn duration_becomes_a_date() {
        let due = |amount: &str, unit: &str| {
            let r = Raw {
                amount: amount.into(),
                unit: unit.into(),
                ..raw()
            };
            check(&r).map(|(_, d)| d.to_string())
        };
        assert_eq!(due("3", "days"), Ok("2026-02-02".into()));
        assert_eq!(due("2", "weeks"), Ok("2026-02-13".into()));
        // Den 30. Februar gibt es nicht: letzter Tag des Monats.
        assert_eq!(due("1", "months"), Ok("2026-02-28".into()));
        for (n, u) in [("0", "days"), ("1000", "days"), ("x", "days"), ("1", "")] {
            assert_eq!(due(n, u), Err(BAD_DURATION), "{n} {u}");
        }
        let (loan, _) = check(&raw()).unwrap();
        assert_eq!(title(&loan), "Laptop 0815");
        let bad = |change: fn(&mut Raw)| {
            let mut r = raw();
            change(&mut r);
            check(&r).unwrap_err()
        };
        assert_eq!(bad(|r| r.kind.clear()), BAD_DEVICE);
        assert_eq!(bad(|r| r.number = "a\u{202E}b".into()), BAD_DEVICE);
        assert_eq!(bad(|r| r.borrower = "x".repeat(101)), BAD_BORROWER);
        assert_eq!(bad(|r| r.date = "2026-02-30".into()), BAD_START);
        assert_eq!(bad(|r| r.time = "9:30".into()), BAD_START);
        assert_eq!(bad(|r| r.date = "9998-12-31".into()), BAD_DURATION);
    }
}
