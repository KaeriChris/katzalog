//! Verwaltung der Benutzergruppen, nur für Admins.
//!
//! Der Pfad liegt unter `/admin`; `auth::gate` lässt dort nur Admins durch.

use std::sync::Arc;

use askama::Template;
use axum::{
    Extension, Form,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Redirect, Response},
};
use serde::Deserialize;

use crate::{
    app::AppState,
    db::DbError,
    groups::{self, Group},
    pages::{self, Layout},
    session::Current,
    teamboard, users,
};

/// Daten der Seite (Name `v` wie bei den anderen Verwaltungsseiten).
#[derive(Debug, Default)]
struct GroupsView {
    groups: Vec<Group>,
    /// Alle Konten: Nummer und Anzeigename.
    accounts: Vec<(i64, String)>,
    notice: Option<&'static str>,
    error: Option<&'static str>,
}

impl GroupsView {
    /// Konten, die noch nicht in der Gruppe sind.
    fn outside(&self, g: &Group) -> Vec<&(i64, String)> {
        self.accounts
            .iter()
            .filter(|(id, _)| !g.members.iter().any(|m| m.id == *id))
            .collect()
    }
}

#[derive(Template)]
#[template(path = "admin_gruppen.html")]
struct AdminGroupsPage {
    layout: Layout,
    v: GroupsView,
    csrf: String,
    tab: &'static str,
}

fn internal(e: &DbError) -> Response {
    tracing::error!(error = %e, "Verwaltung Gruppen: DB-Fehler");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

async fn show(
    state: &AppState,
    current: &Current,
    notice: Option<&'static str>,
    error: Option<&'static str>,
) -> Response {
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let loaded = db.call(|c| Ok((groups::list(c)?, users::list(c)?))).await;
    let (groups, accounts) = match loaded {
        Ok(v) => v,
        Err(e) => return internal(&e),
    };
    pages::render_status(
        &AdminGroupsPage {
            layout: Layout::new(state, None, current),
            v: GroupsView {
                groups,
                accounts: accounts
                    .into_iter()
                    .map(|r| (r.user.id, r.user.display_name))
                    .collect(),
                notice,
                error,
            },
            csrf: current.csrf.clone(),
            tab: "gruppen",
        },
        if error.is_some() {
            StatusCode::UNPROCESSABLE_ENTITY
        } else {
            StatusCode::OK
        },
    )
}

/// Meldung nach Weiterleitung.
#[derive(Debug, Deserialize)]
pub struct Notice {
    #[serde(default)]
    ok: String,
}

/// Seite „Gruppen“ der Verwaltung.
pub async fn page(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Query(q): Query<Notice>,
) -> Response {
    let notice = match q.ok.as_str() {
        "angelegt" => Some("Gruppe angelegt."),
        "umbenannt" => Some("Gruppe umbenannt."),
        "geloescht" => Some("Gruppe gelöscht. Vorhandene Zuweisungen bleiben."),
        "mitglieder" => Some("Mitglieder gespeichert."),
        "team-board" => Some("Gruppe für das Team-Board gespeichert."),
        _ => None,
    };
    show(&state, &current, notice, None).await
}

/// Formular: Gruppe für das Team-Board.
#[derive(Debug, Deserialize)]
pub struct TeamBoardForm {
    csrf: String,
    /// Nummer; leer: keine Gruppe.
    #[serde(default)]
    group: String,
}

/// Legt fest, welche Gruppe das Team-Board bearbeitet.
pub async fn team_board(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Form(form): Form<TeamBoardForm>,
) -> Response {
    if !current.csrf_ok(&form.csrf) {
        return pages::csrf_failed(&state);
    }
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let group = match form.group.as_str() {
        "" => None,
        s => match s.parse::<i64>() {
            Ok(id) => Some(id),
            Err(_) => return StatusCode::BAD_REQUEST.into_response(),
        },
    };
    match db.call(move |c| teamboard::set_group(c, group)).await {
        Ok(true) => {
            tracing::info!(by = %current.user.username, group, "Gruppe für das Team-Board geändert");
            Redirect::to("/admin/gruppen?ok=team-board").into_response()
        }
        Ok(false) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => internal(&e),
    }
}

/// Formular einer Gruppe.
#[derive(Debug, Deserialize)]
pub struct GroupForm {
    csrf: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    action: String,
    #[serde(default)]
    confirm: String,
}

/// Legt eine Gruppe an.
pub async fn create(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Form(form): Form<GroupForm>,
) -> Response {
    if !current.csrf_ok(&form.csrf) {
        return pages::csrf_failed(&state);
    }
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    match db.call(move |c| groups::create(c, &form.name)).await {
        Ok(Ok(id)) => {
            tracing::info!(by = %current.user.username, id, "Gruppe angelegt");
            Redirect::to("/admin/gruppen?ok=angelegt").into_response()
        }
        Ok(Err(r)) => show(&state, &current, None, Some(r.message())).await,
        Err(e) => internal(&e),
    }
}

/// Benennt eine Gruppe um oder löscht sie (`action`).
pub async fn change(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(form): Form<GroupForm>,
) -> Response {
    if !current.csrf_ok(&form.csrf) {
        return pages::csrf_failed(&state);
    }
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let (result, ok) = match form.action.as_str() {
        "umbenennen" => (
            db.call(move |c| groups::rename(c, id, &form.name)).await,
            "umbenannt",
        ),
        "loeschen" if form.confirm != "ja" => {
            let error = "Zum Löschen bitte das Häkchen setzen.";
            return show(&state, &current, None, Some(error)).await;
        }
        "loeschen" => (
            db.call(move |c| groups::delete(c, id)).await.map(Ok),
            "geloescht",
        ),
        _ => return StatusCode::BAD_REQUEST.into_response(),
    };
    match result {
        Ok(Ok(true)) => {
            tracing::info!(by = %current.user.username, id, what = ok, "Gruppe geändert");
            Redirect::to(&format!("/admin/gruppen?ok={ok}")).into_response()
        }
        Ok(Ok(false)) => StatusCode::NOT_FOUND.into_response(),
        Ok(Err(r)) => show(&state, &current, None, Some(r.message())).await,
        Err(e) => internal(&e),
    }
}

/// Formular: Konto aufnehmen oder herausnehmen.
#[derive(Debug, Deserialize)]
pub struct MemberForm {
    csrf: String,
    user: i64,
    /// `ja` oder `nein`.
    on: String,
}

/// Ändert die Mitglieder einer Gruppe.
pub async fn member(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(form): Form<MemberForm>,
) -> Response {
    if !current.csrf_ok(&form.csrf) {
        return pages::csrf_failed(&state);
    }
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let (user, on) = (form.user, form.on == "ja");
    let res = db
        .call(move |c| {
            if on {
                groups::add(c, id, user)
            } else {
                groups::remove(c, id, user)
            }
        })
        .await;
    match res {
        Ok(true) => {
            tracing::info!(by = %current.user.username, group = id, user, on, "Gruppe: Mitglied geändert");
            Redirect::to("/admin/gruppen?ok=mitglieder").into_response()
        }
        Ok(false) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => internal(&e),
    }
}
