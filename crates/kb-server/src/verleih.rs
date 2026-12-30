//! Seite „Verleih“ ([`crate::loans`]): was verliehen ist, die Geräte und beide
//! Formulare.

use std::sync::Arc;

use askama::Template;
use axum::{
    Extension, Form,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use rusqlite::Connection;
use serde::Deserialize;

use crate::{
    app::AppState,
    boards::{Outcome, Refused},
    boardseite::{db_error, done},
    loans::{self, Device, Loan},
    notiz::Notice,
    pages::{self, Layout, Section},
    schedule,
    session::Current,
    spaces::Denied,
    suche::german_date,
    token,
};

/// Eingaben beider Formulare, damit sie nach einem Fehler stehen bleiben.
#[derive(Debug, Default)]
struct Draft {
    number: String,
    kind: String,
    /// Gewähltes Gerät.
    device: i64,
    loan: Option<Loan>,
    /// Kommentar, der nicht gespeichert werden konnte, mit seinem Gerät.
    note: Option<(i64, String)>,
}

#[derive(Template)]
#[template(path = "verleih.html")]
struct LoansPage {
    layout: Layout,
    csrf: String,
    devices: Vec<Device>,
    draft: Draft,
    /// Vorgaben für das Formular „Gerät verleihen“.
    loan: Loan,
    max_device: usize,
    max_borrower: usize,
    max_duration: usize,
    max_note: usize,
    notice: Option<&'static str>,
    error: Option<&'static str>,
}

impl LoansPage {
    fn any_lent(&self) -> bool {
        self.devices.iter().any(|d| d.loan.is_some())
    }

    /// Nicht gespeicherter Kommentar zu diesem Gerät.
    fn note_draft(&self, id: &i64) -> Option<&str> {
        let (of, text) = self.draft.note.as_ref()?;
        (of == id).then_some(text)
    }

    fn any_free(&self) -> bool {
        self.devices.iter().any(|d| d.loan.is_none())
    }
}

impl Loan {
    fn when(&self) -> String {
        format!("{}, {}", german_date(&self.lent_on), self.lent_at)
    }
}

async fn show(
    state: &AppState,
    current: &Current,
    draft: Draft,
    notice: Option<&'static str>,
    error: Option<&'static str>,
) -> Response {
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let loaded = db.call(|c| Ok((loans::list(c)?, schedule::zone(c)?)));
    let (devices, zone) = match loaded.await {
        Ok(v) => v,
        Err(e) => return db_error(&e),
    };
    let loan = draft.loan.clone().unwrap_or_else(|| {
        let (lent_on, lent_at) = schedule::now(token::now(), &zone).unwrap_or_default();
        Loan {
            borrower: String::new(),
            lent_on,
            lent_at,
            duration: String::new(),
        }
    });
    pages::render_status(
        &LoansPage {
            layout: Layout::new(state, Some(Section::Kanban), current),
            csrf: current.csrf.clone(),
            devices,
            draft,
            loan,
            max_device: loans::MAX_DEVICE,
            max_borrower: loans::MAX_BORROWER,
            max_duration: loans::MAX_DURATION,
            max_note: loans::MAX_NOTE,
            notice,
            error,
        },
        if error.is_some() {
            StatusCode::UNPROCESSABLE_ENTITY
        } else {
            StatusCode::OK
        },
    )
}

/// Seite „Verleih“.
pub async fn page(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Query(q): Query<Notice>,
) -> Response {
    let notice = match q.ok.as_deref() {
        Some("geraet") => Some("Gerät hinzugefügt."),
        Some("kommentar") => Some("Kommentar gespeichert."),
        Some("geloescht") => Some("Gerät gelöscht."),
        Some("verliehen") => Some("Gerät verliehen."),
        Some("zurueck") => Some("Gerät zurückgegeben."),
        _ => None,
    };
    show(&state, &current, Draft::default(), notice, None).await
}

/// Führt eine Änderung aus. Geht sie nicht, zeigt die Seite den Grund und die
/// Eingaben aus `draft`.
async fn save(
    state: &AppState,
    current: &Current,
    csrf: &str,
    ok: &str,
    draft: Draft,
    f: impl FnOnce(&mut Connection) -> Outcome<()> + Send + 'static,
) -> Response {
    if !current.csrf_ok(csrf) {
        return pages::csrf_failed(state);
    }
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    match db.call(f).await {
        Ok(Ok(())) => done(false, &format!("/verleih?ok={ok}")),
        Ok(Err(Refused::No(m))) => show(state, current, draft, None, Some(m)).await,
        Ok(Err(Refused::Denied(Denied::NotFound | Denied::Forbidden))) => pages::error_page(
            state,
            current,
            StatusCode::NOT_FOUND,
            "Nicht gefunden",
            "Dieses Gerät oder diesen Verleih gibt es nicht mehr.",
        ),
        Err(e) => db_error(&e),
    }
}

/// Formular: neues Gerät.
#[derive(Debug, Deserialize)]
pub struct DeviceForm {
    csrf: String,
    number: String,
    kind: String,
}

/// Gerät hinzufügen.
pub async fn add_device(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Form(f): Form<DeviceForm>,
) -> Response {
    let draft = Draft {
        number: f.number.clone(),
        kind: f.kind.clone(),
        ..Draft::default()
    };
    save(&state, &current, &f.csrf, "geraet", draft, move |c| {
        loans::add_device(c, &f.number, &f.kind)
    })
    .await
}

/// Formular ohne eigene Angaben.
#[derive(Debug, Deserialize)]
pub struct PlainForm {
    csrf: String,
}

/// Formular: Kommentar zu einem Gerät.
#[derive(Debug, Deserialize)]
pub struct NoteForm {
    csrf: String,
    /// Kommentar, den das Formular gezeigt hat.
    before: String,
    note: String,
}

/// Kommentar speichern.
pub async fn set_note(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(f): Form<NoteForm>,
) -> Response {
    let draft = Draft {
        note: Some((id, f.note.clone())),
        ..Draft::default()
    };
    save(&state, &current, &f.csrf, "kommentar", draft, move |c| {
        loans::set_note(c, id, &f.before, &f.note)
    })
    .await
}

/// Gerät löschen.
pub async fn delete_device(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(f): Form<PlainForm>,
) -> Response {
    let draft = Draft::default();
    save(&state, &current, &f.csrf, "geloescht", draft, move |c| {
        loans::delete_device(c, id)
    })
    .await
}

/// Formular: Gerät verleihen.
#[derive(Debug, Deserialize)]
pub struct LendForm {
    csrf: String,
    device: i64,
    borrower: String,
    date: String,
    time: String,
    duration: String,
}

/// Gerät verleihen.
pub async fn lend(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Form(f): Form<LendForm>,
) -> Response {
    let loan = Loan {
        borrower: f.borrower,
        lent_on: f.date,
        lent_at: f.time,
        duration: f.duration,
    };
    let draft = Draft {
        device: f.device,
        loan: Some(loan.clone()),
        ..Draft::default()
    };
    save(&state, &current, &f.csrf, "verliehen", draft, move |c| {
        loans::lend(c, f.device, &loan)
    })
    .await
}

/// Formular: Rückgabe.
#[derive(Debug, Deserialize)]
pub struct ReturnForm {
    csrf: String,
    /// Der Verleih, den die Seite gezeigt hat.
    loan: i64,
}

/// Rückgabe.
pub async fn give_back(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(f): Form<ReturnForm>,
) -> Response {
    let draft = Draft::default();
    save(&state, &current, &f.csrf, "zurueck", draft, move |c| {
        loans::give_back(c, id, f.loan)
    })
    .await
}
