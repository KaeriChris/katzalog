//! Seiten des Team-Boards: Archiv und Formulare für verliehene Geräte. Das Board
//! selbst zeigt [`crate::boardseite`], seine Karten [`crate::karte`].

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
    auth::CsrfForm,
    boards::{self, Outcome, Refused},
    boardseite::{change, db_error, done, refused},
    cards,
    loans::{self, Loan, Raw, Unit},
    notiz,
    pages::{self, Layout, Section},
    quota::At,
    schedule,
    session::Current,
    spaces::Role,
    teamboard::{self, Archived},
    token,
};

/// Zum Team-Board, dessen Nummer von der Installation abhängt.
pub async fn open(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
) -> Response {
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let uid = current.user.id;
    match db.call(move |c| teamboard::get(c, uid, Role::Read)).await {
        Ok(Ok(b)) => Redirect::to(&format!("/board/{}", b.id)).into_response(),
        Ok(Err(d)) => refused(&state, &current, d.into(), false),
        Err(e) => db_error(&e),
    }
}

/// Zeile im Archiv.
#[derive(Debug)]
struct ArchiveRow {
    card: Archived,
    when: String,
}

#[derive(Template)]
#[template(path = "team_archiv.html")]
struct ArchivePage {
    layout: Layout,
    csrf: String,
    board: i64,
    rows: Vec<ArchiveRow>,
    can_write: bool,
    /// Vorige und nächste Seite.
    newer: Option<i64>,
    older: Option<i64>,
    notice: Option<&'static str>,
}

/// Seite des Archivs, ab 1.
#[derive(Debug, Deserialize)]
pub struct ArchiveQuery {
    seite: Option<String>,
    ok: Option<String>,
}

/// Archiv ansehen.
pub async fn archive_page(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Query(q): Query<ArchiveQuery>,
) -> Response {
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let number = |s: &str| s.parse().ok().filter(|n| (1..=1_000_000).contains(n));
    let page: i64 = q.seite.as_deref().and_then(number).unwrap_or(1);
    let uid = current.user.id;
    let loaded = db
        .call(move |c| {
            Ok(match teamboard::get(c, uid, Role::Read)? {
                Ok(b) => Ok((teamboard::archived(c, b.id, page - 1)?, b)),
                Err(d) => Err(d),
            })
        })
        .await;
    let (mut rows, board) = match loaded {
        Ok(Ok(v)) => v,
        Ok(Err(d)) => return refused(&state, &current, d.into(), false),
        Err(e) => return db_error(&e),
    };
    let max = usize::try_from(teamboard::PAGE).unwrap_or(usize::MAX);
    let more = rows.len() > max;
    rows.truncate(max);
    pages::render_status(
        &ArchivePage {
            layout: Layout::new(&state, Some(Section::Aufgaben), &current),
            csrf: current.csrf.clone(),
            board: board.id,
            rows: rows
                .into_iter()
                .map(|card| ArchiveRow {
                    when: token::format_utc(card.archived_at),
                    card,
                })
                .collect(),
            can_write: board.space.role >= Role::Write,
            newer: (page > 1).then_some(page - 1),
            older: more.then_some(page + 1),
            notice: (q.ok.as_deref() == Some("zurueck")).then_some("Zurück auf dem Board."),
        },
        StatusCode::OK,
    )
}

/// Alles Erledigte ins Archiv legen.
pub async fn archive_done(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Form(f): Form<CsrfForm>,
) -> Response {
    let res = change(&state, &current, &f.csrf, false, None, |c, uid| {
        teamboard::archive_done(c, uid)
    });
    match res.await {
        Ok(()) => done(false, "/team-board/archiv"),
        Err(r) => r,
    }
}

/// Formular: ins Archiv oder zurück.
#[derive(Debug, Deserialize)]
pub struct ArchiveForm {
    csrf: String,
    /// `ja` oder `nein`.
    on: String,
    /// `archiv`: Das Formular stand im Archiv, sonst auf der Karte.
    #[serde(default)]
    from: String,
}

/// Eine Karte ins Archiv legen oder zurückholen.
pub async fn archive(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(f): Form<ArchiveForm>,
) -> Response {
    let on = f.on == "ja";
    let res = change(&state, &current, &f.csrf, false, None, move |c, uid| {
        teamboard::archive(c, uid, id, on)
    });
    match res.await {
        Ok(()) if f.from == "archiv" => done(false, "/team-board/archiv?ok=zurueck"),
        Ok(()) if on => done(false, &format!("/karte/{id}?ok=archiviert")),
        Ok(()) => done(false, &format!("/karte/{id}?ok=zurueck")),
        Err(r) => r,
    }
}

// ------------------------------------------------------- Verleih

#[derive(Template)]
#[template(path = "team_verleih.html")]
struct LoanPage {
    layout: Layout,
    csrf: String,
    heading: &'static str,
    /// Adresse des Formulars.
    action: String,
    /// Seite für „Abbrechen“.
    back: String,
    raw: Raw,
    units: [Unit; 3],
    max_device: usize,
    max_borrower: usize,
    max_amount: i64,
    zone: String,
    error: Option<&'static str>,
}

/// Wozu das Formular gehört.
#[derive(Debug, Clone, Copy)]
enum Place {
    /// Neues Gerät in dieser Liste.
    List(i64),
    /// Angaben an dieser Karte.
    Card(i64),
}

impl From<Loan> for Raw {
    fn from(l: Loan) -> Self {
        Self {
            kind: l.kind,
            number: l.number,
            borrower: l.borrower,
            date: l.lent_on,
            time: l.lent_at,
            amount: l.amount.to_string(),
            unit: l.unit.as_str().into(),
        }
    }
}

/// Zeigt das Formular. `sent` sind Eingaben, die nicht gespeichert werden konnten,
/// mit dem Grund.
async fn loan_form(
    state: &AppState,
    current: &Current,
    at: Place,
    sent: Option<(Raw, &'static str)>,
) -> Response {
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let uid = current.user.id;
    let loaded = db
        .call(move |c| -> Outcome<_> {
            let (raw, back) = match at {
                Place::List(list) => {
                    let board = match boards::of_list(c, uid, list, Role::Write)? {
                        Ok(b) => b,
                        Err(d) => return Ok(Err(d.into())),
                    };
                    let lists = boards::lists(c, board.id)?;
                    if !lists.iter().any(|l| l.id == list && l.loans) {
                        return Ok(Err(Refused::No(loans::NOT_A_LOAN)));
                    }
                    let now = schedule::now(token::now(), &schedule::zone(c)?);
                    let (date, time) = now.unwrap_or_default();
                    let raw = Raw {
                        date,
                        time,
                        amount: "1".into(),
                        unit: Unit::Weeks.as_str().into(),
                        ..Raw::default()
                    };
                    (raw, format!("/board/{}#liste-{list}", board.id))
                }
                Place::Card(id) => match cards::get(c, uid, id, Role::Write)? {
                    Ok(k) if k.archived_at.is_some() => {
                        return Ok(Err(Refused::No(cards::ARCHIVED)));
                    }
                    Ok(k) => match k.loan {
                        Some(l) => (l.into(), format!("/karte/{id}")),
                        None => return Ok(Err(Refused::No(loans::NOT_A_LOAN))),
                    },
                    Err(d) => return Ok(Err(d.into())),
                },
            };
            Ok(Ok((raw, back, schedule::zone_name(c)?)))
        })
        .await;
    let (saved, back, zone) = match loaded {
        Ok(Ok(v)) => v,
        Ok(Err(r)) => return refused(state, current, r, false),
        Err(e) => return db_error(&e),
    };
    let (raw, error) = match sent {
        Some((raw, error)) => (raw, Some(error)),
        None => (saved, None),
    };
    let (heading, action) = match at {
        Place::List(list) => ("Gerät verleihen", format!("/liste/{list}/verleih")),
        Place::Card(id) => ("Verleih ändern", format!("/karte/{id}/verleih")),
    };
    pages::render_status(
        &LoanPage {
            layout: Layout::new(state, Some(Section::Aufgaben), current),
            csrf: current.csrf.clone(),
            heading,
            action,
            back,
            raw,
            units: Unit::ALL,
            max_device: loans::MAX_DEVICE,
            max_borrower: loans::MAX_BORROWER,
            max_amount: loans::MAX_AMOUNT,
            zone,
            error,
        },
        if error.is_some() {
            StatusCode::UNPROCESSABLE_ENTITY
        } else {
            StatusCode::OK
        },
    )
}

/// Formular eines verliehenen Geräts.
#[derive(Debug, Deserialize)]
pub struct LoanForm {
    csrf: String,
    kind: String,
    number: String,
    borrower: String,
    date: String,
    time: String,
    amount: String,
    unit: String,
}

/// Speichert das Formular. Geht das nicht, bleiben die Eingaben stehen.
async fn save_loan(state: &AppState, current: &Current, at: Place, f: LoanForm) -> Response {
    if !current.csrf_ok(&f.csrf) {
        return pages::csrf_failed(state);
    }
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let uid = current.user.id;
    let raw = Raw {
        kind: f.kind,
        number: f.number,
        borrower: f.borrower,
        date: f.date,
        time: f.time,
        amount: f.amount,
        unit: f.unit,
    };
    let given = raw.clone();
    let res = match at {
        Place::List(list) => {
            notiz::store(&db, uid, At::List(list), 0, 1, move |c| {
                Ok(loans::lend(c, uid, list, &given)?
                    .map(|board| format!("/board/{board}#liste-{list}")))
            })
            .await
        }
        Place::Card(id) => db
            .call(move |c| {
                Ok(loans::update(c, uid, id, &given)?
                    .map(|()| format!("/karte/{id}?ok=gespeichert")))
            })
            .await
            .map(Ok),
    };
    match res {
        Ok(Ok(Ok(to))) => done(false, &to),
        Ok(Err(m) | Ok(Err(Refused::No(m)))) => loan_form(state, current, at, Some((raw, m))).await,
        Ok(Ok(Err(denied))) => refused(state, current, denied, false),
        Err(e) => db_error(&e),
    }
}

/// Formular „Gerät verleihen“.
pub async fn lend_page(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(list): Path<i64>,
) -> Response {
    loan_form(&state, &current, Place::List(list), None).await
}

/// Gerät verleihen.
pub async fn lend(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(list): Path<i64>,
    Form(f): Form<LoanForm>,
) -> Response {
    save_loan(&state, &current, Place::List(list), f).await
}

/// Formular „Verleih ändern“.
pub async fn loan_page(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
) -> Response {
    loan_form(&state, &current, Place::Card(id), None).await
}

/// Angaben zum Verleih ändern.
pub async fn loan_save(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(f): Form<LoanForm>,
) -> Response {
    save_loan(&state, &current, Place::Card(id), f).await
}
