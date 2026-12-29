//! Seiten für die beiden Bereiche jedes Kontos: die gemeinsame Ablage für alle
//! und der private Bereich. Weitere Bereiche lassen sich nicht anlegen.

use std::sync::Arc;

use askama::Template;
use axum::{
    Extension,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use rusqlite::Connection;
use serde::Deserialize;

use crate::{
    app::AppState,
    boards, books,
    db::DbError,
    ordner::{self, Listing},
    pages::{self, Layout, Section},
    session::Current,
    spaces::{self, Denied, Role, Space},
};

/// Meldungen nach Weiterleitung.
#[derive(Debug, Deserialize)]
pub struct Notice {
    #[serde(default)]
    ok: String,
}

fn notice_text(key: &str) -> Option<&'static str> {
    Some(match key {
        "ordner-weg" => "Ordner gelöscht.",
        _ => return None,
    })
}

#[derive(Template)]
#[template(path = "spaces.html")]
struct ListPage {
    layout: Layout,
    rows: Vec<Space>,
}

#[derive(Template)]
#[template(path = "space.html")]
struct DetailPage {
    layout: Layout,
    csrf: String,
    space: Space,
    list: Listing,
    boards: Vec<boards::Listed>,
    books: Vec<books::Listed>,
    notice: Option<&'static str>,
    error: Option<String>,
}

impl DetailPage {
    fn can_write(&self) -> bool {
        self.space.role >= Role::Write
    }
}

fn internal(e: &DbError) -> Response {
    tracing::error!(error = %e, "Bereiche: DB-Fehler");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

fn denied(state: &AppState, current: &Current, d: Denied) -> Response {
    pages::denied(
        state,
        current,
        d,
        "Diesen Bereich gibt es nicht, oder er gehört dir nicht.",
        "Dafür brauchst du in diesem Bereich die Rolle „Verwalten“.",
    )
}

/// Die eigenen Bereiche.
pub async fn list(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
) -> Response {
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let me = current.user.id;
    match db.call(move |c| spaces::list_for(c, me)).await {
        Ok(rows) => pages::render(&ListPage {
            layout: Layout::new(&state, Some(Section::Bereiche), &current),
            rows,
        }),
        Err(e) => internal(&e),
    }
}

type Loaded = (Space, Listing, Vec<boards::Listed>, Vec<books::Listed>);

/// Daten für die Detailseite, mit Rechteprüfung (mindestens Lesen).
fn load(c: &Connection, me: i64, id: i64) -> Result<Result<Loaded, Denied>, DbError> {
    let space = match spaces::require(c, me, id, Role::Read)? {
        Ok(space) => space,
        Err(d) => return Ok(Err(d)),
    };
    let list = match ordner::root_listing(c, me, id)? {
        Ok(l) => l,
        Err(d) => return Ok(Err(d)),
    };
    let boards = boards::recent(c, me, Some(id), boards::MAX_BOARDS)?;
    let books = books::list(c, me, Some(id), books::MAX_BOOKS)?;
    Ok(Ok((space, list, boards, books)))
}

async fn show_detail(
    state: &AppState,
    current: &Current,
    id: i64,
    notice: Option<&'static str>,
    error: Option<String>,
    status: StatusCode,
) -> Response {
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let me = current.user.id;
    match db.call(move |c| load(c, me, id)).await {
        Ok(Ok((space, list, boards, books))) => pages::render_status(
            &DetailPage {
                layout: Layout::new(state, Some(Section::Bereiche), current),
                csrf: current.csrf.clone(),
                space,
                list,
                boards,
                books,
                notice,
                error,
            },
            status,
        ),
        Ok(Err(d)) => denied(state, current, d),
        Err(e) => internal(&e),
    }
}

/// Bereichsseite mit Fehlermeldung (z. B. Ordner ließ sich nicht anlegen).
pub async fn refused(state: &AppState, current: &Current, id: i64, msg: &'static str) -> Response {
    show_detail(
        state,
        current,
        id,
        None,
        Some(msg.into()),
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await
}

/// Detailseite eines Bereichs.
pub async fn detail(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Query(q): Query<Notice>,
) -> Response {
    show_detail(
        &state,
        &current,
        id,
        notice_text(&q.ok),
        None,
        StatusCode::OK,
    )
    .await
}
