//! Seiten für Notizen: Arbeitsbereich mit Boards, Büchern und Notizen, neu, ansehen, bearbeiten,
//! löschen. Die Vorschau rendert der Server ([`crate::markdown`]), ohne
//! JavaScript: der Knopf „Vorschau“ schickt das Formular ab, ohne zu speichern.

use std::sync::Arc;

use askama::Template;
use axum::{
    Extension, Form,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{Html, IntoResponse, Redirect, Response},
};
use rusqlite::Connection;
use serde::Deserialize;

use crate::{
    app::AppState,
    blobs::{BlobError, NO_SPACE},
    boards::{self, Refused},
    boardseite::refused,
    books::{self, Chapter},
    db::{Db, DbError},
    eintrag::space_label,
    entries,
    links::{self, UsedBy},
    live::LiveView,
    markdown,
    notes::{self, Content, Note, Saved},
    notiz_verlauf::{Compared, author_label, compare},
    pages::{self, Layout, Section},
    quota::{self, At, Usage},
    session::Current,
    spaces::{self, Denied, Role},
    token,
};

/// Notiz in der Liste.
#[derive(Debug)]
pub struct Row {
    id: i64,
    title: String,
    space: String,
    when: String,
}

/// Board in der Liste.
#[derive(Debug)]
struct BoardRow {
    id: i64,
    title: String,
    space: String,
    open: i64,
    when: String,
}

/// Buch in der Liste.
#[derive(Debug)]
struct BookRow {
    id: i64,
    title: String,
    space: String,
    chapters: i64,
}

#[derive(Template)]
#[template(path = "arbeitsbereich.html")]
struct ListPage {
    layout: Layout,
    boards: Vec<BoardRow>,
    /// Es gibt vielleicht mehr Boards, als hier stehen.
    boards_cut: bool,
    books: Vec<BookRow>,
    /// Es gibt vielleicht mehr Bücher, als hier stehen.
    books_cut: bool,
    notes: Vec<Row>,
    can_create: bool,
    notice: Option<&'static str>,
}

/// Wo eine Notiz in ihrem Buch steht.
#[derive(Debug)]
struct InBook {
    id: i64,
    title: String,
    chapters: Vec<Chapter>,
    /// Stelle in `chapters`, ab 0.
    at: usize,
}

impl InBook {
    fn load(c: &Connection, note: i64) -> Result<Option<Self>, DbError> {
        let Some((id, title)) = books::of_note(c, note)? else {
            return Ok(None);
        };
        let chapters = books::chapters(c, id)?;
        let at = chapters.iter().position(|k| k.id == note);
        Ok(at.map(|at| Self {
            id,
            title,
            chapters,
            at,
        }))
    }

    fn previous(&self) -> Option<&Chapter> {
        self.chapters.get(self.at.checked_sub(1)?)
    }

    fn next(&self) -> Option<&Chapter> {
        self.chapters.get(self.at + 1)
    }
}

#[derive(Template)]
#[template(path = "notiz.html")]
struct NotePage {
    layout: Layout,
    csrf: String,
    id: i64,
    title: String,
    space_id: i64,
    space_name: String,
    created: String,
    updated: Option<String>,
    /// Nummer der aktuellen Version.
    version: i64,
    html: String,
    /// Zeigt sie Bilder aus der Ablage?
    has_images: bool,
    can_write: bool,
    live: LiveView,
    /// Tags mit kodierter Adresse.
    tags: Vec<String>,
    tags_action: String,
    /// Karten und Notizen, die auf diese Notiz verweisen.
    used_by: UsedBy,
    suggestions: Vec<String>,
    in_book: Option<InBook>,
    /// Bücher des Bereichs zur Auswahl, nur mit Schreibrecht.
    books: Vec<books::Listed>,
    notice: Option<&'static str>,
    error: Option<&'static str>,
}

impl NotePage {
    fn is_in(&self, book: &books::Listed) -> bool {
        self.in_book.as_ref().is_some_and(|b| b.id == book.id)
    }
}

/// Bereich zur Auswahl beim Anlegen.
#[derive(Debug)]
pub struct Target {
    pub id: i64,
    pub name: String,
}

#[derive(Template)]
#[template(path = "notiz_form.html")]
struct FormPage {
    layout: Layout,
    csrf: String,
    /// `None`: neue Notiz.
    id: Option<i64>,
    title: String,
    body: String,
    targets: Vec<Target>,
    space: i64,
    /// Neue Notiz: wird Kapitel dieses Buchs (Nummer und Name).
    book: Option<(i64, String)>,
    preview: Option<String>,
    error: Option<&'static str>,
    max: usize,
    /// Version, auf der die Änderung beruht (nur beim Bearbeiten).
    stand: i64,
    conflict: Option<Conflict>,
}

impl FormPage {
    /// Steht der Bereich zur Auswahl? Fehlt inzwischen das Schreibrecht, soll nicht
    /// von selbst ein anderer gewählt sein, den vielleicht alle lesen.
    fn space_offered(&self) -> bool {
        self.targets.iter().any(|t| t.id == self.space)
    }

    /// Beim Bearbeiten: Hinweis, wer die Notiz noch offen hat.
    fn live(&self) -> Option<LiveView> {
        self.id
            .map(|id| LiveView::editing(format!("/notiz/{id}/live"), self.stand))
    }
}

/// Jemand hat gespeichert, während das Formular offen war.
#[derive(Debug)]
struct Conflict {
    author: String,
    when: String,
    /// Vom neuen Stand zur eigenen Fassung; `None`, wenn der Vergleich gerade
    /// nicht ging. Der eigene Text steht trotzdem im Formular.
    cmp: Option<Compared>,
}

pub fn db_error(e: &DbError) -> Response {
    tracing::error!(error = %e, "Notiz: DB-Fehler");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

pub fn denied(state: &AppState, current: &Current, d: Denied) -> Response {
    match d {
        Denied::NotFound => pages::error_page(
            state,
            current,
            StatusCode::NOT_FOUND,
            "Nicht gefunden",
            "Diese Notiz gibt es nicht, oder du hast keinen Zugriff.",
        ),
        Denied::Forbidden => pages::error_page(
            state,
            current,
            StatusCode::FORBIDDEN,
            "Kein Zugriff",
            "Dafür brauchst du in diesem Bereich die Rolle „Schreiben“.",
        ),
    }
}

pub fn layout(state: &AppState, current: &Current) -> Layout {
    Layout::new(state, Some(Section::Arbeitsbereich), current)
}

/// Bereiche, in denen `user` schreiben darf.
pub fn writable(c: &Connection, user: i64) -> Result<Vec<Target>, DbError> {
    Ok(spaces::list_for(c, user)?
        .into_iter()
        .filter(|s| s.space.role >= Role::Write)
        .map(|s| Target {
            name: space_label(s.space.is_private(), &s.space.name),
            id: s.space.id,
        })
        .collect())
}

/// Meldung nach einer Aktion (`?ok=`).
#[derive(Debug, Deserialize)]
pub struct Notice {
    pub ok: Option<String>,
}

/// So viele Boards, Bücher und Notizen zeigt der Arbeitsbereich höchstens.
const MAX_ROWS: usize = 200;

/// Arbeitsbereich: zuletzt geänderte Boards und Notizen, dazu die Bücher.
pub async fn list(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Query(q): Query<Notice>,
) -> Response {
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let uid = current.user.id;
    let res = db
        .call(move |c| {
            Ok((
                boards::recent(c, uid, None, MAX_ROWS as i64)?,
                books::list(c, uid, None, MAX_ROWS as i64)?,
                notes::recent(c, uid, MAX_ROWS as i64)?,
                !writable(c, uid)?.is_empty(),
            ))
        })
        .await;
    let (boards, books, rows, can_create) = match res {
        Ok(r) => r,
        Err(e) => return db_error(&e),
    };
    let boards_cut = boards.len() >= MAX_ROWS;
    let notes = rows
        .into_iter()
        .map(|n| Row {
            id: n.id,
            title: n.title,
            space: space_label(n.private, &n.space_name),
            when: token::format_utc(n.updated_at),
        })
        .collect();
    let boards = boards
        .into_iter()
        .map(|b| BoardRow {
            id: b.id,
            title: b.title,
            space: space_label(b.private, &b.space_name),
            open: b.open,
            when: token::format_utc(b.updated_at),
        })
        .collect();
    let books_cut = books.len() >= MAX_ROWS;
    let books = books
        .into_iter()
        .map(|b| BookRow {
            id: b.id,
            title: b.title,
            space: space_label(b.private, &b.space_name),
            chapters: b.chapters,
        })
        .collect();
    let notice = match q.ok.as_deref() {
        Some("geloescht") => Some("Notiz gelöscht."),
        Some("board-weg") => Some("Board gelöscht."),
        Some("buch-weg") => Some("Buch gelöscht. Die Notizen sind noch da."),
        _ => None,
    };
    pages::render_status(
        &ListPage {
            layout: layout(&state, &current),
            boards,
            boards_cut,
            books,
            books_cut,
            notes,
            can_create,
            notice,
        },
        StatusCode::OK,
    )
}

/// Vorbelegung für „neue Notiz“, „neues Board“ und „neues Buch“ (`?bereich=`).
#[derive(Debug, Deserialize)]
pub struct NewQuery {
    bereich: Option<i64>,
    /// Neue Notiz: als Kapitel dieses Buchs.
    buch: Option<i64>,
}

impl NewQuery {
    /// Der gewünschte Bereich, wenn er zur Auswahl steht, sonst der erste.
    pub fn space(&self, targets: &[Target]) -> i64 {
        self.bereich
            .filter(|b| targets.iter().any(|t| t.id == *b))
            .or_else(|| targets.first().map(|t| t.id))
            .unwrap_or_default()
    }
}

/// Formular: neue Notiz.
pub async fn new_page(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Query(q): Query<NewQuery>,
) -> Response {
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let uid = current.user.id;
    let wanted = q.buch;
    let loaded = db
        .call(move |c| {
            let book = match wanted {
                Some(id) => Some(books::get(c, uid, id, Role::Write)?),
                None => None,
            };
            Ok((writable(c, uid)?, book.transpose()))
        })
        .await;
    let (targets, book) = match loaded {
        Ok((t, Ok(b))) => (t, b),
        Ok((_, Err(d))) => return refused(&state, &current, d.into(), false),
        Err(e) => return db_error(&e),
    };
    if targets.is_empty() {
        return denied(&state, &current, Denied::Forbidden);
    }
    let space = book
        .as_ref()
        .map_or_else(|| q.space(&targets), |b| b.space.id);
    pages::render_status(
        &FormPage {
            layout: layout(&state, &current),
            csrf: current.csrf.clone(),
            id: None,
            title: String::new(),
            body: String::new(),
            targets,
            space,
            book: book.map(|b| (b.id, b.title)),
            preview: None,
            error: None,
            max: notes::MAX_NOTE,
            stand: 0,
            conflict: None,
        },
        StatusCode::OK,
    )
}

/// Formular einer Notiz (neu oder bearbeiten).
#[derive(Debug, Deserialize)]
pub struct NoteForm {
    csrf: String,
    title: String,
    body: String,
    /// Beim Anlegen gewählt; beim Bearbeiten gilt der Bereich der Notiz.
    space: Option<i64>,
    /// Nur beim Anlegen: wird Kapitel dieses Buchs, der Bereich ist dann dessen.
    buch: Option<i64>,
    /// Nur beim Bearbeiten: Version, die das Formular gezeigt hat.
    stand: Option<i64>,
    /// `vorschau` oder `speichern`.
    action: Option<String>,
}

/// Prüft das Formular; `Err` mit Meldung bei ungültigen Werten.
fn check(form: &NoteForm) -> Result<(String, String), &'static str> {
    let title = entries::normalize_title(&form.title)
        .ok_or("Der Titel braucht 1 bis 200 Zeichen ohne Steuerzeichen.")?;
    let body = notes::normalize_body(&form.body)
        .ok_or("Die Notiz ist zu lang (höchstens 200 000 Zeichen).")?;
    Ok((title, body))
}

/// Rendert einen Text so, wie `user` ihn sehen darf.
async fn rendered(db: &Db, user: i64, body: String) -> Result<String, DbError> {
    let (titles, body) = db
        .call(move |c| Ok((links::titles_in(c, user, [&*body])?, body)))
        .await?;
    Ok(markdown::render_note(&body, &titles))
}

/// Zeigt das Formular erneut, mit Vorschau oder Fehler.
async fn again(
    state: &AppState,
    current: &Current,
    id: Option<i64>,
    form: NoteForm,
    error: Option<&'static str>,
) -> Response {
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let uid = current.user.id;
    let (targets, book) = match (id, form.buch) {
        (Some(_), _) => (Vec::new(), None),
        (None, wanted) => {
            let loaded = db.call(move |c| {
                let book = match wanted {
                    Some(b) => books::get(c, uid, b, Role::Write)?.ok(),
                    None => None,
                };
                Ok((writable(c, uid)?, book))
            });
            match loaded.await {
                Ok(v) => v,
                Err(e) => return db_error(&e),
            }
        }
    };
    let error =
        error.or((id.is_none() && form.buch.is_some() && book.is_none()).then_some(NO_BOOK));
    // Vorschau nur für gültigen Text; zu lange Texte werden nicht gerendert.
    let preview = match notes::normalize_body(&form.body).filter(|_| error.is_none()) {
        Some(b) => match rendered(&db, uid, b).await {
            Ok(html) => Some(html),
            Err(e) => return db_error(&e),
        },
        None => None,
    };
    // Eingaben wieder anzeigen, aber höchstens so viel, wie erlaubt ist.
    let body: String = form.body.chars().take(notes::MAX_NOTE).collect();
    let title: String = form.title.chars().take(entries::MAX_TITLE).collect();
    pages::render_status(
        &FormPage {
            layout: layout(state, current),
            csrf: current.csrf.clone(),
            id,
            title,
            body,
            targets,
            space: book
                .as_ref()
                .map_or(form.space.unwrap_or_default(), |b| b.space.id),
            book: book.map(|b| (b.id, b.title)),
            preview,
            error,
            max: notes::MAX_NOTE,
            stand: form.stand.unwrap_or_default(),
            conflict: None,
        },
        if error.is_some() {
            StatusCode::UNPROCESSABLE_ENTITY
        } else {
            StatusCode::OK
        },
    )
}

/// Text für die Vorschau neben dem Editor.
#[derive(Debug, Deserialize)]
pub struct PreviewForm {
    csrf: String,
    body: String,
}

/// Rendert den Text, ohne zu speichern, und liefert nur das Stück HTML.
pub async fn preview(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Form(form): Form<PreviewForm>,
) -> Response {
    if !current.csrf_ok(&form.csrf) {
        return pages::csrf_failed(&state);
    }
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Some(body) = notes::normalize_body(&form.body) else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    match rendered(&db, current.user.id, body).await {
        Ok(html) => Html(html).into_response(),
        Err(e) => db_error(&e),
    }
}

fn wants_preview(form: &NoteForm) -> bool {
    form.action.as_deref() == Some("vorschau")
}

/// Speichert Text mit `f`, wenn bei `at` noch Platz ist: `bytes` mehr und
/// `entries` neue Notizen. Sonst kommt die Meldung für die Seite zurück.
pub async fn store<T: Send + 'static>(
    db: &Db,
    user: i64,
    at: At,
    bytes: usize,
    entries: u64,
    f: impl FnOnce(&mut Connection) -> Result<T, DbError> + Send + 'static,
) -> Result<Result<T, &'static str>, DbError> {
    let add = Usage {
        bytes: bytes as u64,
        entries,
    };
    store_sized(db, user, at, move |_| Ok(add), f).await
}

/// Wie [`store`], wenn erst die Datenbank weiß, wie viel dazukommt. Kommt nichts
/// dazu, geht es auch über der Grenze: Kürzen muss immer möglich sein.
pub async fn store_sized<T: Send + 'static>(
    db: &Db,
    user: i64,
    at: At,
    size: impl FnOnce(&Connection) -> Result<Usage, DbError> + Send + 'static,
    f: impl FnOnce(&mut Connection) -> Result<T, DbError> + Send + 'static,
) -> Result<Result<T, &'static str>, DbError> {
    match db.blobs().require_room() {
        Ok(()) => {}
        Err(BlobError::NoSpace) => {
            tracing::error!("Notiz: zu wenig freier Speicherplatz auf dem Datenträger");
            return Ok(Err(NO_SPACE));
        }
        Err(e) => return Err(DbError::Io(std::io::Error::other(e))),
    }
    let quota = db.quota();
    db.call(move |c| {
        let add = size(c)?;
        if add != Usage::default()
            && let Err(full) = quota::check(c, user, at, quota, add)?
        {
            return Ok(Err(full.message()));
        }
        f(c).map(Ok)
    })
    .await
}

const NO_BOOK: &str = "Das Buch gibt es nicht mehr, oder du darfst darin nicht mehr schreiben. Noch nicht gespeichert: Beim nächsten Speichern entsteht eine Notiz ohne Buch.";
const FULL_BOOK: &str = "Das Buch ist voll (500 Kapitel). Noch nicht gespeichert: Beim nächsten Speichern entsteht eine Notiz ohne Buch.";

/// Neue Notiz als letztes Kapitel eines Buchs anlegen. Geht das Buch nicht, kommt
/// das Formular ohne Buch zurück, damit der Text nicht verloren ist.
async fn create_chapter(
    state: &AppState,
    current: &Current,
    book: i64,
    mut form: NoteForm,
    own: Content,
) -> Response {
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let uid = current.user.id;
    let stored = store(&db, uid, At::Book(book), own.body.len(), 1, move |c| {
        books::create_chapter(c, uid, book, &own.title, &own.body)
    });
    let error = match stored.await {
        Ok(Ok(Ok(id))) => {
            return Redirect::to(&format!("/notiz/{id}?ok=gespeichert")).into_response();
        }
        Ok(Ok(Err(Refused::Denied(d)))) => return denied(state, current, d),
        Ok(Ok(Err(Refused::No(m)))) => {
            form.buch = None;
            if m == books::TOO_MANY_CHAPTERS {
                FULL_BOOK
            } else {
                NO_BOOK
            }
        }
        Ok(Err(full)) => full,
        Err(e) => return db_error(&e),
    };
    again(state, current, None, form, Some(error)).await
}

/// Neue Notiz anlegen (oder Vorschau).
pub async fn create(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Form(form): Form<NoteForm>,
) -> Response {
    if !current.csrf_ok(&form.csrf) {
        return pages::csrf_failed(&state);
    }
    let (title, body) = match check(&form) {
        Ok(v) => v,
        Err(m) => return again(&state, &current, None, form, Some(m)).await,
    };
    if wants_preview(&form) {
        return again(&state, &current, None, form, None).await;
    }
    if let Some(book) = form.buch {
        return create_chapter(&state, &current, book, form, Content { title, body }).await;
    }
    // 0: „Bitte wählen“.
    let Some(space) = form.space.filter(|s| *s != 0) else {
        return again(
            &state,
            &current,
            None,
            form,
            Some("Bitte einen Bereich wählen."),
        )
        .await;
    };
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let uid = current.user.id;
    let stored = store(&db, uid, At::Space(space), body.len(), 1, move |c| {
        notes::create(c, uid, space, &title, &body)
    });
    match stored.await {
        Ok(Ok(Ok(id))) => Redirect::to(&format!("/notiz/{id}?ok=gespeichert")).into_response(),
        Ok(Ok(Err(d))) => denied(&state, &current, d),
        Ok(Err(full)) => again(&state, &current, None, form, Some(full)).await,
        Err(e) => db_error(&e),
    }
}

pub async fn load(
    state: &AppState,
    current: &Current,
    id: i64,
    need: Role,
) -> Result<(Note, spaces::Space), Response> {
    let Some(db) = state.store.db() else {
        return Err(StatusCode::SERVICE_UNAVAILABLE.into_response());
    };
    let uid = current.user.id;
    let res = db
        .call(move |c| {
            let note = match notes::get(c, uid, id, need)? {
                Ok(n) => n,
                Err(d) => return Ok(Err(d)),
            };
            Ok(spaces::require(c, uid, note.entry.space_id, Role::Read)?.map(|s| (note, s)))
        })
        .await;
    match res {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(d)) => Err(denied(state, current, d)),
        Err(e) => Err(db_error(&e)),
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
    let (note, space) = match load(state, current, id, Role::Read).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let e = note.entry;
    let can_write = space.role >= Role::Write;
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let uid = current.user.id;
    let space_id = space.id;
    let extra = db
        .call(move |c| {
            let tags = crate::tags::of_entry(c, id)?;
            let suggestions = if can_write {
                crate::tags::suggestions(c, uid)?
            } else {
                Vec::new()
            };
            let titles = links::titles_in(c, uid, [&*note.body])?;
            let used_by = links::used_by(c, uid, id)?;
            let in_book = InBook::load(c, id)?;
            let books = if can_write {
                books::list(c, uid, Some(space_id), books::MAX_BOOKS)?
            } else {
                Vec::new()
            };
            Ok((
                tags,
                suggestions,
                used_by,
                titles,
                note.body,
                in_book,
                books,
            ))
        })
        .await;
    let (tags, suggestions, used_by, titles, body, in_book, books) = match extra {
        Ok(v) => v,
        Err(e) => return db_error(&e),
    };
    pages::render_status(
        &NotePage {
            layout: layout(state, current),
            csrf: current.csrf.clone(),
            id: e.id,
            title: e.title,
            space_id: space.id,
            space_name: space_label(space.is_private(), &space.name),
            created: token::format_utc(e.created_at),
            version: note.version,
            updated: (e.updated_at != e.created_at).then(|| token::format_utc(e.updated_at)),
            html: markdown::render_note(&body, &titles),
            has_images: !markdown::images(&body).is_empty(),
            can_write,
            live: LiveView::new(format!("/notiz/{id}/live"), note.version),
            tags,
            tags_action: format!("/eintrag/{id}/tags"),
            used_by,
            suggestions,
            in_book,
            books,
            notice,
            error,
        },
        status,
    )
}

/// Notiz ansehen.
pub async fn page(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Query(q): Query<Notice>,
) -> Response {
    let notice = match q.ok.as_deref() {
        Some("gespeichert") => Some("Gespeichert."),
        Some("unveraendert") => Some("Nichts geändert, deshalb keine neue Version."),
        Some("zurueckgesetzt") => Some("Zurückgesetzt. Die Fassung davor steht im Verlauf."),
        Some("tags") => Some("Tags gespeichert."),
        Some("buch") => Some("Buch geändert."),
        _ => None,
    };
    show(&state, &current, id, notice, None, StatusCode::OK).await
}

/// Formular: Notiz bearbeiten.
pub async fn edit_page(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
) -> Response {
    let (note, space) = match load(&state, &current, id, Role::Write).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    pages::render_status(
        &FormPage {
            layout: layout(&state, &current),
            csrf: current.csrf.clone(),
            id: Some(id),
            title: note.entry.title,
            body: note.body,
            targets: Vec::new(),
            space: space.id,
            book: None,
            preview: None,
            error: None,
            max: notes::MAX_NOTE,
            stand: note.version,
            conflict: None,
        },
        StatusCode::OK,
    )
}

/// Zeigt das Formular mit der eigenen Fassung und dem Unterschied zum neuen
/// Stand. Erneutes Speichern beruht dann auf diesem Stand.
async fn conflict(state: &AppState, current: &Current, id: i64, own: Content) -> Response {
    let (note, space) = match load(state, current, id, Role::Write).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let newest = note.version;
    let info = match db.call(move |c| notes::history(c, id)).await {
        Ok(h) => h.into_iter().find(|v| v.number == newest),
        Err(e) => return db_error(&e),
    };
    let when = info.as_ref().map_or(note.entry.updated_at, |v| v.saved_at);
    let theirs = Content {
        title: note.entry.title,
        body: note.body,
    };
    // Ein fehlender Vergleich darf den eigenen Text nicht kosten.
    let cmp = compare(state, current, theirs, own.clone()).await.ok();
    pages::render_status(
        &FormPage {
            layout: layout(state, current),
            csrf: current.csrf.clone(),
            id: Some(id),
            title: own.title,
            body: own.body,
            targets: Vec::new(),
            space: space.id,
            book: None,
            preview: None,
            error: None,
            max: notes::MAX_NOTE,
            stand: newest,
            conflict: Some(Conflict {
                author: author_label(info.and_then(|v| v.author)),
                when: token::format_utc(when),
                cmp,
            }),
        },
        StatusCode::CONFLICT,
    )
}

/// Notiz speichern (oder Vorschau).
pub async fn save(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(mut form): Form<NoteForm>,
) -> Response {
    if !current.csrf_ok(&form.csrf) {
        return pages::csrf_failed(&state);
    }
    // Erst das Recht prüfen, damit niemand ohne Schreibrecht Vorschauen erzeugt.
    match load(&state, &current, id, Role::Write).await {
        // Dorthin legt der Editor Bilder, wenn das Formular noch einmal kommt.
        Ok((_, space)) => form.space = Some(space.id),
        Err(r) => return r,
    }
    let (title, body) = match check(&form) {
        Ok(v) => v,
        Err(m) => return again(&state, &current, Some(id), form, Some(m)).await,
    };
    if wants_preview(&form) {
        return again(&state, &current, Some(id), form, None).await;
    }
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let uid = current.user.id;
    // Ohne Angabe gilt das Formular als veraltet, damit nichts still verloren geht.
    let base = form.stand.unwrap_or_default();
    let own = Content { title, body };
    let sent = own.clone();
    let stored = store(&db, uid, At::Entry(id), own.body.len(), 0, move |c| {
        notes::update(c, uid, id, base, &sent.title, &sent.body)
    });
    match stored.await {
        Ok(Ok(Ok(Saved::Done))) => {
            Redirect::to(&format!("/notiz/{id}?ok=gespeichert")).into_response()
        }
        Ok(Ok(Ok(Saved::Unchanged))) => {
            Redirect::to(&format!("/notiz/{id}?ok=unveraendert")).into_response()
        }
        Ok(Ok(Ok(Saved::Conflict))) => conflict(&state, &current, id, own).await,
        Ok(Ok(Err(d))) => denied(&state, &current, d),
        Ok(Err(full)) => again(&state, &current, Some(id), form, Some(full)).await,
        Err(e) => db_error(&e),
    }
}

/// Formular: Löschen mit Bestätigung.
#[derive(Debug, Deserialize)]
pub struct DeleteForm {
    pub csrf: String,
    pub confirm: Option<String>,
}

impl DeleteForm {
    /// Häkchen gesetzt?
    pub fn confirmed(&self) -> bool {
        self.confirm.as_deref() == Some("ja")
    }
}

/// Notiz löschen.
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
    match db.call(move |c| notes::delete(c, uid, id)).await {
        Ok(Ok(())) => {
            tracing::info!(note = id, by = %current.user.username, "Notiz gelöscht");
            Redirect::to("/arbeitsbereich?ok=geloescht").into_response()
        }
        Ok(Err(d)) => denied(&state, &current, d),
        Err(e) => db_error(&e),
    }
}
