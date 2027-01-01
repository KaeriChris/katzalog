//! Tiefensuche: liest Dateien erst beim Suchen und speichert nichts.
//!
//! Jede Datei bekommt einen eigenen eingesperrten Prozess (`kb-ocr`), der nach
//! ihr endet. Der gelesene Text bleibt in ihm; der Server erhält nur kurze
//! Auszüge und reicht sie sofort an den Browser weiter. Eine Suche lebt genau so
//! lange wie ihre Antwort: Schließt die Person die Seite, endet beides.
//!
//! Gelesen werden auch Dateien mit „Ohne Auslesen“. Die Seite sagt das deutlich.

use std::{collections::HashSet, path::PathBuf, process::Stdio, time::Duration};

use kb_text::{
    OFFICE_EXTENSIONS,
    deep::{FRAME, Message, Report, Request},
    fold::{self, Piece, Place},
};
use rusqlite::{Connection, params};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    sync::{Semaphore, mpsc},
    time::Instant,
};

use crate::{
    db::{Db, DbError},
    entries::{self, Entry},
    extract::{self, Extractor},
    fields,
    search::{self, Filter, Form, Hit},
    session::Ticket,
    spaces::{self, Role},
    texts,
};

/// Größte Datei. Mit Suchwörtern davor passt sie noch in die Grenze von `kb-ocr`.
const MAX_FILE: u64 = 99 * 1024 * 1024;
/// So lange wird an einer Datei höchstens gelesen. `kb-ocr` hört kurz vorher selbst
/// auf und meldet, was es bis dahin gefunden hat.
const TIME: Duration = Duration::from_secs(3 * 60);
/// So viel früher hört `kb-ocr` auf, damit das Ergebnis noch ankommt.
const MARGIN: Duration = Duration::from_secs(10);
/// Braucht die Textebene einer PDF-Seite länger, hängt ihr Leser. Dann wird das PDF
/// als Bild gelesen, solange dafür noch Zeit ist.
const SILENCE: Duration = Duration::from_secs(60);
/// So oft beginnt das Lesen einer Mail neu, weil `kb-ocr` an einem Anhang scheitert.
const RETRIES: usize = 8;
/// So viele Suchen lesen gleichzeitig; weitere warten.
static READING: Semaphore = Semaphore::const_new(2);

/// Startet `kb-ocr`.
#[derive(Debug, Clone)]
pub struct Reader {
    bin: PathBuf,
    ready: bool,
    /// [`SILENCE`], in Tests kürzer.
    silence: Duration,
}

/// Warum eine Datei nicht durchsucht ist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unread {
    /// Dateiart, die noch niemand lesen kann.
    Kind,
    /// Größer als [`MAX_FILE`].
    Size,
    /// Kaputt, verschlüsselt oder ohne lesbaren Inhalt.
    Content,
    /// Zeit oder Speicher reichten nicht.
    Effort,
    /// Nur ein Teil ließ sich lesen, und darin steht nichts.
    Partly,
    /// In der Mail steht nichts, aber sie hat Anhänge, die keine eigenen Einträge sind.
    Attachments,
}

impl Unread {
    /// Für die Seite.
    pub fn label(self) -> &'static str {
        match self {
            Self::Kind => "Dateiart wird noch nicht gelesen",
            Self::Size => "größer als 99 MB",
            Self::Content => "nicht lesbar, etwa beschädigt oder mit Passwort",
            Self::Effort => "zu aufwendig, Zeit oder Speicher reichten nicht",
            Self::Partly => "nur zum Teil gelesen, darin nichts gefunden",
            Self::Attachments => "Anhänge der Mail nicht oder nicht alle durchsucht",
        }
    }
}

/// Aufruf-Argument für `kb-ocr`, passend zur Datei.
fn mode(e: &Entry) -> Option<&'static str> {
    let (media, name) = (e.media_type.as_deref(), e.file_name.as_deref());
    if media.is_some_and(|m| entries::PREVIEW_TYPES.contains(&m)) {
        return Some("image");
    }
    let end = name.and_then(|n| n.rsplit_once('.'));
    let end = end.map(|(_, e)| e.to_ascii_lowercase());
    match end.as_deref() {
        // Was am Inhalt als etwas anderes erkannt ist, etwa als PDF, bleibt das.
        Some(e)
            if matches!(media, None | Some("application/zip" | entries::CFB))
                && OFFICE_EXTENSIONS.contains(&e) =>
        {
            return Some("office");
        }
        Some("tif" | "tiff") if media.is_none() => return Some("tiff"),
        _ => {}
    }
    Some(match texts::kind_for(media, name)? {
        extract::Kind::Text => "text",
        extract::Kind::Json => "json",
        extract::Kind::Pdf => "pdf",
        extract::Kind::Msg => "msg",
    })
}

impl Reader {
    /// Sucht `kb-ocr` neben der laufenden Programmdatei und prüft Sandbox und
    /// Sprachdaten. Scheitert das, gibt es keine Tiefensuche; alles andere läuft.
    pub async fn locate() -> std::io::Result<Self> {
        let bin = std::env::current_exe()?.with_file_name("kb-ocr");
        let ready = match Extractor::at(&bin).self_check().await {
            Ok(_) => true,
            Err(e) => {
                tracing::error!(error = %e, "Tiefensuche nicht verfügbar");
                false
            }
        };
        Ok(Self {
            bin,
            ready,
            silence: SILENCE,
        })
    }

    /// Lässt sich suchen?
    pub fn ready(&self) -> bool {
        self.ready
    }

    /// Durchsucht eine Datei und meldet jede Seite an `to`. Bricht der Hilfsprozess
    /// ab oder ist `until` erreicht, zählt, was er bis dahin gemeldet hat. `failed`
    /// nennt die Anhänge einer Mail, an denen er schon gescheitert ist.
    async fn read(
        &self,
        mode: &str,
        failed: &[u32],
        request: &[u8],
        file: &[u8],
        until: Instant,
        to: &Progress<'_>,
    ) -> Reading {
        let mut reading = Reading {
            report: None,
            part: 0,
            end: Err(Unread::Effort),
        };
        let left = until.saturating_duration_since(Instant::now());
        let failed: Vec<String> = failed.iter().map(u32::to_string).collect();
        let started = Command::new(&self.bin)
            .arg(mode)
            .arg(left.saturating_sub(MARGIN).as_secs().max(1).to_string())
            .arg(failed.join(","))
            .env_clear()
            // Weitere Threads verbietet die Sandbox.
            .env("OMP_THREAD_LIMIT", "1")
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            // Endet die Suche, endet auch er sofort.
            .kill_on_drop(true)
            .spawn();
        let mut child = match started {
            Ok(c) => c,
            Err(e) => {
                tracing::error!(error = %e, "Tiefensuche: Hilfsprozess nicht startbar");
                return reading;
            }
        };
        let (Some(mut stdin), Some(mut stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return reading;
        };
        let write = async {
            // Endet der Prozess vorher, sagt das seine Antwort.
            let _ = stdin.write_all(request).await;
            let _ = stdin.write_all(file).await;
            drop(stdin);
            std::future::pending::<()>().await;
        };
        // Wahr, wenn er hängt.
        let listen = async {
            let mut layer = mode == "pdf";
            loop {
                let message = if layer {
                    match tokio::time::timeout(self.silence, next(&mut stdout)).await {
                        Ok(m) => m,
                        Err(_) => return true,
                    }
                } else {
                    next(&mut stdout).await
                };
                let Some(message) = message else {
                    return false;
                };
                layer = message == Message::Layer;
                match message {
                    Message::Layer => {}
                    Message::Page(at, of) => to.page(at, of).await,
                    Message::Part(n) => reading.part = n,
                    Message::Found(r) => reading.report = Some(r),
                }
            }
        };
        let both = async {
            tokio::select! {
                hangs = listen => hangs,
                () = write => false,
            }
        };
        let late = tokio::time::timeout_at(until, both).await.unwrap_or(true);
        // Meist ist er schon fertig. So bleibt auf keinen Fall etwas von ihm stehen.
        let _ = child.start_kill();
        let status = child.wait().await;
        reading.end = match status {
            Ok(s) if s.success() && reading.report.is_some() => Ok(()),
            _ if late => Err(Unread::Effort),
            // Ohne Ergebnis beendet: selbst (Datei nicht lesbar) oder vom System.
            Ok(s) if s.code() == Some(5) => Err(Unread::Content),
            s => {
                tracing::warn!(status = ?s, "Tiefensuche: Hilfsprozess vorzeitig beendet");
                Err(Unread::Effort)
            }
        };
        reading
    }
}

/// Was ein Hilfsprozess gemeldet hat.
struct Reading {
    /// Die letzte Meldung, auch wenn er danach abgebrochen ist.
    report: Option<Report>,
    /// Anhang, den er zuletzt begonnen hat; 0 = die Datei selbst.
    part: u32,
    /// Hat er die Datei zu Ende gelesen?
    end: Result<(), Unread>,
}

impl Reading {
    fn result(self) -> Result<Report, Unread> {
        self.report.ok_or(self.end.err().unwrap_or(Unread::Effort))
    }
}

/// Nächste Meldung; `None` am Ende oder wenn sie ungültig ist.
async fn next(out: &mut (impl AsyncReadExt + Unpin)) -> Option<Message> {
    let mut frame = [0u8; FRAME];
    out.read_exact(&mut frame).await.ok()?;
    let mut body = vec![0u8; Message::body_len(frame)?];
    out.read_exact(&mut body).await.ok()?;
    let [kind, ..] = frame;
    Message::decode(kind, &body)
}

/// Wo gesucht wird.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// Alles, was die Person lesen darf.
    All,
    /// Nur, was allen gehört.
    Shared,
    /// Nur der private Bereich.
    Private,
}

impl Scope {
    fn covers(self, private: bool) -> bool {
        match self {
            Self::All => true,
            Self::Shared => !private,
            Self::Private => private,
        }
    }

    /// Dasselbe als Filter.
    fn filter(self, form: Form) -> Filter {
        Filter {
            form: Some(form),
            private: match self {
                Self::All => None,
                Self::Shared => Some(false),
                Self::Private => Some(true),
            },
            parts: true,
            ..Filter::default()
        }
    }
}

/// Was die Suche meldet, der Reihe nach.
#[derive(Debug)]
pub enum Event {
    /// Andere Suchen sind vorher dran.
    Waiting,
    /// So viele Dateien sind fertig, von so vielen; dazu Seite und Seitenzahl.
    Progress(usize, usize, Option<(u32, u32)>),
    /// Ein Treffer.
    Hit(Box<DeepHit>),
    /// Eine Datei ist nicht durchsucht.
    Unread(i64, String, Unread),
    /// Alles durch.
    End,
    /// Zugriff oder Datenbank fehlen, die Suche ist nicht vollständig.
    Broken,
}

/// Ein Treffer der Tiefensuche.
#[derive(Debug)]
pub struct DeepHit {
    /// Angaben zum Eintrag.
    pub hit: Hit,
    /// „Ohne Auslesen“?
    pub secret: bool,
    /// Textstellen: Beschriftung und Auszug.
    pub places: Vec<(String, Vec<Piece>)>,
    /// Es gibt weitere Stellen.
    pub more: bool,
    /// Nur zum Teil gelesen.
    pub partial: bool,
}

/// Eine laufende Suche.
pub struct Job {
    /// Datenbank.
    pub db: Db,
    /// Hilfsprozess.
    pub reader: Reader,
    /// Sitzung, mit der die Suche endet.
    pub ticket: Ticket,
    /// Suchwörter aus [`search::parse`].
    pub words: Vec<String>,
    /// Wo gesucht wird.
    pub scope: Scope,
}

/// Die Sitzung gilt nicht mehr, oder niemand hört mehr zu.
struct Stop;

/// Stand innerhalb einer Datei.
struct Progress<'a> {
    out: &'a mpsc::Sender<Event>,
    done: usize,
    total: usize,
}

impl Progress<'_> {
    async fn page(&self, at: u32, of: u32) {
        // Hört niemand mehr zu, fällt das beim nächsten Melden auf.
        let _ = send(
            self.out,
            Event::Progress(self.done, self.total, Some((at, of))),
        )
        .await;
    }
}

async fn send(out: &mpsc::Sender<Event>, e: Event) -> Result<(), Stop> {
    out.send(e).await.map_err(|_| Stop)
}

/// Was vor dem Lesen schon feststeht.
struct Plan {
    /// Dateien, zuletzt geänderte zuerst.
    files: Vec<i64>,
    /// Je Wort: Dateien, in deren Angaben es steht.
    known: Vec<HashSet<i64>>,
}

fn plan(c: &Connection, user: i64, words: &[String], scope: Scope) -> Result<Plan, DbError> {
    let mut stmt = c.prepare(&format!(
        "SELECT e.id, s.kind = 'private' FROM entries e JOIN spaces s ON s.id = e.space_id \
         WHERE e.kind = 'file' AND e.blob_id IS NOT NULL AND e.space_id IN ({}) \
         ORDER BY e.updated_at DESC, e.id DESC",
        spaces::READABLE_IDS_SQL
    ))?;
    let rows = stmt.query_map(params![user], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let mut files = Vec::new();
    for row in rows {
        let (id, private) = row?;
        if scope.covers(private) {
            files.push(id);
        }
    }
    let only_files = Filter {
        form: Some(Form::File),
        ..Filter::default()
    };
    let known = words
        .iter()
        .map(|w| search::ids(c, user, std::slice::from_ref(w), &only_files))
        .collect::<Result<_, _>>()?;
    Ok(Plan { files, known })
}

impl Job {
    /// Sucht und meldet alles an `out`. Wird der Aufruf verworfen, endet auch der
    /// Hilfsprozess.
    pub async fn run(self, out: mpsc::Sender<Event>) {
        if self.search(&out).await.is_err() {
            let _ = out.send(Event::Broken).await;
        }
    }

    async fn search(&self, out: &mpsc::Sender<Event>) -> Result<(), Stop> {
        let _turn = match READING.try_acquire() {
            Ok(p) => p,
            Err(_) => {
                send(out, Event::Waiting).await?;
                READING.acquire().await.map_err(|_| Stop)?
            }
        };
        let user = self.ticket.user();
        let (words, scope) = (self.words.clone(), self.scope);
        self.written(out).await?;
        let plan = self.ask(move |c| plan(c, user, &words, scope)).await?;
        let total = plan.files.len();
        for (done, id) in plan.files.into_iter().enumerate() {
            send(out, Event::Progress(done, total, None)).await?;
            let needed: Vec<bool> = plan.known.iter().map(|k| !k.contains(&id)).collect();
            self.file(id, needed, &Progress { out, done, total })
                .await?;
        }
        send(out, Event::Progress(total, total, None)).await?;
        send(out, Event::End).await
    }

    /// Meldet Notizen und Karten; ihr Text steht schon in der Datenbank.
    async fn written(&self, out: &mpsc::Sender<Event>) -> Result<(), Stop> {
        let user = self.ticket.user();
        for form in [Form::Note, Form::Card] {
            // Erst alle Nummern: Ändert jemand während der Suche etwas, verschiebt sich
            // die Reihenfolge, und beim Blättern gingen Treffer verloren.
            let (words, filter) = (self.words.clone(), self.scope.filter(form));
            let all = self.ask(move |c| search::ranked_ids(c, user, &words, &filter));
            for ids in all.await?.chunks(search::PAGE) {
                let words = self.words.clone();
                let filter = Filter {
                    only: Some(ids.to_vec()),
                    ..self.scope.filter(form)
                };
                let part = self.ask(move |c| search::run(c, user, &words, &filter, 0));
                for hit in part.await?.hits {
                    let hit = DeepHit {
                        places: search::show_in(&hit, &self.words, None, Place::Anywhere).found,
                        hit,
                        secret: false,
                        more: false,
                        partial: false,
                    };
                    send(out, Event::Hit(Box::new(hit))).await?;
                }
            }
        }
        Ok(())
    }

    /// Fragt die Datenbank, solange die Sitzung gilt.
    async fn ask<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T, DbError> + Send + 'static,
    ) -> Result<T, Stop> {
        let ticket = self.ticket.clone();
        let res = self.db.call(move |c| {
            if ticket.is_open(c)? {
                f(c).map(Some)
            } else {
                Ok(None)
            }
        });
        match res.await {
            Ok(Some(v)) => Ok(v),
            Ok(None) => Err(Stop),
            Err(e) => {
                tracing::error!(error = %e, "Tiefensuche: DB-Fehler");
                Err(Stop)
            }
        }
    }

    /// Durchsucht eine Datei. Das Leserecht wird vor dem Lesen und vor dem
    /// Melden geprüft: Dazwischen können Minuten liegen.
    async fn file(&self, id: i64, needed: Vec<bool>, to: &Progress<'_>) -> Result<(), Stop> {
        let user = self.ticket.user();
        let entry = self.ask(move |c| entries::get(c, user, id, Role::Read));
        // Inzwischen gelöscht oder nicht mehr lesbar.
        let Ok(entry) = entry.await? else {
            return Ok(());
        };
        // Bei „Ohne Auslesen“ werden Anhänge nie eigene Einträge. Sind doch welche da,
        // kam der Haken später, und sie sind selbst an der Reihe.
        let whole_mail = entry.secret
            && self
                .ask(move |c| {
                    let sql = "SELECT NOT EXISTS (SELECT 1 FROM entries WHERE parent_id = ?1)";
                    Ok(c.query_row(sql, [id], |r| r.get::<_, bool>(0))?)
                })
                .await?;
        let by_details = needed.iter().all(|n| !n);
        let skipped: Vec<bool> = needed.iter().map(|n| !n).collect();
        let request = Request {
            words: self.words.clone(),
            needed,
        };
        let (report, mut unread) = match self.content(&entry, whole_mail, &request, to).await {
            Ok(r) => (r, None),
            Err(why) => (Report::default(), Some(why)),
        };
        let loose = self.loose_attachments(id, report.attachments).await?;
        let partial = unread.is_none() && (!report.complete || loose);
        let wanted = by_details || report.hit;
        if !wanted && !partial && unread.is_none() {
            return Ok(());
        }
        // Wörter, die nur in den Angaben standen. Die können sich während des Lesens
        // geändert haben, etwa der Titel.
        let details: Vec<String> = (self.words.iter().zip(skipped).enumerate())
            .filter(|(i, (_, skipped))| *skipped && !report.has(*i))
            .map(|(_, (word, _))| word.clone())
            .collect();
        let scope = self.scope;
        let hit = self.ask(move |c| {
            let hit = search::hit(c, user, id)?.filter(|h| scope.covers(h.private));
            let Some(mut hit) = hit else {
                return Ok(None);
            };
            hit.fields = fields::of_entry(c, id)?;
            let this = Filter {
                only: Some(vec![id]),
                ..Filter::default()
            };
            let still = !wanted
                || details.is_empty()
                || search::ids(c, user, &details, &this)?.contains(&id);
            Ok(Some((hit, still)))
        });
        let Some((hit, still)) = hit.await? else {
            return Ok(());
        };
        let wanted = wanted && still;
        if partial && !wanted {
            unread = Some(if report.complete {
                Unread::Attachments
            } else {
                Unread::Partly
            });
        }
        if let Some(why) = unread {
            send(to.out, Event::Unread(id, hit.title.clone(), why)).await?;
        }
        if !wanted {
            return Ok(());
        }
        let mut places = search::show(&hit, &self.words, None).found;
        places.extend(report.places.into_iter().map(|p| {
            let part = (!p.part.is_empty()).then(|| format!("Anhang „{}“", p.part));
            let page = (p.page > 0).then(|| format!("Seite {}", p.page));
            let spot = (!p.spot.is_empty()).then_some(p.spot);
            let label: Vec<_> = [part, page, spot].into_iter().flatten().collect();
            let label = if label.is_empty() {
                "Inhalt".to_owned()
            } else {
                label.join(", ")
            };
            let text = fold::highlight(&p.text, &self.words, Place::Anywhere);
            (label, text)
        }));
        let hit = DeepHit {
            hit,
            secret: entry.secret,
            places,
            more: report.more,
            partial,
        };
        send(to.out, Event::Hit(Box::new(hit))).await
    }

    /// Hat die Mail Anhänge, die nicht als eigene Einträge in der Ablage liegen? Dann
    /// kommen sie in dieser Suche nicht vor, ebenso wenig außerhalb des gewählten Orts.
    /// So ist es etwa bei weitergeleiteten Mails im Anhang oder zu wenig Platz.
    /// `attachments` zählt nur, was auch mit der Mail zusammen nicht gelesen ist.
    async fn loose_attachments(&self, mail: i64, attachments: u32) -> Result<bool, Stop> {
        if attachments == 0 {
            return Ok(false);
        }
        let (user, scope) = (self.ticket.user(), self.scope);
        let searched = self.ask(move |c| {
            let sql = format!(
                "SELECT s.kind = 'private' FROM entries e JOIN spaces s ON s.id = e.space_id \
                 WHERE e.parent_id = ?2 AND e.space_id IN ({})",
                spaces::READABLE_IDS_SQL
            );
            let mut stmt = c.prepare(&sql)?;
            let private = stmt.query_map(params![user, mail], |r| r.get(0))?;
            let private: Vec<bool> = private.collect::<Result<_, _>>()?;
            Ok(private.into_iter().filter(|p| scope.covers(*p)).count())
        });
        Ok(searched.await? < usize::try_from(attachments).unwrap_or(usize::MAX))
    }

    async fn content(
        &self,
        entry: &Entry,
        whole_mail: bool,
        request: &Request,
        to: &Progress<'_>,
    ) -> Result<Report, Unread> {
        let mode = match mode(entry).ok_or(Unread::Kind)? {
            "msg" if whole_mail => "mail",
            m => m,
        };
        let blob = entry.blob.ok_or(Unread::Content)?;
        if blob.size > MAX_FILE {
            return Err(Unread::Size);
        }
        let request = request.encode().ok_or(Unread::Effort)?;
        let file = self.db.blobs().read_all(&blob).await.map_err(|e| {
            tracing::warn!(error = %e, "Tiefensuche: Datei nicht lesbar");
            Unread::Content
        })?;
        let until = Instant::now() + TIME;
        let reader = &self.reader;
        let read = async |mode, failed: &[u32]| {
            reader.read(mode, failed, &request, &file, until, to).await
        };
        match mode {
            "mail" => {}
            "pdf" => {
                return match read(mode, &[]).await.result() {
                    // Die Textebene eines PDFs kann kaputt sein oder ihren Leser
                    // überfordern, obwohl es sich anzeigen lässt.
                    Err(Unread::Content | Unread::Effort) => read("scan", &[]).await.result(),
                    r => r,
                };
            }
            _ => return read(mode, &[]).await.result(),
        }
        // Scheitert `kb-ocr` an einem Anhang, kommen die übrigen ohne ihn dran.
        let (mut failed, mut best) = (Vec::new(), None::<Report>);
        loop {
            let now = read(mode, &failed).await;
            if let Some(r) = now.report
                && best
                    .as_ref()
                    .is_none_or(|b| r.places.len() >= b.places.len())
            {
                best = Some(r);
            }
            let Err(why) = now.end else {
                return best.ok_or(Unread::Effort);
            };
            if now.part == 0 || failed.len() >= RETRIES || Instant::now() >= until {
                return best.ok_or(why);
            }
            failed.push(now.part);
        }
    }
}

/// Höchstens eine Suche je Konto.
pub static OWN: crate::slots::Slots = crate::slots::Slots::new(Semaphore::MAX_PERMITS, 1);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        entries::{Details, NewFile},
        extract::tests::{extractor, minimal_pdf},
        keys::MasterKey,
        notes, parts,
        session::{self, Lifetime},
        spaces::Change,
        users,
    };

    const LIFE: Lifetime = Lifetime {
        idle: 3600,
        absolute: 86400,
    };

    struct World {
        dir: tempfile::TempDir,
        db: Db,
        anna: i64,
        bob: i64,
        common: i64,
        own: i64,
    }

    async fn world() -> World {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path(), &MasterKey::from_derived(&[8; 32])).unwrap();
        let (anna, bob, common, own) = db
            .call(|c| {
                let anna = users::create(c, "anna", "Anna", "$argon2id$dummy-hash-xx", false)?;
                let bob = users::create(c, "bob", "Bob", "$argon2id$dummy-hash-xx", false)?;
                let own = c.query_row(
                    "SELECT id FROM spaces WHERE kind = 'private' AND owner_id = ?1",
                    [anna],
                    |r| r.get(0),
                )?;
                Ok((anna, bob, spaces::common_id(c)?, own))
            })
            .await
            .unwrap();
        World {
            dir,
            db,
            anna,
            bob,
            common,
            own,
        }
    }

    async fn store(w: &World, space: i64, name: &str, secret: bool, data: &[u8]) -> i64 {
        let details = Details {
            secret,
            ..Details::default()
        };
        let f = NewFile {
            space_id: space,
            title: name.into(),
            file_name: Some(name.into()),
            media_type: entries::sniff(data).map(Into::into),
            place: Some(details),
            parent: None,
        };
        let added = entries::store_file(&w.db, w.anna, f, data, 100_000).await;
        added.unwrap().unwrap().id
    }

    async fn ticket(w: &World, user: i64) -> Ticket {
        w.db.call(move |c| {
            let token = session::create(c, user, "10.0.0.1", "A")?;
            let origin = session::Origin::Person;
            Ok(session::lookup(c, &token, LIFE, origin)?
                .unwrap()
                .ticket(LIFE))
        })
        .await
        .unwrap()
    }

    fn reader() -> Reader {
        fake(extractor().bin.with_file_name("kb-ocr"))
    }

    fn fake(bin: PathBuf) -> Reader {
        Reader {
            bin,
            ready: true,
            silence: SILENCE,
        }
    }

    /// Skript anstelle von `kb-ocr`.
    fn script(w: &World, name: &str, text: &str) -> Reader {
        use std::os::unix::fs::PermissionsExt;
        let bin = w.dir.path().join(name);
        std::fs::write(&bin, format!("#!/bin/sh\n{text}\n")).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
        fake(bin)
    }

    async fn search(w: &World, user: i64, q: &str, scope: Scope) -> Vec<Event> {
        let job = Job {
            db: w.db.clone(),
            reader: reader(),
            ticket: ticket(w, user).await,
            words: search::parse(q).unwrap(),
            scope,
        };
        let (tx, mut rx) = mpsc::channel(1);
        tokio::spawn(job.run(tx));
        let mut all = Vec::new();
        while let Some(e) = rx.recv().await {
            all.push(e);
        }
        all
    }

    fn hits(events: &[Event]) -> Vec<&DeepHit> {
        let mut out = Vec::new();
        for e in events {
            if let Event::Hit(h) = e {
                out.push(&**h);
            }
        }
        out
    }

    fn titles(events: &[Event]) -> Vec<&str> {
        let mut t: Vec<_> = hits(events).iter().map(|h| &*h.hit.title).collect();
        t.sort_unstable();
        t
    }

    #[tokio::test]
    async fn reads_what_the_normal_search_must_not() {
        let w = world().await;
        let text = "Der Zählerstand beträgt 4711.";
        store(&w, w.common, "geheim.txt", true, text.as_bytes()).await;
        store(
            &w,
            w.common,
            "blatt.pdf",
            false,
            &minimal_pdf("Zaehlerstand 4711"),
        )
        .await;
        store(&w, w.own, "privat.txt", false, b"Zaehlerstand privat 4711").await;
        store(&w, w.common, "anderes.txt", false, b"nichts davon").await;
        store(&w, w.common, "brief.docx", false, b"PK\x03\x04\0\0\0\0").await;
        store(
            &w,
            w.common,
            "zaehlerstand-4711.docx",
            false,
            b"PK\x03\x04\0\0\0\x01",
        )
        .await;
        let (anna, common) = (w.anna, w.common);
        let note = w.db.call(move |c| {
            Ok(notes::create(c, anna, common, "Notiz", "Zählerstand war 4711")?.is_ok())
        });
        assert!(note.await.unwrap());

        let found = search(&w, w.anna, "Zählerstand 4711", Scope::Shared).await;
        assert!(matches!(found.last(), Some(Event::End)), "{found:?}");
        let shared = ["Notiz", "blatt", "geheim", "zaehlerstand-4711"];
        let names = |e: &[Event]| -> Vec<String> {
            let stem = |t: &str| t.split('.').next().unwrap().to_owned();
            titles(e).into_iter().map(stem).collect()
        };
        assert_eq!(names(&found), shared);
        for h in hits(&found) {
            assert_eq!(h.secret, h.hit.title.starts_with("geheim"));
        }
        let pdf = hits(&found)
            .into_iter()
            .find(|h| h.hit.title.starts_with("blatt"));
        assert_eq!(pdf.unwrap().places[0].0, "Seite 1");
        let unread = found
            .iter()
            .filter(|e| matches!(e, Event::Unread(_, _, Unread::Content)));
        assert_eq!(unread.count(), 2, "kaputte Word-Dateien");

        let mine = search(&w, w.anna, "Zählerstand 4711", Scope::Private).await;
        assert_eq!(names(&mine), ["privat"]);
        assert_eq!(hits(&search(&w, w.anna, "4711", Scope::All).await).len(), 5);
        // Fremdes Privates bleibt unsichtbar, auch in der Liste der ungelesenen.
        let bob = search(&w, w.bob, "4711", Scope::All).await;
        assert_eq!(names(&bob), shared);

        // Nichts davon steht danach in der Datenbank.
        let stored: i64 =
            w.db.call(|c| Ok(c.query_row("SELECT count(*) FROM texts", [], |r| r.get(0))?))
                .await
                .unwrap();
        assert_eq!(stored, 0);
    }

    #[tokio::test]
    async fn attachments_that_are_not_searched_are_named() {
        let w = world().await;
        let mail = parts::tests::mail(&[
            ("a.txt", b"Zaehlerstand 4711".to_vec()),
            ("b.docx", b"PK\x03\x04".to_vec()),
        ]);
        let secret = store(&w, w.common, "geheim.msg", true, &mail).await;
        // Derselbe Inhalt ohne Haken: Die Anhänge werden eigene Einträge.
        let split = store(&w, w.common, "offen.msg", false, &mail).await;
        assert_eq!(parts::fill(&w.db, &extractor()).await, 2);

        let unread = |found: &[Event]| -> Vec<(i64, Unread)> {
            let list = found.iter().filter_map(|e| match e {
                Event::Unread(id, _, why) => Some((*id, *why)),
                _ => None,
            });
            list.collect()
        };
        let found = search(&w, w.anna, "Zählerstand", Scope::Shared).await;
        let list = hits(&found);
        assert_eq!(list.len(), 2, "{found:?}");
        let inside = list.iter().find(|h| h.hit.id == secret).unwrap();
        assert!(inside.secret && inside.partial, "{inside:?}");
        assert_eq!(inside.places[0].0, "Anhang „a.txt“");
        let found = search(&w, w.anna, "Giraffe", Scope::Shared).await;
        assert!(unread(&found).contains(&(secret, Unread::Attachments)));
        // Steht das Wort in der Mail selbst, ist sie ein Treffer, aber kein vollständiger.
        let found = search(&w, w.anna, "Anhang", Scope::Shared).await;
        let partial: Vec<_> = hits(&found).iter().map(|h| (h.hit.id, h.partial)).collect();
        assert!(partial.contains(&(secret, true)), "{partial:?}");
        assert!(partial.contains(&(split, false)), "{partial:?}");
        // Ein Anhang liegt jetzt im privaten Bereich, gesucht wird nur im gemeinsamen.
        let own = w.own;
        w.db.call(move |c| {
            let sql = "UPDATE entries SET space_id = ?1, folder_id = NULL \
                       WHERE id = (SELECT max(id) FROM entries WHERE parent_id = ?2)";
            Ok(c.execute(sql, [own, split])?)
        })
        .await
        .unwrap();
        for (scope, missing) in [(Scope::Shared, true), (Scope::All, false)] {
            let found = unread(&search(&w, w.anna, "Zählerstand", scope).await);
            assert_eq!(found.contains(&(split, Unread::Attachments)), missing);
        }
    }

    #[tokio::test]
    async fn places_in_office_files_and_tiffs_are_named() {
        let w = world().await;
        let doc = include_bytes!("../../kb-ocr/tests/brief.doc").to_vec();
        let mail = parts::tests::mail(&[("b.doc", doc.clone())]);
        store(&w, w.common, "post.msg", true, &mail).await;
        store(&w, w.common, "Brief.DOC", true, &doc).await;
        let xls = include_bytes!("../../kb-ocr/tests/tabelle.xls");
        store(&w, w.common, "tabelle.xls", false, xls).await;
        let tiff = include_bytes!("../../kb-ocr/tests/seiten.tif");
        store(&w, w.common, "seiten.tif", false, tiff).await;
        store(&w, w.common, "folien.pptx", false, b"PK\x03\x04").await;

        let found = search(&w, w.anna, "Zählerstand", Scope::Shared).await;
        let mut labels: Vec<_> = hits(&found)
            .iter()
            .map(|h| (h.partial, &*h.places[0].0))
            .collect();
        labels.sort_unstable();
        let want = ["Anhang „b.doc“, Bild", "Bild", "Bild", "Seite 1"];
        assert_eq!(labels, want.map(|l| (false, l)));
        let unread =
            |e: &&Event| matches!(e, Event::Unread(_, t, Unread::Kind) if t == "folien.pptx");
        assert_eq!(found.iter().filter(unread).count(), 1, "{found:?}");
        let found = search(&w, w.anna, "Stromrechnung 7.3.2025", Scope::Shared).await;
        assert_eq!(hits(&found)[0].places[0].0, "Tabelle „Kosten“");
    }

    #[tokio::test]
    async fn a_secret_mail_is_read_with_its_attachments() {
        let w = world().await;
        let scan = include_bytes!("../../kb-ocr/tests/scan.png").to_vec();
        let inner = parts::tests::mail(&[("tief.txt", b"Nashorn".to_vec())]);
        let mail = parts::tests::mail(&[
            ("a.pdf", minimal_pdf("Giraffe im Anhang")),
            ("kaputt.pdf", b"%PDF-1.4 kaputt".to_vec()),
            ("b.png", scan),
            ("c.json", br#"{"Tier":"Giraffe"}"#.to_vec()),
            ("d.msg", inner),
        ]);
        let id = store(&w, w.common, "geheim.msg", true, &mail).await;
        // Die Wörter stehen in verschiedenen Anhängen.
        let found = search(&w, w.anna, "Giraffe Zählerstand", Scope::Shared).await;
        let list = hits(&found);
        assert_eq!(list.len(), 1, "{found:?}");
        assert!(list[0].partial, "der kaputte fehlt");
        let labels: Vec<_> = list[0].places.iter().map(|(l, _)| &**l).collect();
        for want in [
            "Anhang „a.pdf“, Seite 1",
            "Anhang „b.png“",
            "Anhang „c.json“",
        ] {
            assert!(labels.contains(&want), "{labels:?}");
        }
        // Nach einem Absturz zählt vom PDF erst das Bild, dann nur die Textebene.
        let request = Request {
            words: search::parse("Giraffe Zählerstand").unwrap(),
            needed: vec![true; 2],
        };
        let (tx, _rx) = mpsc::channel(99);
        let to = Progress {
            out: &tx,
            done: 0,
            total: 1,
        };
        let (bytes, until) = (request.encode().unwrap(), Instant::now() + TIME);
        for (failed, found) in [(vec![1, 1], true), (vec![1, 1, 1], false)] {
            let reader = reader();
            let got = reader.read("mail", &failed, &bytes, &mail, until, &to);
            let report = got.await.report.unwrap();
            let pdf = report.places.iter().any(|p| p.part == "a.pdf");
            assert_eq!((report.hit, pdf), (true, found), "{failed:?}");
        }
        // Anhänge der angehängten Mail bleiben ungelesen, und das steht da.
        let found = search(&w, w.anna, "Nashorn", Scope::Shared).await;
        assert!(hits(&found).is_empty());
        let named = |e: &Event| matches!(e, Event::Unread(n, _, Unread::Attachments) if *n == id);
        assert!(found.iter().any(named), "{found:?}");
        // Nichts davon ist jetzt ein Eintrag.
        let count =
            w.db.call(|c| Ok(c.query_row("SELECT count(*) FROM entries", [], |r| r.get(0))?));
        let count: i64 = count.await.unwrap();
        assert_eq!(count, 1);
    }

    #[tokio::test]
    async fn a_pdf_whose_text_layer_hangs_is_read_as_a_picture() {
        let w = world().await;
        let id = store(&w, w.common, "a.pdf", false, &minimal_pdf("Katze")).await;
        let found = Message::Found(Report {
            hit: true,
            complete: true,
            ..Report::default()
        });
        std::fs::write(w.dir.path().join("m"), found.encode().unwrap()).unwrap();
        let dir = w.dir.path().display();
        let (tx, mut rx) = mpsc::channel(10);
        let to = Progress {
            out: &tx,
            done: 0,
            total: 1,
        };
        // Absturz, und ein Leser, der hängt: Beides endet nicht mit der ganzen Zeit.
        for bad in ["kill -ABRT $$", "exec /bin/sleep 60"] {
            let text = format!("[ $1 = scan ] && exec /bin/cat {dir}/m\n{bad}");
            let job = Job {
                db: w.db.clone(),
                reader: Reader {
                    silence: Duration::from_millis(300),
                    ..script(&w, "fake", &text)
                },
                ticket: ticket(&w, w.anna).await,
                words: search::parse("Katze").unwrap(),
                scope: Scope::All,
            };
            let now = Instant::now();
            assert!(job.file(id, vec![true], &to).await.is_ok());
            assert!(matches!(rx.try_recv(), Ok(Event::Hit(_))), "{bad}");
            assert!(now.elapsed() < Duration::from_secs(30));
        }
        // Wer sich bei jeder Seite meldet, darf insgesamt länger brauchen.
        std::fs::write(w.dir.path().join("l"), Message::Layer.encode().unwrap()).unwrap();
        let beat = format!("/bin/cat {dir}/l; /bin/sleep 0.6; ").repeat(3);
        let slow = Reader {
            silence: Duration::from_secs(1),
            ..script(&w, "langsam", &format!("{beat}/bin/cat {dir}/m"))
        };
        let until = Instant::now() + TIME;
        let got = slow.read("pdf", &[], b"", b"", until, &to).await;
        assert!(got.end.is_ok() && got.report.is_some());
    }

    #[tokio::test]
    async fn one_bad_attachment_does_not_hide_the_others() {
        let w = world().await;
        let mail = parts::tests::mail(&[("a.pdf", minimal_pdf("Katze"))]);
        let id = store(&w, w.common, "geheim.msg", true, &mail).await;
        let found = |complete| {
            Message::Found(Report {
                hit: true,
                complete,
                attachments: u32::from(complete),
                ..Report::default()
            })
        };
        let start = [found(false), Message::Part(2)].map(|m| m.encode().unwrap());
        std::fs::write(w.dir.path().join("start"), start.concat()).unwrap();
        std::fs::write(w.dir.path().join("m"), found(true).encode().unwrap()).unwrap();
        let dir = w.dir.path().display();
        // Anhang 2 scheitert auch als Bild; erst ohne ihn geht es bis zum Ende.
        let text = format!(
            "echo \"$3\" >> {dir}/tries\n[ \"$3\" = 2,2 ] && exec /bin/cat {dir}/m\n\
             /bin/cat {dir}/start\nkill -ABRT $$"
        );
        let job = Job {
            db: w.db.clone(),
            reader: script(&w, "fake", &text),
            ticket: ticket(&w, w.anna).await,
            words: search::parse("Katze").unwrap(),
            scope: Scope::All,
        };
        let (tx, mut rx) = mpsc::channel(10);
        let to = Progress {
            out: &tx,
            done: 0,
            total: 1,
        };
        assert!(job.file(id, vec![true], &to).await.is_ok());
        let Ok(Event::Hit(hit)) = rx.try_recv() else {
            panic!("kein Treffer");
        };
        assert!(hit.partial);
        let tries = std::fs::read_to_string(w.dir.path().join("tries")).unwrap();
        assert_eq!(tries, "\n2\n2,2\n");
    }

    #[tokio::test]
    async fn notes_are_found_by_parts_and_beyond_one_page() {
        let w = world().await;
        let (anna, common, own) = (w.anna, w.common, w.own);
        w.db.call(move |c| {
            for i in 0..30 {
                let title = format!("Gemeinsam {i}");
                notes::create(c, anna, common, &title, "Stromrechnung")?.unwrap();
            }
            Ok(notes::create(c, anna, own, "Privat", "Die Stromrechnung ist da")?.is_ok())
        })
        .await
        .unwrap();
        let found = search(&w, w.anna, "rechnung", Scope::Shared).await;
        assert_eq!(hits(&found).len(), 30);
        let found = search(&w, w.anna, "rechnung", Scope::Private).await;
        assert_eq!(titles(&found), ["Privat"]);
        assert_eq!(hits(&found)[0].places.len(), 1);
    }

    #[tokio::test]
    async fn a_third_search_waits() {
        let w = world().await;
        let both = READING.acquire_many(2).await.unwrap();
        let job = Job {
            db: w.db.clone(),
            reader: reader(),
            ticket: ticket(&w, w.anna).await,
            words: search::parse("Katze").unwrap(),
            scope: Scope::All,
        };
        let (tx, mut rx) = mpsc::channel(10);
        tokio::spawn(job.run(tx));
        assert!(matches!(rx.recv().await, Some(Event::Waiting)));
        assert!(rx.try_recv().is_err());
        drop(both);
        assert!(matches!(rx.recv().await, Some(Event::Progress(0, 0, None))));
        assert!(matches!(rx.recv().await, Some(Event::End)));
    }

    #[tokio::test]
    async fn rights_are_checked_again_after_reading() {
        let w = world().await;
        let id = store(&w, w.common, "a.txt", false, b"Katze").await;
        let t = ticket(&w, w.bob).await;
        let job = Job {
            db: w.db.clone(),
            reader: reader(),
            ticket: t,
            words: search::parse("Katze").unwrap(),
            scope: Scope::All,
        };
        let (tx, mut rx) = mpsc::channel(10);
        let to = Progress {
            out: &tx,
            done: 0,
            total: 1,
        };
        assert!(job.file(id, vec![true], &to).await.is_ok());
        assert!(matches!(rx.try_recv(), Ok(Event::Hit(_))));
        let (common, bob) = (w.common, w.bob);
        w.db.call(move |c| spaces::change_member(c, common, Change::Remove(bob)))
            .await
            .unwrap()
            .unwrap();
        assert!(job.file(id, vec![true], &to).await.is_ok());
        assert!(rx.try_recv().is_err());
        // Ohne Sitzung endet die ganze Suche.
        w.db.call(|c| Ok(c.execute("DELETE FROM sessions", [])?))
            .await
            .unwrap();
        assert!(job.file(id, vec![true], &to).await.is_err());
    }

    #[tokio::test]
    async fn a_file_renamed_while_others_are_read_must_still_match() {
        let w = world().await;
        // (Name vorher, Inhalt, Suche, Name nachher, bleibt ein Treffer)
        for (name, text, q, renamed, want) in [
            ("Zebra", "nichts davon", "Zebra", "Plan", false),
            ("Zebra", "Ein Zebra im Zoo", "Zebra", "Plan", true),
            ("Zebra", "Giraffe", "Zebra Giraffe", "Plan", false),
            ("Zebra", "Giraffe", "Zebra Giraffe", "Das Zebra", true),
            ("Zebra", "Zebra, Giraffe", "Zebra Giraffe", "Plan", true),
            (
                "Zebra Giraffe",
                "Zebra",
                "Zebra Giraffe",
                "Plan Giraffe",
                true,
            ),
        ] {
            let case = format!("{name} / {text} / {q} / {renamed}");
            let file = format!("{name}.txt");
            let id = store(&w, w.common, &file, false, text.as_bytes()).await;
            let words = search::parse(q).unwrap();
            let (anna, asked) = (w.anna, words.clone());
            let planned = w.db.call(move |c| plan(c, anna, &asked, Scope::All));
            let planned = planned.await.unwrap();
            let needed: Vec<bool> = planned.known.iter().map(|k| !k.contains(&id)).collect();
            assert!(needed.contains(&false), "{case}");
            w.db.call(move |c| {
                let sql = "UPDATE entries SET title = ?2, file_name = ?2 || '.txt' WHERE id = ?1";
                Ok(c.execute(sql, params![id, renamed])?)
            })
            .await
            .unwrap();
            let job = Job {
                db: w.db.clone(),
                reader: reader(),
                ticket: ticket(&w, w.anna).await,
                words,
                scope: Scope::All,
            };
            let (tx, mut rx) = mpsc::channel(10);
            let to = Progress {
                out: &tx,
                done: 0,
                total: 1,
            };
            assert!(job.file(id, needed, &to).await.is_ok());
            drop(tx);
            let mut events = Vec::new();
            while let Some(e) = rx.recv().await {
                events.push(e);
            }
            let want: &[&str] = if want { &[renamed] } else { &[] };
            assert_eq!(titles(&events), want, "{case}");
            assert_eq!(events.len(), want.len(), "{case}");
        }
    }

    #[tokio::test]
    async fn leaving_ends_the_process() {
        use std::os::unix::fs::PermissionsExt;
        let w = world().await;
        store(&w, w.common, "a.txt", false, b"Katze").await;
        // Meldet seine Nummer über eine Datei und antwortet nie.
        let (bin, pid) = (w.dir.path().join("fake"), w.dir.path().join("pid"));
        let script = format!(
            "#!/bin/sh\necho $$ > {}\nexec /bin/sleep 60\n",
            pid.display()
        );
        std::fs::write(&bin, script).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
        let job = Job {
            db: w.db.clone(),
            reader: fake(bin),
            ticket: ticket(&w, w.anna).await,
            words: search::parse("Katze").unwrap(),
            scope: Scope::All,
        };
        let (tx, _rx) = mpsc::channel(100);
        let task = tokio::spawn(job.run(tx));
        let wait = async |f: &dyn Fn() -> bool| {
            for _ in 0..400 {
                if f() {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            false
        };
        let number = || std::fs::read_to_string(&pid).unwrap_or_default();
        assert!(wait(&|| number().ends_with('\n')).await);
        let proc = PathBuf::from(format!("/proc/{}", number().trim()));
        assert!(proc.exists());
        task.abort();
        assert!(wait(&|| !proc.exists()).await, "Prozess läuft weiter");
    }

    #[tokio::test]
    async fn what_was_found_survives_the_time_limit() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let found = Report {
            hit: true,
            ..Report::default()
        };
        let message = Message::Found(found.clone()).encode().unwrap();
        std::fs::write(dir.path().join("m"), message).unwrap();
        let (tx, _rx) = mpsc::channel(1);
        let to = Progress {
            out: &tx,
            done: 0,
            total: 1,
        };
        for (name, script, want) in [
            (
                "meldet",
                "/bin/cat \"$0.m\"; exec /bin/sleep 60",
                Some(found),
            ),
            ("schweigt", "exec /bin/sleep 60", None),
        ] {
            let bin = dir.path().join(name);
            std::fs::copy(dir.path().join("m"), dir.path().join(format!("{name}.m"))).unwrap();
            std::fs::write(&bin, format!("#!/bin/sh\n{script}\n")).unwrap();
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o700)).unwrap();
            let reader = fake(bin);
            // Mehr, als in die Leitung passt: Auch ein hängendes Schreiben endet.
            let file = vec![0; 1 << 20];
            let until = Instant::now() + Duration::from_secs(1);
            let got = reader.read("pdf", &[], b"", &file, until, &to).await;
            assert_eq!(got.report, want, "{name}");
        }
    }
}
