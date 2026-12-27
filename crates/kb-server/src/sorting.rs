//! „Später sortieren“: Dateien, denen noch Angaben fehlen.
//!
//! **Was fehlt:** die Dokumentart oder der Ort. Datum, Tags, Absender und
//! Beschreibung sind freiwillig; würden sie zählen, stünde fast alles hier.
//! Notizen und Karten haben keine Dokumentart und gehören nie dazu.
//!
//! **Ausnahmen:** Dateien in einem freien Ordner (dort hat sie jemand bewusst
//! abgelegt), Bilder in einer Notiz desselben Bereichs, Mail-Anhänge, solange sie
//! bei ihrer unsortierten Nachricht liegen (sie ziehen mit), und alles mit „passt
//! so“.
//!
//! Zu sehen ist nur, was das Konto auch ändern darf („Schreiben“). Gelesen wird
//! hier keine Datei, deshalb stehen auch Einträge mit „Ohne Auslesen“ dabei.

use std::collections::HashSet;

use rusqlite::{Connection, params};

use crate::{
    conflicts,
    db::DbError,
    entries::{self, Entry, Filter},
    folders::{self, Refusal},
    spaces, tags, token,
};

/// Dateien ohne Dokumentart oder Ort. Der erste Teil steht wortgleich im Index
/// `entries_unsorted` (Migration 0031).
const MISSING_SQL: &str = "e.kind = 'file' AND (e.filed_at IS NULL OR e.doc_type_id IS NULL) \
     AND (e.filed_at IS NULL OR EXISTS (SELECT 1 FROM doc_types)) \
     AND NOT EXISTS (SELECT 1 FROM folders f WHERE f.id = e.folder_id AND f.fixed IS NULL) \
     AND NOT (e.media_type IS NOT NULL AND e.media_type LIKE 'image/%' AND EXISTS \
       (SELECT 1 FROM note_images i JOIN entries n ON n.id = i.note_id \
        WHERE i.entry_id = e.id AND n.space_id = e.space_id)) \
     AND NOT EXISTS (SELECT 1 FROM entries p WHERE p.id = e.parent_id \
       AND p.space_id = e.space_id AND p.folder_id IS e.folder_id \
       AND p.doc_type_id IS NULL AND (p.filed_at IS NULL) = (e.filed_at IS NULL))";

/// Bedingung für die Liste (`e` ist der Eintrag); mit `accepted` für die mit
/// „passt so“ ausgeblendeten.
pub fn condition(accepted: bool) -> String {
    format!(
        "{MISSING_SQL} AND e.sort_accepted = {}",
        i32::from(accepted)
    )
}

/// Weiter zählt das Menü nicht, damit die Zahl auch bei großen Beständen schnell da ist.
pub const MAX_COUNT: u32 = 100;

/// Offene Dateien des Kontos, höchstens [`MAX_COUNT`].
pub fn count(c: &Connection, user: i64) -> Result<u32, DbError> {
    Ok(c.query_row(
        &format!(
            "SELECT count(*) FROM (SELECT 1 FROM entries e WHERE {} AND e.space_id IN ({}) \
             LIMIT {MAX_COUNT})",
            condition(false),
            spaces::WRITABLE_IDS_SQL
        ),
        [user],
        |r| r.get(0),
    )?)
}

/// Gibt es ausgeblendete Dateien?
pub fn any_accepted(c: &Connection, user: i64) -> Result<bool, DbError> {
    Ok(!entries::query(c, user, Filter::Accepted, None, 1)?.is_empty())
}

/// Warten für diesen Eintrag noch Regeln?
pub fn rules_pending(c: &Connection, id: i64) -> Result<bool, DbError> {
    Ok(c.query_row(
        "SELECT rules_done = 0 AND secret = 0 AND auto_paused = 0 FROM entries WHERE id = ?1",
        [id],
        |r| r.get(0),
    )?)
}

/// Was mit den gewählten Dateien geschehen soll.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Angaben nachtragen. Vorhandene Tags bleiben.
    Fill {
        /// Dokumentart; `None` lässt sie, wie sie ist.
        doc_type: Option<i64>,
        /// Neue Tags (geprüft mit [`tags::parse_list`]).
        tags: Vec<String>,
    },
    /// „Passt so“: bleibt ohne Dokumentart. Fehlt der Ort, kommt die Datei in
    /// ihren festen Ordner.
    Accept,
    /// „Passt so“ zurücknehmen.
    Reopen,
}

/// Ergebnis für mehrere Dateien.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Report {
    /// Geändert.
    pub done: usize,
    /// Übersprungen: inzwischen sortiert, gelöscht oder ohne Schreibrecht.
    pub gone: usize,
    /// Übersprungen: hätte zu viele Tags.
    pub full: usize,
}

/// Der Eintrag, wenn er in der Liste steht und `user` ihn ändern darf.
fn listed(c: &Connection, user: i64, id: i64, accepted: bool) -> Result<Option<Entry>, DbError> {
    let Ok(e) = entries::get(c, user, id, spaces::Role::Write)? else {
        return Ok(None);
    };
    let there: bool = c.query_row(
        &format!(
            "SELECT EXISTS (SELECT 1 FROM entries e WHERE e.id = ?1 AND {})",
            condition(accepted)
        ),
        [id],
        |r| r.get(0),
    )?;
    Ok(there.then_some(e))
}

/// Unsortierte Anhänge, die noch bei ihrer Nachricht liegen.
fn followers(c: &Connection, user: i64, e: &Entry) -> Result<Vec<Entry>, DbError> {
    let ids = {
        let mut stmt = c.prepare(
            "SELECT id FROM entries WHERE parent_id = ?1 AND space_id = ?2 \
             AND folder_id IS ?3 AND (filed_at IS NOT NULL) = ?4 AND doc_type_id IS NULL \
             ORDER BY id",
        )?;
        stmt.query_map(params![e.id, e.space_id, e.folder_id, e.filed], |r| {
            r.get::<_, i64>(0)
        })?
        .collect::<Result<Vec<_>, _>>()?
    };
    let mut out = Vec::new();
    for id in ids {
        out.extend(entries::get(c, user, id, spaces::Role::Write)?.ok());
    }
    Ok(out)
}

/// Legt eine Datei mit ihren Anhängen in den festen Ordner zu `doc_type`.
fn file(c: &Connection, user: i64, e: &Entry, doc_type: Option<i64>) -> Result<(), DbError> {
    let parts = if e.doc_type_id.is_none() {
        followers(c, user, e)?
    } else {
        Vec::new()
    };
    entries::put_fixed(c, user, e, doc_type)?;
    for p in &parts {
        entries::put_fixed(c, user, p, doc_type)?;
    }
    Ok(())
}

/// Wendet `action` auf alle `ids` an, in einer Transaktion. Was nicht mehr in der
/// Liste steht, wird übersprungen: So überschreibt niemand, was jemand anders
/// inzwischen eingetragen hat.
pub fn apply(
    c: &mut Connection,
    user: i64,
    ids: &[i64],
    action: &Action,
) -> Result<Result<Report, Refusal>, DbError> {
    let tx = c.transaction()?;
    if let Action::Fill { doc_type, .. } = action
        && let Err(r) = folders::check_doc_type(&tx, *doc_type)?
    {
        return Ok(Err(r));
    }
    let mut report = Report::default();
    let mut seen = HashSet::new();
    for &id in ids.iter().filter(|id| seen.insert(**id)) {
        let Some(e) = listed(&tx, user, id, *action == Action::Reopen)? else {
            report.gone += 1;
            continue;
        };
        match action {
            Action::Fill {
                doc_type,
                tags: new,
            } => {
                if !new.is_empty() && !tags::fits(&tx, id, new)? {
                    report.full += 1;
                    continue;
                }
                tags::add_all(&tx, id, new)?;
                if doc_type.is_some() {
                    file(&tx, user, &e, *doc_type)?;
                } else {
                    tx.execute(
                        "UPDATE entries SET updated_at = ?2 WHERE id = ?1",
                        params![id, token::now()],
                    )?;
                }
            }
            Action::Accept => {
                // Widersprechen sich Regeln, heißt „passt so“: keine davon.
                conflicts::dismiss(&tx, id)?;
                if !e.filed {
                    file(&tx, user, &e, e.doc_type_id)?;
                }
                tx.execute(
                    "UPDATE entries SET sort_accepted = 1 WHERE id = ?1 AND doc_type_id IS NULL",
                    [id],
                )?;
            }
            Action::Reopen => {
                tx.execute("UPDATE entries SET sort_accepted = 0 WHERE id = ?1", [id])?;
            }
        }
        report.done += 1;
    }
    tx.commit()?;
    Ok(Ok(report))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        db::Db,
        entries::{Details, NewFile, store_file},
        keys::MasterKey,
        notes,
        spaces::Role,
        users,
    };

    struct World {
        _dir: tempfile::TempDir,
        db: Db,
        anna: i64,
        /// Darf im Bereich nur lesen.
        rita: i64,
        space: i64,
        private: i64,
        invoice: i64,
    }

    async fn world() -> World {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path(), &MasterKey::from_derived(&[9; 32])).unwrap();
        let (anna, rita, space, private, invoice) = db
            .call(|c| {
                let anna = users::create(c, "anna", "Anna", "$argon2id$dummy-hash-xx", false)?;
                let rita = users::create(c, "rita", "Rita", "$argon2id$dummy-hash-xx", false)?;
                let space = spaces::create_shared(c, anna, "Haus")?.unwrap();
                spaces::change_member(c, space, spaces::Change::Add(rita, Role::Read))?.unwrap();
                let one = |sql: &str| c.query_row(sql, [], |r| r.get::<_, i64>(0));
                let private = one(
                    "SELECT s.id FROM spaces s JOIN users u ON u.id = s.owner_id \
                     WHERE s.kind = 'private' AND u.username = 'anna'",
                )?;
                let invoice = one("SELECT id FROM doc_types WHERE name = 'Rechnung'")?;
                Ok((anna, rita, space, private, invoice))
            })
            .await
            .unwrap();
        World {
            _dir: dir,
            db,
            anna,
            rita,
            space,
            private,
            invoice,
        }
    }

    impl World {
        async fn store(&self, name: &str, place: Option<Details>, parent: Option<i64>) -> i64 {
            let f = NewFile {
                space_id: self.space,
                title: name.into(),
                file_name: Some(name.into()),
                media_type: name.ends_with(".png").then(|| "image/png".into()),
                place,
                parent,
            };
            store_file(&self.db, self.anna, f, name.as_bytes(), 1000)
                .await
                .unwrap()
                .unwrap()
                .id
        }

        /// Automatisch abgelegt, ohne Dokumentart.
        async fn plain(&self, name: &str) -> i64 {
            self.store(name, Some(Details::default()), None).await
        }

        async fn list(&self, filter: Filter) -> Vec<i64> {
            let user = self.anna;
            let rows = self
                .db
                .call(move |c| entries::query(c, user, filter, None, 100))
                .await
                .unwrap();
            let ids: Vec<i64> = rows.iter().map(|l| l.entry.id).collect();
            if filter == Filter::Unsorted {
                let n = self.db.call(move |c| count(c, user)).await.unwrap();
                assert_eq!(usize::try_from(n).unwrap(), ids.len(), "Zahl im Menü");
            }
            ids
        }

        async fn open(&self) -> Vec<i64> {
            self.list(Filter::Unsorted).await
        }

        async fn act(&self, user: i64, ids: &[i64], action: Action) -> Result<Report, Refusal> {
            let ids = ids.to_vec();
            self.db
                .call(move |c| apply(c, user, &ids, &action))
                .await
                .unwrap()
        }

        async fn get(&self, id: i64) -> Entry {
            let user = self.anna;
            self.db
                .call(move |c| Ok(entries::get(c, user, id, Role::Read)?.unwrap()))
                .await
                .unwrap()
        }

        fn typed(&self) -> Action {
            Action::Fill {
                doc_type: Some(self.invoice),
                tags: vec!["Strom".into()],
            }
        }
    }

    #[tokio::test]
    async fn only_missing_type_or_place_counts() {
        let w = world().await;
        let plain = w.plain("a.txt").await;
        let unfiled = w.store("b.txt", None, None).await;
        let secret = Details {
            secret: true,
            ..Details::default()
        };
        let secret = w.store("c.txt", Some(secret), None).await;
        // Dokumentart da, sonst nichts: gilt als sortiert.
        let done = Details {
            doc_type: Some(w.invoice),
            ..Details::default()
        };
        w.store("d.txt", Some(done), None).await;
        assert_eq!(w.open().await, [secret, unfiled, plain]);

        // Freier Ordner: bewusst dort abgelegt.
        let (anna, space) = (w.anna, w.space);
        let folder =
            w.db.call(move |c| {
                let year = folders::year_of(None, token::now());
                let leaf = folders::fixed_leaf(c, space, None, year, anna)?;
                Ok(folders::create_free(c, anna, space, leaf, "Urlaub")?
                    .unwrap()
                    .unwrap())
            })
            .await
            .unwrap();
        w.db.call(move |c| entries::move_to_folder(c, anna, plain, Some(folder)))
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(w.open().await, [secret, unfiled]);

        // Wer nicht schreiben darf, sieht und ändert nichts.
        let rita = w.rita;
        assert_eq!(w.db.call(move |c| count(c, rita)).await.unwrap(), 0);
        let r = w.act(w.rita, &[unfiled], w.typed()).await.unwrap();
        assert_eq!((r.done, r.gone), (0, 1));

        // Ohne eine einzige Dokumentart fehlt sie auch niemandem.
        w.db.call(|c| Ok(c.execute("UPDATE entries SET doc_type_id = NULL", [])?))
            .await
            .unwrap();
        w.db.call(|c| {
            c.execute("DELETE FROM folders WHERE fixed_ref IS NOT NULL AND id NOT IN (SELECT parent_id FROM folders WHERE parent_id IS NOT NULL)", [])?;
            c.execute("DELETE FROM folders WHERE fixed = 'type' AND fixed_ref IS NOT NULL", [])?;
            Ok(c.execute("DELETE FROM doc_types", [])?)
        })
        .await
        .unwrap();
        assert_eq!(w.open().await, [unfiled]);
    }

    #[tokio::test]
    async fn pictures_of_a_note_in_the_same_space_do_not_count() {
        let w = world().await;
        let (seen, foreign, text) = (
            w.plain("a.png").await,
            w.plain("b.png").await,
            w.plain("c.txt").await,
        );
        let (anna, space, private) = (w.anna, w.space, w.private);
        w.db.call(move |c| {
            let shared = format!("![x](/eintrag/{seen}) ![x](/eintrag/{text})");
            notes::create(c, anna, space, "Notiz", &shared)?.unwrap();
            // Eine private Notiz nimmt anderen nichts aus der Liste.
            let own = format!("![x](/eintrag/{foreign})");
            notes::create(c, anna, private, "Privat", &own)?.unwrap();
            Ok(())
        })
        .await
        .unwrap();
        assert_eq!(w.open().await, [text, foreign]);
    }

    #[tokio::test]
    async fn filling_in_files_with_attachments() {
        let w = world().await;
        let (mail, other) = (w.plain("mail.msg").await, w.plain("b.txt").await);
        let part = w.store("anhang.txt", None, Some(mail)).await;
        assert_eq!(w.open().await, [other, mail], "Anhang zählt mit der Mail");

        // Nur Tags: bleibt in der Liste.
        let tags_only = Action::Fill {
            doc_type: None,
            tags: vec!["Strom".into()],
        };
        assert_eq!(w.act(w.anna, &[mail], tags_only).await.unwrap().done, 1);
        assert_eq!(w.open().await.len(), 2);

        let unknown = Action::Fill {
            doc_type: Some(9999),
            tags: Vec::new(),
        };
        assert_eq!(
            w.act(w.anna, &[mail], unknown).await,
            Err(Refusal::UnknownType)
        );
        // Doppelt angehakt zählt einmal; Unbekanntes wird übersprungen.
        let r = w.act(w.anna, &[mail, mail, 9999], w.typed()).await.unwrap();
        assert_eq!((r.done, r.gone), (1, 1));
        let (m, p) = (w.get(mail).await, w.get(part).await);
        assert_eq!(m.doc_type_id, Some(w.invoice));
        assert_eq!((p.doc_type_id, p.folder_id), (m.doc_type_id, m.folder_id));
        assert_eq!(w.open().await, [other]);
        // Schon sortiert: niemand überschreibt es aus einer alten Seite.
        let r = w.act(w.anna, &[mail], Action::Accept).await.unwrap();
        assert_eq!((r.done, r.gone), (0, 1));
    }

    #[tokio::test]
    async fn too_many_tags_skip_the_file() {
        let w = world().await;
        let (a, b) = (w.plain("a.txt").await, w.plain("b.txt").await);
        w.db.call(move |c| {
            let many: Vec<String> = (0..tags::MAX_PER_ENTRY).map(|i| format!("t{i}")).collect();
            tags::add_all(c, a, &many)
        })
        .await
        .unwrap();
        let r = w.act(w.anna, &[a, b], w.typed()).await.unwrap();
        assert_eq!((r.done, r.full), (1, 1));
        assert_eq!(w.open().await, [a], "bleibt ganz unverändert");
    }

    #[tokio::test]
    async fn accepting_hides_and_places() {
        let w = world().await;
        let a = w.store("a.txt", None, None).await;
        let part = w.store("anhang.txt", None, Some(a)).await;
        assert_eq!(w.open().await, [a]);
        w.act(w.anna, &[a], Action::Accept).await.unwrap();
        assert!(w.open().await.is_empty());
        assert_eq!(w.list(Filter::Accepted).await, [a]);
        let (e, p) = (w.get(a).await, w.get(part).await);
        assert!(e.filed && p.filed && e.doc_type_id.is_none());
        assert_eq!(e.folder_id, p.folder_id);

        // Regeln lassen die Entscheidung stehen.
        let invoice = w.invoice;
        let moved =
            w.db.call(move |c| crate::rules::file_as(c, a, invoice))
                .await;
        assert!(!moved.unwrap());

        w.act(w.anna, &[a], Action::Reopen).await.unwrap();
        assert_eq!(w.open().await, [a]);
        assert!(w.list(Filter::Accepted).await.is_empty());
    }

    #[tokio::test]
    async fn accepting_ends_with_a_new_type_or_space() {
        let w = world().await;
        let (anna, private, invoice) = (w.anna, w.private, w.invoice);
        let (a, b) = (w.plain("a.txt").await, w.plain("b.txt").await);
        w.act(anna, &[a, b], Action::Accept).await.unwrap();
        let set = |doc_type| Details {
            doc_type,
            ..Details::default()
        };
        w.db.call(move |c| {
            entries::classify(c, anna, a, &set(Some(invoice)))?
                .unwrap()
                .unwrap();
            entries::classify(c, anna, a, &set(None))?.unwrap().unwrap();
            entries::move_to(c, anna, b, private, crate::quota::Quota::default())?.unwrap();
            Ok(())
        })
        .await
        .unwrap();
        assert_eq!(w.open().await, [b, a]);

        // Fehlte nur der Ort, bleibt nichts vermerkt.
        let c = w.store("c.txt", None, None).await;
        w.db.call(move |x| {
            Ok(x.execute(
                "UPDATE entries SET doc_type_id = ?2 WHERE id = ?1",
                [c, invoice],
            )?)
        })
        .await
        .unwrap();
        assert_eq!(w.open().await, [c, b, a]);
        w.act(anna, &[c], Action::Accept).await.unwrap();
        w.db.call(move |x| entries::classify(x, anna, c, &set(None)))
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(w.open().await, [c, b, a]);
    }

    #[tokio::test]
    async fn the_menu_uses_the_index() {
        let w = world().await;
        let user = w.anna;
        let plan: String =
            w.db.call(move |c| {
                let mut stmt = c.prepare(&format!(
                    "EXPLAIN QUERY PLAN SELECT 1 FROM entries e WHERE {} AND e.space_id IN ({})",
                    condition(false),
                    spaces::WRITABLE_IDS_SQL
                ))?;
                let rows = stmt.query_map([user], |r| r.get::<_, String>(3))?;
                Ok(rows.collect::<Result<Vec<_>, _>>()?.join("\n"))
            })
            .await
            .unwrap();
        assert!(plan.contains("entries_unsorted"), "{plan}");
    }
}
