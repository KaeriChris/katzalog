//! Einzelner Eintrag: Ansicht, Umbenennen, Verschieben,
//! Löschen sowie Auslieferung von Datei und Vorschau.
//!
//! Rechte kommen nur über `entries`/`spaces`; ein Eintrag ohne Leserecht
//! verhält sich wie einer, den es nicht gibt (404).
//!
//! Auslieferung: Dateien immer als Download
//! (`Content-Disposition: attachment`, `application/octet-stream`), nie mit
//! dem gespeicherten Typ; Vorschauen sind vom Hilfsprozess neu kodierte PNGs.
//! Beide Antworten tragen eine eigene CSP mit `sandbox`, falls der Browser
//! sie doch einmal als Dokument öffnet.

use std::{collections::HashMap, sync::Arc};

use askama::Template;
use axum::{
    Extension, Form,
    body::Body,
    extract::{Path, Query, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
};
use rusqlite::OptionalExtension;
use serde::Deserialize;
use tokio::sync::Semaphore;

use crate::{
    app::AppState,
    conflicts::{self, Choice},
    db::DbError,
    download,
    entries::{self, Entry, Kind, PREVIEW_TYPES},
    extract::{Kind as TextKind, Preview},
    fields,
    folders::{self, Refusal},
    links::{self, UsedBy},
    notiz::DeleteForm,
    pages::{self, Layout, Section},
    parts::{self, Why},
    previews,
    session::Current,
    spaces::{self, Denied, Role},
    texts, token,
};

/// CSP für ausgelieferte Dateien und Bilder: nichts ausführen, nichts laden.
pub const FILE_CSP: &str = "default-src 'none'; sandbox";
/// Gleichzeitige Mail-Ansichten (je ein Hilfsprozess); eigene Grenze, damit
/// sie Downloads nicht blockieren.
static MAIL_VIEWS: Semaphore = Semaphore::const_new(2);
/// Größte PDF-Datei, die im Browser angezeigt wird (pdf.js hält sie ganz im Speicher).
const PDF_VIEW_MAX: u64 = 64 * 1024 * 1024;
/// Größte JSON-Datei für die Baumansicht (`JSON.parse` blockiert den Tab).
const JSON_VIEW_MAX: u64 = 4 * 1024 * 1024;

/// Ansicht im Browser. Die Datei kommt über denselben Download wie
/// „Herunterladen“; angezeigt wird sie von `viewer.mjs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Viewer {
    /// Keine Ansicht für diese Art.
    None,
    /// PDF über pdf.js, Seiten als Bilder.
    Pdf,
    /// JSON als aufklappbarer Baum.
    Json,
    /// Art passt, aber die Datei ist zu groß für die Ansicht.
    TooLarge,
}

impl Viewer {
    /// Wählt die Ansicht nach erkannter Art, Dateiname und Größe.
    pub fn for_file(media_type: Option<&str>, file_name: Option<&str>, size: u64) -> Self {
        let (kind, max) = match texts::kind_for(media_type, file_name) {
            Some(TextKind::Pdf) => (Self::Pdf, PDF_VIEW_MAX),
            Some(TextKind::Json) => (Self::Json, JSON_VIEW_MAX),
            _ => return Self::None,
        };
        if size > max { Self::TooLarge } else { kind }
    }

    /// Wert für `data-viewer`.
    pub fn name(self) -> &'static str {
        match self {
            Self::Pdf => "pdf",
            Self::Json => "json",
            Self::None | Self::TooLarge => "",
        }
    }
}

/// Anzeige eines Eintrags.
#[derive(Debug)]
pub struct EntryView {
    id: i64,
    title: String,
    file_name: Option<String>,
    media_type: String,
    size: String,
    space_id: i64,
    space_name: String,
    created: String,
    updated: Option<String>,
    author: Option<String>,
    /// Bild mit (möglicher) Vorschau.
    image: bool,
    /// Ansicht im Browser.
    viewer: Viewer,
    /// Outlook-Nachricht: druckbare Mail-Ansicht.
    mail: bool,
}

/// Bereich als Ziel für „Verschieben“.
#[derive(Debug)]
pub struct MoveTarget {
    id: i64,
    name: String,
}

#[derive(Template)]
#[template(path = "eintrag.html")]
struct EntryPage {
    layout: Layout,
    csrf: String,
    e: EntryView,
    place: Place,
    text: texts::State,
    /// Textauszug zeigen (bei lesbarem JSON zeigt der Baum mehr).
    show_text: bool,
    can_write: bool,
    targets: Vec<MoveTarget>,
    /// Nachricht und Anhänge.
    related: parts::Related,
    /// Anhänge fehlen noch.
    parts_hint: Option<&'static str>,
    /// Tags mit kodierter Adresse.
    tags: Vec<String>,
    /// Ziel der Tag-Formulare.
    tags_action: String,
    /// Karten, die diese Datei verwenden.
    used_by: UsedBy,
    /// Vorschläge für neue Tags.
    suggestions: Vec<String>,
    notice: Option<&'static str>,
    error: Option<&'static str>,
}

impl EntryPage {
    /// Ziel der Antwort auf „Welche Regel soll gelten?“.
    fn answer_action(&self) -> String {
        crate::regel_konflikte::action(self.e.id)
    }
}

/// Größe für die Anzeige, z. B. „1,4 MB“.
pub fn human_size(n: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut unit = 0;
    let mut tenths = u128::from(n) * 10;
    while tenths >= 10_240 && unit + 1 < UNITS.len() {
        tenths /= 1024;
        unit += 1;
    }
    let unit = UNITS.get(unit).copied().unwrap_or("B");
    if unit == "B" {
        format!("{n} B")
    } else {
        format!("{},{} {unit}", tenths / 10, tenths % 10)
    }
}

/// Anzeigename eines Bereichs.
pub fn space_label(private: bool, name: &str) -> String {
    if private {
        "Privat".into()
    } else {
        name.to_owned()
    }
}

/// Meldung nach einer Aktion (`?ok=`).
#[derive(Debug, Deserialize)]
pub struct Notice {
    ok: Option<String>,
}

fn notice_text(key: Option<&str>) -> Option<&'static str> {
    match key? {
        "titel" => Some("Titel gespeichert."),
        "bereich" => Some("Verschoben."),
        "eingeordnet" => Some("Eingeordnet."),
        "ordner" => Some("In den Ordner gelegt."),
        "inhalt-an" => Some("Inhaltssuche aktiviert. Der Text wird im Hintergrund gelesen."),
        "inhalt-aus" => Some("Inhaltssuche deaktiviert. Der gespeicherte Text ist gelöscht."),
        "tags" => Some("Tags gespeichert."),
        "regeln" => Some("Regeln werden im Hintergrund angewendet. Seite gleich neu laden."),
        k => crate::regel_konflikte::notice_text(k),
    }
}

fn denied(state: &AppState, current: &Current, d: Denied) -> Response {
    pages::denied(
        state,
        current,
        d,
        "Diesen Eintrag gibt es nicht, oder du hast keinen Zugriff.",
        pages::NEEDS_WRITE,
    )
}

fn db_error(e: &DbError) -> Response {
    tracing::error!(error = %e, "Eintrag: DB-Fehler");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

/// Daten für die Seite: Eintrag, eigene Rolle, Bereichsname, Ziele.
struct Loaded {
    entry: Entry,
    space: spaces::Space,
    author: Option<String>,
    text: texts::State,
    targets: Vec<MoveTarget>,
    place: Place,
    related: parts::Related,
    tags: Vec<String>,
    used_by: UsedBy,
    suggestions: Vec<String>,
}

/// Einordnung eines Eintrags.
#[derive(Debug, Default)]
pub struct Place {
    /// Alle Dokumentarten zur Auswahl.
    types: Vec<folders::DocType>,
    /// Gewählte Dokumentart.
    doc_type: Option<i64>,
    /// Datum des Dokuments.
    doc_date: String,
    /// Weg zum Ordner (leer: noch nicht eingeordnet).
    path: Vec<(i64, String)>,
    /// Eingeordnet?
    placed: bool,
    /// Ordner zur Auswahl: feste Stelle und freie Ordner darunter
    /// (Wert leer = direkt im Bereich).
    folders: Vec<(String, String)>,
    /// Es gibt mehr Ordner, als hier stehen.
    more_folders: bool,
    /// Aktueller Ordner als Formularwert.
    folder_value: String,
    /// „Ohne Auslesen“.
    secret: bool,
    /// Automatik ruht, weil „Ohne Auslesen“ entfernt wurde.
    paused: bool,
    /// Regeln setzen hier noch die Dokumentart (Ort nicht selbst gewählt).
    by_rules: bool,
    /// Offene Frage: welche Dokumentart gilt.
    choices: Vec<Choice>,
    /// Absender.
    sender: String,
    /// Beschreibung.
    note: String,
    /// Haken „Ohne Auslesen“ im Formular.
    secret_input: bool,
    /// Eigene Felder: Werte zum Lesen.
    values: Vec<fields::Value>,
    /// Eigene Felder als Formular.
    masks: Vec<fields::Mask>,
}

impl Place {
    fn refill(&mut self, d: Draft) {
        self.doc_type = d.doc_type;
        self.doc_date = d.doc_date;
        self.sender = d.sender;
        self.note = d.note;
        self.secret_input = d.secret;
        for m in &mut self.masks {
            m.current = d.doc_type == Some(m.doc_type);
        }
        fields::refill(&mut self.masks, &d.own);
    }

    fn is_type(&self, id: &i64) -> bool {
        self.doc_type == Some(*id)
    }
}

/// So viele freie Ordner bietet die Seite eines Eintrags direkt an; alle zeigt die
/// eigene Seite der Auswahl.
const SHOWN_FOLDERS: usize = 200;

/// Ordner zur Auswahl für einen Eintrag.
#[derive(Debug, Default)]
struct FolderChoices {
    /// Formularwert und voller Weg.
    list: Vec<(String, String)>,
    /// Gibt es weitere?
    more: bool,
}

fn path_label(c: &rusqlite::Connection, folder: Option<i64>) -> Result<String, DbError> {
    let Some(id) = folder else {
        return Ok(String::new());
    };
    let labels: Vec<_> = folders::path(c, id)?.into_iter().map(|f| f.label).collect();
    Ok(labels.join(" › "))
}

/// Der feste Ordner für den Eintrag und höchstens `limit` freie darunter. Der
/// jetzige Ordner steht immer dabei.
fn folder_choices(
    c: &rusqlite::Connection,
    e: &Entry,
    limit: usize,
) -> Result<FolderChoices, DbError> {
    let mut out = FolderChoices::default();
    if !e.filed {
        return Ok(out);
    }
    let year = folders::filing_year(c, e.doc_date.as_deref(), e.folder_id, e.created_at)?;
    let leaf = folders::find_leaf(c, e.space_id, e.doc_type_id, year)?;
    // Liegt der Eintrag noch in einem Ordner einer früheren Grundstruktur: auch
    // dessen Umgebung anbieten.
    let above = match e.folder_id {
        Some(f) => folders::path(c, f)?
            .iter()
            .rfind(|f| !f.is_free())
            .map(|f| f.id),
        None => None,
    };
    let old = (leaf != Some(above)).then_some(above);
    let mut choices: Vec<(Option<i64>, String)> = Vec::new();
    for (top, is_old) in leaf
        .map(|l| (l, false))
        .into_iter()
        .chain(old.map(|o| (o, true)))
    {
        let base = path_label(c, top)?;
        let room = limit.saturating_sub(choices.len());
        let (below, more) = folders::targets_below(c, e.space_id, top, room)?;
        out.more |= more;
        for (id, label) in below {
            // Der alte feste Ordner selbst ist kein Ziel mehr, außer als jetziger Ort.
            if is_old && id == above && id != e.folder_id {
                continue;
            }
            let shown = match (base.is_empty(), label.is_empty()) {
                (true, true) => "Direkt im Bereich".to_owned(),
                (false, true) => base.clone(),
                (true, false) => label,
                (false, false) => format!("{base} › {label}"),
            };
            choices.push((id, shown));
        }
    }
    if !choices.iter().any(|(id, _)| *id == e.folder_id) {
        choices.push((e.folder_id, path_label(c, e.folder_id)?));
    }
    out.list = choices
        .into_iter()
        .map(|(id, label)| (folder_value(id), label))
        .collect();
    if leaf.is_none() {
        let label = folders::leaf_label(c, e.doc_type_id, year)?;
        out.list
            .push((FIXED.to_owned(), format!("{label} (wird angelegt)")));
    }
    Ok(out)
}

/// Ordner als Formularwert; leer: direkt im Bereich.
fn folder_value(id: Option<i64>) -> String {
    id.map(|i| i.to_string()).unwrap_or_default()
}

fn load_place(c: &rusqlite::Connection, e: &Entry, can_write: bool) -> Result<Place, DbError> {
    let path = match e.folder_id {
        Some(f) => folders::path(c, f)?
            .into_iter()
            .map(|f| (f.id, f.label))
            .collect(),
        None => Vec::new(),
    };
    // Die Auswahl sieht nur, wer verschieben darf.
    let choices = if can_write {
        folder_choices(c, e, SHOWN_FOLDERS)?
    } else {
        FolderChoices::default()
    };
    let values = fields::of_entry(c, e.id)?;
    Ok(Place {
        masks: fields::masks(fields::by_type(c)?, e.doc_type_id, &values),
        values,
        types: folders::doc_types(c)?,
        doc_type: e.doc_type_id,
        doc_date: e.doc_date.clone().unwrap_or_default(),
        path,
        placed: e.filed,
        folders: choices.list,
        more_folders: choices.more,
        folder_value: folder_value(e.folder_id),
        secret: e.secret,
        secret_input: e.secret,
        paused: c.query_row(
            "SELECT auto_paused FROM entries WHERE id = ?1",
            [e.id],
            |r| r.get(0),
        )?,
        by_rules: crate::rules::sets_doc_type(c, e.id)?,
        choices: conflicts::choices(c, e.id)?,
        sender: e.sender.clone().unwrap_or_default(),
        note: e.note.clone().unwrap_or_default(),
    })
}

async fn load(db: &crate::db::Db, user: i64, id: i64) -> Result<Result<Loaded, Denied>, DbError> {
    db.call(move |c| {
        let entry = match entries::get(c, user, id, Role::Read)? {
            // Notizen haben eigene Seiten; weitere Arten gibt es noch nicht.
            Ok(e) if e.kind == Kind::File => e,
            Ok(_) => return Ok(Err(Denied::NotFound)),
            Err(d) => return Ok(Err(d)),
        };
        // Wer abgelegt hat; fehlt, wenn das Konto gelöscht wurde.
        let author = match entry.created_by {
            Some(uid) => c
                .query_row("SELECT display_name FROM users WHERE id = ?1", [uid], |r| {
                    r.get::<_, String>(0)
                })
                .optional()?,
            None => None,
        };
        let space = match spaces::require(c, user, entry.space_id, Role::Read)? {
            Ok(s) => s,
            Err(d) => return Ok(Err(d)),
        };
        let targets = spaces::list_for(c, user)?
            .into_iter()
            .filter(|s| s.role >= Role::Write && s.id != entry.space_id)
            .map(|s| MoveTarget {
                name: space_label(s.is_private(), &s.name),
                id: s.id,
            })
            .collect();
        let text = match texts::for_entry(c, user, id)? {
            Ok(t) => t,
            Err(d) => return Ok(Err(d)),
        };
        let place = load_place(c, &entry, space.role >= Role::Write)?;
        let related = parts::related(c, id)?;
        let tags = crate::tags::of_entry(c, id)?;
        let used_by = links::used_by(c, user, id)?;
        let suggestions = if space.role >= Role::Write {
            crate::tags::suggestions(c, user)?
        } else {
            Vec::new()
        };
        Ok(Ok(Loaded {
            entry,
            space,
            author,
            text,
            targets,
            place,
            related,
            tags,
            used_by,
            suggestions,
        }))
    })
    .await
}

/// Hinweis, warum Anhänge fehlen. Wie es um das Kontingent steht, erfährt nur
/// das Konto selbst.
fn parts_hint(why: Why, reader: i64) -> &'static str {
    match why {
        Why::Quota { user, .. } if user == reader => {
            "Die Anhänge sind noch nicht abgelegt, der Platz reicht dafür nicht. Deinen Stand zeigt die Seite „Konto“, bei der gemeinsamen Ablage hilft die Verwaltung. Sobald genug frei ist, holt die App das nach, wenn du diese Seite oder die Ablage öffnest."
        }
        _ => "Die Anhänge sind noch nicht abgelegt. Die App versucht es später erneut.",
    }
}

async fn show(
    state: &AppState,
    current: &Current,
    id: i64,
    notice: Option<&'static str>,
    error: Option<&'static str>,
    status: StatusCode,
) -> Response {
    show_with(state, current, id, notice, error, status, None).await
}

/// Wie [`show`]; mit `draft` stehen im Formular „Einordnen“ die abgewiesenen
/// Eingaben statt der gespeicherten Angaben.
async fn show_with(
    state: &AppState,
    current: &Current,
    id: i64,
    notice: Option<&'static str>,
    error: Option<&'static str>,
    status: StatusCode,
    draft: Option<Draft>,
) -> Response {
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let mut l = match load(&db, current.user.id, id).await {
        Ok(Ok(l)) => l,
        Ok(Err(d)) => return denied(state, current, d),
        Err(e) => return db_error(&e),
    };
    if let Some(d) = draft {
        l.place.refill(d);
    }
    // Fehlt der Text noch (z. B. nach einem Neustart), im Hintergrund nachholen.
    if l.text == texts::State::Pending {
        texts::fill_later(db.clone(), state.extractor.clone());
    }
    let e = l.entry;
    let waiting = e
        .blob
        .as_ref()
        .filter(|_| !e.secret)
        .and_then(|b| db.waiting_parts().why(id, &b.name));
    if waiting.is_some() {
        // Vielleicht ist inzwischen Platz; ob ja, prüft der Durchgang ohne zu lesen.
        parts::fill_later(db.clone(), state.extractor.clone());
    }
    let parts_hint = waiting.map(|w| parts_hint(w, current.user.id));
    let image = e
        .media_type
        .as_deref()
        .is_some_and(|t| PREVIEW_TYPES.contains(&t));
    let can_write = l.space.role >= Role::Write;
    let size = e.blob.as_ref().map_or(0, |b| b.size);
    let viewer = Viewer::for_file(e.media_type.as_deref(), e.file_name.as_deref(), size);
    let kind = texts::kind_for(e.media_type.as_deref(), e.file_name.as_deref());
    let mail = kind == Some(TextKind::Msg);
    // Ohne erkannten Typ: Text und JSON nur nach der Endung (bestätigt wird der
    // Typ erst, wenn die Inhaltssuche den Text liest).
    let media_type = e.media_type.unwrap_or_else(|| match kind {
        Some(TextKind::Text) => "text/plain (nach Endung)".into(),
        Some(TextKind::Json) => "application/json (nach Endung)".into(),
        _ => "unbekannt".into(),
    });
    let view = EntryView {
        id: e.id,
        title: e.title,
        file_name: e.file_name,
        media_type,
        size: e.blob.map(|b| human_size(b.size)).unwrap_or_default(),
        space_id: l.space.id,
        space_name: space_label(l.space.is_private(), &l.space.name),
        created: token::format_utc(e.created_at),
        updated: (e.updated_at != e.created_at).then(|| token::format_utc(e.updated_at)),
        author: l.author,
        image,
        viewer,
        mail,
    };
    pages::render_status(
        &EntryPage {
            layout: Layout::new(state, Some(Section::Ablage), current),
            csrf: current.csrf.clone(),
            e: view,
            place: l.place,
            related: l.related,
            parts_hint,
            tags: l.tags,
            tags_action: format!("/eintrag/{id}/tags"),
            used_by: l.used_by,
            suggestions: l.suggestions,
            show_text: !(viewer == Viewer::Json && matches!(l.text, texts::State::Ready { .. })),
            text: l.text,
            can_write,
            targets: if can_write { l.targets } else { Vec::new() },
            notice,
            error,
        },
        status,
    )
}

/// Seite eines Eintrags.
pub async fn page(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Query(q): Query<Notice>,
) -> Response {
    // Notizen und Karten haben eigene Seiten.
    if let Some(db) = state.store.db() {
        let uid = current.user.id;
        if let Ok(Ok(e)) = db.call(move |c| entries::get(c, uid, id, Role::Read)).await
            && let Some(path) = match e.kind {
                Kind::Note => Some("notiz"),
                Kind::Card => Some("karte"),
                Kind::File | Kind::Mail => None,
            }
        {
            return Redirect::to(&format!("/{path}/{id}")).into_response();
        }
    }
    show(
        &state,
        &current,
        id,
        notice_text(q.ok.as_deref()),
        None,
        StatusCode::OK,
    )
    .await
}

/// Formular: neuer Titel.
#[derive(Debug, Deserialize)]
pub struct TitleForm {
    csrf: String,
    title: String,
}

/// Formular: Zielbereich.
#[derive(Debug, Deserialize)]
pub struct MoveForm {
    csrf: String,
    space: i64,
}

/// Ergebnis einer Änderung als Antwort.
fn after_change(
    state: &AppState,
    current: &Current,
    id: i64,
    res: Result<Result<(), Denied>, DbError>,
    ok: &str,
) -> Result<Response, Response> {
    match res {
        Ok(Ok(())) => Ok(Redirect::to(&format!("/eintrag/{id}?ok={ok}")).into_response()),
        Ok(Err(d)) => Err(denied(state, current, d)),
        Err(e) => Err(db_error(&e)),
    }
}

/// Titel ändern.
pub async fn rename(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(form): Form<TitleForm>,
) -> Response {
    if !current.csrf_ok(&form.csrf) {
        return pages::csrf_failed(&state);
    }
    let Some(title) = entries::normalize_title(&form.title) else {
        return show(
            &state,
            &current,
            id,
            None,
            Some("Der Titel braucht 1 bis 200 Zeichen ohne Steuerzeichen."),
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    };
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let uid = current.user.id;
    let res = db.call(move |c| entries::rename(c, uid, id, &title)).await;
    after_change(&state, &current, id, res, "titel").unwrap_or_else(|r| r)
}

/// In einen anderen Bereich verschieben.
pub async fn move_to(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(form): Form<MoveForm>,
) -> Response {
    if !current.csrf_ok(&form.csrf) {
        return pages::csrf_failed(&state);
    }
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let (uid, target) = (current.user.id, form.space);
    let live = db.clone();
    let res = db
        .call(move |c| entries::move_to(c, uid, id, target, live.quota()))
        .await;
    let res = match res {
        Ok(Err(entries::Refused::Full(full))) => {
            let status = StatusCode::UNPROCESSABLE_ENTITY;
            return show(&state, &current, id, None, Some(full.message()), status).await;
        }
        Ok(Err(entries::Refused::Denied(d))) => Ok(Err(d)),
        Ok(Ok(())) => Ok(Ok(())),
        Err(e) => Err(e),
    };
    after_change(&state, &current, id, res, "bereich").unwrap_or_else(|r| r)
}

/// Formular „Einordnen“.
#[derive(Debug, Deserialize)]
pub struct ClassifyForm {
    csrf: String,
    /// Dokumentart-ID; leer = ohne.
    #[serde(default)]
    doc_type: String,
    /// Datum `JJJJ-MM-TT`; leer = Ablagedatum.
    #[serde(default)]
    doc_date: String,
    /// Absender.
    #[serde(default)]
    sender: String,
    /// Beschreibung.
    #[serde(default)]
    note: String,
    /// „ja“ = „Ohne Auslesen“.
    #[serde(default)]
    secret: String,
    /// Übrige Felder, darunter die eigenen der Dokumentart.
    #[serde(flatten)]
    rest: HashMap<String, String>,
}

/// Eingaben aus [`ClassifyForm`], wie getippt.
#[derive(Debug, Clone)]
struct Draft {
    doc_type: Option<i64>,
    doc_date: String,
    sender: String,
    note: String,
    secret: bool,
    own: Vec<(i64, String)>,
}

/// Formular „In Ordner legen“.
#[derive(Debug, Deserialize)]
pub struct FolderForm {
    csrf: String,
    /// Ordner-ID; leer = direkt im Bereich, [`FIXED`] = fester Ordner.
    #[serde(default)]
    folder: String,
}

/// Formularwert für den festen Ordner, den es noch nicht gibt.
const FIXED: &str = "fest";

/// Leeres Feld = `None`, sonst eine Zahl; `Err` bei Unsinn.
fn optional_id(raw: &str) -> Result<Option<i64>, ()> {
    let t = raw.trim();
    if t.is_empty() {
        Ok(None)
    } else {
        t.parse().map(Some).map_err(|_| ())
    }
}

async fn after_place(
    state: &AppState,
    current: &Current,
    id: i64,
    res: Result<folders::Outcome<()>, DbError>,
    ok: &str,
) -> Response {
    match res {
        Ok(Ok(Ok(()))) => {
            tracing::info!(by = %current.user.username, entry = id, what = ok, "Eintrag eingeordnet");
            Redirect::to(&format!("/eintrag/{id}?ok={ok}")).into_response()
        }
        Ok(Ok(Err(r))) => refused(state, current, id, r).await,
        Ok(Err(d)) => denied(state, current, d),
        Err(e) => db_error(&e),
    }
}

async fn refused(state: &AppState, current: &Current, id: i64, r: Refusal) -> Response {
    show(
        state,
        current,
        id,
        None,
        Some(r.message()),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await
}

/// Dokumentart und Datum setzen; der Eintrag kommt in den passenden festen Ordner.
pub async fn classify(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(form): Form<ClassifyForm>,
) -> Response {
    if !current.csrf_ok(&form.csrf) {
        return pages::csrf_failed(&state);
    }
    let own: Vec<_> = form
        .rest
        .into_iter()
        .filter_map(|(name, value)| Some((fields::input_id(&name)?, value)))
        .collect();
    let draft = Draft {
        doc_type: optional_id(&form.doc_type).ok().flatten(),
        doc_date: form.doc_date.clone(),
        sender: form.sender.clone(),
        note: form.note.clone(),
        secret: form.secret == "ja",
        own: own.clone(),
    };
    let again = async |r: Refusal| {
        let status = StatusCode::UNPROCESSABLE_ENTITY;
        let error = Some(r.message());
        show_with(&state, &current, id, None, error, status, Some(draft)).await
    };
    let Ok(doc_type) = optional_id(&form.doc_type) else {
        return again(Refusal::UnknownType).await;
    };
    let details = match (
        folders::parse_date(&form.doc_date),
        entries::normalize_sender(&form.sender),
        entries::normalize_note(&form.note),
    ) {
        (Ok(doc_date), Ok(sender), Ok(note)) => entries::Details {
            doc_type,
            doc_date,
            folder: None,
            folder_year: None,
            secret: form.secret == "ja",
            sender,
            note,
            content_search: false,
            tags: Vec::new(),
            fields: Vec::new(),
        },
        (Err(r), _, _) | (_, Err(r), _) | (_, _, Err(r)) => {
            return again(r).await;
        }
    };
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let uid = current.user.id;
    let res = db
        .call(move |c| {
            // Erst die Rechte: Die Meldung zu einem Feld bekäme sonst auch, wer den
            // Eintrag gar nicht ändern darf.
            if let Err(d) = entries::get(c, uid, id, Role::Write)? {
                return Ok(Err(d));
            }
            let fields = match fields::check(c, Some(id), &own)? {
                Ok(f) => f,
                Err(r) => return Ok(Ok(Err(r))),
            };
            entries::classify(c, uid, id, &entries::Details { fields, ..details })
        })
        .await;
    if let Ok(Ok(Err(r))) = res {
        return again(r).await;
    }
    after_place(&state, &current, id, res, "eingeordnet").await
}

/// In einen Ordner unter der festen Stelle legen.
pub async fn move_to_folder(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(form): Form<FolderForm>,
) -> Response {
    if !current.csrf_ok(&form.csrf) {
        return pages::csrf_failed(&state);
    }
    let folder = if form.folder == FIXED {
        None
    } else {
        match optional_id(&form.folder) {
            Ok(f) => Some(f),
            Err(()) => return refused(&state, &current, id, Refusal::BadTarget).await,
        }
    };
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let uid = current.user.id;
    let res = db
        .call(move |c| match folder {
            Some(f) => entries::move_to_folder(c, uid, id, f),
            None => entries::move_to_fixed(c, uid, id),
        })
        .await;
    after_place(&state, &current, id, res, "ordner").await
}

#[derive(Template)]
#[template(path = "eintrag_ordner.html")]
struct FoldersPage {
    layout: Layout,
    csrf: String,
    id: i64,
    title: String,
    folders: Vec<(String, String)>,
    folder_value: String,
}

/// Auswahl aus allen Ordnern, wenn die Seite des Eintrags nicht alle zeigt.
pub async fn folders_page(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
) -> Response {
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let uid = current.user.id;
    let loaded = db
        .call(move |c| {
            Ok(match entries::get(c, uid, id, Role::Write)? {
                Ok(e) if e.kind == Kind::File => {
                    let choices = folder_choices(c, &e, usize::MAX)?;
                    Ok((e, choices.list))
                }
                Ok(_) => Err(Denied::NotFound),
                Err(d) => Err(d),
            })
        })
        .await;
    let (e, folders) = match loaded {
        Ok(Ok(v)) => v,
        Ok(Err(d)) => return denied(&state, &current, d),
        Err(e) => return db_error(&e),
    };
    pages::render(&FoldersPage {
        layout: Layout::new(&state, Some(Section::Ablage), &current),
        csrf: current.csrf.clone(),
        id,
        title: e.title,
        folders,
        folder_value: folder_value(e.folder_id),
    })
}

/// Löschen (mit Häkchen zur Bestätigung).
pub async fn delete(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(form): Form<DeleteForm>,
) -> Response {
    if !current.csrf_ok(&form.csrf) {
        return pages::csrf_failed(&state);
    }
    if !form.confirmed() {
        return show(
            &state,
            &current,
            id,
            None,
            Some("Bitte das Löschen mit dem Häkchen bestätigen."),
            StatusCode::UNPROCESSABLE_ENTITY,
        )
        .await;
    }
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let uid = current.user.id;
    match db.call(move |c| entries::delete(c, uid, id)).await {
        Ok(Ok(())) => {
            entries::collect_garbage_later(db);
            Redirect::to("/ablage?ok=geloescht").into_response()
        }
        Ok(Err(d)) => denied(&state, &current, d),
        Err(e) => db_error(&e),
    }
}

/// `Content-Disposition` nach RFC 6266: ASCII-Ersatzname plus UTF-8-Name
/// (RFC 8187). Nur unbedenkliche Zeichen bleiben unkodiert.
pub fn disposition(name: &str) -> HeaderValue {
    let ascii: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || " .-_()".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut encoded = String::new();
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b"!#$&+-.^_`|~".contains(&b) {
            encoded.push(char::from(b));
        } else {
            encoded.push_str(&format!("%{b:02X}"));
        }
    }
    let ascii = if ascii.trim().is_empty() {
        "datei".to_owned()
    } else {
        ascii
    };
    HeaderValue::from_str(&format!(
        "attachment; filename=\"{ascii}\"; filename*=UTF-8''{encoded}"
    ))
    .unwrap_or_else(|_| HeaderValue::from_static("attachment"))
}

/// Kein Platz für noch einen Download frei.
pub fn too_many(state: &AppState, current: &Current) -> Response {
    pages::error_page(
        state,
        current,
        StatusCode::SERVICE_UNAVAILABLE,
        "Zu viele Downloads",
        "Gerade laufen zu viele Downloads. Bitte warte, bis einer fertig ist, und versuche es noch einmal.",
    )
}

/// Datei herunterladen (immer als Download).
pub async fn file(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
) -> Response {
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let uid = current.user.id;
    let entry = match db.call(move |c| entries::get(c, uid, id, Role::Read)).await {
        Ok(Ok(e)) => e,
        Ok(Err(d)) => return denied(&state, &current, d),
        Err(e) => return db_error(&e),
    };
    let Some(stored) = entry.blob else {
        return pages::not_found(State(state), Some(Extension(current))).await;
    };
    // Der Platz bleibt belegt, bis die Antwort ganz gesendet ist.
    let Some(slot) = download::slot(uid).await else {
        return too_many(&state, &current);
    };
    let (reader, slot) = match db.blobs().open_checked(&stored, slot).await {
        Ok(r) => r,
        Err(e) => {
            tracing::error!(error = %e, entry = id, "Download: Datei nicht lesbar");
            return pages::error_page(
                &state,
                &current,
                StatusCode::INTERNAL_SERVER_ERROR,
                "Datei nicht lesbar",
                "Die Datei ist beschädigt oder fehlt. Bitte das Backup prüfen.",
            );
        }
    };
    let name = entry.file_name.unwrap_or(entry.title);
    // Ein Download dauert länger als die Prüfung oben gilt: Sperre, Abmelden,
    // entzogene Rechte und Löschen sollen ihn beenden.
    let session = current.ticket(state.config.session);
    let allowed = move |c: &rusqlite::Connection| {
        Ok(session.is_open(c)? && entries::get(c, session.user(), id, Role::Read)?.is_ok())
    };
    let body = download::body(reader, stored.size, slot, download::ask(db, allowed));
    let mut res = Body::new(body).into_response();
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    h.insert(header::CONTENT_DISPOSITION, disposition(&name));
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(FILE_CSP),
    );
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    res
}

/// Vorschaugröße aus dem Pfad.
fn preview_size(s: &str) -> Option<Preview> {
    match s {
        "klein" => Some(Preview::Thumb),
        "gross" => Some(Preview::View),
        _ => None,
    }
}

/// Vorschaubild (PNG, vom Hilfsprozess neu kodiert).
pub async fn preview(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path((id, size)): Path<(i64, String)>,
) -> Response {
    let Some(size) = preview_size(&size) else {
        return pages::not_found(State(state), Some(Extension(current))).await;
    };
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let uid = current.user.id;
    match db
        .call(move |c| previews::for_entry(c, uid, id, size))
        .await
    {
        Ok(Ok(Some(png))) => {
            let mut res = png.into_response();
            let h = res.headers_mut();
            h.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
            h.insert(
                header::CONTENT_DISPOSITION,
                HeaderValue::from_static("inline; filename=\"vorschau.png\""),
            );
            h.insert(
                header::CONTENT_SECURITY_POLICY,
                HeaderValue::from_static(FILE_CSP),
            );
            // Inhalt eines Dokuments: nicht im Browser aufheben.
            h.insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("private, no-store"),
            );
            res
        }
        Ok(Ok(None) | Err(Denied::NotFound | Denied::Forbidden)) => {
            StatusCode::NOT_FOUND.into_response()
        }
        Err(e) => db_error(&e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewer_follows_type_and_size() {
        let pdf = Some("application/pdf");
        assert_eq!(Viewer::for_file(pdf, Some("a.bin"), 10), Viewer::Pdf);
        assert_eq!(
            Viewer::for_file(pdf, None, PDF_VIEW_MAX + 1),
            Viewer::TooLarge
        );
        // Endung allein macht kein PDF.
        assert_eq!(Viewer::for_file(None, Some("a.pdf"), 10), Viewer::None);
        assert_eq!(Viewer::for_file(None, Some("d.JSON"), 10), Viewer::Json);
        assert_eq!(
            Viewer::for_file(None, Some("d.json"), JSON_VIEW_MAX + 1),
            Viewer::TooLarge
        );
        // Am Inhalt erkanntes Bild bleibt ein Bild, auch mit .json.
        assert_eq!(
            Viewer::for_file(Some("image/png"), Some("x.json"), 10),
            Viewer::None
        );
        assert_eq!(Viewer::for_file(None, Some("notiz.txt"), 10), Viewer::None);
        assert_eq!(Viewer::Pdf.name(), "pdf");
        assert_eq!(Viewer::TooLarge.name(), "");
    }

    #[test]
    fn sizes_read_well() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(1023), "1023 B");
        assert_eq!(human_size(1536), "1,5 KB");
        assert_eq!(human_size(100 * 1024 * 1024), "100,0 MB");
    }

    #[test]
    fn disposition_is_safe() {
        let v = disposition("Rechnung \"März\".pdf\r\nX-Evil: 1");
        let s = v.to_str().unwrap();
        assert!(s.starts_with("attachment; filename=\"Rechnung _M_rz_.pdf__X-Evil_ 1\";"));
        assert!(s.ends_with("filename*=UTF-8''Rechnung%20%22M%C3%A4rz%22.pdf%0D%0AX-Evil%3A%201"));
        assert!(!s.contains('\r') && !s.contains('\n'));
        assert_eq!(
            disposition("€").to_str().unwrap(),
            "attachment; filename=\"_\"; filename*=UTF-8''%E2%82%AC"
        );
    }
}

/// Formular: Inhaltssuche an oder aus.
#[derive(Debug, Deserialize)]
pub struct ContentSearchForm {
    csrf: String,
    /// `ja` oder `nein`.
    on: String,
}

/// Inhaltssuche eines Eintrags an- oder ausschalten.
pub async fn content_search(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(form): Form<ContentSearchForm>,
) -> Response {
    if !current.csrf_ok(&form.csrf) {
        return pages::csrf_failed(&state);
    }
    let on = match form.on.as_str() {
        "ja" => true,
        "nein" => false,
        _ => return StatusCode::UNPROCESSABLE_ENTITY.into_response(),
    };
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let uid = current.user.id;
    match db
        .call(move |c| entries::set_content_search(c, uid, id, on))
        .await
    {
        Ok(Ok(true)) => {
            if on {
                texts::fill_later(db, state.extractor.clone());
            }
            let ok = if on { "inhalt-an" } else { "inhalt-aus" };
            Redirect::to(&format!("/eintrag/{id}?ok={ok}")).into_response()
        }
        Ok(Ok(false)) => {
            show(
                &state,
                &current,
                id,
                None,
                Some("Bei „Ohne Auslesen“ bleibt die Inhaltssuche aus."),
                StatusCode::UNPROCESSABLE_ENTITY,
            )
            .await
        }
        Ok(Err(d)) => denied(&state, &current, d),
        Err(e) => db_error(&e),
    }
}

#[derive(Template)]
#[template(path = "mail.html")]
struct MailPage {
    layout: Layout,
    csrf: String,
    id: i64,
    title: String,
    /// „Ohne Auslesen“ und noch nicht bestätigt: erst die Warnung zeigen.
    ask: bool,
    /// War der Eintrag „Ohne Auslesen“ (Hinweis unter der Ansicht)?
    secret: bool,
    /// Kopf und Text, wie der Hilfsprozess sie liest; `None`: nicht lesbar.
    text: Option<String>,
    related: parts::Related,
}

/// Druckbare Ansicht einer Outlook-Nachricht. Wird bei jedem Aufruf im
/// Hilfsprozess aus dem Original erzeugt und nicht gespeichert. Bei
/// „Ohne Auslesen“ erst nach Bestätigung (siehe [`mail_confirmed`]).
pub async fn mail(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
) -> Response {
    show_mail(&state, &current, id, false).await
}

/// Formular: einmaliges Lesen bei „Ohne Auslesen“ bestätigen.
#[derive(Debug, Deserialize)]
pub struct MailConfirmForm {
    csrf: String,
    /// Muss `ja` sein.
    confirm: String,
}

/// Mail-Ansicht bei „Ohne Auslesen“ nach bestätigter Warnung: ein einmaliger
/// Hilfsprozess liest die Nachricht, endet danach, nichts wird gespeichert.
pub async fn mail_confirmed(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(form): Form<MailConfirmForm>,
) -> Response {
    if !current.csrf_ok(&form.csrf) {
        return pages::csrf_failed(&state);
    }
    if form.confirm != "ja" {
        return Redirect::to(&format!("/eintrag/{id}")).into_response();
    }
    show_mail(&state, &current, id, true).await
}

async fn show_mail(state: &AppState, current: &Current, id: i64, confirmed: bool) -> Response {
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let uid = current.user.id;
    let res = db
        .call(move |c| {
            Ok(match entries::get(c, uid, id, Role::Read)? {
                Ok(e) => Ok((e, parts::related(c, id)?)),
                Err(d) => Err(d),
            })
        })
        .await;
    let (entry, related) = match res {
        Ok(Ok(v)) => v,
        Ok(Err(d)) => return denied(state, current, d),
        Err(e) => return db_error(&e),
    };
    let is_mail = texts::kind_for(entry.media_type.as_deref(), entry.file_name.as_deref())
        == Some(TextKind::Msg);
    let Some(stored) = entry.blob.filter(|_| is_mail) else {
        return pages::error_page(
            state,
            current,
            StatusCode::NOT_FOUND,
            "Nicht gefunden",
            "Für diesen Eintrag gibt es keine Mail-Ansicht.",
        );
    };
    // „Ohne Auslesen“: ohne Bestätigung wird nichts gelesen, nur gewarnt.
    let ask = entry.secret && !confirmed;
    let text = if ask {
        None
    } else {
        // Ist schon eine Ansicht in Arbeit, lieber kurz abweisen als anstellen.
        let Ok(_slot) = MAIL_VIEWS.try_acquire() else {
            return pages::error_page(
                state,
                current,
                StatusCode::SERVICE_UNAVAILABLE,
                "Gerade belegt",
                "Es werden gerade andere Mails aufbereitet. Bitte gleich noch einmal versuchen.",
            );
        };
        // Der Hilfsprozess läuft nur für diesen Aufruf und endet danach; das
        // Ergebnis geht nur in diese Antwort.
        match db.blobs().read_all(&stored).await {
            Ok(data) => match state.extractor.extract(TextKind::Msg, data).await {
                Ok(t) => Some(t),
                Err(e) => {
                    tracing::info!(error = %e, entry = id, "Mail-Ansicht: nicht lesbar");
                    None
                }
            },
            Err(e) => {
                tracing::error!(error = %e, entry = id, "Mail-Ansicht: Datei nicht lesbar");
                None
            }
        }
    };
    let mut res = pages::render_status(
        &MailPage {
            layout: Layout::new(state, Some(Section::Ablage), current),
            csrf: current.csrf.clone(),
            id,
            title: entry.title,
            ask,
            secret: entry.secret,
            text,
            related,
        },
        StatusCode::OK,
    );
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    res
}
