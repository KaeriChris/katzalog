//! Speicher und Kontingent (ASVS 5.2.4), damit niemand allein alles füllt.
//!
//! Es gibt drei Grenzen: Speicher für jeden privaten Bereich, Speicher für alle
//! geteilten Bereiche zusammen und eine Höchstzahl an Einträgen je Konto, egal wo.
//!
//! Beim Speicher zählt, was im Bereich liegt, nicht wer es angelegt hat: Dateien mit
//! ihrer Größe, jede gespeicherte Fassung einer Notiz, dazu Karten mit
//! Beschreibung, Checkliste und Kommentaren. Gleiche Dateien zählen bei jedem Eintrag
//! voll, obwohl sie nur einmal auf der Platte liegen: Sonst verriete der
//! Verbrauch, ob eine Datei anderswo schon vorhanden ist.
//! Einträge in Bereichen, in denen das Konto nicht mehr schreiben darf, zählen nicht
//! mit: Dort könnte es nichts löschen und käme nie wieder unter die Grenze.

use std::ops::RangeInclusive;

use rusqlite::{Connection, OptionalExtension};

use crate::{
    db::{self, DbError},
    spaces::{self, Denied, Role, WRITABLE_IDS_SQL},
};

const GIB: u64 = 1024 * 1024 * 1024;

/// Grenzen, gleich für alle Konten.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Quota {
    /// Höchstens so viele Byte in jedem privaten Bereich.
    pub bytes: u64,
    /// Höchstens so viele Byte in allen geteilten Bereichen zusammen.
    pub shared: u64,
    /// Höchstens so viele Einträge je Konto (Dateien, Notizen und Karten).
    pub entries: u64,
}

impl Quota {
    /// Standard für `KB_QUOTA_GB`.
    pub const DEFAULT_GB: i64 = 5;
    /// Standard für `KB_QUOTA_SHARED_GB`.
    pub const DEFAULT_SHARED_GB: i64 = 100;
    /// Standard für `KB_QUOTA_ENTRIES`.
    pub const DEFAULT_ENTRIES: i64 = 20_000;
    /// Erlaubte Gigabyte, in der Konfiguration wie in der Verwaltung.
    pub const GB_RANGE: RangeInclusive<i64> = 1..=100_000;
    /// Erlaubte Zahl der Einträge.
    pub const ENTRIES_RANGE: RangeInclusive<i64> = 1..=10_000_000;

    /// Aus Gigabyte (zu 1024³ Byte) und Zahl der Einträge.
    pub fn new(gb: i64, shared_gb: i64, entries: i64) -> Self {
        let bytes = |gb: i64| gb.unsigned_abs().saturating_mul(GIB);
        Self {
            bytes: bytes(gb),
            shared: bytes(shared_gb),
            entries: entries.unsigned_abs(),
        }
    }

    /// Ganze Gigabyte je privatem Bereich.
    pub fn gb(self) -> u64 {
        self.bytes / GIB
    }

    /// Ganze Gigabyte für die geteilten Bereiche.
    pub fn shared_gb(self) -> u64 {
        self.shared / GIB
    }
}

impl Default for Quota {
    fn default() -> Self {
        Self::new(
            Self::DEFAULT_GB,
            Self::DEFAULT_SHARED_GB,
            Self::DEFAULT_ENTRIES,
        )
    }
}

const GB_KEY: &str = "quota_gb";
const SHARED_KEY: &str = "quota_shared_gb";
const ENTRIES_KEY: &str = "quota_entries";

/// In der Verwaltung gesetzte Grenzen. Was fehlt, gibt die Konfiguration vor.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Custom {
    /// Gigabyte je privatem Bereich.
    pub gb: Option<i64>,
    /// Gigabyte für alle geteilten Bereiche.
    pub shared_gb: Option<i64>,
    /// Einträge.
    pub entries: Option<i64>,
}

impl Custom {
    /// Liest die Formularfelder; ein leeres Feld heißt „Vorgabe“.
    pub fn parse(gb: &str, shared_gb: &str, entries: &str) -> Result<Self, &'static str> {
        let field = |s: &str, range| match s.trim() {
            "" => Some(None),
            s => number(s, range).map(Some),
        };
        Ok(Self {
            gb: field(gb, Quota::GB_RANGE)
                .ok_or("Privater Bereich: ganze Zahl zwischen 1 und 100000, oder leer lassen.")?,
            shared_gb: field(shared_gb, Quota::GB_RANGE)
                .ok_or("Geteilte Bereiche: ganze Zahl zwischen 1 und 100000, oder leer lassen.")?,
            entries: field(entries, Quota::ENTRIES_RANGE).ok_or(
                "Einträge je Konto: ganze Zahl zwischen 1 und 10000000, oder leer lassen.",
            )?,
        })
    }

    /// Gespeicherter Stand.
    pub fn load(c: &Connection) -> Result<Self, DbError> {
        let get = |key, range| -> Result<Option<i64>, DbError> {
            let Some(s) = db::meta_get(c, key)? else {
                return Ok(None);
            };
            let n = number(&s, range);
            if n.is_none() {
                tracing::warn!(key, "Gespeicherte Grenze ungültig, es gilt die Vorgabe");
            }
            Ok(n)
        };
        Ok(Self {
            gb: get(GB_KEY, Quota::GB_RANGE)?,
            shared_gb: get(SHARED_KEY, Quota::GB_RANGE)?,
            entries: get(ENTRIES_KEY, Quota::ENTRIES_RANGE)?,
        })
    }

    /// Speichert alle Grenzen zusammen.
    pub fn store(self, c: &mut Connection) -> Result<(), DbError> {
        let tx = c.transaction()?;
        for (key, value) in [
            (GB_KEY, self.gb),
            (SHARED_KEY, self.shared_gb),
            (ENTRIES_KEY, self.entries),
        ] {
            db::meta_set(&tx, key, value.map(|n| n.to_string()).as_deref())?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Was gilt, wenn die Konfiguration `base` vorgibt.
    pub fn over(self, base: Quota) -> Quota {
        let custom = Quota::new(
            self.gb.unwrap_or(0),
            self.shared_gb.unwrap_or(0),
            self.entries.unwrap_or(0),
        );
        Quota {
            bytes: self.gb.map_or(base.bytes, |_| custom.bytes),
            shared: self.shared_gb.map_or(base.shared, |_| custom.shared),
            entries: self.entries.map_or(base.entries, |_| custom.entries),
        }
    }
}

fn number(s: &str, range: RangeInclusive<i64>) -> Option<i64> {
    s.parse().ok().filter(|n| range.contains(n))
}

/// Was belegt ist oder dazukommt.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Usage {
    /// Byte.
    pub bytes: u64,
    /// Einträge.
    pub entries: u64,
}

/// Welche Grenze erreicht ist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Full {
    /// Speicherplatz im privaten Bereich.
    Bytes,
    /// Speicherplatz aller geteilten Bereiche.
    Shared,
    /// Zahl der Einträge.
    Entries,
}

impl Full {
    /// Meldung für die Seite.
    pub fn message(self) -> &'static str {
        match self {
            Self::Bytes => {
                "Dein privater Bereich hat dafür nicht genug Platz. Lösche dort, was du nicht mehr brauchst, oder frage die Verwaltung. Den Stand zeigt die Seite „Konto“."
            }
            Self::Shared => {
                "Die geteilten Bereiche haben dafür nicht genug Platz. Lösche dort, was niemand mehr braucht, oder frage die Verwaltung."
            }
            Self::Entries => {
                "Du hast die Höchstzahl an Einträgen erreicht. Lösche, was du nicht mehr brauchst, oder frage die Verwaltung. Den Stand zeigt die Seite „Konto“."
            }
        }
    }
}

/// Bereiche, die sich eine Grenze teilen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pot {
    /// Der private Bereich eines Kontos.
    Private(i64),
    /// Alle geteilten Bereiche.
    Shared,
}

impl Pot {
    /// Bedingung an `spaces s`; `?1` ist [`Pot::owner`].
    fn condition(self) -> &'static str {
        match self {
            Self::Private(_) => "s.kind = 'private' AND s.owner_id = ?1",
            Self::Shared => "s.kind = 'shared' AND ?1 IS NULL",
        }
    }

    fn owner(self) -> Option<i64> {
        match self {
            Self::Private(user) => Some(user),
            Self::Shared => None,
        }
    }

    /// Abfragen für die Größe von allem, was hier liegt. `CROSS JOIN` legt die
    /// Reihenfolge fest: vom Bereich zu den Einträgen, nie durch alle Texte.
    fn sums(self) -> [String; 5] {
        [
            ("file", "blobs k ON k.id = e.blob_id", "k.size"),
            (
                "note",
                "note_versions k ON k.entry_id = e.id",
                "octet_length(k.body)",
            ),
            (
                "card",
                "cards k INDEXED BY cards_sizes ON k.entry_id = e.id",
                "octet_length(k.body)",
            ),
            (
                "card",
                "card_checks k ON k.card_id = e.id",
                "octet_length(k.text)",
            ),
            (
                "card",
                "card_comments k ON k.card_id = e.id",
                "octet_length(k.body)",
            ),
        ]
        .map(|(kind, join, size)| {
            format!(
                "SELECT coalesce(sum({size}), 0) FROM spaces s \
                 CROSS JOIN entries e ON e.space_id = s.id AND e.kind = '{kind}' \
                 AND e.kind IN ('file', 'note', 'card') \
                 CROSS JOIN {join} WHERE {}",
                self.condition()
            )
        })
    }

    fn bytes(self, c: &Connection) -> Result<u64, DbError> {
        let mut sum = 0_u64;
        for sql in self.sums() {
            let n: i64 = c.query_row(&sql, [self.owner()], |r| r.get(0))?;
            sum = sum.saturating_add(n.unsigned_abs());
        }
        Ok(sum)
    }
}

/// Verbrauch eines Kontos: Speicher im privaten Bereich, Einträge überall.
pub fn usage(c: &Connection, user: i64) -> Result<Usage, DbError> {
    Ok(Usage {
        bytes: Pot::Private(user).bytes(c)?,
        entries: entries(c, user)?,
    })
}

/// Speicher aller geteilten Bereiche zusammen.
pub fn shared_bytes(c: &Connection) -> Result<u64, DbError> {
    Pot::Shared.bytes(c)
}

fn entries(c: &Connection, user: i64) -> Result<u64, DbError> {
    let n: i64 = c.query_row(
        &format!(
            "SELECT count(*) FROM entries e \
             WHERE e.created_by = ?1 AND e.space_id IN ({WRITABLE_IDS_SQL})"
        ),
        [user],
        |r| r.get(0),
    )?;
    Ok(n.unsigned_abs())
}

/// Wo etwas dazukommt. Daraus ergibt sich der Bereich.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum At {
    /// Bereich.
    Space(i64),
    /// Notiz oder Karte.
    Entry(i64),
    /// Liste auf einem Board.
    List(i64),
    /// Buch.
    Book(i64),
}

impl At {
    fn space(self, c: &Connection) -> Result<Option<i64>, DbError> {
        let (sql, id) = match self {
            Self::Space(id) => return Ok(Some(id)),
            Self::Entry(id) => ("SELECT space_id FROM entries WHERE id = ?1", id),
            Self::List(id) => (
                "SELECT b.space_id FROM board_lists l JOIN boards b ON b.id = l.board_id \
                 WHERE l.id = ?1",
                id,
            ),
            Self::Book(id) => ("SELECT space_id FROM books WHERE id = ?1", id),
        };
        Ok(c.query_row(sql, [id], |r| r.get(0)).optional()?)
    }
}

/// Was an einer Stelle noch frei ist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Room {
    /// Byte.
    pub bytes: u64,
    /// Einträge.
    pub entries: u64,
    /// Was gilt, wenn die Byte nicht reichen.
    pub full: Full,
}

impl Room {
    /// Passt `add` hinein?
    pub fn fits(self, add: Usage) -> Result<(), Full> {
        if add.bytes > self.bytes {
            Err(self.full)
        } else if add.entries > self.entries {
            Err(Full::Entries)
        } else {
            Ok(())
        }
    }
}

/// Wie viel `user` an der Stelle noch ablegen kann. `None`, wenn das Konto dort
/// nicht schreiben darf oder es sie nicht gibt: Das lehnt die Änderung selbst ab,
/// und niemand erfährt, wie voll ein fremder Bereich ist.
pub fn room(c: &Connection, user: i64, place: At, quota: Quota) -> Result<Option<Room>, DbError> {
    let Some(space) = place.space(c)? else {
        return Ok(None);
    };
    let found = match place {
        // Auf dem Team-Board kommentiert auch, wer dort nur liest. Es gehört
        // allen, also verrät die Grenze nichts.
        At::Entry(_) | At::List(_) => {
            spaces::require_board(c, user, space, Role::Read)?.and_then(|s| {
                if s.team || s.role >= Role::Write {
                    Ok(s)
                } else {
                    Err(Denied::Forbidden)
                }
            })
        }
        At::Space(_) | At::Book(_) => spaces::require(c, user, space, Role::Write)?,
    };
    let Ok(space) = found else {
        return Ok(None);
    };
    let (pot, max, full) = if space.is_private() {
        (Pot::Private(user), quota.bytes, Full::Bytes)
    } else {
        (Pot::Shared, quota.shared, Full::Shared)
    };
    Ok(Some(Room {
        bytes: max.saturating_sub(pot.bytes(c)?),
        entries: quota.entries.saturating_sub(entries(c, user)?),
        full,
    }))
}

/// Passt an der Stelle noch `add` dazu? Im selben `Db::call` wie das Speichern
/// aufrufen, damit sich nichts dazwischenschiebt.
pub fn check(
    c: &Connection,
    user: i64,
    place: At,
    quota: Quota,
    add: Usage,
) -> Result<Result<(), Full>, DbError> {
    Ok(room(c, user, place, quota)?.map_or(Ok(()), |r| r.fits(add)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{db::Db, keys::MasterKey, notes, spaces, users};

    #[tokio::test]
    async fn space_counts_where_it_lies() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path(), &MasterKey::from_derived(&[2; 32])).unwrap();
        db.call(|c| {
            let anna = users::create(c, "anna", "Anna", "$argon2id$dummy-hash-xx", false)?;
            let bob = users::create(c, "bob", "Bob", "$argon2id$dummy-hash-xx", false)?;
            let team = spaces::create_shared(c, anna, "Team")?.unwrap();
            let own = spaces::tests::private_of(c, anna);
            // Byte, nicht Zeichen; jede Fassung zählt.
            let id = notes::create(c, anna, team, "Plan", "äb")?.unwrap();
            notes::update(c, anna, id, 1, "Plan", "abcd")?.unwrap();
            notes::create(c, anna, own, "Privat", "ab")?.unwrap();
            let used = |c: &Connection, who| usage(c, who).map(|u| (u.bytes, u.entries));
            assert_eq!(used(c, anna)?, (2, 2));
            assert_eq!(used(c, bob)?, (0, 0));
            assert_eq!(shared_bytes(c)?, 7);

            let quota = Quota {
                bytes: 3,
                shared: 8,
                entries: 2,
            };
            let fits = |c: &Connection, who, place, bytes, entries| {
                check(c, who, place, quota, Usage { bytes, entries }).unwrap()
            };
            assert_eq!(fits(c, anna, At::Space(own), 1, 0), Ok(()));
            assert_eq!(fits(c, anna, At::Space(own), 2, 0), Err(Full::Bytes));
            assert_eq!(fits(c, anna, At::Entry(id), 1, 0), Ok(()));
            assert_eq!(fits(c, anna, At::Entry(id), 2, 0), Err(Full::Shared));
            assert_eq!(fits(c, anna, At::Space(team), 1, 1), Err(Full::Entries));
            // Alle geteilten Bereiche teilen sich eine Grenze.
            let common = spaces::list_for(c, bob)?[0].space.clone();
            assert!(common.common);
            assert_eq!(fits(c, bob, At::Space(common.id), 2, 1), Err(Full::Shared));
            // Wie voll ein fremder Bereich ist, erfährt niemand.
            for place in [At::Space(own), At::Entry(id), At::Space(9999)] {
                assert_eq!(room(c, bob, place, quota)?, None);
            }
            Ok(())
        })
        .await
        .unwrap();
    }

    #[test]
    fn form_values() {
        let custom = |gb, shared_gb, entries| Custom {
            gb,
            shared_gb,
            entries,
        };
        assert_eq!(Custom::parse("", "", " "), Ok(Custom::default()));
        assert_eq!(
            Custom::parse(" 50 ", "", ""),
            Ok(custom(Some(50), None, None))
        );
        assert_eq!(
            Custom::parse("100000", "60", "10000000"),
            Ok(custom(Some(100_000), Some(60), Some(10_000_000)))
        );
        for bad in ["0", "-1", "1.5", "viele", "100001", "99999999999999999999"] {
            assert!(Custom::parse(bad, "", "").is_err(), "{bad}");
            assert!(Custom::parse("", bad, "").is_err(), "{bad}");
        }
        for bad in ["0", "-1", "10000001"] {
            assert!(Custom::parse("", "", bad).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn admin_limits_win_and_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let open = || {
            Db::open(dir.path(), &MasterKey::from_derived(&[4; 32]))
                .unwrap()
                .with_quota(Quota::new(5, 20, 100))
        };
        let db = open();
        assert_eq!(db.quota(), Quota::new(5, 20, 100));
        // Gilt sofort, auch für schon verteilte Kopien.
        let copy = db.clone();
        let only_bytes = Custom {
            gb: Some(7),
            shared_gb: Some(30),
            entries: None,
        };
        db.set_custom_quota(only_bytes).await.unwrap();
        assert_eq!(copy.quota(), Quota::new(7, 30, 100));
        drop((db, copy));

        let db = open();
        assert_eq!(db.custom_quota(), only_bytes);
        assert_eq!(db.quota(), Quota::new(7, 30, 100));
        db.set_custom_quota(Custom::default()).await.unwrap();
        assert_eq!(db.quota(), Quota::new(5, 20, 100));
        // Unlesbares hält den Start nicht auf.
        db.call(|c| db::meta_set(c, GB_KEY, Some("viel")))
            .await
            .unwrap();
        drop(db);
        assert_eq!(open().quota(), Quota::new(5, 20, 100));
    }

    /// Läuft bei jedem Speichern, während die Datenbank gesperrt ist: Die Texte
    /// dürfen dafür nicht gelesen werden.
    #[tokio::test]
    async fn text_sizes_come_from_the_index() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path(), &MasterKey::from_derived(&[3; 32])).unwrap();
        for (pot, user) in [(Pot::Private(1), Some(1)), (Pot::Shared, None)] {
            for (sql, index) in pot.sums().into_iter().zip([
                "entries_sizes",
                "note_versions_sizes",
                "cards_sizes",
                "card_checks_sizes",
                "card_comments_sizes",
            ]) {
                let plan = db
                    .call(move |c| {
                        let mut q = c.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
                        let rows = q.query_map([user], |r| r.get::<_, String>(3))?;
                        Ok(rows.collect::<Result<Vec<_>, _>>()?)
                    })
                    .await
                    .unwrap();
                for index in ["entries_sizes", index] {
                    assert!(
                        plan.iter()
                            .any(|l| l.contains(&format!("COVERING INDEX {index}"))),
                        "{plan:?}"
                    );
                }
            }
        }
    }
}
