//! Startseite „Meine Aufgaben“ und die Team-Übersicht für Vorgesetzte und Admins.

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
    cards::{self, Answer, Person},
    groups,
    notiz::Notice,
    pages::{self, Layout, Section},
    session::Current,
    suche::german_date,
    tasks::{self, Assigned, Cut, Filter, For, Load, Task},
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
        "angenommen" => Some("Aufgabe angenommen."),
        "abgelehnt" => Some("Aufgabe abgelehnt."),
        "zugewiesen" => Some("Aufgabe zugewiesen."),
        _ => None,
    }
}

/// Darf das Konto die Team-Übersicht öffnen?
pub fn sees_team(current: &Current) -> bool {
    current.user.is_lead || current.user.is_admin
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
    asked: Cut<Assigned>,
    free: Cut<Task>,
    delegated: Cut<Assigned>,
    /// Reiter „Team-Übersicht“ zeigen?
    team_view: bool,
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
                tasks::mine(c, uid, Answer::Accepted)?,
                tasks::mine(c, uid, Answer::Open)?,
                tasks::free(c, uid, For::Taking)?,
                tasks::delegated(c, uid)?,
            ))
        })
        .await;
    let (active, asked, free, delegated) = match loaded {
        Ok(v) => v,
        Err(e) => return db_error(&e),
    };
    pages::render_status(
        &TasksPage {
            layout: Layout::new(&state, Some(Section::Aufgaben), &current),
            csrf: current.csrf.clone(),
            me: uid,
            active,
            asked,
            free,
            delegated,
            team_view: sees_team(&current),
            notice: notice_text(&q),
        },
        StatusCode::OK,
    )
}

/// Filter der Team-Übersicht aus der Adresse. Leere Felder zählen nicht.
#[derive(Debug, Default, Deserialize)]
pub struct TeamQuery {
    #[serde(default)]
    gruppe: String,
    #[serde(default)]
    person: String,
    #[serde(default)]
    antwort: String,
    ok: Option<String>,
}

#[derive(Template)]
#[template(path = "aufgaben_team.html")]
struct TeamPage {
    layout: Layout,
    csrf: String,
    filter: Filter,
    groups: Vec<(i64, String)>,
    /// Personen zur Auswahl im Filter.
    people: Vec<Person>,
    answers: [Answer; 3],
    loads: Vec<Load>,
    rows: Cut<Assigned>,
    free: Cut<Task>,
    /// Wer in einem Bereich zuständig sein kann.
    assignable: HashMap<i64, Vec<Person>>,
    team_view: bool,
    notice: Option<&'static str>,
}

impl TeamPage {
    fn is_group(&self, id: &i64) -> bool {
        self.filter.group == Some(*id)
    }

    fn is_person(&self, p: &Person) -> bool {
        self.filter.person == Some(p.id)
    }

    fn is_answer(&self, a: &Answer) -> bool {
        self.filter.answer == Some(*a)
    }

    fn for_task(&self, t: &Task) -> &[Person] {
        self.assignable
            .get(&t.space.0)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }
}

/// Team-Übersicht: alle Zuweisungen und freie Aufgaben aus geteilten Bereichen,
/// die das Konto selbst lesen darf.
pub async fn team(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Query(q): Query<TeamQuery>,
) -> Response {
    if !sees_team(&current) {
        return pages::error_page(
            &state,
            &current,
            StatusCode::FORBIDDEN,
            "Kein Zugriff",
            "Die Team-Übersicht ist nur für Vorgesetzte und Administratoren.",
        );
    }
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let filter = Filter {
        group: q.gruppe.parse().ok(),
        person: q.person.parse().ok(),
        answer: Answer::parse(&q.antwort),
    };
    let uid = current.user.id;
    let loaded = db
        .call(move |c| {
            let free = tasks::free(c, uid, For::Sharing)?;
            let mut assignable = HashMap::new();
            for t in &free.rows {
                if let Entry::Vacant(e) = assignable.entry(t.space.0) {
                    e.insert(cards::assignable(c, t.space.0)?);
                }
            }
            let everyone = tasks::loads(c, uid, Filter::default())?;
            Ok((
                groups::names(c)?,
                everyone.into_iter().map(|l| l.person).collect(),
                tasks::loads(c, uid, filter)?,
                tasks::team(c, uid, filter)?,
                free,
                assignable,
            ))
        })
        .await;
    let (groups, people, loads, rows, free, assignable) = match loaded {
        Ok(v) => v,
        Err(e) => return db_error(&e),
    };
    pages::render_status(
        &TeamPage {
            layout: Layout::new(&state, Some(Section::Aufgaben), &current),
            csrf: current.csrf.clone(),
            filter,
            groups,
            people,
            answers: [Answer::Open, Answer::Accepted, Answer::Declined],
            loads,
            rows,
            free,
            assignable,
            team_view: true,
            notice: notice_text(&Notice { ok: q.ok }),
        },
        StatusCode::OK,
    )
}
