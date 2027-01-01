//! Export als ZIP: die gemeinsame Ablage für Admins, der private Bereich für die
//! Person, der er gehört. Beides mit den Ordnern, wie sie im Tool stehen.
//!
//! Das Archiv entsteht beim Senden, nichts davon liegt auf dem Server. Jede Datei
//! wird vorher ganz geprüft. Ist eine beschädigt, fehlt nur sie, und eine Liste im
//! Archiv nennt sie.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use axum::{
    Extension,
    body::Body,
    extract::{Path, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use jiff::{Timestamp, tz::TimeZone};
use rusqlite::Connection;
use tokio::runtime::Handle;

use crate::{
    app::AppState,
    blobs::{BlobError, Reader, Stored},
    db::{Db, DbError},
    download::{self, Blocks},
    eintrag,
    entries::{self, Entry, Kind},
    folders::{self, Folder},
    notes, pages, schedule,
    session::Current,
    spaces::{self, Role},
    token, users,
    zip::{MAX_PATH, Meta, Writer},
};

/// Ordner im Archiv für Dateien, die noch in keinem liegen. Heißt so auch im Tool.
const UNFILED: &str = "Noch nicht eingeordnet";
/// Liste der Dateien, die sich nicht lesen ließen.
const DAMAGED: &str = "Nicht lesbar.txt";
/// Längster Name einer Datei oder eines Ordners in Zeichen, ohne Endung.
const MAX_NAME: usize = 120;
/// Dasselbe in Byte. Linux erlaubt 255 je Name, der Rest ist für Endung und Nummer.
const MAX_BYTES: usize = 230;

/// Namen, die Windows nicht als Datei oder Ordner anlegt.
const RESERVED: [&str; 22] = [
    "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
    "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

/// Macht aus einem Titel einen Namen, den jedes Betriebssystem annimmt. Er enthält
/// nie einen Pfad.
fn safe_name(raw: &str) -> String {
    let name: String = raw
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .take(MAX_NAME)
        .collect();
    let name = name
        .get(..name.floor_char_boundary(MAX_BYTES))
        .unwrap_or(&name);
    let name = name.trim().trim_end_matches(['.', ' ']);
    let base = name.split('.').next().unwrap_or_default().trim_end();
    if name.is_empty() || RESERVED.contains(&base.to_lowercase().as_str()) {
        format!("_{name}")
    } else {
        name.to_owned()
    }
}

/// Titel und Endung einer Datei. Die Endung kommt aus dem ursprünglichen Namen,
/// wenn der Titel sie nicht schon hat.
fn file_name(e: &Entry) -> (String, String) {
    let ext = e
        .file_name
        .as_deref()
        .and_then(|n| n.rsplit_once('.'))
        .map(|(_, x)| x)
        .filter(|x| (1..=10).contains(&x.len()) && x.bytes().all(|b| b.is_ascii_alphanumeric()));
    let Some(ext) = ext else {
        return (safe_name(&e.title), String::new());
    };
    let stem = match e.title.rsplit_once('.') {
        Some((stem, x)) if x.eq_ignore_ascii_case(ext) => stem,
        _ => &e.title,
    };
    (safe_name(stem), format!(".{ext}"))
}

/// Vergibt Pfade, jeden nur einmal. Groß- und Kleinschreibung zählt nicht, weil
/// Windows und macOS sie nicht unterscheiden.
#[derive(Debug, Default)]
struct Names {
    taken: HashSet<String>,
    /// Nächste Nummer je Name. Tausend gleiche Namen fingen sonst jedes Mal vorn an.
    next: HashMap<String, u64>,
}

impl Names {
    /// `dir` ist leer oder endet mit `/`.
    fn unique(&mut self, dir: &str, stem: &str, ext: &str) -> String {
        let mut path = format!("{dir}{stem}{ext}");
        if self.taken.insert(path.to_lowercase()) {
            return path;
        }
        let n = self.next.entry(path.to_lowercase()).or_insert(2);
        loop {
            path = format!("{dir}{stem} ({n}){ext}");
            *n += 1;
            if self.taken.insert(path.to_lowercase()) {
                return path;
            }
        }
    }
}

/// Eine Stelle im Archiv.
#[derive(Debug)]
struct Item {
    path: String,
    time: i64,
    what: What,
}

#[derive(Debug)]
enum What {
    Folder,
    File(i64, Stored),
    Note(i64),
}

/// Alles aus einem Bereich, was in das Archiv kommt.
#[derive(Debug)]
struct Plan {
    space: i64,
    items: Vec<Item>,
    names: Names,
    zone: TimeZone,
    /// Etwa so viele Byte werden es, für die Mindestrate beim Senden.
    size: u64,
}

/// Stellt das Archiv zusammen. Rechte prüft der Aufrufer.
fn plan(c: &Connection, space: i64, with_notes: bool) -> Result<Plan, DbError> {
    let mut names = Names::default();
    let mut items = Vec::new();
    let mut below: HashMap<Option<i64>, Vec<Folder>> = HashMap::new();
    for f in folders::all(c, space)? {
        below.entry(f.parent_id).or_default().push(f);
    }
    // Von oben nach unten, so steht jeder Ordner vor seinem Inhalt.
    let mut dirs: HashMap<i64, String> = HashMap::new();
    let mut open = vec![(None, String::new())];
    while let Some((parent, dir)) = open.pop() {
        for f in below.remove(&parent).unwrap_or_default() {
            let path = names.unique(&dir, &safe_name(&f.label), "") + "/";
            items.push(Item {
                path: path.clone(),
                time: f.created_at,
                what: What::Folder,
            });
            dirs.insert(f.id, path.clone());
            open.push((Some(f.id), path));
        }
    }
    let mut unfiled = None;
    let mut size = if with_notes {
        notes::bytes_in(c, space)?
    } else {
        0
    };
    for e in entries::all_in(c, space)? {
        let (stem, ext, time, what) = match (e.kind, e.blob) {
            (Kind::File, Some(blob)) => {
                size += blob.size;
                let (stem, ext) = file_name(&e);
                (stem, ext, e.created_at, What::File(e.id, blob))
            }
            (Kind::Note, _) if with_notes => (
                safe_name(&e.title),
                ".md".into(),
                e.updated_at,
                What::Note(e.id),
            ),
            _ => continue,
        };
        let dir = match e.folder_id.and_then(|f| dirs.get(&f)) {
            Some(d) => d.clone(),
            None if e.filed => String::new(),
            None => unfiled
                .get_or_insert_with(|| names.unique("", UNFILED, "") + "/")
                .clone(),
        };
        items.push(Item {
            path: names.unique(&dir, &stem, &ext),
            time,
            what,
        });
    }
    // Dazu Köpfe und die Zeit, um jede Datei erst zu prüfen.
    size += items.len() as u64 * 4096;
    Ok(Plan {
        space,
        items,
        names,
        zone: schedule::zone(c)?,
        size,
    })
}

/// Erzeugt das Archiv Block für Block.
struct Archive {
    db: Db,
    rt: Handle,
    space: i64,
    items: std::vec::IntoIter<Item>,
    names: Names,
    /// `None`: Das Ende ist geschrieben.
    zip: Option<Writer>,
    /// Datei, deren Inhalt gerade dran ist.
    current: Option<Reader>,
    damaged: Vec<String>,
}

impl Archive {
    fn new(db: Db, rt: Handle, p: Plan) -> Self {
        Self {
            db,
            rt,
            space: p.space,
            items: p.items.into_iter(),
            names: p.names,
            zip: Some(Writer::new(p.zone)),
            current: None,
            damaged: Vec::new(),
        }
    }

    /// Fragt die Datenbank, ob der Eintrag noch in diesem Bereich liegt, und liest
    /// bei Notizen den Text. Seit dem Zusammenstellen kann er gelöscht oder in einen
    /// privaten Bereich gekommen sein.
    fn still_here(&self, id: i64) -> Result<Option<Option<String>>, BlobError> {
        let space = self.space;
        self.rt
            .block_on(self.db.call(move |c| entries::body_in(c, space, id)))
            .map_err(|e| BlobError::Io(std::io::Error::other(e)))
    }

    fn text(zip: &mut Writer, path: &str, time: i64, text: &str) -> Vec<u8> {
        let meta = Meta {
            size: text.len() as u64,
            crc: crc32fast::hash(text.as_bytes()),
            time,
        };
        let mut out = zip.begin(path, meta);
        out.extend_from_slice(text.as_bytes());
        out
    }

    /// Nächste Datei oder nächster Ordner; `None`, wenn sie ausfällt.
    fn item(&mut self, zip: &mut Writer, i: Item) -> Result<Option<Vec<u8>>, BlobError> {
        let Item { path, time, what } = i;
        if path.len() > MAX_PATH {
            self.damaged.push(path);
            return Ok(None);
        }
        let empty = Meta {
            size: 0,
            crc: 0,
            time,
        };
        Ok(match what {
            What::Folder => Some(zip.begin(&path, empty)),
            What::Note(id) => match self.still_here(id)? {
                Some(Some(body)) => Some(Self::text(zip, &path, time, &body)),
                _ => None,
            },
            What::File(id, stored) => {
                if self.still_here(id)?.is_none() {
                    return Ok(None);
                }
                let mut crc = crc32fast::Hasher::new();
                match self.db.blobs().checked(&stored, |b| crc.update(b)) {
                    Ok(r) => {
                        self.current = Some(r);
                        let meta = Meta {
                            size: stored.size,
                            crc: crc.finalize(),
                            time,
                        };
                        Some(zip.begin(&path, meta))
                    }
                    Err(e) => {
                        tracing::error!(error = %e, entry = id, "Export: Datei nicht lesbar");
                        self.damaged.push(path);
                        None
                    }
                }
            }
        })
    }

    /// Verzeichnis, davor die Liste der fehlenden Dateien.
    fn end(&mut self, mut zip: Writer) -> Vec<u8> {
        let mut out = Vec::new();
        if !self.damaged.is_empty() {
            let (stem, ext) = DAMAGED.split_at(DAMAGED.len() - 4);
            let path = self.names.unique("", stem, ext);
            let list = format!(
                "Diese Dateien fehlen im Archiv, weil sie sich nicht lesen ließen:\r\n\r\n{}\r\n",
                self.damaged.join("\r\n")
            );
            out = Self::text(&mut zip, &path, token::now(), &list);
        }
        out.append(&mut zip.finish());
        out
    }
}

impl Blocks for Archive {
    fn next_block(&mut self) -> Result<Option<Vec<u8>>, BlobError> {
        loop {
            if let Some(r) = &mut self.current {
                match r.next_block()? {
                    Some(b) if b.is_empty() => {}
                    Some(b) => return Ok(Some(b)),
                    None => self.current = None,
                }
                continue;
            }
            let Some(mut zip) = self.zip.take() else {
                return Ok(None);
            };
            let Some(i) = self.items.next() else {
                return Ok(Some(self.end(zip)));
            };
            let head = self.item(&mut zip, i);
            self.zip = Some(zip);
            if let Some(b) = head? {
                return Ok(Some(b));
            }
        }
    }
}

/// Was heruntergeladen wird.
#[derive(Debug, Clone, Copy)]
enum Target {
    Shared,
    Private(i64),
}

/// Der Bereich dazu, wenn das Konto ihn herunterladen darf: den gemeinsamen nur
/// Admins, einen privaten nur, wem er gehört.
fn target(c: &Connection, user: i64, t: Target) -> Result<Option<i64>, DbError> {
    let id = match t {
        Target::Shared if users::get(c, user)?.is_some_and(|u| u.user.is_admin) => {
            spaces::common_id(c)?
        }
        Target::Shared => return Ok(None),
        Target::Private(id) => id,
    };
    let space = spaces::require(c, user, id, Role::Read)?;
    let private = matches!(t, Target::Private(_));
    Ok(space.is_ok_and(|s| s.is_private() == private).then_some(id))
}

async fn send(state: Arc<AppState>, current: Current, what: Target) -> Response {
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let uid = current.user.id;
    let Some(slot) = download::slot(uid).await else {
        return eintrag::too_many(&state, &current);
    };
    let shared = matches!(what, Target::Shared);
    let loaded = db
        .call(move |c| match target(c, uid, what)? {
            Some(id) => plan(c, id, !shared).map(Some),
            None => Ok(None),
        })
        .await;
    let p = match loaded {
        Ok(Some(p)) => p,
        Ok(None) => return pages::not_found(State(state), Some(Extension(current))).await,
        Err(e) => {
            tracing::error!(error = %e, "Export: DB-Fehler");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };
    if shared {
        tracing::info!(by = %current.user.username, "Gemeinsame Ablage als ZIP heruntergeladen");
    }
    let size = p.size;
    let day = p.zone.to_datetime(Timestamp::now()).date();
    // Gesperrt, abgemeldet oder kein Admin mehr: Der Download endet.
    let session = current.ticket(state.config.session);
    let allowed =
        move |c: &Connection| Ok(session.is_open(c)? && target(c, session.user(), what)?.is_some());
    let archive = Archive::new(db.clone(), Handle::current(), p);
    let body = download::stream(archive, size, slot, download::ask(db, allowed));
    let mut res = Body::new(body).into_response();
    let name = if shared { "ablage" } else { "privat" };
    let h = res.headers_mut();
    for (key, value) in [
        (header::CONTENT_TYPE, "application/zip"),
        (header::CONTENT_SECURITY_POLICY, eintrag::FILE_CSP),
        (header::CACHE_CONTROL, "private, no-store"),
    ] {
        h.insert(key, HeaderValue::from_static(value));
    }
    h.insert(
        header::CONTENT_DISPOSITION,
        eintrag::disposition(&format!("katzalog-{name}-{day}.zip")),
    );
    res
}

/// Gemeinsame Ablage, nur für Admins: alle Dateien, keine Notizen.
pub async fn shared(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
) -> Response {
    send(state, current, Target::Shared).await
}

/// Eigener privater Bereich: Dateien und Notizen.
pub async fn private(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
) -> Response {
    send(state, current, Target::Private(id)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        entries::{NewFile, store_file},
        keys::MasterKey,
        spaces::tests::private_of,
    };

    #[test]
    fn names_work_everywhere() {
        for (raw, want) in [
            ("Rechnung März", "Rechnung März"),
            ("a/b\\c:d*e?f\"g<h>i|j", "a_b_c_d_e_f_g_h_i_j"),
            ("../../etc", ".._.._etc"),
            ("..", "_"),
            (" Ende. . ", "Ende"),
            ("CON", "_CON"),
            ("nul.txt", "_nul.txt"),
            ("Konsole", "Konsole"),
        ] {
            assert_eq!(safe_name(raw), want, "{raw}");
        }
        assert_eq!(safe_name(&"a".repeat(200)).chars().count(), MAX_NAME);
        // Auch bei Schriften mit vielen Byte je Zeichen passt alles in 255 Byte.
        let mut long = Names::default();
        for _ in 0..1200 {
            for raw in ["🐈", "猫"] {
                let path = long.unique("", &safe_name(&raw.repeat(200)), ".abcdefghij");
                assert!(path.len() <= 255 && path.ends_with(".abcdefghij"));
            }
        }
        let mut n = Names::default();
        assert_eq!(n.unique("x/", "Bild", ".png"), "x/Bild.png");
        assert_eq!(n.unique("x/", "bild", ".PNG"), "x/bild (2).PNG");
        assert_eq!(n.unique("", "Bild", ".png"), "Bild.png");
        assert_eq!(n.unique("x/", "Bild (3)", ".png"), "x/Bild (3).png");
        assert_eq!(n.unique("x/", "Bild", ".png"), "x/Bild (4).png");
        // Auch viele gleiche Namen gehen schnell, die Datenbank wartet so lange.
        let mut last = String::new();
        for _ in 0..50_000 {
            last = n.unique("y/", "image", ".png");
        }
        assert_eq!(last, "y/image (50000).png");
    }

    async fn world() -> (tempfile::TempDir, Db, i64, i64) {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path(), &MasterKey::from_derived(&[8; 32])).unwrap();
        let mk = |c: &Connection, n: &str, admin| {
            users::create(c, n, n, "$argon2id$dummy-hash-xx", admin)
        };
        let (anna, ben) = db
            .call(move |c| Ok((mk(c, "anna", true)?, mk(c, "ben", false)?)))
            .await
            .unwrap();
        (dir, db, anna, ben)
    }

    async fn put(
        db: &Db,
        user: i64,
        space: i64,
        title: &str,
        name: &str,
        data: &'static [u8],
    ) -> i64 {
        let f = NewFile {
            space_id: space,
            title: title.into(),
            file_name: Some(name.into()),
            media_type: None,
            place: None,
            parent: None,
        };
        store_file(db, user, f, data, 9_999_999)
            .await
            .unwrap()
            .unwrap()
            .id
    }

    /// Liest das Archiv der Reihe nach, nur über die Köpfe vor den Dateien, und
    /// vergleicht Anzahl und Ende mit dem Verzeichnis.
    async fn read(db: &Db, space: i64, with_notes: bool) -> Vec<(String, Vec<u8>)> {
        let p = db.call(move |c| plan(c, space, with_notes)).await.unwrap();
        let mut a = Archive::new(db.clone(), Handle::current(), p);
        let zip = tokio::task::spawn_blocking(move || {
            let mut out = Vec::new();
            while let Some(b) = a.next_block().unwrap() {
                out.extend(b);
            }
            out
        })
        .await
        .unwrap();
        let n = |at: usize, len: usize| {
            zip[at..at + len]
                .iter()
                .rev()
                .fold(0_usize, |v, b| v << 8 | usize::from(*b))
        };
        let (mut at, mut out) = (0, Vec::new());
        while zip[at..].starts_with(b"PK\x03\x04") {
            let (size, name, extra) = (n(at + 22, 4), n(at + 26, 2), n(at + 28, 2));
            let start = at + 30 + name + extra;
            let data = zip[start..start + size].to_vec();
            assert_eq!(n(at + 14, 4), crc32fast::hash(&data) as usize);
            out.push((
                String::from_utf8(zip[at + 30..at + 30 + name].to_vec()).unwrap(),
                data,
            ));
            at = start + size;
        }
        let end = zip.len() - 22;
        assert_eq!((n(end + 10, 2), n(end + 16, 4)), (out.len(), at));
        out
    }

    fn paths(all: &[(String, Vec<u8>)]) -> Vec<&str> {
        all.iter().map(|(p, _)| &**p).collect()
    }

    #[tokio::test]
    async fn the_archive_mirrors_the_folders() {
        let (dir, db, anna, _) = world().await;
        let (common, private, year) = db
            .call(move |c| {
                let (common, private) = (spaces::common_id(c)?, private_of(c, anna));
                let year = folders::fixed_leaf(c, common, None, 2025, anna)?.unwrap();
                let free = folders::create_free(c, anna, common, Some(year), "Haus: Süd")?;
                notes::create(c, anna, common, "Team-Notiz", "x")?.unwrap();
                notes::create(c, anna, private, "Idee?", "# Text")?.unwrap();
                Ok((common, private, (year, free.unwrap().unwrap())))
            })
            .await
            .unwrap();
        let big: &'static [u8] = vec![9; 200_000].leak();
        let a = put(&db, anna, common, "Plan", "p.PDF", big).await;
        let b = put(&db, anna, common, "plan.pdf", "q.pdf", b"zwei").await;
        let c = put(&db, anna, common, "Leer", "leer", b"").await;
        put(&db, anna, common, "Lose", "lose.txt", b"lose").await;
        put(&db, anna, private, "Privat", "p.txt", b"geheim").await;
        db.call(move |c2| {
            for id in [a, b, c] {
                c2.execute(
                    "UPDATE entries SET folder_id = ?2, filed_at = 1, secret = 1 WHERE id = ?1",
                    [id, year.1],
                )?;
            }
            c2.execute("UPDATE entries SET folder_id = NULL, filed_at = NULL WHERE title IN ('Lose', 'Privat')", [])?;
            Ok(())
        })
        .await
        .unwrap();
        let all = read(&db, common, false).await;
        // Auch „Ohne Auslesen“ ist dabei, Notizen und Privates nicht.
        let sub = "Ohne Dokumentart/2025/Haus_ Süd/";
        let mut seen = paths(&all);
        seen.sort_unstable();
        let own = [("Plan.PDF"), ("plan (2).pdf"), ("Leer")].map(|n| format!("{sub}{n}"));
        for want in own
            .iter()
            .map(|s| &**s)
            .chain([sub, "Noch nicht eingeordnet/Lose.txt"])
        {
            assert!(seen.contains(&want), "{want} fehlt in {seen:?}");
        }
        assert!(
            !seen
                .iter()
                .any(|p| p.contains("Notiz") || p.contains("Privat"))
        );
        assert_eq!(all.iter().find(|(p, _)| *p == own[0]).unwrap().1, big);
        let mine = read(&db, private, true).await;
        let text = |p: &str| mine.iter().find(|(n, _)| n == p).map(|(_, d)| &d[..]);
        assert_eq!(text("Idee_.md"), Some(&b"# Text"[..]));
        assert_eq!(
            text("Noch nicht eingeordnet/Privat.txt"),
            Some(&b"geheim"[..])
        );

        // Eine beschädigte Datei hält den Rest nicht auf.
        let name = db
            .call(move |c| {
                Ok(entries::get(c, anna, b, Role::Read)?
                    .unwrap()
                    .blob
                    .unwrap()
                    .name)
            })
            .await
            .unwrap();
        std::fs::write(
            crate::blobs::file_in(&dir.path().join("blobs"), &name),
            b"x",
        )
        .unwrap();
        let all = read(&db, common, false).await;
        assert!(!paths(&all).contains(&&*own[1]) && paths(&all).contains(&&*own[2]));
        let (last, list) = all.last().unwrap();
        assert_eq!(last, DAMAGED);
        assert!(String::from_utf8_lossy(list).contains(&own[1]));
    }

    /// Was nach dem Zusammenstellen gelöscht oder verschoben wurde, bleibt draußen.
    #[tokio::test]
    async fn what_leaves_the_space_meanwhile_is_not_sent() {
        let (_d, db, anna, _) = world().await;
        let (common, private) = db
            .call(move |c| Ok((spaces::common_id(c)?, private_of(c, anna))))
            .await
            .unwrap();
        let id = put(&db, anna, common, "Umzug", "u.txt", b"jetzt privat").await;
        let p = db.call(move |c| plan(c, common, false)).await.unwrap();
        db.call(move |c| {
            Ok(
                entries::move_to(c, anna, id, private, crate::quota::Quota::new(5, 200, 100))?
                    .map(|_| ()),
            )
        })
        .await
        .unwrap()
        .unwrap();
        let mut a = Archive::new(db, Handle::current(), p);
        let zip = tokio::task::spawn_blocking(move || {
            let mut out = Vec::new();
            while let Some(b) = a.next_block().unwrap() {
                out.extend(b);
            }
            out
        })
        .await
        .unwrap();
        assert!(!zip.windows(5).any(|w| w == b"Umzug" || w == b"jetzt"));
    }

    #[tokio::test]
    async fn only_admins_and_owners_may_export() {
        let (_d, db, anna, ben) = world().await;
        db.call(move |c| {
            let common = spaces::common_id(c)?;
            let (a, b) = (private_of(c, anna), private_of(c, ben));
            assert_eq!(target(c, anna, Target::Shared)?, Some(common));
            assert_eq!(target(c, ben, Target::Shared)?, None);
            assert_eq!(target(c, ben, Target::Private(b))?, Some(b));
            // Fremde private Bereiche nie, auch nicht als Admin, und den gemeinsamen
            // nicht auf diesem Weg.
            for (who, id) in [
                (anna, b),
                (ben, a),
                (ben, common),
                (anna, common),
                (ben, 999),
            ] {
                assert_eq!(target(c, who, Target::Private(id))?, None);
            }
            Ok(())
        })
        .await
        .unwrap();
    }
}
