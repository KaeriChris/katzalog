//! Bereiche (Spaces) und Rollen (ASVS V8). Alle Funktionen laufen in `Db::call`.
//!
//! **Die Rechteprüfung steht nur hier:** [`require`] und für Boards [`require_board`]
//! sind der einzige Weg, mit dem andere Module klären, ob ein Konto einen Bereich sehen oder ändern darf. Wer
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
//! - Ein weiterer geteilter Bereich gehört dem Team-Board (Migration 0038): Jedes
//!   Konto liest dort, die Rolle „Schreiben“ setzen Trigger für die Mitglieder genau
//!   einer Gruppe. Er enthält nur dieses Board mit seinen Karten. [`require`] gibt
//!   dort höchstens „Lesen“, damit niemand etwas anderes hineinlegt; Boards und
//!   Karten fragen [`require_board`].
//! - Admins haben sonst keine Sonderrechte auf Inhalte. Das gilt nur, solange sie ihr
//!   eigenes Konto benutzen: Sie können das Passwort jedes Kontos setzen und sich
//!   damit als diese Person anmelden. Die Person merkt es, weil ihr Passwort dann
//!   nicht mehr geht (bekannte Grenze, siehe docs/betrieb.md).

use rusqlite::{Connection, OptionalExtension, params};

use crate::{db::DbError, token};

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

    /// Anzeigename.
    pub fn label(self) -> &'static str {
        match self {
            Self::Read => "Lesen",
            Self::Write => "Schreiben",
            Self::Manage => "Verwalten",
        }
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
    /// Ist das die gemeinsame Ablage, der Standard für Neues?
    pub common: bool,
    /// Gehört der Bereich zum Team-Board?
    pub team: bool,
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
            team: r.get(5).unwrap_or_default(),
        }))
}

/// Gemeinsamer Teil der Abfragen: Bereiche, die `?1` sehen darf, mit Rolle.
const VISIBLE_SQL: &str = "SELECT s.id, s.kind, s.name, \
     CASE WHEN s.kind = 'private' THEN 'manage' ELSE m.role END, s.common, s.team \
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

/// Zentrale Rechteprüfung: Darf `user_id` im Bereich `space_id` mindestens `need`?
/// Im Bereich des Team-Boards gibt es hier nur „Lesen“, siehe [`require_board`].
pub fn require(
    c: &Connection,
    user_id: i64,
    space_id: i64,
    need: Role,
) -> Result<Result<Space, Denied>, DbError> {
    Ok(match find(c, user_id, space_id)? {
        Some(s) if s.team => at_least(
            Space {
                role: Role::Read,
                ..s
            },
            need,
        ),
        Some(s) => at_least(s, need),
        None => Err(Denied::NotFound),
    })
}

/// Wie [`require`], aber nur für Boards und Karten: Auf dem Team-Board zählt hier
/// auch „Schreiben“.
pub fn require_board(
    c: &Connection,
    user_id: i64,
    space_id: i64,
    need: Role,
) -> Result<Result<Space, Denied>, DbError> {
    Ok(find(c, user_id, space_id)?.map_or(Err(Denied::NotFound), |s| at_least(s, need)))
}

fn at_least(s: Space, need: Role) -> Result<Space, Denied> {
    if s.role < need {
        Err(Denied::Forbidden)
    } else {
        Ok(s)
    }
}

/// Der Bereich aus Sicht des Kontos; `None`: gibt es nicht oder kein Zugriff.
fn find(c: &Connection, user_id: i64, space_id: i64) -> Result<Option<Space>, DbError> {
    Ok(c.query_row(
        &format!("{VISIBLE_SQL} AND s.id = ?2"),
        params![user_id, space_id],
        map_space,
    )
    .optional()?
    .flatten())
}

/// Ein Bereich in der eigenen Liste.
#[derive(Debug, Clone)]
pub struct Summary {
    /// Bereich mit eigener Rolle.
    pub space: Space,
    /// Anzahl Mitglieder (privat: 1).
    pub members: i64,
}

/// Alle Bereiche, die ein Konto sehen darf, ohne den des Team-Boards: zuerst die gemeinsame Ablage,
/// dann der private, dann nach Name. Der erste mit „Schreiben“ ist überall vorausgewählt.
pub fn list_for(c: &Connection, user_id: i64) -> Result<Vec<Summary>, DbError> {
    let mut stmt = c.prepare(&format!(
        "SELECT * FROM ({VISIBLE_SQL}) v WHERE v.team = 0 \
         ORDER BY v.common DESC, CASE WHEN v.kind = 'private' THEN 0 ELSE 1 END, v.name COLLATE NOCASE, v.id"
    ))?;
    let spaces = stmt
        .query_map([user_id], map_space)?
        .collect::<Result<Vec<_>, _>>()?;
    let mut out = Vec::with_capacity(spaces.len());
    for space in spaces.into_iter().flatten() {
        let members = if space.is_private() {
            1
        } else {
            c.query_row(
                "SELECT count(*) FROM space_members WHERE space_id = ?1",
                [space.id],
                |r| r.get(0),
            )?
        };
        out.push(Summary { space, members });
    }
    Ok(out)
}

/// Prüft einen Bereichsnamen: 1 bis 64 Zeichen, keine Steuerzeichen.
pub fn normalize_name(raw: &str) -> Option<String> {
    crate::text::line(raw, 1, 64)
}

/// Höchstzahl geteilter Bereiche, die ein Konto verwalten kann (Schutz vor Massen-Anlage).
pub const MAX_MANAGED: i64 = 200;

/// Legt einen geteilten Bereich an; `creator` wird Verwalter.
/// `None`, wenn das Konto schon zu viele Bereiche verwaltet.
pub fn create_shared(c: &mut Connection, creator: i64, name: &str) -> Result<Option<i64>, DbError> {
    let tx = c.transaction()?;
    let managed: i64 = tx.query_row(
        "SELECT count(*) FROM space_members WHERE user_id = ?1 AND role = 'manage'",
        [creator],
        |r| r.get(0),
    )?;
    if managed >= MAX_MANAGED {
        return Ok(None);
    }
    let now = token::now();
    tx.execute(
        "INSERT INTO spaces (id, kind, name, created_at) \
         VALUES ((SELECT id + 1 FROM last_ids WHERE name = 'spaces'), \
         'shared', ?1, ?2)",
        params![name, now],
    )?;
    let id = tx.last_insert_rowid();
    tx.execute(
        "INSERT INTO space_members (space_id, user_id, role, added_at) VALUES (?1, ?2, 'manage', ?3)",
        params![id, creator, now],
    )?;
    tx.commit()?;
    Ok(Some(id))
}

/// Benennt einen geteilten Bereich um. Die Rechteprüfung macht der Aufrufer.
pub fn rename(c: &Connection, space_id: i64, name: &str) -> Result<(), DbError> {
    c.execute(
        "UPDATE spaces SET name = ?2 WHERE id = ?1 AND kind = 'shared' AND team = 0",
        params![space_id, name],
    )?;
    Ok(())
}

/// Löscht einen geteilten Bereich samt Mitgliedschaften, nur nicht die gemeinsame Ablage.
pub fn delete_shared(c: &Connection, space_id: i64) -> Result<Result<(), Refusal>, DbError> {
    if is_common(c, space_id)? {
        return Ok(Err(Refusal::Common));
    }
    c.execute(
        "DELETE FROM spaces WHERE id = ?1 AND kind = 'shared' AND team = 0",
        [space_id],
    )?;
    Ok(Ok(()))
}

fn is_common(c: &Connection, space_id: i64) -> Result<bool, DbError> {
    Ok(c.query_row(
        "SELECT EXISTS (SELECT 1 FROM spaces WHERE id = ?1 AND common = 1)",
        [space_id],
        |r| r.get(0),
    )?)
}

/// Ein Mitglied eines geteilten Bereichs.
#[derive(Debug, Clone)]
pub struct Member {
    /// Konto.
    pub user_id: i64,
    /// Anmeldename.
    pub username: String,
    /// Anzeigename.
    pub display_name: String,
    /// Rolle.
    pub role: Role,
}

/// Mitglieder eines geteilten Bereichs, Verwalter zuerst.
pub fn members(c: &Connection, space_id: i64) -> Result<Vec<Member>, DbError> {
    let mut stmt = c.prepare(
        "SELECT u.id, u.username, u.display_name, m.role FROM space_members m \
         JOIN users u ON u.id = m.user_id WHERE m.space_id = ?1 \
         ORDER BY CASE m.role WHEN 'manage' THEN 0 WHEN 'write' THEN 1 ELSE 2 END, u.username",
    )?;
    let rows = stmt.query_map([space_id], |r| {
        let role: String = r.get(3)?;
        Ok(Role::parse(&role).map(|role| Member {
            user_id: r.get(0).unwrap_or_default(),
            username: r.get(1).unwrap_or_default(),
            display_name: r.get(2).unwrap_or_default(),
            role,
        }))
    })?;
    Ok(rows
        .collect::<Result<Vec<_>, _>>()?
        .into_iter()
        .flatten()
        .collect())
}

/// Änderung an den Mitgliedern.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// Konto hinzufügen.
    Add(i64, Role),
    /// Rolle ändern.
    SetRole(i64, Role),
    /// Konto entfernen (auch: Bereich verlassen).
    Remove(i64),
}

/// Grund, eine Änderung abzulehnen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// Danach hätte der Bereich niemanden Aktives mehr mit „Verwalten“.
    LastManager,
    /// Konto ist schon Mitglied.
    AlreadyMember,
    /// Konto ist kein Mitglied.
    NotMember,
    /// Bereich ist nicht geteilt (oder existiert nicht).
    NotShared,
    /// Bereich hat schon jemanden Aktives mit „Verwalten“.
    HasManager,
    /// Admins können sich Bereiche nicht selbst zuweisen.
    SelfAssign,
    /// Bereich hat noch Mitglieder.
    HasMembers,
    /// Die gemeinsame Ablage bleibt.
    Common,
}

impl Refusal {
    /// Meldung für die Oberfläche.
    pub fn message(self) -> &'static str {
        match self {
            Self::LastManager => {
                "Ein Bereich braucht immer mindestens eine Person mit der Rolle „Verwalten“."
            }
            Self::AlreadyMember => "Dieses Konto ist schon Mitglied.",
            Self::NotMember => "Dieses Konto ist kein aktives Mitglied des Bereichs.",
            Self::HasMembers => "Der Bereich hat noch Mitglieder und wird nicht gelöscht.",
            Self::Common => "Die gemeinsame Ablage lässt sich nicht löschen.",
            Self::NotShared => "Das geht nur bei geteilten Bereichen.",
            Self::HasManager => "Der Bereich hat schon jemanden mit der Rolle „Verwalten“.",
            Self::SelfAssign => "Du kannst dir die Verwaltung nicht selbst geben.",
        }
    }
}

/// Geteilt, mit Mitgliedern, die Menschen verwalten; das Team-Board also nicht.
fn is_shared(c: &Connection, space_id: i64) -> Result<bool, DbError> {
    Ok(c.query_row(
        "SELECT count(*) FROM spaces WHERE id = ?1 AND kind = 'shared' AND team = 0",
        [space_id],
        |r| r.get::<_, i64>(0),
    )? > 0)
}

/// Anzahl aktiver (nicht gesperrter) Verwalter.
fn managers(c: &Connection, space_id: i64) -> Result<i64, DbError> {
    Ok(c.query_row(
        "SELECT count(*) FROM space_members m JOIN users u ON u.id = m.user_id \
         WHERE m.space_id = ?1 AND m.role = 'manage' AND u.disabled = 0",
        [space_id],
        |r| r.get(0),
    )?)
}

fn role_of(c: &Connection, space_id: i64, user_id: i64) -> Result<Option<Role>, DbError> {
    let role: Option<String> = c
        .query_row(
            "SELECT role FROM space_members WHERE space_id = ?1 AND user_id = ?2",
            params![space_id, user_id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(role.as_deref().and_then(Role::parse))
}

/// Ändert die Mitglieder eines geteilten Bereichs in einer Transaktion.
/// Die Rechteprüfung (Verwalten, bzw. eigenes Verlassen) macht der Aufrufer.
pub fn change_member(
    c: &mut Connection,
    space_id: i64,
    change: Change,
) -> Result<Result<(), Refusal>, DbError> {
    let tx = c.transaction()?;
    if !is_shared(&tx, space_id)? {
        return Ok(Err(Refusal::NotShared));
    }
    let before = managers(&tx, space_id)?;
    let now = token::now();
    match change {
        Change::Add(user, role) => {
            if role_of(&tx, space_id, user)?.is_some() {
                return Ok(Err(Refusal::AlreadyMember));
            }
            tx.execute(
                "INSERT INTO space_members (space_id, user_id, role, added_at) VALUES (?1, ?2, ?3, ?4)",
                params![space_id, user, role.as_str(), now],
            )?;
        }
        Change::SetRole(user, role) => {
            if role_of(&tx, space_id, user)?.is_none() {
                return Ok(Err(Refusal::NotMember));
            }
            tx.execute(
                "UPDATE space_members SET role = ?3 WHERE space_id = ?1 AND user_id = ?2",
                params![space_id, user, role.as_str()],
            )?;
        }
        Change::Remove(user) => {
            if role_of(&tx, space_id, user)?.is_none() {
                return Ok(Err(Refusal::NotMember));
            }
            tx.execute(
                "DELETE FROM space_members WHERE space_id = ?1 AND user_id = ?2",
                params![space_id, user],
            )?;
        }
    }
    // Nur ablehnen, wenn diese Änderung den letzten aktiven Verwalter nimmt. Ist
    // schon vorher niemand aktiv (z. B. gesperrt), dürfen Mitglieder trotzdem gehen.
    if before > 0 && managers(&tx, space_id)? == 0 {
        // Transaktion wird beim Verlassen zurückgerollt.
        return Ok(Err(Refusal::LastManager));
    }
    tx.commit()?;
    Ok(Ok(()))
}

/// Ein geteilter Bereich in der Admin-Übersicht (ohne Inhalte).
#[derive(Debug, Clone)]
pub struct AdminRow {
    /// ID.
    pub id: i64,
    /// Name.
    pub name: String,
    /// Gemeinsame Ablage?
    pub common: bool,
    /// Anzahl Mitglieder.
    pub members: i64,
    /// Verwalter: Anzeigename und ob gesperrt.
    pub managers: Vec<(String, bool)>,
    /// Hat der Bereich niemanden Aktives mit „Verwalten“?
    pub orphaned: bool,
    /// Wer die Verwaltung bekommen kann (nur bei verwaisten Bereichen gefüllt): aktive
    /// Mitglieder, bei der gemeinsamen Ablage jedes aktive Konto. ID und Anzeigename.
    pub candidates: Vec<(i64, String)>,
}

/// Alle geteilten Bereiche für die Verwaltung, ohne den des Team-Boards.
pub fn all_shared(c: &Connection) -> Result<Vec<AdminRow>, DbError> {
    let mut stmt = c.prepare(
        "SELECT s.id, s.name, (SELECT count(*) FROM space_members m WHERE m.space_id = s.id), \
         s.common FROM spaces s WHERE s.kind = 'shared' AND s.team = 0 ORDER BY s.common DESC, s.name COLLATE NOCASE, s.id",
    )?;
    let rows = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<Result<Vec<(i64, String, i64, bool)>, _>>()?;
    let mut mgr = c.prepare(
        "SELECT u.display_name, u.disabled FROM space_members m JOIN users u ON u.id = m.user_id \
         WHERE m.space_id = ?1 AND m.role = 'manage' ORDER BY u.username",
    )?;
    let mut cand = c.prepare(
        "SELECT u.id, u.display_name FROM space_members m JOIN users u ON u.id = m.user_id \
         WHERE m.space_id = ?1 AND m.role != 'manage' AND u.disabled = 0 ORDER BY u.username",
    )?;
    let mut anyone = c.prepare(
        "SELECT id, display_name FROM users WHERE disabled = 0 AND ?1 > 0 ORDER BY username",
    )?;
    let mut out = Vec::with_capacity(rows.len());
    for (id, name, members, common) in rows {
        let managers = mgr
            .query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<Result<Vec<(String, bool)>, _>>()?;
        let orphaned = managers.iter().all(|(_, disabled)| *disabled);
        let candidates = if orphaned {
            let who = if common { &mut anyone } else { &mut cand };
            who.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect::<Result<Vec<(i64, String)>, _>>()?
        } else {
            Vec::new()
        };
        out.push(AdminRow {
            id,
            name,
            common,
            members,
            managers,
            orphaned,
            candidates,
        });
    }
    Ok(out)
}

/// Gibt in einem verwaisten geteilten Bereich (ohne aktiven Verwalter) einem
/// **vorhandenen Mitglied** die Rolle „Verwalten“. Neue Konten lassen sich so
/// nicht hineinbringen; damit bekommt ein Admin (oder ein Konto, das er anlegt)
/// keinen Zugang zu Inhalten, die es vorher nicht sehen konnte. `admin` ist das
/// handelnde Konto und kann sich nicht selbst befördern.
///
/// Ausnahme ist die gemeinsame Ablage: Sie lässt sich nicht löschen und käme sonst nie
/// wieder in Betrieb, wenn alle Mitglieder weg sind. Jedes aktive Konto kann sie
/// bekommen. Das öffnet nichts Neues, denn jedes neu angelegte Konto gehört ohnehin dazu.
pub fn assign_manager(
    c: &mut Connection,
    admin: i64,
    space_id: i64,
    user_id: i64,
) -> Result<Result<(), Refusal>, DbError> {
    let tx = c.transaction()?;
    let common = is_common(&tx, space_id)?;
    if admin == user_id && !common {
        return Ok(Err(Refusal::SelfAssign));
    }
    if !is_shared(&tx, space_id)? {
        return Ok(Err(Refusal::NotShared));
    }
    if managers(&tx, space_id)? > 0 {
        return Ok(Err(Refusal::HasManager));
    }
    let active: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM users u WHERE u.id = ?2 AND u.disabled = 0 \
         AND (?3 OR EXISTS (SELECT 1 FROM space_members m \
                            WHERE m.space_id = ?1 AND m.user_id = u.id)))",
        params![space_id, user_id, common],
        |r| r.get(0),
    )?;
    if !active {
        return Ok(Err(Refusal::NotMember));
    }
    tx.execute(
        "INSERT INTO space_members (space_id, user_id, role, added_at) \
         VALUES (?1, ?2, 'manage', ?3) \
         ON CONFLICT (space_id, user_id) DO UPDATE SET role = 'manage'",
        params![space_id, user_id, token::now()],
    )?;
    tx.commit()?;
    Ok(Ok(()))
}

/// Löscht einen verwaisten geteilten Bereich, der keine Mitglieder mehr hat (dann
/// kann ihn niemand mehr öffnen). Bereiche mit Mitgliedern bleiben unangetastet.
pub fn delete_abandoned(c: &mut Connection, space_id: i64) -> Result<Result<(), Refusal>, DbError> {
    let tx = c.transaction()?;
    if !is_shared(&tx, space_id)? {
        return Ok(Err(Refusal::NotShared));
    }
    if is_common(&tx, space_id)? {
        return Ok(Err(Refusal::Common));
    }
    let members: i64 = tx.query_row(
        "SELECT count(*) FROM space_members WHERE space_id = ?1",
        [space_id],
        |r| r.get(0),
    )?;
    if members > 0 {
        return Ok(Err(Refusal::HasMembers));
    }
    tx.execute("DELETE FROM spaces WHERE id = ?1", [space_id])?;
    tx.commit()?;
    Ok(Ok(()))
}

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
            assert_eq!(
                change_member(c, p, Change::Add(bob, Role::Read))?,
                Err(Refusal::NotShared)
            );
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
            assert!(l[0].space.common);
            assert_eq!(l[1].space.id, private_of(c, bob));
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
            // Doppelt hinzufügen, unbekanntes Mitglied ändern.
            assert_eq!(
                change_member(c, s, Change::Add(bob, Role::Write))?,
                Err(Refusal::AlreadyMember)
            );
            assert_eq!(
                change_member(c, s, Change::SetRole(dora, Role::Write))?,
                Err(Refusal::NotMember)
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
            let id = list_for(c, anna)?[0].space.id;
            let role =
                |c: &Connection, who| require(c, who, id, Role::Read).unwrap().map(|s| s.role);
            assert_eq!(role(c, chef), Ok(Role::Manage));
            assert_eq!(role(c, anna), Ok(Role::Write));
            // Rollen gelten auch hier; wer nur liest, bekommt zuerst den privaten.
            change_member(c, id, Change::SetRole(bob, Role::Read))?.unwrap();
            let first = list_for(c, bob)?
                .into_iter()
                .find(|s| s.space.role >= Role::Write);
            assert_eq!(first.unwrap().space.id, private_of(c, bob));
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
            assert_eq!(delete_shared(c, id)?, Err(Refusal::Common));
            users::delete(c, chef)?;
            users::delete(c, anna)?;
            assert_eq!(delete_abandoned(c, id)?, Err(Refusal::Common));
            assert!(c.execute("DELETE FROM spaces WHERE id = ?1", [id]).is_err());
            // Wieder in Betrieb nehmen: jedes aktive Konto, auch das eigene.
            let row = all_shared(c)?.into_iter().find(|r| r.common).unwrap();
            assert_eq!(row.candidates, [(bob, "bob".to_owned())]);
            assign_manager(c, bob, id, bob)?.unwrap();
            assert_eq!(role(c, bob), Ok(Role::Manage));
            Ok(())
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn never_loses_last_manager() {
        let (_d, db) = setup();
        db.call(|c| {
            let anna = user(c, "anna");
            let bob = user(c, "bob");
            let s = create_shared(c, anna, "Team")?.unwrap();
            change_member(c, s, Change::Add(bob, Role::Write))?.unwrap();
            for ch in [Change::Remove(anna), Change::SetRole(anna, Role::Write)] {
                assert_eq!(change_member(c, s, ch)?, Err(Refusal::LastManager));
                // Zurückgerollt: Anna verwaltet weiter.
                assert_eq!(
                    require(c, anna, s, Role::Manage)?.unwrap().role,
                    Role::Manage
                );
            }
            // Mit zweitem Verwalter geht es.
            change_member(c, s, Change::SetRole(bob, Role::Manage))?.unwrap();
            change_member(c, s, Change::Remove(anna))?.unwrap();
            // Bob (einziger Verwalter) gesperrt, Anna nicht mehr Mitglied: verwaist.
            let cara = user(c, "cara");
            let dora = user(c, "dora");
            change_member(c, s, Change::Add(cara, Role::Read))?.unwrap();
            users::set_disabled(c, bob, true)?;
            let row = all_shared(c)?.into_iter().find(|r| r.id == s).unwrap();
            assert!(row.orphaned && row.managers == [("bob".into(), true)]);
            assert_eq!(row.candidates, vec![(cara, "cara".to_owned())]);
            // Mitglieder dürfen trotzdem gehen und wiederkommen (kein „letzter Verwalter“).
            change_member(c, s, Change::Remove(cara))?.unwrap();
            change_member(c, s, Change::Add(cara, Role::Read))?.unwrap();
            let admin = users::create(c, "chef", "Chef", "$argon2id$dummy-hash-xx", true)?;
            // Admin: nicht sich selbst, keine Nicht-Mitglieder (auch nicht frisch angelegte).
            assert_eq!(
                assign_manager(c, admin, s, admin)?,
                Err(Refusal::SelfAssign)
            );
            assert_eq!(assign_manager(c, admin, s, dora)?, Err(Refusal::NotMember));
            assert_eq!(assign_manager(c, admin, s, anna)?, Err(Refusal::NotMember));
            // Gesperrtes Mitglied kann es nicht bekommen.
            assert_eq!(assign_manager(c, admin, s, bob)?, Err(Refusal::NotMember));
            // Vorhandenes Mitglied befördern geht.
            assign_manager(c, admin, s, cara)?.unwrap();
            assert_eq!(
                require(c, cara, s, Role::Manage)?.unwrap().role,
                Role::Manage
            );
            assert_eq!(assign_manager(c, admin, s, cara)?, Err(Refusal::HasManager));
            // Leerer verwaister Bereich lässt sich löschen, einer mit Mitgliedern nicht.
            assert_eq!(delete_abandoned(c, s)?, Err(Refusal::HasMembers));
            let empty = create_shared(c, dora, "Leer")?.unwrap();
            users::delete(c, dora)?;
            delete_abandoned(c, empty)?.unwrap();
            assert!(all_shared(c)?.iter().all(|r| r.id != empty));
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

    #[test]
    fn names() {
        assert_eq!(normalize_name("  Familie "), Some("Familie".into()));
        assert!(normalize_name("").is_none());
        assert!(normalize_name("a\u{7}b").is_none());
        assert!(normalize_name(&"x".repeat(65)).is_none());
        assert!(normalize_name(&"ä".repeat(64)).is_some());
    }
}
