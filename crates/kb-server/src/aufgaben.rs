//! Startseite „Meine Aufgaben“ und die Übersicht, wer welche Aufgaben hat.

use std::{
    collections::{HashMap, hash_map::Entry},
    sync::Arc,
};

use askama::Template;
use axum::{
    Extension,
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Deserialize;

use crate::{
    app::AppState,
    boardseite::db_error,
    cards::{self, Person},
    notiz::Notice,
    pages::{self, Layout, Section},
    session::Current,
    suche::german_date,
    tasks::{self, Assigned, Cut, Filter, Load, Task},
};

/// Seite, zu der ein Formular der Karte nach dem Speichern zurückführt.
pub fn back_to(from: &str) -> Option<&'static str> {
    match from {
        "aufgaben" => Some("/aufgaben"),
        "team" => Some("/aufgaben/team"),
        _ => None,
    }
}

fn notice_text(q: &Notice) -> Option<&'static str> {
    match q.ok.as_deref()? {
        "zugewiesen" => Some("Aufgabe zugewiesen."),
        _ => None,
    }
}

impl Task {
    fn space_name(&self) -> &str {
        self.space.1.as_deref().unwrap_or("Privat")
    }

    fn due_text(&self) -> Option<String> {
        self.due.as_deref().map(german_date)
    }
}

#[derive(Template)]
#[template(path = "aufgaben.html")]
struct TasksPage {
    layout: Layout,
    csrf: String,
    me: i64,
    active: Cut<Assigned>,
    free: Cut<Task>,
    delegated: Cut<Assigned>,
    notice: Option<&'static str>,
}

/// „Meine Aufgaben“.
pub async fn page(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Query(q): Query<Notice>,
) -> Response {
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let uid = current.user.id;
    let loaded = db
        .call(move |c| {
            Ok((
                tasks::mine(c, uid)?,
                tasks::free(c, uid, false)?,
                tasks::delegated(c, uid)?,
            ))
        })
        .await;
    let (active, free, delegated) = match loaded {
        Ok(v) => v,
        Err(e) => return db_error(&e),
    };
    pages::render_status(
        &TasksPage {
            layout: Layout::new(&state, Some(Section::Kanban), &current),
            csrf: current.csrf.clone(),
            me: uid,
            active,
            free,
            delegated,
            notice: notice_text(&q),
        },
        StatusCode::OK,
    )
}

/// Filter der Übersicht aus der Adresse. Leere Felder zählen nicht.
#[derive(Debug, Default, Deserialize)]
pub struct TeamQuery {
    #[serde(default)]
    person: String,
    ok: Option<String>,
}

#[derive(Template)]
#[template(path = "aufgaben_uebersicht.html")]
struct TeamPage {
    layout: Layout,
    csrf: String,
    filter: Filter,
    /// Personen zur Auswahl im Filter.
    people: Vec<Person>,
    loads: Vec<Load>,
    rows: Cut<Assigned>,
    free: Cut<Task>,
    /// Wer in einem Bereich zuständig sein kann.
    assignable: HashMap<i64, Vec<Person>>,
    notice: Option<&'static str>,
}

impl TeamPage {
    fn is_person(&self, p: &Person) -> bool {
        self.filter.person == Some(p.id)
    }

    fn for_task(&self, t: &Task) -> &[Person] {
        self.assignable
            .get(&t.space.0)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }
}

/// Übersicht: alle Zuweisungen und freie Aufgaben aus geteilten Bereichen,
/// die das Konto selbst lesen darf.
pub async fn team(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Query(q): Query<TeamQuery>,
) -> Response {
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let filter = Filter {
        person: q.person.parse().ok(),
    };
    let uid = current.user.id;
    let loaded = db
        .call(move |c| {
            let free = tasks::free(c, uid, true)?;
            let mut assignable = HashMap::new();
            for t in &free.rows {
                if let Entry::Vacant(e) = assignable.entry(t.space.0) {
                    e.insert(cards::assignable(c, t.space.0)?);
                }
            }
            let everyone = tasks::loads(c, uid, Filter::default())?;
            Ok((
                everyone.into_iter().map(|l| l.person).collect(),
                tasks::loads(c, uid, filter)?,
                tasks::team(c, uid, filter)?,
                free,
                assignable,
            ))
        })
        .await;
    let (people, loads, rows, free, assignable) = match loaded {
        Ok(v) => v,
        Err(e) => return db_error(&e),
    };
    pages::render_status(
        &TeamPage {
            layout: Layout::new(&state, Some(Section::Kanban), &current),
            csrf: current.csrf.clone(),
            filter,
            people,
            loads,
            rows,
            free,
            assignable,
            notice: notice_text(&Notice { ok: q.ok }),
        },
        StatusCode::OK,
    )
}
