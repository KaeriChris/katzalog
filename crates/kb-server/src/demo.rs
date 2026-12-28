//! Demo-Modus: füllt eine leere Datenbank mit Beispieldaten.
//!
//! Nur mit dem Cargo-Feature `demo` gebaut; das normale Image enthält diesen
//! Code nicht. Die Konten haben bekannte Passwörter, deshalb nie mit echten
//! Daten benutzen.

use std::{io::Write as _, os::unix::fs::OpenOptionsExt as _, path::Path};

use zeroize::Zeroizing;

use crate::{
    boards, books, cards, comments,
    db::{self, Db, DbError},
    entries::{self, Details, NewFile},
    fields, folders, groups, links, loans, password, reminders,
    schedule::{self, Repeat, Rule},
    spaces, teamboard, token, users,
};

/// Demo-Konten: Benutzername, Anzeigename, Passwort, Admin.
pub const ACCOUNTS: [(&str, &str, &str, bool); 2] = [
    ("anna", "Anna", "demo-anna-2026", true),
    ("ben", "Ben", "demo-ben-2026", false),
];

/// Legt die Schlüsseldatei an, falls sie fehlt (nur im Demo-Modus).
pub fn ensure_key(path: &Path) -> std::io::Result<()> {
    if path.exists() {
        return Ok(());
    }
    let mut raw = Zeroizing::new([0u8; 32]);
    getrandom::fill(raw.as_mut_slice()).map_err(std::io::Error::other)?;
    let hex: Zeroizing<String> = Zeroizing::new(raw.iter().map(|b| format!("{b:02x}")).collect());
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(hex.as_bytes())?;
    f.sync_all()
}

struct Sample {
    space: &'static str,
    title: &'static str,
    file: &'static str,
    media: Option<&'static str>,
    data: &'static [u8],
    doc_type: Option<&'static str>,
    date: Option<&'static str>,
    free_folder: Option<&'static str>,
    secret: bool,
    sender: Option<&'static str>,
    note: Option<&'static str>,
    /// Eigene Felder der Dokumentart: Name und Eingabe.
    fields: &'static [(&'static str, &'static str)],
    /// Ohne Einordnung (erscheint unter „Später sortieren“).
    unfiled: bool,
}

const fn sample(
    space: &'static str,
    title: &'static str,
    file: &'static str,
    data: &'static [u8],
) -> Sample {
    Sample {
        space,
        title,
        file,
        media: None,
        data,
        doc_type: None,
        date: None,
        free_folder: None,
        secret: false,
        sender: None,
        note: None,
        fields: &[],
        unfiled: false,
    }
}

const SAMPLES: [Sample; 7] = [
    Sample {
        doc_type: Some("Rechnung"),
        date: Some("2025-02-03"),
        free_folder: Some("Strom"),
        sender: Some("Stadtwerke Beispielstadt"),
        fields: &[
            ("Betrag", "84,00"),
            ("Firma", "Stadtwerke Beispielstadt"),
            ("Rechnungsnummer", "4711"),
        ],
        media: Some("application/pdf"),
        ..sample(
            "Familie",
            "Stromrechnung Februar",
            "rechnung-strom.pdf",
            include_bytes!("../demo/rechnung-strom.pdf"),
        )
    },
    Sample {
        doc_type: Some("Vertrag"),
        date: Some("2024-03-15"),
        note: Some("Original liegt im Ordner im Flur."),
        media: Some("application/pdf"),
        ..sample(
            "Familie",
            "Mietvertrag",
            "mietvertrag.pdf",
            include_bytes!("../demo/mietvertrag.pdf"),
        )
    },
    Sample {
        doc_type: Some("Sonstiges"),
        secret: true,
        sender: Some("Bank (Demo)"),
        note: Some("Ohne Auslesen: Inhalt wird nicht gelesen, nur diese Angaben."),
        ..sample(
            "Familie",
            "Kontoauszug",
            "kontoauszug.txt",
            include_bytes!("../demo/kontoauszug.txt"),
        )
    },
    sample(
        "Garten",
        "Pflanzplan",
        "pflanzplan.json",
        include_bytes!("../demo/pflanzplan.json"),
    ),
    Sample {
        media: Some("image/png"),
        ..sample(
            "Garten",
            "Beet im Sommer",
            "garten.png",
            include_bytes!("../demo/garten.png"),
        )
    },
    Sample {
        unfiled: true,
        ..sample(
            "privat:anna",
            "Einkaufsliste",
            "einkaufsliste.txt",
            include_bytes!("../demo/einkaufsliste.txt"),
        )
    },
    Sample {
        media: Some("image/png"),
        ..sample(
            "privat:ben",
            "Katze auf dem Aktenstapel",
            "katze.png",
            include_bytes!("../demo/katze.png"),
        )
    },
];

/// Fehler beim Befüllen.
#[derive(Debug)]
pub struct SeedError(String);

impl std::fmt::Display for SeedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Demo-Daten: {}", self.0)
    }
}

impl std::error::Error for SeedError {}

impl From<DbError> for SeedError {
    fn from(e: DbError) -> Self {
        Self(e.to_string())
    }
}

struct World {
    anna: i64,
    ben: i64,
    family: i64,
    garden: i64,
    anna_private: i64,
    ben_private: i64,
}

impl World {
    fn space(&self, name: &str) -> i64 {
        match name {
            "Familie" => self.family,
            "Garten" => self.garden,
            "privat:ben" => self.ben_private,
            _ => self.anna_private,
        }
    }

    fn owner(&self, name: &str) -> i64 {
        if name == "privat:ben" {
            self.ben
        } else {
            self.anna
        }
    }
}

/// Beispiel-Karte: Liste, Titel, Tag, Beschreibung, Punkte.
type SampleCard = (
    usize,
    &'static str,
    &'static str,
    &'static str,
    &'static [(&'static str, bool)],
);

/// Karten auf dem Board im „Garten“.
const CARDS: [SampleCard; 5] = [
    (
        0,
        "Regentonne aufstellen",
        "Wasser",
        "Am besten **vor** dem ersten Frost.\n\n- Platz am Schuppen prüfen\n- Fallrohr anschließen",
        &[],
    ),
    (0, "Werkzeug ausleihen", "Einkauf", "", &[]),
    (
        1,
        "Hochbeet bauen",
        "Beet",
        "Maße: 2 m × 1 m.",
        &[
            ("Holz kaufen", true),
            ("Rahmen bauen", true),
            ("Erde einfüllen", false),
        ],
    ),
    (1, "Tomaten vorziehen", "Beet", "", &[]),
    (2, "Zaun streichen", "Zaun", "", &[]),
];

/// Dateien eines Bereichs.
fn files_in(c: &rusqlite::Connection, space: i64) -> Result<Vec<i64>, DbError> {
    let mut stmt = c.prepare("SELECT id FROM entries WHERE space_id = ?1 AND kind = 'file'")?;
    let rows = stmt.query_map([space], |r| r.get(0))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Legt das Beispiel-Board an.
fn seed_board(c: &mut rusqlite::Connection, w: &World) -> Result<Result<(), SeedError>, DbError> {
    let failed = |_| SeedError("Board nicht angelegt".into());
    let user = w.anna;
    let board = match boards::create(c, user, w.garden, "Gartenjahr", &boards::DEFAULT_LISTS)? {
        Ok(b) => b,
        Err(r) => return Ok(Err(failed(r))),
    };
    let lists = boards::lists(c, board)?;
    for (n, (list, title, tag, body, checks)) in CARDS.into_iter().enumerate() {
        let Some(list) = lists.get(list) else {
            continue;
        };
        let id = match cards::create(c, user, list.id, title)? {
            Ok((_, id)) => id,
            Err(r) => return Ok(Err(failed(r))),
        };
        crate::tags::add_all(c, id, &[tag.to_owned()])?;
        let mut steps = vec![cards::update(c, user, id, 1, title, body)?.map(|_| ())];
        for (text, _) in checks {
            steps.push(cards::add_check(c, user, id, text)?);
        }
        for (check, (_, done)) in cards::checks(c, id)?.iter().zip(checks) {
            let what = cards::CheckChange::Done(*done);
            steps.push(cards::change_check(c, user, id, check.id, what)?);
        }
        if n % 2 == 0 {
            steps.push(cards::assign(c, user, id, w.ben, true)?);
        }
        if n == 2 {
            // Plan und Bild aus demselben Bereich.
            for file in files_in(c, w.garden)? {
                steps.push(links::set(c, user, id, file, true)?);
            }
            steps.push(cards::assign(c, user, id, user, true)?);
            steps.push(cards::set_due(c, user, id, "2030-04-15")?);
            steps.push(comments::add(
                c,
                user,
                id,
                "Holz liegt schon in der Garage.",
            )?);
            steps.push(comments::add(c, w.ben, id, "Super, dann **Samstag**?")?);
        }
        if n == 0 {
            // Ben und Anna haben hier noch nicht geantwortet, sonst hat Ben angenommen.
            steps.push(cards::assign(c, w.ben, id, user, true)?);
        } else if n % 2 == 0 {
            steps.push(cards::answer(c, w.ben, id, true)?);
        }
        if n == 3 {
            steps.push(remind(c, user, id)?);
        }
        steps.push(cards::set_done(c, user, id, n == 4)?);
        if let Some(r) = steps.into_iter().find_map(Result::err) {
            return Ok(Err(failed(r)));
        }
    }
    Ok(Ok(()))
}

/// Füllt das Team-Board: Anna plant, Ben sieht zu und ist einmal gefragt.
fn seed_team_board(
    c: &mut rusqlite::Connection,
    w: &World,
) -> Result<Result<(), SeedError>, DbError> {
    let failed = |_| SeedError("Team-Board nicht gefüllt".into());
    let Ok(group) = groups::create(c, "Planung")? else {
        return Ok(Err(failed(())));
    };
    groups::add(c, group, w.anna)?;
    teamboard::set_group(c, Some(group))?;
    let board = match teamboard::get(c, w.anna, spaces::Role::Write)? {
        Ok(b) => b.id,
        Err(_) => return Ok(Err(failed(()))),
    };
    let lists = boards::lists(c, board)?;
    let [short, long, lending] = lists.as_slice() else {
        return Ok(Err(failed(())));
    };
    let mut steps = Vec::new();
    for (list, title, ask) in [
        (short, "Sommerfest vorbereiten", true),
        (short, "Pinnwand aufräumen", false),
        (long, "Größere Räume suchen", false),
    ] {
        match cards::create(c, w.anna, list.id, title)? {
            Ok((_, id)) if ask => {
                steps.push(cards::add_check(c, w.anna, id, "Getränke bestellen")?);
                steps.push(cards::assign(c, w.anna, id, w.ben, true)?);
            }
            Ok(_) => {}
            Err(r) => steps.push(Err(r)),
        }
    }
    let zone = schedule::zone(c)?;
    for (kind, number, borrower, days_ago) in [
        ("Beamer", "B-07", "Clara", 20),
        ("Laptop", "0815", "Dario", 1),
    ] {
        let lent = schedule::now(token::now() - days_ago * 24 * 3600, &zone);
        let (date, time) = lent.unwrap_or_default();
        let raw = loans::Raw {
            kind: kind.into(),
            number: number.into(),
            borrower: borrower.into(),
            date,
            time,
            amount: "1".into(),
            unit: loans::Unit::Weeks.as_str().into(),
        };
        steps.push(loans::lend(c, w.anna, lending.id, &raw)?.map(|_| ()));
    }
    Ok(match steps.into_iter().find_map(Result::err) {
        Some(_) => Err(failed(())),
        None => Ok(()),
    })
}

/// Eine tägliche Erinnerung, die gleich fällig ist.
fn remind(c: &mut rusqlite::Connection, user: i64, card: i64) -> boards::Outcome<()> {
    let yesterday = token::now() - 24 * 3600;
    let day = schedule::today(yesterday, &schedule::zone(c)?);
    let (Some(start), Some(time)) = (day, schedule::parse_time("08:00")) else {
        return Ok(Ok(()));
    };
    let rule = Rule {
        start,
        time,
        repeat: Repeat::Daily,
        every: 1,
        weekdays: 0,
        until: None,
    };
    Ok(reminders::create(c, user, card, false, &rule, yesterday - 24 * 3600)?.map(|_| ()))
}

/// Kapitel des Buchs im „Garten“: Titel und Text.
const CHAPTERS: [(&str, &str); 3] = [
    (
        "Boden vorbereiten",
        "Im März lockern, Steine heraussammeln und **Kompost** einarbeiten.\n\n- Grabegabel\n- drei Eimer Kompost je Beet",
    ),
    (
        "Aussäen",
        "| Was | Ab wann |\n| --- | --- |\n| Möhren | März |\n| Bohnen | Mai |",
    ),
    (
        "Gießen und ernten",
        "Morgens gießen, lieber selten und viel. Bohnen alle zwei Tage pflücken.",
    ),
];

/// Legt das Beispiel-Buch an.
fn seed_book(c: &mut rusqlite::Connection, w: &World) -> Result<Result<(), SeedError>, DbError> {
    let failed = |_| SeedError("Buch nicht angelegt".into());
    let book = match books::create(c, w.anna, w.garden, "Gartenhandbuch")? {
        Ok(b) => b,
        Err(r) => return Ok(Err(failed(r))),
    };
    for (title, body) in CHAPTERS {
        if let Err(r) = books::create_chapter(c, w.anna, book, title, body)? {
            return Ok(Err(failed(r)));
        }
    }
    Ok(Ok(()))
}

/// Merker in `meta`: Befüllen begonnen bzw. abgeschlossen.
const STARTED: &str = "demo_started";
const DONE: &str = "demo_seeded";

/// Füllt eine Datenbank ohne Konten mit Beispieldaten. `true`, wenn die DB
/// (jetzt oder schon vorher) vollständige Demo-Daten hat; `false` bei einer DB
/// mit eigenen Konten (dann bleibt alles, wie es ist). Ein abgebrochenes
/// Befüllen ist ein Fehler: dann die Demo-Daten löschen und neu starten.
pub async fn seed(db: &Db) -> Result<bool, SeedError> {
    let (count, started, done) = db
        .call(|c| {
            Ok((
                users::count(c)?,
                db::meta_get(c, STARTED)?.is_some(),
                db::meta_get(c, DONE)?.is_some(),
            ))
        })
        .await?;
    match (count, started, done) {
        (_, _, true) => return Ok(true),
        (_, true, false) => {
            return Err(SeedError(
                "Befüllen war unvollständig; Demo-Daten löschen (docker compose -f \
                 compose.demo.yaml down -v) und neu starten"
                    .into(),
            ));
        }
        (0, false, false) => {}
        _ => return Ok(false),
    }
    let hash = |pw: &str| {
        let pw = Zeroizing::new(pw.to_owned());
        async move {
            password::hash(pw)
                .await
                .map_err(|_| SeedError("Passwort-Hash".into()))
        }
    };
    let [(_, _, pa, _), (_, _, pb, _)] = ACCOUNTS;
    let (ha, hb) = (hash(pa).await?, hash(pb).await?);
    let w = db
        .call(move |c| {
            let [(au, ad, _, aa), (bu, bd, _, ba)] = ACCOUNTS;
            let anna = users::create(c, au, ad, &ha, aa)?;
            let ben = users::create(c, bu, bd, &hb, ba)?;
            db::meta_set(c, STARTED, Some("1"))?;
            db::meta_set(c, "subtitle", Some("Demo"))?;
            db::meta_set(c, "setup_completed_at", Some(&token::now().to_string()))?;
            let private = |u: i64| {
                c.query_row(
                    "SELECT id FROM spaces WHERE kind = 'private' AND owner_id = ?1",
                    [u],
                    |r| r.get::<_, i64>(0),
                )
            };
            let (anna_private, ben_private) = (private(anna)?, private(ben)?);
            let (Some(family), Some(garden)) = (
                spaces::create_shared(c, anna, "Familie")?,
                spaces::create_shared(c, anna, "Garten")?,
            ) else {
                return Ok(Err(SeedError("Bereiche nicht angelegt".into())));
            };
            // Ben: in „Familie“ nur lesen, im „Garten“ mitschreiben.
            for (space, role) in [(family, spaces::Role::Read), (garden, spaces::Role::Write)] {
                if spaces::change_member(c, space, spaces::Change::Add(ben, role))?.is_err() {
                    return Ok(Err(SeedError("Mitglied nicht hinzugefügt".into())));
                }
            }
            if let Ok(group) = groups::create(c, "Gartenteam")? {
                groups::add(c, group, anna)?;
                groups::add(c, group, ben)?;
            }
            Ok(Ok(World {
                anna,
                ben,
                family,
                garden,
                anna_private,
                ben_private,
            }))
        })
        .await??;
    for s in &SAMPLES {
        let space = w.space(s.space);
        let user = w.owner(s.space);
        let (doc_type, folder, fields) = {
            let (t, date, free, own) = (s.doc_type, s.date, s.free_folder, s.fields);
            db.call(move |c| {
                let doc_type = match t {
                    Some(name) => Some(c.query_row(
                        "SELECT id FROM doc_types WHERE name = ?1",
                        [name],
                        |r| r.get::<_, i64>(0),
                    )?),
                    None => None,
                };
                let folder = match free {
                    Some(name) => {
                        let year = folders::year_of(date, token::now());
                        let leaf = folders::fixed_leaf(c, space, doc_type, year, user)?;
                        match folders::create_free(c, user, space, leaf, name)? {
                            Ok(Ok(id)) => Some(id),
                            _ => return Ok(Err(SeedError(format!("Ordner {name}")))),
                        }
                    }
                    None => None,
                };
                let mut raw = Vec::new();
                for (name, value) in own {
                    let id = c.query_row(
                        "SELECT id FROM type_fields WHERE doc_type_id = ?1 AND name = ?2",
                        rusqlite::params![doc_type, name],
                        |r| r.get(0),
                    )?;
                    raw.push((id, (*value).to_owned()));
                }
                let Ok(fields) = fields::check(c, None, &raw)? else {
                    return Ok(Err(SeedError("eigene Felder".into())));
                };
                Ok(Ok((doc_type, folder, fields)))
            })
            .await??
        };
        let place = (!s.unfiled).then(|| Details {
            doc_type,
            doc_date: s.date.map(str::to_owned),
            folder,
            folder_year: None,
            secret: s.secret,
            sender: s.sender.map(str::to_owned),
            note: s.note.map(str::to_owned),
            // Demo: Inhaltssuche an, damit der Textauszug zu sehen ist.
            content_search: !s.secret,
            tags: Vec::new(),
            fields,
        });
        let f = NewFile {
            space_id: space,
            title: s.title.to_owned(),
            file_name: Some(s.file.to_owned()),
            media_type: s.media.map(str::to_owned),
            place,
            parent: None,
        };
        let added = entries::store_file(db, user, f, s.data, crate::ablage::MAX_FILE)
            .await
            .map_err(|e| SeedError(e.to_string()))?
            .map_err(|_| SeedError(format!("{} nicht abgelegt", s.title)))?;
        if added.unfiled != s.unfiled && !s.unfiled {
            return Err(SeedError(format!("{} nicht eingeordnet", s.title)));
        }
    }
    db.call(move |c| {
        Ok(match seed_board(c, &w)? {
            Ok(()) => match seed_book(c, &w)? {
                Ok(()) => seed_team_board(c, &w)?,
                Err(e) => Err(e),
            },
            Err(e) => Err(e),
        })
    })
    .await??;
    db.call(|c| db::meta_set(c, DONE, Some("1"))).await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        entries::{Filter, query},
        keys::MasterKey,
    };

    #[tokio::test]
    async fn seeds_once() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path(), &MasterKey::from_derived(&[3; 32])).unwrap();
        assert!(seed(&db).await.unwrap());
        // Zweiter Start: nichts doppelt, aber weiter eine Demo.
        assert!(seed(&db).await.unwrap());
        let (anna, ben) = db
            .call(|c| {
                let id = |n: &str| {
                    c.query_row("SELECT id FROM users WHERE username = ?1", [n], |r| {
                        r.get::<_, i64>(0)
                    })
                };
                Ok((id("anna")?, id("ben")?))
            })
            .await
            .unwrap();
        // Einkaufsliste ohne Ort, die beiden Dateien im Garten ohne Dokumentart.
        let unsorted = db
            .call(move |c| query(c, anna, Filter::Unsorted, None, 50))
            .await
            .unwrap();
        let mut titles: Vec<_> = unsorted.iter().map(|e| &*e.entry.title).collect();
        titles.sort_unstable();
        assert_eq!(titles, ["Beet im Sommer", "Einkaufsliste", "Pflanzplan"]);
        // Ben sieht seine Katze, Familie und Garten, aber nicht Annas Privates.
        let images = db
            .call(move |c| query(c, ben, Filter::Images, None, 50))
            .await
            .unwrap();
        assert_eq!(images.len(), 2);
        let secret: i64 = db
            .call(|c| {
                Ok(
                    c.query_row("SELECT count(*) FROM entries WHERE secret = 1", [], |r| {
                        r.get(0)
                    })?,
                )
            })
            .await
            .unwrap();
        assert_eq!(secret, 1);
        let filed_free: i64 = db
            .call(|c| {
                Ok(c.query_row(
                    "SELECT count(*) FROM entries e JOIN folders f ON f.id = e.folder_id \
                     WHERE f.name = 'Strom'",
                    [],
                    |r| r.get(0),
                )?)
            })
            .await
            .unwrap();
        assert_eq!(filed_free, 1);
        let boards = db
            .call(move |c| boards::recent(c, ben, None, 9))
            .await
            .unwrap();
        let shown: Vec<_> = boards.iter().map(|b| (&*b.title, b.open)).collect();
        assert_eq!(shown, [("Gartenjahr", 4)]);
        let books = db
            .call(move |c| books::list(c, ben, None, 9))
            .await
            .unwrap();
        let shown: Vec<_> = books.iter().map(|b| (&*b.title, b.chapters)).collect();
        assert_eq!(shown, [("Gartenhandbuch", 3)]);
    }

    #[tokio::test]
    async fn leaves_real_data_alone_and_refuses_half_seeded() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path(), &MasterKey::from_derived(&[4; 32])).unwrap();
        db.call(|c| users::create(c, "echt", "Echt", "$argon2id$dummy-hash-xx", true))
            .await
            .unwrap();
        assert!(!seed(&db).await.unwrap());
        db.call(|c| db::meta_set(c, STARTED, Some("1")))
            .await
            .unwrap();
        assert!(seed(&db).await.is_err());
    }

    #[test]
    fn key_file_is_private() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("key");
        ensure_key(&p).unwrap();
        let first = std::fs::read(&p).unwrap();
        ensure_key(&p).unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), first);
        assert_eq!(
            std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert!(MasterKey::from_file(&p).is_ok());
    }
}
