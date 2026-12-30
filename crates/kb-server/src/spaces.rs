//! Bereiche (Spaces) und Rollen (ASVS V8). Alle Funktionen laufen in `Db::call`.
//!
//! **Die Rechteprüfung steht nur hier:** [`require`] ist der einzige Weg, mit dem
//! andere Module klären, ob ein Konto einen Bereich sehen oder ändern darf. Wer
//! keinen Zugriff hat, bekommt dieselbe Antwort wie bei einem Bereich, den es
//! nicht gibt; so lässt sich nicht erraten, welche Bereiche existieren.
//!
//! Regeln:
//! - Jedes Konto hat genau einen privaten Bereich (Trigger in Migration 0004).
//!   Nur der Besitzer hat Zugriff, Mitglieder gibt es dort nicht.
//! - Geteilte Bereiche haben Mitglieder mit Rolle Lesen, Schreiben oder Verwalten.
//!   Durch Änderungen der Mitglieder verliert ein Bereich nie die letzte Person
//!   mit „Verwalten“. Wird diese Person als Konto gelöscht, kann ein Admin den
//!   Bereich neu zuweisen.
//! - Ein geteilter Bereich ist die gemeinsame Ablage (Migration 0033): Jedes neue
//!   Konto wird dort Mitglied (Schreiben, Admins Verwalten), löschen lässt sie sich
//!   nicht. Sonst gelten dieselben Regeln, auch Entfernen und andere Rollen.
//! - Admins haben sonst keine Sonderrechte auf Inhalte. Das gilt nur, solange sie ihr
//!   eigenes Konto benutzen: Sie können das Passwort jedes Kontos setzen und sich
//!   damit als diese Person anmelden. Die Person merkt es, weil ihr Passwort dann
//!   nicht mehr geht (bekannte Grenze, siehe docs/betrieb.md).

use rusqlite::{Connection, OptionalExtension, params};

use crate::db::DbError;

/// Art eines Bereichs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Nur für den Besitzer.
    Private,
    /// Mit Mitgliedern.
    Shared,
}

impl Kind {
    fn parse(s: &str) -> Option<Self> {
        match s {
            "private" => Some(Self::Private),
            "shared" => Some(Self::Shared),
            _ => None,
        }
    }
}

/// Rolle in einem Bereich. Höhere Rollen schließen niedrigere ein.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Role {
    /// Inhalte ansehen.
    Read,
    /// Inhalte anlegen und ändern.
    Write,
    /// Mitglieder, Name und Löschen des Bereichs.
    Manage,
}

impl Role {
    /// Alle Rollen, aufsteigend.
    pub const ALL: [Self; 3] = [Self::Read, Self::Write, Self::Manage];

    /// Wert in Formularen und in der DB.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::Manage => "manage",
        }
    }

    /// Liest einen Wert aus Formular oder DB; alles andere ist `None`.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.as_str() == s)
    }
}

/// Ein Bereich aus Sicht eines Kontos.
#[derive(Debug, Clone)]
pub struct Space {
    /// ID.
    pub id: i64,
    /// Art.
    pub kind: Kind,
    /// Name.
    pub name: String,
    /// Eigene Rolle (im privaten Bereich immer `Manage`).
    pub role: Role,
    /// Die gemeinsame Ablage? Andere geteilte Bereiche stammen aus früheren Versionen.
    pub common: bool,
}

impl Space {
    /// Privater Bereich?
    pub fn is_private(&self) -> bool {
        self.kind == Kind::Private
    }
}

/// Zugriff verweigert.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Denied {
    /// Kein Zugriff oder gibt es nicht (nicht unterscheidbar).
    NotFound,
    /// Sichtbar, aber die Rolle reicht nicht.
    Forbidden,
}

fn map_space(r: &rusqlite::Row<'_>) -> rusqlite::Result<Option<Space>> {
    let kind: String = r.get(1)?;
    let role: String = r.get(3)?;
    Ok(Kind::parse(&kind)
        .zip(Role::parse(&role))
        .map(|(kind, role)| Space {
            id: r.get(0).unwrap_or_default(),
            kind,
            name: r.get(2).unwrap_or_default(),
            role,
            common: r.get(4).unwrap_or_default(),
        }))
}

/// Gemeinsamer Teil der Abfragen: Bereiche, die `?1` sehen darf, mit Rolle.
const VISIBLE_SQL: &str = "SELECT s.id, s.kind, s.name, \
     CASE WHEN s.kind = 'private' THEN 'manage' ELSE m.role END, s.common \
     FROM spaces s \
     LEFT JOIN space_members m ON m.space_id = s.id AND m.user_id = ?1 \
     WHERE ((s.kind = 'private' AND s.owner_id = ?1) \
        OR (s.kind = 'shared' AND m.user_id IS NOT NULL))";

/// Teilabfrage: IDs aller Bereiche, die das Konto `?1` lesen darf. Für Abfragen
/// über mehrere Bereiche (z. B. Doppel-Erkennung), damit die Regel nur hier steht.
pub const READABLE_IDS_SQL: &str = "SELECT s.id FROM spaces s \
     LEFT JOIN space_members m ON m.space_id = s.id AND m.user_id = ?1 \
     WHERE ((s.kind = 'private' AND s.owner_id = ?1) \
        OR (s.kind = 'shared' AND m.user_id IS NOT NULL))";

/// Wie [`READABLE_IDS_SQL`], aber nur Bereiche mit „Schreiben“.
pub const WRITABLE_IDS_SQL: &str = "SELECT s.id FROM spaces s \
     LEFT JOIN space_members m ON m.space_id = s.id AND m.user_id = ?1 \
     WHERE ((s.kind = 'private' AND s.owner_id = ?1) \
        OR (s.kind = 'shared' AND m.role IN ('write', 'manage')))";

/// Der gemeinsame Bereich, es gibt ihn immer.
pub fn common_id(c: &Connection) -> Result<i64, DbError> {
    Ok(c.query_row("SELECT id FROM spaces WHERE common = 1", [], |r| r.get(0))?)
}

/// Zentrale Rechteprüfung: Darf `user_id` im Bereich `space_id` mindestens `need`?
pub fn require(
    c: &Connection,
    user_id: i64,
    space_id: i64,
    need: Role,
) -> Result<Result<Space, Denied>, DbError> {
    let space = c
        .query_row(
            &format!("{VISIBLE_SQL} AND s.id = ?2"),
            params![user_id, space_id],
            map_space,
        )
        .optional()?
        .flatten();
    Ok(match space {
        None => Err(Denied::NotFound),
        Some(s) if s.role < need => Err(Denied::Forbidden),
        Some(s) => Ok(s),
    })
}

/// Alle Bereiche, die ein Konto sehen darf: zuerst die gemeinsame Ablage,
/// dann der private, dann nach Name. Der erste mit „Schreiben“ ist überall vorausgewählt.
pub fn list_for(c: &Connection, user_id: i64) -> Result<Vec<Space>, DbError> {
    let mut stmt = c.prepare(&format!(
        "SELECT * FROM ({VISIBLE_SQL}) v \
         ORDER BY v.common DESC, CASE WHEN v.kind = 'private' THEN 0 ELSE 1 END, v.name COLLATE NOCASE, v.id"
    ))?;
    let spaces = stmt
        .query_map([user_id], map_space)?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(spaces.into_iter().flatten().collect())
}

/// Weitere geteilte Bereiche mit einzelnen Rollen gibt es in der App nicht. Die
/// Tests legen sie an, damit die Rechteprüfung auch ohne Zugriff und mit „Lesen“
/// geprüft bleibt.
#[cfg(test)]
mod shared {
    use super::*;
    use crate::token;

    /// Änderung an den Mitgliedern.
    #[derive(Debug, Clone, Copy)]
    pub enum Change {
        /// Konto hinzufügen.
        Add(i64, Role),
        /// Rolle ändern.
        SetRole(i64, Role),
        /// Konto entfernen.
        Remove(i64),
    }

    /// Legt einen geteilten Bereich an; `creator` bekommt „Verwalten“.
    pub fn create_shared(
        c: &mut Connection,
        creator: i64,
        name: &str,
    ) -> Result<Option<i64>, DbError> {
        c.execute(
            "INSERT INTO spaces (id, kind, name, created_at) \
             VALUES ((SELECT id + 1 FROM last_ids WHERE name = 'spaces'), 'shared', ?1, ?2)",
            params![name, token::now()],
        )?;
        let id = c.last_insert_rowid();
        change_member(c, id, Change::Add(creator, Role::Manage))?.unwrap();
        Ok(Some(id))
    }

    /// Ändert ein Mitglied; `Err`, wenn es nichts zu ändern gab.
    pub fn change_member(
        c: &mut Connection,
        space: i64,
        change: Change,
    ) -> Result<Result<(), &'static str>, DbError> {
        let n = match change {
            Change::Add(user, role) => c.execute(
                "INSERT INTO space_members (space_id, user_id, role, added_at) VALUES (?1, ?2, ?3, ?4)",
                params![space, user, role.as_str(), token::now()],
            )?,
            Change::SetRole(user, role) => c.execute(
                "UPDATE space_members SET role = ?3 WHERE space_id = ?1 AND user_id = ?2",
                params![space, user, role.as_str()],
            )?,
            Change::Remove(user) => c.execute(
                "DELETE FROM space_members WHERE space_id = ?1 AND user_id = ?2",
                params![space, user],
            )?,
        };
        Ok(if n == 1 { Ok(()) } else { Err("kein Mitglied") })
    }
}
#[cfg(test)]
pub use shared::{Change, change_member, create_shared};

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{db::Db, keys::MasterKey, users};

    fn setup() -> (tempfile::TempDir, Db) {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path(), &MasterKey::from_derived(&[5; 32])).unwrap();
        (dir, db)
    }

    fn user(c: &Connection, name: &str) -> i64 {
        users::create(c, name, name, "$argon2id$dummy-hash-xx", false).unwrap()
    }

    pub(crate) fn private_of(c: &Connection, uid: i64) -> i64 {
        c.query_row(
            "SELECT id FROM spaces WHERE kind = 'private' AND owner_id = ?1",
            [uid],
            |r| r.get(0),
        )
        .unwrap()
    }

    #[test]
    fn role_order_and_parse() {
        assert!(Role::Read < Role::Write && Role::Write < Role::Manage);
        for r in Role::ALL {
            assert_eq!(Role::parse(r.as_str()), Some(r));
        }
        assert_eq!(Role::parse("admin"), None);
        assert_eq!(Role::parse("Manage"), None);
    }

    #[tokio::test]
    async fn private_space_only_for_owner() {
        let (_d, db) = setup();
        db.call(|c| {
            let anna = user(c, "anna");
            let bob = user(c, "bob");
            let p = private_of(c, anna);
            assert_eq!(
                require(c, anna, p, Role::Manage)?.unwrap().kind,
                Kind::Private
            );
            // Fremder privater Bereich: wie nicht vorhanden.
            for need in Role::ALL {
                assert_eq!(require(c, bob, p, need)?.unwrap_err(), Denied::NotFound);
            }
            // Mitglieder sind im privaten Bereich unmöglich, auch direkt in SQL.
            assert!(
                c.execute(
                    "INSERT INTO space_members VALUES (?1, ?2, 'read', 0)",
                    params![p, bob],
                )
                .is_err()
            );
            // Admin hat keine Sonderrechte.
            let admin = users::create(c, "chef", "Chef", "$argon2id$dummy-hash-xx", true)?;
            assert_eq!(
                require(c, admin, p, Role::Read)?.unwrap_err(),
                Denied::NotFound
            );
            // Liste: die gemeinsame Ablage und der eigene private Bereich.
            let l = list_for(c, bob)?;
            assert_eq!(l.len(), 2);
            assert_eq!(l[0].kind, Kind::Shared);
            assert_eq!(l[1].id, private_of(c, bob));
            // Unbekannte ID.
            assert_eq!(
                require(c, anna, 9999, Role::Read)?.unwrap_err(),
                Denied::NotFound
            );
            Ok(())
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn roles_in_shared_space() {
        let (_d, db) = setup();
        db.call(|c| {
            let anna = user(c, "anna");
            let bob = user(c, "bob");
            let cara = user(c, "cara");
            let dora = user(c, "dora");
            let s = create_shared(c, anna, "Familie")?.unwrap();
            change_member(c, s, Change::Add(bob, Role::Read))?.unwrap();
            change_member(c, s, Change::Add(cara, Role::Write))?.unwrap();
            // Tabelle: wer darf was.
            let cases = [
                (anna, [true, true, true]),
                (bob, [true, false, false]),
                (cara, [true, true, false]),
            ];
            for (uid, allowed) in cases {
                for (need, ok) in Role::ALL.into_iter().zip(allowed) {
                    let r = require(c, uid, s, need)?;
                    if ok {
                        assert!(r.is_ok(), "{uid} {need:?}");
                    } else {
                        assert_eq!(r.unwrap_err(), Denied::Forbidden, "{uid} {need:?}");
                    }
                }
            }
            // Nicht-Mitglied sieht den Bereich nicht.
            assert_eq!(
                require(c, dora, s, Role::Read)?.unwrap_err(),
                Denied::NotFound
            );
            // Entfernen nimmt den Zugriff sofort.
            change_member(c, s, Change::Remove(cara))?.unwrap();
            assert_eq!(
                require(c, cara, s, Role::Read)?.unwrap_err(),
                Denied::NotFound
            );
            Ok(())
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn everyone_joins_the_common_space() {
        let (_d, db) = setup();
        db.call(|c| {
            let chef = users::create(c, "chef", "Chef", "$argon2id$dummy-hash-xx", true)?;
            let (anna, bob) = (user(c, "anna"), user(c, "bob"));
            let id = list_for(c, anna)?[0].id;
            let role =
                |c: &Connection, who| require(c, who, id, Role::Read).unwrap().map(|s| s.role);
            assert_eq!(role(c, chef), Ok(Role::Manage));
            assert_eq!(role(c, anna), Ok(Role::Write));
            // Rollen gelten auch hier; wer nur liest, bekommt zuerst den privaten.
            change_member(c, id, Change::SetRole(bob, Role::Read))?.unwrap();
            let first = list_for(c, bob)?
                .into_iter()
                .find(|s| s.role >= Role::Write);
            assert_eq!(first.unwrap().id, private_of(c, bob));
            // Neue Admins verwalten mit, aber nur wer noch Mitglied ist.
            change_member(c, id, Change::Remove(bob))?.unwrap();
            for who in [anna, bob] {
                c.execute("UPDATE users SET is_admin = 1 WHERE id = ?1", [who])?;
            }
            assert_eq!(role(c, anna), Ok(Role::Manage));
            assert_eq!(role(c, bob), Err(Denied::NotFound));
            // Ohne Admin-Recht endet auch das Verwalten, nur nicht für die letzte Person.
            let demote = "UPDATE users SET is_admin = 0 WHERE id = ?1";
            c.execute(demote, [anna])?;
            assert_eq!(role(c, anna), Ok(Role::Write));
            c.execute(demote, [chef])?;
            assert_eq!(role(c, chef), Ok(Role::Manage));
            // Sie bleibt, auch ohne Mitglieder.
            users::delete(c, chef)?;
            users::delete(c, anna)?;
            assert!(c.execute("DELETE FROM spaces WHERE id = ?1", [id]).is_err());
            let next = users::create(c, "neu", "Neu", "$argon2id$dummy-hash-xx", true)?;
            assert_eq!(role(c, next), Ok(Role::Manage));
            Ok(())
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn delete_user_removes_private_space() {
        let (_d, db) = setup();
        db.call(|c| {
            let anna = user(c, "anna");
            let p = private_of(c, anna);
            users::delete(c, anna)?;
            let left: i64 = c.query_row("SELECT count(*) FROM spaces WHERE id = ?1", [p], |r| {
                r.get(0)
            })?;
            assert_eq!(left, 0);
            Ok(())
        })
        .await
        .unwrap();
    }
}
