//! Benutzergruppen, gepflegt von Admins.
//!
//! Eine Gruppe ist eine benannte Liste von Konten: zum Zuweisen mehrerer Personen
//! auf einmal und als Filter der Team-Übersicht. **Rechte gibt sie keine**, die
//! kommen weiter nur aus den Bereichen ([`crate::spaces`]). Einzige Ausnahme: Eine
//! Gruppe bearbeitet das Team-Board ([`crate::teamboard`]).

use std::collections::{HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension, params};

use crate::{
    cards::{PERSON_COLS, Person, person},
    db::DbError,
    text, token,
};

/// Höchstzahl Gruppen.
pub const MAX_GROUPS: i64 = 100;

/// Eine Gruppe mit ihren Mitgliedern.
#[derive(Debug, Clone)]
pub struct Group {
    /// ID.
    pub id: i64,
    /// Name.
    pub name: String,
    /// Mitglieder nach Namen.
    pub members: Vec<Person>,
    /// Bearbeitet sie das Team-Board?
    pub team_board: bool,
}

/// Warum eine Änderung nicht geht.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    BadName,
    Taken,
    TooMany,
}

impl Refusal {
    /// Meldung für die Seite.
    pub fn message(self) -> &'static str {
        match self {
            Self::BadName => "Der Name braucht 1 bis 64 Zeichen ohne Steuerzeichen.",
            Self::Taken => "Eine Gruppe mit diesem Namen gibt es schon.",
            Self::TooMany => "Mehr als 100 Gruppen gehen nicht. Bitte zuerst eine löschen.",
        }
    }
}

/// Alle Gruppen nach Namen.
pub fn list(c: &Connection) -> Result<Vec<Group>, DbError> {
    let mut members: HashMap<i64, Vec<Person>> = HashMap::new();
    let mut stmt = c.prepare(&format!(
        "SELECT {PERSON_COLS}, m.group_id FROM group_members m JOIN users u ON u.id = m.user_id \
         ORDER BY u.display_name COLLATE NOCASE, u.id"
    ))?;
    for row in stmt.query_map([], |r| Ok((r.get(3)?, person(r)?)))? {
        let (id, p) = row?;
        members.entry(id).or_default().push(p);
    }
    let team: Option<i64> = c
        .query_row("SELECT id FROM groups WHERE team_board = 1", [], |r| {
            r.get(0)
        })
        .optional()?;
    Ok(names(c)?
        .into_iter()
        .map(|(id, name)| Group {
            id,
            name,
            members: members.remove(&id).unwrap_or_default(),
            team_board: team == Some(id),
        })
        .collect())
}

/// Nummern und Namen aller Gruppen, für Auswahllisten.
pub fn names(c: &Connection) -> Result<Vec<(i64, String)>, DbError> {
    let mut stmt = c.prepare("SELECT id, name FROM groups ORDER BY name, id")?;
    let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Konten einer Gruppe; leer, wenn es sie nicht gibt.
pub fn member_ids(c: &Connection, id: i64) -> Result<HashSet<i64>, DbError> {
    let mut stmt = c.prepare("SELECT user_id FROM group_members WHERE group_id = ?1")?;
    let rows = stmt.query_map([id], |r| r.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Prüft einen Namen; `own` ist die Gruppe, die ihn schon haben darf.
fn check_name(
    c: &Connection,
    raw: &str,
    own: Option<i64>,
) -> Result<Result<String, Refusal>, DbError> {
    let Some(name) = text::line(raw, 1, 64) else {
        return Ok(Err(Refusal::BadName));
    };
    // Nicht nur NOCASE wie in der Datenbank: Das kennt keine Umlaute.
    let key = name.to_lowercase();
    let taken = names(c)?
        .iter()
        .any(|(id, n)| Some(*id) != own && n.to_lowercase() == key);
    Ok(if taken { Err(Refusal::Taken) } else { Ok(name) })
}

/// Legt eine Gruppe an.
pub fn create(c: &Connection, name: &str) -> Result<Result<i64, Refusal>, DbError> {
    let name = match check_name(c, name, None)? {
        Ok(n) => n,
        Err(r) => return Ok(Err(r)),
    };
    let have: i64 = c.query_row("SELECT count(*) FROM groups", [], |r| r.get(0))?;
    if have >= MAX_GROUPS {
        return Ok(Err(Refusal::TooMany));
    }
    c.execute(
        "INSERT INTO groups (id, name, created_at) \
         VALUES ((SELECT id + 1 FROM last_ids WHERE name = 'groups'), ?1, ?2)",
        params![name, token::now()],
    )?;
    Ok(Ok(c.last_insert_rowid()))
}

/// Benennt um; `false`, wenn es die Gruppe nicht gibt.
pub fn rename(c: &Connection, id: i64, name: &str) -> Result<Result<bool, Refusal>, DbError> {
    let name = match check_name(c, name, Some(id))? {
        Ok(n) => n,
        Err(r) => return Ok(Err(r)),
    };
    let n = c.execute(
        "UPDATE groups SET name = ?2 WHERE id = ?1",
        params![id, name],
    )?;
    Ok(Ok(n > 0))
}

/// Löscht eine Gruppe. Zuweisungen, die mit ihr entstanden sind, bleiben.
pub fn delete(c: &Connection, id: i64) -> Result<bool, DbError> {
    Ok(c.execute("DELETE FROM groups WHERE id = ?1", [id])? > 0)
}

/// Nimmt ein Konto auf; `false`, wenn es Gruppe oder Konto nicht gibt.
pub fn add(c: &Connection, id: i64, user: i64) -> Result<bool, DbError> {
    let known: Option<i64> = c
        .query_row(
            "SELECT 1 FROM groups g JOIN users u ON u.id = ?2 WHERE g.id = ?1",
            [id, user],
            |r| r.get(0),
        )
        .optional()?;
    if known.is_none() {
        return Ok(false);
    }
    c.execute(
        "INSERT INTO group_members (group_id, user_id) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
        [id, user],
    )?;
    Ok(true)
}

/// Nimmt ein Konto heraus.
pub fn remove(c: &Connection, id: i64, user: i64) -> Result<bool, DbError> {
    Ok(c.execute(
        "DELETE FROM group_members WHERE group_id = ?1 AND user_id = ?2",
        [id, user],
    )? > 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{cards::tests::with_board, users};

    #[tokio::test]
    async fn names_are_unique_and_members_go_with_their_account() {
        with_board(|c, w| {
            let g = create(c, " Büro ")?.unwrap();
            assert_eq!(create(c, "BÜRO")?, Err(Refusal::Taken));
            assert_eq!(create(c, "a\u{202E}b")?, Err(Refusal::BadName));
            assert_eq!(rename(c, g, "büro")?, Ok(true));
            assert_eq!(rename(c, 99, "x")?, Ok(false));
            assert!(add(c, g, w.bob)? && add(c, g, w.bob)? && add(c, g, w.anna)?);
            assert!(!add(c, g, 99)? && !add(c, 99, w.bob)?);
            assert_eq!(list(c)?[0].members.len(), 2);
            users::delete(c, w.bob)?;
            assert_eq!(member_ids(c, g)?, HashSet::from([w.anna]));
            assert!(remove(c, g, w.anna)?);
            assert!(delete(c, g)? && !delete(c, g)?);
            Ok(())
        })
        .await;
    }
}
