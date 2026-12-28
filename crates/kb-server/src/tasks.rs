//! Aufgaben über alle Boards: „Meine Aufgaben“ und die Team-Übersicht.
//!
//! Eine Aufgabe ist eine offene Karte. **Rechte:** Jede Abfrage nimmt nur Karten
//! aus Bereichen, die das Konto lesen darf, auch die Team-Übersicht: Die Rolle
//! „Vorgesetzte“ und Admin-Rechte zeigen mehr auf einen Blick, aber nichts, was
//! das Konto nicht auch auf den Boards sähe. Private Bereiche fehlen dort ganz.

use rusqlite::{Connection, params, types::ToSql};

use crate::{
    cards::{Answer, FREE, OPEN, OVERDUE, PERSON_COLS, Person, person},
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
    /// Antwort.
    pub answer: Answer,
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
        "SELECT {TASK_COLS}, {OVERDUE}, {PERSON_COLS}, m.state, a.display_name \
         FROM {TASK_FROM} JOIN card_members m ON m.card_id = k.entry_id \
         JOIN users u ON u.id = m.user_id \
         LEFT JOIN users a ON a.id = m.assigned_by AND a.id <> m.user_id \
         WHERE {OPEN} AND e.space_id IN ({}) AND {cond} \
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
            answer: r.get(12)?,
            by: r.get(13)?,
        })
    })?;
    Ok(Cut::new(rows.collect::<Result<_, _>>()?, MAX_LISTED))
}

/// Eigene Aufgaben mit dieser Antwort.
pub fn mine(c: &Connection, user: i64, answer: Answer) -> Result<Cut<Assigned>, DbError> {
    assigned(
        c,
        "m.user_id = ?1 AND m.state = ?2",
        &[&user, &answer.as_str()],
        ORDER,
    )
}

/// Was das Konto anderen zugewiesen hat: Ablehnungen zuerst, dann Unbeantwortetes.
pub fn delegated(c: &Connection, user: i64) -> Result<Cut<Assigned>, DbError> {
    assigned(
        c,
        "m.assigned_by = ?1 AND m.user_id <> ?1",
        &[&user],
        &format!("m.state = 'accepted', m.state = 'open', {ORDER}"),
    )
}

/// Wozu die Liste der freien Aufgaben da ist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum For {
    /// Selbst übernehmen: alles mit „Schreiben“, dazu das Team-Board.
    Taking,
    /// An andere verteilen: „Schreiben“ in geteilten Bereichen.
    Sharing,
}

/// Freie Aufgaben, die das Konto übernehmen oder verteilen darf. Verliehenes ist
/// keine Aufgabe.
pub fn free(c: &Connection, user: i64, why: For) -> Result<Cut<Task>, DbError> {
    let mut stmt = c.prepare(&format!(
        "SELECT {TASK_COLS}, {OVERDUE} FROM {TASK_FROM} \
         WHERE {OPEN} AND {FREE} AND l.loans = 0 \
           AND (e.space_id IN ({}) OR (?2 = 0 AND s.team = 1 AND e.space_id IN ({}))) \
           AND (?2 = 0 OR s.kind = 'shared') \
         ORDER BY {ORDER} LIMIT {}",
        spaces::WRITABLE_IDS_SQL,
        spaces::READABLE_IDS_SQL,
        MAX_FREE + 1
    ))?;
    let rows = stmt.query_map(params![user, why == For::Sharing], task)?;
    Ok(Cut::new(rows.collect::<Result<_, _>>()?, MAX_FREE))
}

/// Eingrenzung der Team-Übersicht.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Filter {
    /// Nur Mitglieder dieser Gruppe.
    pub group: Option<i64>,
    /// Nur diese Person.
    pub person: Option<i64>,
    /// Nur diese Antwort.
    pub answer: Option<Answer>,
}

/// Bedingung für geteilte Bereiche und den Filter; `?2` Gruppe, `?3` Person.
const TEAM: &str = "s.kind = 'shared' \
     AND (?2 IS NULL OR m.user_id IN (SELECT user_id FROM group_members WHERE group_id = ?2)) \
     AND (?3 IS NULL OR m.user_id = ?3)";

/// Alle Zuweisungen in geteilten Bereichen, die das Konto lesen darf.
pub fn team(c: &Connection, user: i64, f: Filter) -> Result<Cut<Assigned>, DbError> {
    assigned(
        c,
        &format!("{TEAM} AND (?4 IS NULL OR m.state = ?4)"),
        &[&user, &f.group, &f.person, &f.answer.map(Answer::as_str)],
        &format!("u.display_name COLLATE NOCASE, u.id, {ORDER}"),
    )
}

/// Zahlen zu einer Person in der Team-Übersicht.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Load {
    /// Person.
    pub person: Person,
    /// Angenommene offene Aufgaben.
    pub accepted: i64,
    /// Davon und von den unbeantworteten: Termin vorbei.
    pub overdue: i64,
    /// Noch ohne Antwort.
    pub open: i64,
    /// Abgelehnt.
    pub declined: i64,
}

/// Zahlen je Person, ohne die Antwort im Filter.
pub fn loads(c: &Connection, user: i64, f: Filter) -> Result<Vec<Load>, DbError> {
    let mut stmt = c.prepare(&format!(
        "SELECT {PERSON_COLS}, sum(m.state = 'accepted'), \
             sum(m.state <> 'declined' AND {OVERDUE}), \
             sum(m.state = 'open'), sum(m.state = 'declined') \
         FROM {TASK_FROM} JOIN card_members m ON m.card_id = k.entry_id \
         JOIN users u ON u.id = m.user_id \
         WHERE {OPEN} AND e.space_id IN ({}) AND {TEAM} \
         GROUP BY u.id ORDER BY u.display_name COLLATE NOCASE, u.id",
        spaces::READABLE_IDS_SQL
    ))?;
    let rows = stmt.query_map(params![user, f.group, f.person], |r| {
        Ok(Load {
            person: person(r)?,
            accepted: r.get(3)?,
            overdue: r.get(4)?,
            open: r.get(5)?,
            declined: r.get(6)?,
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
        groups,
        spaces::{Change, Role},
    };

    fn titles(rows: &[Assigned]) -> Vec<(&str, &str, Answer)> {
        rows.iter()
            .map(|a| (a.task.title.as_str(), a.person.name.as_str(), a.answer))
            .collect()
    }

    #[tokio::test]
    async fn tasks_move_from_queue_to_active() {
        with_board(|c, w| {
            let (a, b) = (card(c, &w, 0, "A"), card(c, &w, 1, "B"));
            cards::set_due(c, w.anna, b, "2020-01-01")?.unwrap();
            let free_titles = |c: &Connection, who| -> Vec<String> {
                let all = free(c, who, For::Sharing).unwrap().rows;
                all.into_iter().map(|t| t.title).collect()
            };
            // Überfälliges zuerst; wer nur liest, kann nichts übernehmen.
            assert_eq!(free_titles(c, w.anna), ["B", "A"]);
            assert!(free_titles(c, w.bob).is_empty() && free_titles(c, w.eve).is_empty());
            cards::assign(c, w.anna, a, w.bob, true)?.unwrap();
            assert_eq!(free_titles(c, w.anna), ["B"]);
            assert_eq!(mine(c, w.bob, Answer::Open)?.rows.len(), 1);
            assert!(mine(c, w.bob, Answer::Accepted)?.rows.is_empty());
            assert_eq!(
                titles(&delegated(c, w.anna)?.rows),
                [("A", "bob", Answer::Open)]
            );
            cards::answer(c, w.bob, a, true)?.unwrap();
            assert_eq!(mine(c, w.bob, Answer::Accepted)?.rows.len(), 1);
            cards::answer(c, w.bob, a, false)?.unwrap();
            // Abgelehnt: wieder frei, und in der Übersicht zu sehen.
            assert_eq!(free_titles(c, w.anna), ["B", "A"]);
            assert_eq!(
                titles(&delegated(c, w.anna)?.rows),
                [("A", "bob", Answer::Declined)]
            );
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
            assert_eq!(free(c, w.anna, For::Taking)?.rows[0].title, "Tagebuch");
            assert!(free(c, w.anna, For::Sharing)?.rows.is_empty());
            cards::assign(c, w.anna, p, w.anna, true)?.unwrap();
            assert_eq!(mine(c, w.anna, Answer::Accepted)?.rows.len(), 2);

            let all = Filter::default();
            let both = [
                ("Team", "anna", Answer::Accepted),
                ("Team", "bob", Answer::Open),
            ];
            assert_eq!(titles(&team(c, w.anna, all)?.rows), both);
            assert_eq!(titles(&team(c, w.bob, all)?.rows), both);
            // Eve gehört nicht dazu, auch nicht als Admin oder Vorgesetzte.
            c.execute(
                "UPDATE users SET is_admin = 1, is_lead = 1 WHERE id = ?1",
                [w.eve],
            )?;
            assert!(team(c, w.eve, all)?.rows.is_empty() && loads(c, w.eve, all)?.is_empty());

            let g = groups::create(c, "Garten")?.unwrap();
            groups::add(c, g, w.bob)?;
            let only = |group, person, answer| Filter {
                group,
                person,
                answer,
            };
            let n = |c: &Connection, f| team(c, w.anna, f).unwrap().rows.len();
            assert_eq!(n(c, only(Some(g), None, None)), 1);
            assert_eq!(n(c, only(Some(g), Some(w.anna), None)), 0);
            assert_eq!(n(c, only(None, None, Some(Answer::Accepted))), 1);
            let sums: Vec<_> = loads(c, w.anna, all)?
                .into_iter()
                .map(|l| (l.accepted, l.overdue, l.open, l.declined))
                .collect();
            assert_eq!(sums, [(1, 1, 0, 0), (0, 1, 1, 0)]);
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
            assert!(mine(c, w.bob, Answer::Open)?.rows.is_empty());
            spaces::change_member(c, w.space, Change::Add(w.bob, Role::Read))?.unwrap();
            assert!(mine(c, w.bob, Answer::Open)?.rows.is_empty());
            Ok(())
        })
        .await;
    }
}
