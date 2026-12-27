//! Verwaltung der eigenen Felder einer Dokumentart, nur für Admins.
//!
//! Die Pfade liegen unter `/admin`; `auth::gate` lässt dort nur Admins durch.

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
    fields::{self, Counted, Kind},
    folders::Refusal,
    pages::{self, Layout},
    session::Current,
};

/// Daten der Seite (Name `v` wie bei den anderen Verwaltungsseiten).
#[derive(Debug)]
struct FieldsView {
    /// Nummer der Dokumentart.
    id: i64,
    /// Name der Dokumentart.
    name: String,
    /// Felder, je mit der Zahl der ausgefüllten Einträge.
    fields: Vec<Counted>,
    /// Abgewiesene Eingaben für ein neues Feld.
    draft_name: String,
    draft_kind: String,
    draft_options: String,
    notice: Option<&'static str>,
    error: Option<&'static str>,
}

impl FieldsView {
    fn is_kind(&self, k: &Kind) -> bool {
        self.draft_kind == k.as_str()
    }
}

#[derive(Template)]
#[template(path = "admin_felder.html")]
struct FieldsPage {
    layout: Layout,
    v: FieldsView,
    csrf: String,
    tab: &'static str,
}

/// Meldung nach Weiterleitung.
#[derive(Debug, Deserialize)]
pub struct Notice {
    #[serde(default)]
    ok: String,
}

fn notice_text(key: &str) -> Option<&'static str> {
    Some(match key {
        "angelegt" => "Feld angelegt.",
        "gespeichert" => "Feld gespeichert.",
        "verschoben" => "Reihenfolge geändert.",
        "geloescht" => "Feld gelöscht.",
        _ => return None,
    })
}

/// Formular für ein neues oder vorhandenes Feld.
#[derive(Debug, Default, Deserialize)]
pub struct FieldForm {
    csrf: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    options: String,
    #[serde(default)]
    action: String,
    #[serde(default)]
    confirm: String,
}

fn internal(e: &DbError) -> Response {
    tracing::error!(error = %e, "Verwaltung Felder: DB-Fehler");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

async fn missing(state: Arc<AppState>, current: Current) -> Response {
    pages::not_found(State(state), Some(Extension(current))).await
}

/// `draft`: abgewiesene Eingaben, die im Formular „Neues Feld“ stehen bleiben.
async fn show(
    state: Arc<AppState>,
    current: Current,
    id: i64,
    notice: Option<&'static str>,
    refused: Option<Refusal>,
    draft: FieldForm,
) -> Response {
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let (name, list) = match db.call(move |c| fields::for_admin(c, id)).await {
        Ok(Some(v)) => v,
        Ok(None) => return missing(state, current).await,
        Err(e) => return internal(&e),
    };
    pages::render_status(
        &FieldsPage {
            layout: Layout::new(&state, None, &current),
            v: FieldsView {
                id,
                name,
                fields: list,
                draft_name: draft.name,
                draft_kind: draft.kind,
                draft_options: draft.options,
                notice,
                error: refused.map(Refusal::message),
            },
            csrf: current.csrf.clone(),
            tab: "ablage",
        },
        if refused.is_some() {
            StatusCode::UNPROCESSABLE_ENTITY
        } else {
            StatusCode::OK
        },
    )
}

fn done(doc_type: i64, ok: &str) -> Response {
    Redirect::to(&format!("/admin/ablage/arten/{doc_type}/felder?ok={ok}")).into_response()
}

/// Felder einer Dokumentart.
pub async fn page(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Query(q): Query<Notice>,
) -> Response {
    let notice = notice_text(&q.ok);
    show(state, current, id, notice, None, FieldForm::default()).await
}

/// Legt ein Feld an.
pub async fn add(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(form): Form<FieldForm>,
) -> Response {
    if !current.csrf_ok(&form.csrf) {
        return pages::csrf_failed(&state);
    }
    let Some(kind) = Kind::parse(&form.kind) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let (name, options) = (form.name.clone(), form.options.clone());
    let res = db
        .call(move |c| fields::add(c, id, &name, kind, &options))
        .await;
    match res {
        Ok(Ok(field)) => {
            tracing::info!(by = %current.user.username, doc_type = id, field, "Feld angelegt");
            done(id, "angelegt")
        }
        Ok(Err(r)) => show(state, current, id, None, Some(r), form).await,
        Err(e) => internal(&e),
    }
}

/// Ändert, verschiebt oder löscht ein Feld (`action`).
pub async fn change(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(form): Form<FieldForm>,
) -> Response {
    if !current.csrf_ok(&form.csrf) {
        return pages::csrf_failed(&state);
    }
    let ok = match form.action.as_str() {
        "speichern" => "gespeichert",
        "hoch" | "runter" => "verschoben",
        "loeschen" => "geloescht",
        _ => return StatusCode::BAD_REQUEST.into_response(),
    };
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let res = db
        .call(move |c| {
            // Vor dem Löschen, für den Rückweg zur Seite.
            let Some(doc_type) = fields::type_of(c, id)? else {
                return Ok(None);
            };
            let res = match form.action.as_str() {
                "speichern" => fields::update(c, id, &form.name, &form.options)?,
                "loeschen" => fields::delete(c, id, form.confirm == "ja")?,
                direction => Ok(fields::shift(c, id, direction == "hoch")?),
            };
            Ok(Some((doc_type, res)))
        })
        .await;
    match res {
        Ok(Some((doc_type, Ok(true)))) => {
            tracing::info!(by = %current.user.username, field = id, what = ok, "Feld geändert");
            done(doc_type, ok)
        }
        Ok(Some((_, Ok(false))) | None) => missing(state, current).await,
        Ok(Some((doc_type, Err(r)))) => {
            show(
                state,
                current,
                doc_type,
                None,
                Some(r),
                FieldForm::default(),
            )
            .await
        }
        Err(e) => internal(&e),
    }
}
