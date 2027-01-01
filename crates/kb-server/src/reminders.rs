//! Erinnerungen an Karten, nur in der App.
//!
//! Eine Erinnerung gehört zu einer Karte und gilt für das eigene Konto oder für
//! alle Zuständigen. Ist sie fällig, legt [`fire`] je Person einen Eintrag an, der
//! in der Liste steht, bis die Person ihn abhakt oder verschiebt.
//!
//! **Rechte:** Zu sehen ist nur, was zu lesbaren Karten gehört, geprüft bei jeder
//! Abfrage. Eine eigene Erinnerung braucht „Lesen“ und ist für andere unsichtbar,
//! eine für alle braucht „Schreiben“.
//!
//! Erledigte Karten erinnern nicht. Wird eine wieder geöffnet, gilt der verpasste
//! Termin noch.

use std::{sync::Arc, time::Duration};

use jiff::tz::TimeZone;
use rusqlite::{Connection, OptionalExtension, params};

use crate::{
    app::AppState,
    boards::{Outcome, Refused},
    cards::{self, Card, OPEN},
    db::DbError,
    schedule::{self, Repeat, Rule},
    spaces::{self, Denied, Role},
    token,
};

/// Höchstzahl geplanter je Karte: eigene je Konto, und ebenso viele für alle.
pub const MAX_PER_CARD: i64 = 20;
/// Weiter zählt die Glocke nicht.
pub const MAX_COUNT: u32 = 100;
/// So viele stehen höchstens in jeder Liste.
pub const MAX_LISTED: i64 = 200;

pub const TOO_MANY: &str =
    "Mehr als 20 Erinnerungen je Karte gehen nicht. Bitte zuerst eine löschen.";
pub const PAST: &str = "Dieser Zeitpunkt ist schon vorbei.";
pub const NO_DATE_LEFT: &str = "Bis zum Enddatum gibt es keinen Termin mehr.";
pub const CARD_DONE: &str =
    "Erledigte Karten erinnern nicht. Bitte die Karte zuerst wieder öffnen.";
pub const CARD_ARCHIVED: &str =
    "Karten im Archiv erinnern nicht. Bitte die Karte zuerst zurückholen.";
pub const GONE: &str = "Diese Erinnerung ist schon abgehakt.";

/// Eine Erinnerung zum Anzeigen.
#[derive(Debug, Clone)]
pub struct Item {
    /// ID.
    pub id: i64,
    /// Karte.
    pub card: i64,
    /// Titel der Karte.
    pub title: String,
    /// Board.
    pub board: String,
    /// Bereich; `None`: der private.
    pub space: Option<String>,
    /// Für alle Zuständigen?
    pub for_all: bool,
    /// Wann.
    pub rule: Rule,
    /// Ausgesetzt?
    pub paused: bool,
    /// Nächster Termin (Unix-Sekunden).
    pub next_at: Option<i64>,
    /// Darf das Konto sie aussetzen und löschen?
    pub can_change: bool,
}

/// Eine fällige oder verschobene Erinnerung.
#[derive(Debug, Clone)]
pub struct Hit {
    /// Erinnerung.
    pub item: Item,
    /// Termin, der fällig wurde.
    pub due_at: i64,
    /// Ab wann sie zählt.
    pub show_at: i64,
}

const RULE_COLS: &str = "r.start_on, r.at_time, r.repeat, r.every, r.weekdays, r.until_on";

/// Liest eine Regel ab Spalte `at`. In der Datenbank steht nur Geprüftes.
fn rule(r: &rusqlite::Row<'_>, at: usize) -> rusqlite::Result<Rule> {
    let bad = |i: usize| {
        rusqlite::Error::InvalidColumnType(at + i, "Erinnerung".into(), rusqlite::types::Type::Text)
    };
    let until: Option<String> = r.get(at + 5)?;
    Ok(Rule {
        start: schedule::parse_date(&r.get::<_, String>(at)?).ok_or_else(|| bad(0))?,
        time: schedule::parse_time(&r.get::<_, String>(at + 1)?).ok_or_else(|| bad(1))?,
        repeat: Repeat::parse(&r.get::<_, String>(at + 2)?).ok_or_else(|| bad(2))?,
        every: r.get(at + 3)?,
        weekdays: r.get(at + 4)?,
        until: until
            .map(|u| schedule::parse_date(&u).ok_or_else(|| bad(5)))
            .transpose()?,
    })
}

/// Spalten für [`item`]; `?1` ist das Konto.
const ITEM_COLS: &str = "r.id, r.card_id, e.title, b.title, \
     CASE WHEN s.kind = 'shared' THEN s.name END, r.for_all, r.paused, r.next_at, \
     CASE WHEN r.for_all = 0 THEN 1 ELSE s.kind = 'private' OR EXISTS \
       (SELECT 1 FROM space_members w WHERE w.space_id = s.id AND w.user_id = ?1 \
        AND w.role IN ('write', 'manage')) END";
const ITEM_FROM: &str = "JOIN cards k ON k.entry_id = r.card_id JOIN entries e ON e.id = r.card_id \
     JOIN board_lists l ON l.id = k.list_id JOIN boards b ON b.id = l.board_id \
     JOIN spaces s ON s.id = e.space_id";

fn item(r: &rusqlite::Row<'_>) -> rusqlite::Result<Item> {
    Ok(Item {
        id: r.get(0)?,
        card: r.get(1)?,
        title: r.get(2)?,
        board: r.get(3)?,
        space: r.get(4)?,
        for_all: r.get(5)?,
        paused: r.get(6)?,
        next_at: r.get(7)?,
        can_change: r.get(8)?,
        rule: rule(r, 9)?,
    })
}

/// Offene Einträge der eigenen Liste, deren Karte offen und lesbar ist.
fn hits_where() -> String {
    format!(
        "h.user_id = ?1 AND {OPEN} AND e.space_id IN ({})",
        spaces::READABLE_IDS_SQL
    )
}

/// Fällige Erinnerungen des Kontos, höchstens [`MAX_COUNT`].
pub fn count(c: &Connection, user: i64, now: i64) -> Result<u32, DbError> {
    Ok(c.query_row(
        &format!(
            "SELECT count(*) FROM (SELECT 1 FROM reminder_hits h \
             JOIN reminders r ON r.id = h.reminder_id JOIN cards k ON k.entry_id = r.card_id \
             JOIN entries e ON e.id = r.card_id \
             WHERE h.show_at <= ?2 AND {} LIMIT {MAX_COUNT})",
            hits_where()
        ),
        [user, now],
        |r| r.get(0),
    )?)
}

/// Fällige und verschobene Erinnerungen des Kontos, die ältesten zuerst.
pub fn hits(c: &Connection, user: i64) -> Result<Vec<Hit>, DbError> {
    let mut stmt = c.prepare(&format!(
        "SELECT {ITEM_COLS}, {RULE_COLS}, h.due_at, h.show_at \
         FROM reminder_hits h JOIN reminders r ON r.id = h.reminder_id {ITEM_FROM} \
         WHERE {} ORDER BY h.show_at, r.id LIMIT {MAX_LISTED}",
        hits_where()
    ))?;
    let rows = stmt.query_map([user], |r| {
        Ok(Hit {
            item: item(r)?,
            due_at: r.get(15)?,
            show_at: r.get(16)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Kommende Erinnerungen des Kontos: eigene und die für alle an Karten, für die
/// es zuständig ist oder die es selbst angelegt hat.
pub fn upcoming(c: &Connection, user: i64) -> Result<Vec<Item>, DbError> {
    let mut stmt = c.prepare(&format!(
        "SELECT {ITEM_COLS}, {RULE_COLS} FROM reminders r {ITEM_FROM} \
         WHERE r.next_at IS NOT NULL AND {OPEN} AND e.space_id IN ({}) \
           AND (r.created_by = ?1 OR (r.for_all = 1 AND EXISTS (SELECT 1 FROM card_members m \
                WHERE m.card_id = r.card_id AND m.user_id = ?1))) \
         ORDER BY r.paused, r.next_at, r.id LIMIT {MAX_LISTED}",
        spaces::READABLE_IDS_SQL
    ))?;
    let rows = stmt.query_map([user], item)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Erinnerungen einer Karte, die das Konto sehen darf: eigene und die für alle.
/// Rechte an der Karte prüft der Aufrufer mit [`cards::get`].
pub fn of_card(c: &Connection, user: i64, card: i64) -> Result<Vec<Item>, DbError> {
    let mut stmt = c.prepare(&format!(
        "SELECT {ITEM_COLS}, {RULE_COLS} FROM reminders r {ITEM_FROM} \
         WHERE r.card_id = ?2 AND r.next_at IS NOT NULL AND (r.for_all = 1 OR r.created_by = ?1) \
         ORDER BY r.paused, r.next_at, r.id"
    ))?;
    let rows = stmt.query_map([user, card], item)?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Legt eine Erinnerung an.
pub fn create(
    c: &mut Connection,
    user: i64,
    card: i64,
    for_all: bool,
    rule: &Rule,
    now: i64,
) -> Outcome<i64> {
    let tx = c.transaction()?;
    let need = if for_all { Role::Write } else { Role::Read };
    let card = match cards::get(&tx, user, card, need)? {
        Ok(k) => k,
        Err(d) => return Ok(Err(d.into())),
    };
    if card.archived_at.is_some() {
        return Ok(Err(Refused::No(CARD_ARCHIVED)));
    }
    if card.done_at.is_some() {
        return Ok(Err(Refused::No(CARD_DONE)));
    }
    // Vergangene, die nur noch jemand abhaken muss, zählen nicht: Löschen ließen sie sich nicht.
    let have: i64 = tx.query_row(
        "SELECT count(*) FROM reminders WHERE card_id = ?1 AND for_all = ?2 \
         AND next_at IS NOT NULL AND (for_all = 1 OR created_by = ?3)",
        params![card.entry.id, for_all, user],
        |r| r.get(0),
    )?;
    if have >= MAX_PER_CARD {
        return Ok(Err(Refused::No(TOO_MANY)));
    }
    let Some((next_on, next_at)) = rule.next_after(now, &schedule::zone(&tx)?) else {
        return Ok(Err(Refused::No(if rule.repeat == Repeat::Once {
            PAST
        } else {
            NO_DATE_LEFT
        })));
    };
    tx.execute(
        "INSERT INTO reminders (id, card_id, created_by, for_all, start_on, at_time, repeat, \
         every, weekdays, until_on, next_on, next_at) \
         VALUES ((SELECT id + 1 FROM last_ids WHERE name = 'reminders'), \
         ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            card.entry.id,
            user,
            for_all,
            rule.start.to_string(),
            format!("{:02}:{:02}", rule.time.hour(), rule.time.minute()),
            rule.repeat.as_str(),
            rule.every,
            rule.weekdays,
            rule.until.map(|u| u.to_string()),
            next_on.to_string(),
            next_at
        ],
    )?;
    let id = tx.last_insert_rowid();
    if for_all {
        cards::touch(&tx, &card)?;
    }
    tx.commit()?;
    Ok(Ok(id))
}

/// Änderung an einer Erinnerung.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// Aussetzen oder fortsetzen.
    Pause(bool),
    /// Löschen, auch aus den Listen aller, die sie noch nicht abgehakt haben.
    Delete,
}

/// Karte einer Erinnerung, die `user` ändern darf. Fremde eigene Erinnerungen
/// verhalten sich wie solche, die es nicht gibt.
fn changeable(c: &Connection, user: i64, id: i64) -> Result<Result<(Card, bool), Denied>, DbError> {
    let found: Option<(i64, bool, Option<i64>)> = c
        .query_row(
            "SELECT card_id, for_all, created_by FROM reminders WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let Some((card, for_all, _)) = found.filter(|(_, all, by)| *all || *by == Some(user)) else {
        return Ok(Err(Denied::NotFound));
    };
    let need = if for_all { Role::Write } else { Role::Read };
    Ok(cards::get(c, user, card, need)?.map(|k| (k, for_all)))
}

/// Setzt eine Erinnerung aus, setzt sie fort oder löscht sie. Liefert die Karte.
pub fn change(c: &mut Connection, user: i64, id: i64, what: Change, now: i64) -> Outcome<i64> {
    let tx = c.transaction()?;
    let (card, for_all) = match changeable(&tx, user, id)? {
        Ok(v) => v,
        Err(d) => return Ok(Err(d.into())),
    };
    match what {
        Change::Pause(true) => {
            tx.execute("UPDATE reminders SET paused = 1 WHERE id = ?1", [id])?;
        }
        Change::Pause(false) => {
            let rule = tx.query_row(
                &format!("SELECT {RULE_COLS} FROM reminders r WHERE r.id = ?1"),
                [id],
                |r| rule(r, 0),
            )?;
            // Was in der Pause lag, fällt weg; eine einmalige meldet sich noch.
            if rule.repeat != Repeat::Once {
                let Some((day, at)) = rule.next_after(now, &schedule::zone(&tx)?) else {
                    return Ok(Err(Refused::No(NO_DATE_LEFT)));
                };
                tx.execute(
                    "UPDATE reminders SET next_on = ?2, next_at = ?3 WHERE id = ?1 AND paused = 1",
                    params![id, day.to_string(), at],
                )?;
            }
            tx.execute("UPDATE reminders SET paused = 0 WHERE id = ?1", [id])?;
        }
        Change::Delete => {
            tx.execute("DELETE FROM reminders WHERE id = ?1", [id])?;
        }
    }
    if for_all {
        cards::touch(&tx, &card)?;
    }
    tx.commit()?;
    Ok(Ok(card.entry.id))
}

/// Hakt eine fällige Erinnerung für das eigene Konto ab.
pub fn dismiss(c: &Connection, user: i64, id: i64) -> Result<(), DbError> {
    c.execute(
        "DELETE FROM reminder_hits WHERE reminder_id = ?1 AND user_id = ?2",
        [id, user],
    )?;
    Ok(())
}

/// Wie lange verschoben wird.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Later {
    Hour,
    ThreeHours,
    Tomorrow,
    NextWeek,
}

impl Later {
    /// Alle, in der Reihenfolge der Auswahl.
    pub const ALL: [Self; 4] = [Self::Hour, Self::ThreeHours, Self::Tomorrow, Self::NextWeek];

    /// Wert im Formular.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Hour => "stunde",
            Self::ThreeHours => "drei-stunden",
            Self::Tomorrow => "morgen",
            Self::NextWeek => "woche",
        }
    }

    /// Liest den Wert aus dem Formular.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|l| l.as_str() == s)
    }

    /// Anzeigename.
    pub fn label(self) -> &'static str {
        match self {
            Self::Hour => "in 1 Stunde",
            Self::ThreeHours => "in 3 Stunden",
            Self::Tomorrow => "morgen um 8:00",
            Self::NextWeek => "in einer Woche um 8:00",
        }
    }

    fn from(self, now: i64, zone: &TimeZone) -> Option<i64> {
        let morning = |days: i64| {
            use jiff::ToSpan as _;
            let day = schedule::today(now, zone)?.checked_add(days.days()).ok()?;
            schedule::instant(day, schedule::parse_time("08:00")?, zone)
        };
        match self {
            Self::Hour => Some(now + 3600),
            Self::ThreeHours => Some(now + 3 * 3600),
            Self::Tomorrow => morning(1),
            Self::NextWeek => morning(7),
        }
    }
}

/// Verschiebt eine fällige Erinnerung für das eigene Konto.
pub fn snooze(c: &Connection, user: i64, id: i64, later: Later, now: i64) -> Outcome<()> {
    let at = later
        .from(now, &schedule::zone(c)?)
        .unwrap_or(now + 24 * 3600);
    let n = c.execute(
        "UPDATE reminder_hits SET show_at = ?3 WHERE reminder_id = ?1 AND user_id = ?2",
        [id, user, at],
    )?;
    Ok(if n == 0 {
        Err(Refused::No(GONE))
    } else {
        Ok(())
    })
}

/// Nimmt gemeinsame Erinnerungen einer Karte aus der Liste von `user`, der
/// nicht mehr zuständig ist. War es die letzte zuständige Person,
/// bekommt sie, wer die Erinnerung angelegt hat, wie in [`recipients`]; sonst
/// ginge der Termin verloren.
pub fn forget_shared(c: &Connection, user: i64, card: i64) -> Result<(), DbError> {
    let others: bool = c.query_row(
        "SELECT EXISTS (SELECT 1 FROM card_members m JOIN users u ON u.id = m.user_id \
         WHERE m.card_id = ?1 AND m.user_id <> ?2 AND u.disabled = 0)",
        [card, user],
        |r| r.get(0),
    )?;
    if !others {
        c.execute(
            "INSERT INTO reminder_hits (reminder_id, user_id, due_at, show_at) \
             SELECT r.id, r.created_by, h.due_at, h.due_at FROM reminder_hits h \
             JOIN reminders r ON r.id = h.reminder_id JOIN entries e ON e.id = r.card_id \
             JOIN space_members s ON s.space_id = e.space_id AND s.user_id = r.created_by \
             WHERE h.user_id = ?2 AND r.card_id = ?1 AND r.for_all = 1 \
             ON CONFLICT DO NOTHING",
            [card, user],
        )?;
    }
    c.execute(
        "DELETE FROM reminder_hits WHERE user_id = ?2 AND reminder_id IN \
         (SELECT id FROM reminders WHERE card_id = ?1 AND for_all = 1 \
          AND (?3 = 1 OR created_by IS NOT ?2))",
        params![card, user, others],
    )?;
    Ok(())
}

/// Stellt die Zeitzone um. Uhrzeiten bleiben, was sie sind: „9:00“ gilt danach in
/// der neuen Zone. `false`, wenn es sie nicht gibt.
pub fn set_zone(c: &mut Connection, name: &str) -> Result<bool, DbError> {
    let Some(zone) = schedule::find_zone(name) else {
        return Ok(false);
    };
    let tx = c.transaction()?;
    schedule::store_zone(&tx, name)?;
    let all: Vec<(i64, String, String)> = {
        let mut stmt =
            tx.prepare("SELECT id, next_on, at_time FROM reminders WHERE next_on IS NOT NULL")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
        rows.collect::<Result<_, _>>()?
    };
    for (id, day, time) in all {
        let at = schedule::parse_date(&day)
            .zip(schedule::parse_time(&time))
            .and_then(|(d, t)| schedule::instant(d, t, &zone));
        if let Some(at) = at {
            tx.execute("UPDATE reminders SET next_at = ?2 WHERE id = ?1", [id, at])?;
        }
    }
    tx.commit()?;
    Ok(true)
}

// ------------------------------------------------------------ Hintergrund

/// Wie oft nachgesehen wird.
const TICK: Duration = Duration::from_secs(20);
/// So viele je Durchgang, damit die Datenbank dazwischen frei wird.
const BATCH: i64 = 200;

/// Wer an diesen Termin erinnert wird. Für alle: alle Zuständigen;
/// gibt es keine, die Person, die sie angelegt hat, damit der
/// Termin nicht verloren geht.
fn recipients(
    c: &Connection,
    card: i64,
    space: i64,
    for_all: bool,
    by: Option<i64>,
) -> Result<Vec<i64>, DbError> {
    let mut who: Vec<i64> = Vec::new();
    if for_all {
        let mut stmt = c.prepare(
            "SELECT m.user_id FROM card_members m JOIN users u ON u.id = m.user_id \
             WHERE m.card_id = ?1 AND u.disabled = 0",
        )?;
        for id in stmt.query_map([card], |r| r.get(0))? {
            who.push(id?);
        }
    }
    if who.is_empty() {
        who.extend(by);
    }
    let mut allowed = Vec::new();
    for id in who {
        if spaces::require(c, id, space, Role::Read)?.is_ok() {
            allowed.push(id);
        }
    }
    Ok(allowed)
}

/// Verteilt fällige Erinnerungen und rechnet den nächsten Termin aus. Liefert,
/// wie viele es waren.
pub fn fire(c: &mut Connection, now: i64) -> Result<usize, DbError> {
    let tx = c.transaction()?;
    type Due = (i64, i64, i64, Option<i64>, bool, i64, Rule);
    let due: Vec<Due> = {
        let mut stmt = tx.prepare(&format!(
            "SELECT r.id, r.card_id, e.space_id, r.created_by, r.for_all, r.next_at, {RULE_COLS} \
             FROM reminders r JOIN cards k ON k.entry_id = r.card_id \
             JOIN entries e ON e.id = r.card_id \
             WHERE r.next_at <= ?1 AND r.paused = 0 AND {OPEN} \
             ORDER BY r.next_at LIMIT {BATCH}"
        ))?;
        let rows = stmt.query_map([now], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                rule(r, 6)?,
            ))
        })?;
        rows.collect::<Result<_, _>>()?
    };
    let zone = schedule::zone(&tx)?;
    for (id, card, space, by, for_all, at, rule) in &due {
        for user in recipients(&tx, *card, *space, *for_all, *by)? {
            tx.execute(
                "INSERT INTO reminder_hits (reminder_id, user_id, due_at, show_at) \
                 VALUES (?1, ?2, ?3, ?3) ON CONFLICT DO UPDATE \
                 SET due_at = excluded.due_at, show_at = max(show_at, excluded.show_at)",
                [*id, user, *at],
            )?;
        }
        // Nach einer Pause des Servers zählt nur der nächste, nicht jeder verpasste.
        let next = rule.next_after(now, &zone);
        tx.execute(
            "UPDATE reminders SET next_on = ?2, next_at = ?3 WHERE id = ?1",
            params![id, next.map(|(d, _)| d.to_string()), next.map(|(_, t)| t)],
        )?;
    }
    // Ohne weiteren Termin bleibt eine Erinnerung nur, bis alle sie abgehakt haben.
    tx.execute(
        "DELETE FROM reminders WHERE next_at IS NULL AND NOT EXISTS \
         (SELECT 1 FROM reminder_hits h WHERE h.reminder_id = reminders.id)",
        [],
    )?;
    tx.commit()?;
    Ok(due.len())
}

/// Verteilt Erinnerungen, solange der Server läuft.
pub async fn keep_firing(state: Arc<AppState>) {
    loop {
        tokio::time::sleep(TICK).await;
        // Gesperrt oder in der Einrichtung gibt es noch keine Datenbank; was in der
        // Zeit fällig war, kommt danach.
        let Some(db) = state.store.db() else {
            continue;
        };
        loop {
            match db.call(|c| fire(c, token::now())).await {
                Ok(n) if i64::try_from(n).unwrap_or(0) >= BATCH => {}
                Ok(_) => break,
                Err(e) => {
                    tracing::error!(error = %e, "Erinnerungen nicht verteilt, später erneut");
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{
        cards::tests::{World, card, with_board},
        users,
    };

    pub(crate) fn daily(start: &str) -> Rule {
        Rule {
            start: schedule::parse_date(start).unwrap(),
            time: schedule::parse_time("09:00").unwrap(),
            repeat: Repeat::Daily,
            every: 1,
            weekdays: 0,
            until: None,
        }
    }

    fn once(day: &str) -> Rule {
        Rule {
            repeat: Repeat::Once,
            ..daily(day)
        }
    }

    /// `day` um 9:00 in Berlin.
    fn nine(day: &str) -> i64 {
        let zone = schedule::find_zone(schedule::DEFAULT_ZONE).unwrap();
        let r = daily(day);
        schedule::instant(r.start, r.time, &zone).unwrap()
    }

    fn make(c: &mut Connection, w: &World, k: i64, all: bool, r: &Rule) -> i64 {
        create(c, w.anna, k, all, r, nine("2027-01-01"))
            .unwrap()
            .unwrap()
    }

    fn waiting(c: &Connection, user: i64, now: i64) -> u32 {
        count(c, user, now).unwrap()
    }

    #[tokio::test]
    async fn own_reminders_stay_private() {
        with_board(|c, w| {
            let k = card(c, &w, 0, "Karte");
            let now = nine("2027-01-01");
            let id = create(c, w.bob, k, false, &once("2027-01-02"), now)?.unwrap();
            assert_eq!(of_card(c, w.bob, k)?.len(), 1);
            assert!(of_card(c, w.anna, k)?.is_empty());
            assert!(upcoming(c, w.anna)?.is_empty());
            let not_found = Err(Refused::Denied(Denied::NotFound));
            for who in [w.anna, w.eve] {
                assert_eq!(change(c, who, id, Change::Delete, now)?, not_found);
                assert_eq!(change(c, who, id, Change::Pause(true), now)?, not_found);
            }
            // „Lesen“ reicht für eigene, nicht für alle.
            assert_eq!(
                create(c, w.bob, k, true, &daily("2027-01-02"), now)?,
                Err(Refused::Denied(Denied::Forbidden))
            );
            assert_eq!(
                create(c, w.eve, k, false, &daily("2027-01-02"), now)?,
                not_found
            );
            let day = nine("2027-01-02");
            assert_eq!(fire(c, day - 1)?, 0);
            assert_eq!(fire(c, day)?, 1);
            assert_eq!((waiting(c, w.bob, day), waiting(c, w.anna, day)), (1, 0));
            // Abhaken geht nur für sich selbst; danach ist eine einmalige ganz weg.
            dismiss(c, w.anna, id)?;
            assert_eq!(waiting(c, w.bob, day), 1);
            dismiss(c, w.bob, id)?;
            fire(c, day)?;
            let left: i64 = c.query_row("SELECT count(*) FROM reminders", [], |r| r.get(0))?;
            assert_eq!(left, 0);
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn shared_ones_reach_everyone_responsible() {
        with_board(|c, w| {
            let k = card(c, &w, 0, "Karte");
            let id = make(c, &w, k, true, &daily("2027-01-02"));
            let at = |d: &str| nine(d);
            // Noch niemand zuständig: Es erfährt, wer sie angelegt hat.
            fire(c, at("2027-01-02"))?;
            assert_eq!(waiting(c, w.anna, at("2027-01-02")), 1);
            dismiss(c, w.anna, id)?;
            cards::assign(c, w.anna, k, w.bob, true)?.unwrap();
            fire(c, at("2027-01-03"))?;
            let now = at("2027-01-03");
            assert_eq!((waiting(c, w.anna, now), waiting(c, w.bob, now)), (0, 1));
            // Bob darf nur lesen, also nichts daran ändern.
            assert!(!hits(c, w.bob)?[0].item.can_change);
            assert_eq!(
                change(c, w.bob, id, Change::Delete, now)?,
                Err(Refused::Denied(Denied::Forbidden))
            );
            // Wer nicht mehr zuständig ist, wird nicht mehr erinnert.
            cards::assign(c, w.anna, k, w.bob, false)?.unwrap();
            assert_eq!(waiting(c, w.bob, now), 0);
            // Den schon fälligen Termin bekommt, wer die Erinnerung angelegt hat.
            assert_eq!(waiting(c, w.anna, now), 1);
            dismiss(c, w.anna, id)?;
            fire(c, at("2027-01-04"))?;
            assert_eq!(waiting(c, w.bob, at("2027-01-04")), 0);
            assert_eq!(waiting(c, w.anna, at("2027-01-04")), 1);
            // Ebenso, wenn jemand herausgenommen wird, aber nicht, solange noch
            // jemand zuständig ist.
            dismiss(c, w.anna, id)?;
            for who in [w.anna, w.bob] {
                cards::assign(c, w.anna, k, who, true)?.unwrap();
            }
            let now = at("2027-01-05");
            fire(c, now)?;
            dismiss(c, w.anna, id)?;
            cards::assign(c, w.anna, k, w.bob, false)?.unwrap();
            assert_eq!((waiting(c, w.anna, now), waiting(c, w.bob, now)), (0, 0));
            let now = at("2027-01-06");
            fire(c, now)?;
            cards::assign(c, w.anna, k, w.anna, false)?.unwrap();
            assert_eq!(waiting(c, w.anna, now), 1);
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn missed_dates_count_once_and_later_means_later() {
        with_board(|c, w| {
            let k = card(c, &w, 0, "Karte");
            let id = make(c, &w, k, false, &daily("2027-01-02"));
            let now = nine("2027-01-10") + 60;
            assert_eq!(fire(c, now)?, 1);
            assert_eq!(fire(c, now)?, 0);
            assert_eq!(waiting(c, w.anna, now), 1);
            assert_eq!(upcoming(c, w.anna)?[0].next_at, Some(nine("2027-01-11")));
            snooze(c, w.anna, id, Later::Tomorrow, now)?.unwrap();
            assert_eq!(waiting(c, w.anna, now), 0);
            assert_eq!(hits(c, w.anna)?[0].show_at, nine("2027-01-11") - 3600);
            // Der nächste Termin ersetzt den verschobenen.
            fire(c, nine("2027-01-11"))?;
            assert_eq!(hits(c, w.anna)?.len(), 1);
            assert_eq!(hits(c, w.anna)?[0].show_at, nine("2027-01-11"));
            // Länger verschoben bleibt verschoben.
            snooze(c, w.anna, id, Later::NextWeek, nine("2027-01-11"))?.unwrap();
            fire(c, nine("2027-01-12"))?;
            assert_eq!(waiting(c, w.anna, nine("2027-01-12")), 0);
            assert_eq!(hits(c, w.anna)?[0].show_at, nine("2027-01-18") - 3600);
            dismiss(c, w.anna, id)?;
            assert_eq!(
                snooze(c, w.anna, id, Later::Hour, now)?,
                Err(Refused::No(GONE))
            );
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn paused_and_done_cards_are_quiet() {
        with_board(|c, w| {
            let k = card(c, &w, 0, "Karte");
            let id = make(c, &w, k, false, &daily("2027-01-02"));
            let day = nine("2027-01-05");
            change(c, w.anna, id, Change::Pause(true), day)?.unwrap();
            assert_eq!(fire(c, day)?, 0);
            change(c, w.anna, id, Change::Pause(false), day)?.unwrap();
            assert_eq!(fire(c, day)?, 0);
            assert_eq!(upcoming(c, w.anna)?[0].next_at, Some(nine("2027-01-06")));
            cards::set_done(c, w.anna, k, true)?.unwrap();
            let day = nine("2027-01-06");
            assert_eq!(fire(c, day)?, 0);
            assert!(upcoming(c, w.anna)?.is_empty());
            assert_eq!(
                create(c, w.anna, k, false, &daily("2027-01-02"), day)?,
                Err(Refused::No(CARD_DONE))
            );
            // Wieder offen: Der verpasste Termin gilt noch.
            cards::set_done(c, w.anna, k, false)?.unwrap();
            assert_eq!(fire(c, day)?, 1);
            assert_eq!(waiting(c, w.anna, day), 1);
            cards::set_done(c, w.anna, k, true)?.unwrap();
            assert_eq!(waiting(c, w.anna, day), 0);
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn nothing_reaches_people_without_access() {
        with_board(|c, w| {
            let k = card(c, &w, 0, "Karte");
            let now = nine("2027-01-01");
            create(c, w.bob, k, false, &daily("2027-01-02"), now)?.unwrap();
            let all = make(c, &w, k, true, &daily("2027-01-02"));
            cards::assign(c, w.anna, k, w.bob, true)?.unwrap();
            let day = nine("2027-01-02");
            fire(c, day)?;
            assert_eq!(waiting(c, w.bob, day), 2);
            spaces::change_member(c, w.space, spaces::Change::Remove(w.bob))?.unwrap();
            assert_eq!(waiting(c, w.bob, day), 0);
            // Auch nach einer Rückkehr steht nichts Altes da.
            spaces::change_member(c, w.space, spaces::Change::Add(w.bob, Role::Read))?.unwrap();
            assert!(hits(c, w.bob)?.is_empty() && upcoming(c, w.bob)?.is_empty());
            // Gemeinsame überleben das Konto, das sie angelegt hat, eigene nicht.
            make(c, &w, k, false, &daily("2027-01-02"));
            spaces::change_member(c, w.space, spaces::Change::Add(w.eve, Role::Manage))?.unwrap();
            users::delete(c, w.anna)?;
            let left: Vec<_> = of_card(c, w.eve, k)?.iter().map(|i| i.id).collect();
            assert_eq!(left, [all]);
            let rows: i64 = c.query_row("SELECT count(*) FROM reminders", [], |r| r.get(0))?;
            assert_eq!(rows, 1);
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn a_new_zone_keeps_the_clock() {
        with_board(|c, w| {
            let k = card(c, &w, 0, "Karte");
            make(c, &w, k, false, &daily("2027-01-02"));
            let before = upcoming(c, w.anna)?[0].next_at.unwrap();
            assert!(!set_zone(c, "Mars/Olympus")?);
            assert!(set_zone(c, "America/New_York")?);
            assert_eq!(schedule::zone_name(c)?, "America/New_York");
            assert_eq!(upcoming(c, w.anna)?[0].next_at, Some(before + 6 * 3600));
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn limits_and_past_dates() {
        with_board(|c, w| {
            let k = card(c, &w, 0, "Karte");
            let now = nine("2027-01-05");
            assert_eq!(
                create(c, w.anna, k, false, &once("2027-01-05"), now)?,
                Err(Refused::No(PAST))
            );
            let ended = Rule {
                until: schedule::parse_date("2027-01-05"),
                ..daily("2027-01-01")
            };
            assert_eq!(
                create(c, w.anna, k, false, &ended, now)?,
                Err(Refused::No(NO_DATE_LEFT))
            );
            for _ in 0..MAX_PER_CARD {
                make(c, &w, k, false, &daily("2027-01-06"));
            }
            assert_eq!(
                create(c, w.anna, k, false, &daily("2027-01-06"), now)?,
                Err(Refused::No(TOO_MANY))
            );
            // Andere und gemeinsame zählen für sich.
            create(c, w.bob, k, false, &daily("2027-01-06"), now)?.unwrap();
            make(c, &w, k, true, &daily("2027-01-06"));
            Ok(())
        })
        .await;
    }
}
