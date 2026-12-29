//! Aufgaben über alle Boards: „Meine Aufgaben“ und die Übersicht.
//!
//! Eine Aufgabe ist eine offene Karte. **Rechte:** Jede Abfrage nimmt nur Karten
//! aus Bereichen, die das Konto lesen darf, auch die Übersicht. Private Bereiche
//! fehlen dort ganz.

use rusqlite::{Connection, params, types::ToSql};

use crate::{
    cards::{OVERDUE, PERSON_COLS, Person, person},
    db::DbError,
    spaces,
};

/// So viele Aufgaben zeigt jede Liste höchstens.
pub const MAX_LISTED: usize = 200;
/// So viele freie Aufgaben.
pub const MAX_FREE: usize = 50;

/// Eine offene Karte.
#[derive(Debug, Clone)]
pub struct Task {
    /// Karte.
    pub id: i64,
    /// Titel.
    pub title: String,
    /// Board.
    pub board: (i64, String),
    /// Liste.
    pub list: String,
    /// Bereich; Name `None`: der private.
    pub space: (i64, Option<String>),
    /// Fällig am `JJJJ-MM-TT`.
    pub due: Option<String>,
    /// Termin vorbei?
    pub overdue: bool,
}

/// Aufgabe mit einer zugewiesenen Person.
#[derive(Debug, Clone)]
pub struct Assigned {
    /// Karte.
    pub task: Task,
    /// Wer zugewiesen ist.
    pub person: Person,
    /// Wer zugewiesen hat, wenn es jemand anderes war.
    pub by: Option<String>,
}

/// Liste, die bei `max` abgeschnitten ist.
#[derive(Debug)]
pub struct Cut<T> {
    /// Zeilen.
    pub rows: Vec<T>,
    /// Gibt es mehr?
    pub more: bool,
}

impl<T> Cut<T> {
    /// `rows` enthält eine Zeile mehr als `max`, wenn es mehr gibt.
    fn new(mut rows: Vec<T>, max: usize) -> Self {
        let more = rows.len() > max;
        rows.truncate(max);
        Self { rows, more }
    }
}

const TASK_COLS: &str = "e.id, e.title, b.id, b.title, l.title, s.id, \
     CASE WHEN s.kind = 'shared' THEN s.name END, k.due_date";
const TASK_FROM: &str = "cards k JOIN entries e ON e.id = k.entry_id \
     JOIN board_lists l ON l.id = k.list_id JOIN boards b ON b.id = l.board_id \
     JOIN spaces s ON s.id = e.space_id";
/// Dringendes zuerst, ohne Termin zuletzt.
const ORDER: &str = "k.due_date IS NULL, k.due_date, e.updated_at DESC, e.id";

fn task(r: &rusqlite::Row<'_>) -> rusqlite::Result<Task> {
    Ok(Task {
        id: r.get(0)?,
        title: r.get(1)?,
        board: (r.get(2)?, r.get(3)?),
        list: r.get(4)?,
        space: (r.get(5)?, r.get(6)?),
        due: r.get(7)?,
        overdue: r.get(8)?,
    })
}

/// Zuweisungen offener Karten in lesbaren Bereichen (`?1` ist das Konto), die
/// `cond` erfüllen.
fn assigned(
    c: &Connection,
    cond: &str,
    args: &[&dyn ToSql],
    order: &str,
) -> Result<Cut<Assigned>, DbError> {
    let mut stmt = c.prepare(&format!(
        "SELECT {TASK_COLS}, {OVERDUE}, {PERSON_COLS}, a.display_name \
         FROM {TASK_FROM} JOIN card_members m ON m.card_id = k.entry_id \
         JOIN users u ON u.id = m.user_id \
         LEFT JOIN users a ON a.id = m.assigned_by AND a.id <> m.user_id \
         WHERE k.done_at IS NULL AND e.space_id IN ({}) AND {cond} \
         ORDER BY {order} LIMIT {}",
        spaces::READABLE_IDS_SQL,
        MAX_LISTED + 1
    ))?;
    let rows = stmt.query_map(args, |r| {
        Ok(Assigned {
            task: task(r)?,
            person: Person {
                id: r.get(9)?,
                name: r.get(10)?,
                avatar: r.get(11)?,
            },
            by: r.get(12)?,
        })
    })?;
    Ok(Cut::new(rows.collect::<Result<_, _>>()?, MAX_LISTED))
}

/// Eigene Aufgaben.
pub fn mine(c: &Connection, user: i64) -> Result<Cut<Assigned>, DbError> {
    assigned(c, "m.user_id = ?1", &[&user], ORDER)
}

/// Was das Konto anderen zugewiesen hat.
pub fn delegated(c: &Connection, user: i64) -> Result<Cut<Assigned>, DbError> {
    assigned(c, "m.assigned_by = ?1 AND m.user_id <> ?1", &[&user], ORDER)
}

/// Für freie Aufgaben: niemand ist zuständig.
const FREE: &str = "NOT EXISTS (SELECT 1 FROM card_members m \
     WHERE m.card_id = k.entry_id)";

/// Freie Aufgaben, die das Konto übernehmen oder verteilen darf („Schreiben“).
/// `shared_only` lässt den privaten Bereich weg.
pub fn free(c: &Connection, user: i64, shared_only: bool) -> Result<Cut<Task>, DbError> {
    let mut stmt = c.prepare(&format!(
        "SELECT {TASK_COLS}, {OVERDUE} FROM {TASK_FROM} \
         WHERE k.done_at IS NULL AND {FREE} AND e.space_id IN ({}) \
           AND (?2 = 0 OR s.kind = 'shared') \
         ORDER BY {ORDER} LIMIT {}",
        spaces::WRITABLE_IDS_SQL,
        MAX_FREE + 1
    ))?;
    let rows = stmt.query_map(params![user, shared_only], task)?;
    Ok(Cut::new(rows.collect::<Result<_, _>>()?, MAX_FREE))
}

/// Eingrenzung der Übersicht.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Filter {
    /// Nur diese Person.
    pub person: Option<i64>,
}

/// Bedingung für geteilte Bereiche und den Filter; `?2` ist die Person.
const TEAM: &str = "s.kind = 'shared' \
     AND (?2 IS NULL OR m.user_id = ?2)";

/// Alle Zuweisungen in geteilten Bereichen, die das Konto lesen darf.
pub fn team(c: &Connection, user: i64, f: Filter) -> Result<Cut<Assigned>, DbError> {
    assigned(
        c,
        TEAM,
        &[&user, &f.person],
        &format!("u.display_name COLLATE NOCASE, u.id, {ORDER}"),
    )
}

/// Zahlen zu einer Person in der Übersicht.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Load {
    /// Person.
    pub person: Person,
    /// Offene Aufgaben.
    pub open: i64,
    /// Davon mit Termin in der Vergangenheit.
    pub overdue: i64,
}

/// Zahlen je Person.
pub fn loads(c: &Connection, user: i64, f: Filter) -> Result<Vec<Load>, DbError> {
    let mut stmt = c.prepare(&format!(
        "SELECT {PERSON_COLS}, count(*), sum({OVERDUE}) \
         FROM {TASK_FROM} JOIN card_members m ON m.card_id = k.entry_id \
         JOIN users u ON u.id = m.user_id \
         WHERE k.done_at IS NULL AND e.space_id IN ({}) AND {TEAM} \
         GROUP BY u.id ORDER BY u.display_name COLLATE NOCASE, u.id",
        spaces::READABLE_IDS_SQL
    ))?;
    let rows = stmt.query_map(params![user, f.person], |r| {
        Ok(Load {
            person: person(r)?,
            open: r.get(3)?,
            overdue: r.get(4)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        boards,
        cards::{self, tests::card, tests::with_board},
        spaces::{Change, Role},
    };

    fn titles(rows: &[Assigned]) -> Vec<(&str, &str)> {
        rows.iter()
            .map(|a| (a.task.title.as_str(), a.person.name.as_str()))
            .collect()
    }

    #[tokio::test]
    async fn free_tasks_become_someones() {
        with_board(|c, w| {
            let (a, b) = (card(c, &w, 0, "A"), card(c, &w, 1, "B"));
            cards::set_due(c, w.anna, b, "2020-01-01")?.unwrap();
            let free_titles = |c: &Connection, who| -> Vec<String> {
                let all = free(c, who, true).unwrap().rows;
                all.into_iter().map(|t| t.title).collect()
            };
            // Überfälliges zuerst; wer nur liest, kann nichts übernehmen.
            assert_eq!(free_titles(c, w.anna), ["B", "A"]);
            assert!(free_titles(c, w.bob).is_empty() && free_titles(c, w.eve).is_empty());
            cards::assign(c, w.anna, a, w.bob, true)?.unwrap();
            assert_eq!(free_titles(c, w.anna), ["B"]);
            assert_eq!(titles(&mine(c, w.bob)?.rows), [("A", "bob")]);
            assert_eq!(titles(&delegated(c, w.anna)?.rows), [("A", "bob")]);
            assert!(delegated(c, w.bob)?.rows.is_empty());
            // Erledigtes ist keine Aufgabe mehr.
            cards::set_done(c, w.anna, a, true)?.unwrap();
            assert!(delegated(c, w.anna)?.rows.is_empty());
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn the_team_view_shows_only_readable_shared_spaces() {
        with_board(|c, w| {
            let k = card(c, &w, 0, "Team");
            cards::set_due(c, w.anna, k, "2020-01-01")?.unwrap();
            cards::assign(c, w.anna, k, w.anna, true)?.unwrap();
            cards::assign(c, w.anna, k, w.bob, true)?.unwrap();
            // Eine Aufgabe in Annas privatem Bereich.
            let private: i64 =
                c.query_row("SELECT id FROM spaces WHERE owner_id = ?1", [w.anna], |r| {
                    r.get(0)
                })?;
            let own = boards::create(c, w.anna, private, "Privat", &["x"])?.unwrap();
            let list = boards::lists(c, own)?[0].id;
            let (_, p) = cards::create(c, w.anna, list, "Tagebuch")?.unwrap();
            assert_eq!(free(c, w.anna, false)?.rows[0].title, "Tagebuch");
            assert!(free(c, w.anna, true)?.rows.is_empty());
            cards::assign(c, w.anna, p, w.anna, true)?.unwrap();
            assert_eq!(mine(c, w.anna)?.rows.len(), 2);

            let all = Filter::default();
            let both = [("Team", "anna"), ("Team", "bob")];
            assert_eq!(titles(&team(c, w.anna, all)?.rows), both);
            assert_eq!(titles(&team(c, w.bob, all)?.rows), both);
            // Eve gehört nicht dazu, auch nicht als Admin.
            c.execute("UPDATE users SET is_admin = 1 WHERE id = ?1", [w.eve])?;
            assert!(team(c, w.eve, all)?.rows.is_empty() && loads(c, w.eve, all)?.is_empty());

            let only = Filter {
                person: Some(w.bob),
            };
            assert_eq!(titles(&team(c, w.anna, only)?.rows), [("Team", "bob")]);
            let sums: Vec<_> = loads(c, w.anna, all)?
                .into_iter()
                .map(|l| (l.open, l.overdue))
                .collect();
            assert_eq!(sums, [(1, 1), (1, 1)]);
            Ok(())
        })
        .await;
    }

    #[tokio::test]
    async fn leaving_a_space_clears_the_list() {
        with_board(|c, w| {
            let k = card(c, &w, 0, "A");
            cards::assign(c, w.anna, k, w.bob, true)?.unwrap();
            spaces::change_member(c, w.space, Change::Remove(w.bob))?.unwrap();
            assert!(mine(c, w.bob)?.rows.is_empty());
            spaces::change_member(c, w.space, Change::Add(w.bob, Role::Read))?.unwrap();
            assert!(mine(c, w.bob)?.rows.is_empty());
            Ok(())
        })
        .await;
    }
}
