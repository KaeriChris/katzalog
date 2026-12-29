//! Seiten für Bücher: neu, ansehen, Kapitel ordnen, Notizen hineinstellen. Alles
//! geht mit Formularen; Ziehen mit der Maus ist ein Zusatz (assets/book.js) und
//! nutzt dieselbe Adresse. Die Rechte prüft [`crate::books`].

use std::sync::Arc;

use askama::Template;
use axum::{
    Extension, Form,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
};
use rusqlite::Connection;
use serde::Deserialize;

use crate::{
    app::AppState,
    boards::Refused,
    boardseite::{TitleForm, change, db_error, delete_confirmed, done, from_script, refused},
    books::{self, Chapter, To},
    eintrag::space_label,
    live::LiveView,
    notiz::{self, DeleteForm, NewQuery, Notice, Target},
    pages::{self, Layout},
    recent::LinkFor,
    search::{self, Filter},
    session::Current,
    spaces::Role,
    token,
    verknuepfen::candidates,
};

/// Kapitel mit den Zielen für „nach oben“ und „nach unten“.
#[derive(Debug)]
struct ChapterView {
    number: usize,
    chapter: Chapter,
    /// Vor diesem Kapitel landet es bei „nach oben“.
    up: Option<i64>,
    /// Bei „nach unten“; `Some(None)`: ganz ans Ende.
    down: Option<Option<i64>>,
}

#[derive(Template)]
#[template(path = "buch.html")]
struct BookPage {
    layout: Layout,
    csrf: String,
    id: i64,
    title: String,
    space_id: i64,
    space_name: String,
    chapters: Vec<ChapterView>,
    can_write: bool,
    live: LiveView,
}

#[derive(Template)]
#[template(path = "buch_neu.html")]
struct NewPage {
    layout: Layout,
    csrf: String,
    targets: Vec<Target>,
    space: i64,
}

/// Notiz, die sich in das Buch stellen lässt.
#[derive(Debug)]
struct Offer {
    id: i64,
    title: String,
    when: String,
}

#[derive(Template)]
#[template(path = "buch_notizen.html")]
struct ChoosePage {
    layout: Layout,
    csrf: String,
    id: i64,
    title: String,
    space_name: String,
    q: String,
    offers: Vec<Offer>,
    /// Es gibt mehr, als hier stehen.
    more: bool,
    error: Option<&'static str>,
}

/// Formular: neues Buch.
pub async fn new_page(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Query(q): Query<NewQuery>,
) -> Response {
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let uid = current.user.id;
    let targets = match db.call(move |c| notiz::writable(c, uid)).await {
        Ok(t) => t,
        Err(e) => return db_error(&e),
    };
    pages::render_status(
        &NewPage {
            layout: notiz::layout(&state, &current),
            csrf: current.csrf.clone(),
            space: q.space(&targets),
            targets,
        },
        StatusCode::OK,
    )
}

/// Formular: neues Buch.
#[derive(Debug, Deserialize)]
pub struct NewForm {
    csrf: String,
    title: String,
    space: i64,
}

/// Buch anlegen.
pub async fn create(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Form(f): Form<NewForm>,
) -> Response {
    let made = change(&state, &current, &f.csrf, false, None, move |c, uid| {
        books::create(c, uid, f.space, &f.title)
    });
    match made.await {
        Ok(id) => done(false, &format!("/buch/{id}")),
        Err(r) => r,
    }
}

fn chapter_views(chapters: Vec<Chapter>) -> Vec<ChapterView> {
    let ids: Vec<i64> = chapters.iter().map(|k| k.id).collect();
    chapters
        .into_iter()
        .enumerate()
        .map(|(i, chapter)| ChapterView {
            number: i + 1,
            chapter,
            up: i.checked_sub(1).and_then(|p| ids.get(p).copied()),
            down: (i + 1 < ids.len()).then(|| ids.get(i + 2).copied()),
        })
        .collect()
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
#[template(path = "buecher.html")]
struct ListPage {
    layout: Layout,
    books: Vec<BookRow>,
    notice: Option<&'static str>,
}

/// Reiter „Bücher“.
pub async fn list(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Query(q): Query<Notice>,
) -> Response {
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let uid = current.user.id;
    // Gemeinsame Ablage und privater Bereich, mehr gibt es nicht.
    let load = move |c: &mut Connection| books::list(c, uid, None, 2 * books::MAX_BOOKS);
    let rows = match db.call(load).await {
        Ok(r) => r,
        Err(e) => return db_error(&e),
    };
    pages::render(&ListPage {
        layout: notiz::layout(&state, &current),
        books: rows
            .into_iter()
            .map(|b| BookRow {
                id: b.id,
                title: b.title,
                space: space_label(b.private, &b.space_name),
                chapters: b.chapters,
            })
            .collect(),
        notice: (q.ok.as_deref() == Some("buch-weg"))
            .then_some("Buch gelöscht. Die Notizen sind noch da."),
    })
}

/// Buch ansehen.
pub async fn page(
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
            Ok(match books::get(c, uid, id, Role::Read)? {
                Ok(b) => Ok((b, books::chapters(c, id)?)),
                Err(d) => Err(d),
            })
        })
        .await;
    let (book, chapters) = match loaded {
        Ok(Ok(v)) => v,
        Ok(Err(d)) => return refused(&state, &current, d.into(), false),
        Err(e) => return db_error(&e),
    };
    pages::render_status(
        &BookPage {
            layout: notiz::layout(&state, &current),
            csrf: current.csrf.clone(),
            id,
            title: book.title,
            space_id: book.space.id,
            space_name: space_label(book.space.is_private(), &book.space.name),
            chapters: chapter_views(chapters),
            can_write: book.space.role >= Role::Write,
            live: LiveView::new(format!("/buch/{id}/live"), book.revision),
        },
        StatusCode::OK,
    )
}

/// Buch umbenennen.
pub async fn rename(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(f): Form<TitleForm>,
) -> Response {
    let res = change(&state, &current, &f.csrf, false, None, move |c, uid| {
        books::rename(c, uid, id, &f.title)
    });
    match res.await {
        Ok(()) => done(false, &format!("/buch/{id}")),
        Err(r) => r,
    }
}

/// Buch löschen; die Notizen bleiben.
pub async fn delete(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(f): Form<DeleteForm>,
) -> Response {
    let res = delete_confirmed(&state, &current, &f, move |c, uid| {
        books::delete(c, uid, id)
    });
    match res.await {
        Ok(()) => {
            tracing::info!(book = id, by = %current.user.username, "Buch gelöscht");
            done(false, "/buecher?ok=buch-weg")
        }
        Err(r) => r,
    }
}

/// Formular: Kapitel verschieben. Entweder `before` oder `stelle`.
#[derive(Debug, Deserialize)]
pub struct MoveForm {
    csrf: String,
    /// Vor dieses Kapitel; leer: ans Ende.
    before: Option<String>,
    /// An diese Stelle, ab 1.
    stelle: Option<String>,
}

impl MoveForm {
    fn to(&self) -> Option<To> {
        match (self.before.as_deref(), self.stelle.as_deref()) {
            (Some(""), None) => Some(To::Before(None)),
            (Some(id), None) => id.parse().ok().map(|id| To::Before(Some(id))),
            (None, Some(n)) => n.trim().parse().ok().filter(|n| *n > 0).map(To::Number),
            _ => None,
        }
    }
}

/// Kapitel verschieben.
pub async fn move_chapter(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path((id, note)): Path<(i64, i64)>,
    headers: HeaderMap,
    Form(f): Form<MoveForm>,
) -> Response {
    let script = from_script(&headers);
    let to = f.to();
    let res = change(
        &state,
        &current,
        &f.csrf,
        script,
        None,
        move |c, uid| match to {
            Some(to) => books::move_chapter(c, uid, id, note, to),
            None => Ok(Err(Refused::No(books::PLACE_GONE))),
        },
    );
    match res.await {
        Ok(()) => done(script, &format!("/buch/{id}#kapitel-{note}")),
        Err(r) => r,
    }
}

/// Formular: Notiz in ein Buch stellen oder herausnehmen.
#[derive(Debug, Deserialize)]
pub struct AssignForm {
    csrf: String,
    /// Buch; leer: in keines.
    buch: String,
    /// Buch, dessen Seite das Formular gezeigt hat; dorthin geht es zurück.
    von: Option<i64>,
}

/// Notiz in ein Buch stellen, in ein anderes umziehen oder herausnehmen.
pub async fn assign(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(note): Path<i64>,
    Form(f): Form<AssignForm>,
) -> Response {
    let from = f.von;
    let res = change(&state, &current, &f.csrf, false, None, move |c, uid| {
        let book = match &*f.buch {
            "" => None,
            id => match id.parse() {
                Ok(id) => Some(id),
                Err(_) => return Ok(Err(Refused::No(books::BOOK_GONE))),
            },
        };
        books::assign(c, uid, note, from, book)
    });
    match res.await {
        Ok(()) => match from {
            Some(id) => done(false, &format!("/buch/{id}")),
            None => done(false, &format!("/notiz/{note}?ok=buch")),
        },
        Err(r) => r,
    }
}

/// Formular der Suche nach Notizen.
#[derive(Deserialize)]
pub struct NoteSearch {
    csrf: String,
    #[serde(default)]
    q: String,
}

/// Nimmt eine Suche an. Das Suchwort bleibt aus der Adresse heraus
/// (siehe [`crate::recent`]).
pub async fn search(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(f): Form<NoteSearch>,
) -> Response {
    if !current.csrf_ok(&f.csrf) {
        return pages::csrf_failed(&state);
    }
    let q = f.q.trim();
    if q.is_empty() {
        return Redirect::to(&format!("/buch/{id}/notizen")).into_response();
    }
    // Ein Zeichen mehr, damit die Prüfung „zu lang“ noch erkennt.
    let q = q.chars().take(search::MAX_QUERY + 1).collect();
    state
        .recent
        .set_link(current.token_hash, LinkFor::Book(id), q);
    Redirect::to(&format!("/buch/{id}/notizen/suche")).into_response()
}

/// Zeigt die Treffer der letzten Suche zu diesem Buch.
pub async fn hits(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
) -> Response {
    match state.recent.link(current.token_hash, LinkFor::Book(id)) {
        Some(q) => choose(&state, &current, id, &q).await,
        None => Redirect::to(&format!("/buch/{id}/notizen")).into_response(),
    }
}

/// Bietet die zuletzt geänderten Notizen ohne Buch an.
pub async fn choose_page(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
) -> Response {
    choose(&state, &current, id, "").await
}

/// Sucht Notizen des Bereichs, die noch in keinem Buch stehen.
async fn choose(state: &AppState, current: &Current, id: i64, raw: &str) -> Response {
    let res = candidates(state, current, raw, move |c, uid| {
        Ok(books::get(c, uid, id, Role::Write)?.map(|book| {
            let filter = Filter {
                form: Some(search::Form::Note),
                space: Some(book.space.id),
                no_book: true,
                ..Filter::default()
            };
            (book, filter)
        }))
    });
    let (book, found, error) = match res.await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let offers = found
        .hits
        .into_iter()
        .map(|h| Offer {
            id: h.id,
            title: h.title,
            when: token::format_utc(h.updated_at),
        })
        .collect();
    pages::render_status(
        &ChoosePage {
            layout: notiz::layout(state, current),
            csrf: current.csrf.clone(),
            id,
            title: book.title,
            space_name: space_label(book.space.is_private(), &book.space.name),
            // Überlanges nicht zurückspiegeln.
            q: raw.chars().take(search::MAX_QUERY).collect(),
            offers,
            more: found.more,
            error,
        },
        if error.is_some() {
            StatusCode::UNPROCESSABLE_ENTITY
        } else {
            StatusCode::OK
        },
    )
}

/// Stellt die angehakten Notizen (`id`, mehrfach) ans Ende des Buchs.
pub async fn add_notes(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Response {
    let mut csrf = String::new();
    let mut notes = Vec::new();
    for (name, value) in fields {
        match &*name {
            "csrf" => csrf = value,
            // Was keine Nummer ist, passt zu keiner Notiz.
            "id" => notes.push(value.parse().unwrap_or(0)),
            _ => {}
        }
    }
    let res = change(&state, &current, &csrf, false, None, move |c, uid| {
        if notes.is_empty() {
            return Ok(Err(Refused::No(books::NOTHING_CHOSEN)));
        }
        if notes.len() > books::MAX_CHAPTERS {
            return Ok(Err(Refused::No(books::TOO_MANY_CHAPTERS)));
        }
        books::add(c, uid, id, &notes)
    });
    match res.await {
        Ok(()) => done(false, &format!("/buch/{id}")),
        Err(r) => r,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn where_to_move() {
        let to = |before: Option<&str>, stelle: Option<&str>| {
            MoveForm {
                csrf: String::new(),
                before: before.map(Into::into),
                stelle: stelle.map(Into::into),
            }
            .to()
        };
        assert_eq!(to(Some(""), None), Some(To::Before(None)));
        assert_eq!(to(Some("7"), None), Some(To::Before(Some(7))));
        assert_eq!(to(None, Some(" 3 ")), Some(To::Number(3)));
        for bad in [
            (Some("x"), None),
            (None, Some("0")),
            (None, Some("-1")),
            (None, Some("")),
            (None, None),
            (Some("7"), Some("3")),
        ] {
            assert_eq!(to(bad.0, bad.1), None);
        }
    }

    #[test]
    fn neighbours() {
        let all = chapter_views(
            (1..=3)
                .map(|id| Chapter {
                    id,
                    title: "x".into(),
                })
                .collect(),
        );
        let seen: Vec<_> = all.iter().map(|k| (k.number, k.up, k.down)).collect();
        assert_eq!(
            seen,
            [
                (1, None, Some(Some(3))),
                (2, Some(1), Some(None)),
                (3, Some(2), None)
            ]
        );
    }
}
