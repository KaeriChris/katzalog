//! Seite „Erinnerungen“, Formulare dazu an der Karte und die Zahl an der Glocke.

use std::sync::Arc;

use askama::Template;
use axum::{
    Extension, Form,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use jiff::tz::TimeZone;
use serde::Deserialize;

use crate::{
    app::AppState,
    auth::CsrfForm,
    boards::Refused,
    boardseite::{change, db_error, done},
    folders,
    notiz::Notice,
    pages::{self, Layout},
    reminders::{self, Change, Hit, Item, Later},
    schedule::{self, Repeat, Rule, WEEKDAYS},
    session::Current,
    token,
};

/// Zahl an der Glocke für bell.js.
pub const COUNT_PATH: &str = "/erinnerungen/zahl";

/// Erinnerung mit fertigen Texten.
#[derive(Debug)]
pub struct ReminderView {
    pub item: Item,
    /// Wie oft und wann.
    pub when: String,
    /// Nächster Termin.
    pub next: String,
}

impl ReminderView {
    pub fn new(item: Item, zone: &TimeZone) -> Self {
        Self {
            when: item.rule.describe(),
            next: item
                .next_at
                .map(|t| schedule::format(t, zone))
                .unwrap_or_default(),
            item,
        }
    }

    fn space(&self) -> &str {
        self.item.space.as_deref().unwrap_or("Privat")
    }
}

/// Fällige oder verschobene Erinnerung mit fertigen Texten.
#[derive(Debug)]
struct HitView {
    view: ReminderView,
    due: String,
    /// Verschoben auf.
    later: String,
}

/// Vorgaben für das Formular an der Karte.
#[derive(Debug)]
pub struct NewReminder {
    /// Vorgeschlagener Tag: der Termin der Karte, sonst morgen.
    pub date: String,
    /// Name der Zeitzone.
    pub zone: String,
}

impl NewReminder {
    pub fn new(due: Option<&str>, zone_name: String, zone: &TimeZone) -> Self {
        let tomorrow = schedule::today(token::now(), zone).and_then(|d| d.tomorrow().ok());
        let date = due
            .and_then(schedule::parse_date)
            .into_iter()
            .chain(tomorrow)
            .max();
        Self {
            date: date.map(|d| d.to_string()).unwrap_or_default(),
            zone: zone_name,
        }
    }

    // Aufgerufen aus der Vorlage.
    #[allow(clippy::unused_self)]
    pub fn repeats(&self) -> [Repeat; 5] {
        Repeat::ALL
    }

    #[allow(clippy::unused_self)]
    pub fn weekdays(&self) -> impl Iterator<Item = (usize, &'static str)> {
        WEEKDAYS.into_iter().enumerate()
    }

    #[allow(clippy::unused_self)]
    pub fn max_every(&self) -> i32 {
        schedule::MAX_EVERY
    }
}

#[derive(Template)]
#[template(path = "erinnerungen.html")]
struct RemindersPage {
    layout: Layout,
    csrf: String,
    due: Vec<HitView>,
    snoozed: Vec<HitView>,
    upcoming: Vec<ReminderView>,
    later: [Later; 4],
    zone: String,
    notice: Option<&'static str>,
}

/// Liste der Erinnerungen.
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
                reminders::hits(c, uid)?,
                reminders::upcoming(c, uid)?,
                schedule::zone(c)?,
                schedule::zone_name(c)?,
            ))
        })
        .await;
    let (hits, upcoming, zone, zone_name) = match loaded {
        Ok(v) => v,
        Err(e) => return db_error(&e),
    };
    let now = token::now();
    let (due, snoozed): (Vec<Hit>, Vec<Hit>) = hits.into_iter().partition(|h| h.show_at <= now);
    let views = |all: Vec<Hit>| -> Vec<HitView> {
        all.into_iter()
            .map(|h| HitView {
                due: schedule::format(h.due_at, &zone),
                later: schedule::format(h.show_at, &zone),
                view: ReminderView::new(h.item, &zone),
            })
            .collect()
    };
    pages::render_status(
        &RemindersPage {
            layout: Layout::new(&state, None, &current),
            csrf: current.csrf.clone(),
            due: views(due),
            snoozed: views(snoozed),
            upcoming: upcoming
                .into_iter()
                .map(|r| ReminderView::new(r, &zone))
                .collect(),
            later: Later::ALL,
            zone: zone_name,
            notice: match q.ok.as_deref() {
                Some("spaeter") => Some("Verschoben."),
                Some("geloescht") => Some("Erinnerung gelöscht."),
                _ => None,
            },
        },
        StatusCode::OK,
    )
}

/// Zahl der fälligen Erinnerungen als Text, für offene Seiten.
pub async fn count(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
) -> Response {
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let uid = current.user.id;
    match db
        .call(move |c| reminders::count(c, uid, token::now()))
        .await
    {
        Ok(n) => (
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            pages::open_count(n).unwrap_or_else(|| "0".into()),
        )
            .into_response(),
        Err(e) => db_error(&e),
    }
}

/// Formular: neue Erinnerung.
#[derive(Debug, Default, Deserialize)]
pub struct NewForm {
    csrf: String,
    date: String,
    time: String,
    repeat: String,
    #[serde(default)]
    every: String,
    #[serde(default)]
    until: String,
    /// `alle` oder nur für das eigene Konto.
    #[serde(default)]
    who: String,
    d0: Option<String>,
    d1: Option<String>,
    d2: Option<String>,
    d3: Option<String>,
    d4: Option<String>,
    d5: Option<String>,
    d6: Option<String>,
}

const BAD_WHEN: &str = "Bitte ein gültiges Datum und eine Uhrzeit wie 09:00 eingeben.";
const BAD_REPEAT: &str = "Bitte die Wiederholung prüfen: „alle“ geht von 1 bis 99.";

impl NewForm {
    /// Prüft die Eingaben. Was zur gewählten Wiederholung nicht passt, zählt nicht.
    fn rule(&self) -> Result<Rule, &'static str> {
        let start = schedule::parse_date(&self.date).ok_or(BAD_WHEN)?;
        let time = schedule::parse_time(&self.time).ok_or(BAD_WHEN)?;
        let repeat = Repeat::parse(&self.repeat).ok_or(BAD_REPEAT)?;
        let mut rule = Rule {
            start,
            time,
            repeat,
            every: 1,
            weekdays: 0,
            until: None,
        };
        if repeat == Repeat::Once {
            return Ok(rule);
        }
        if !self.every.trim().is_empty() {
            rule.every = self
                .every
                .trim()
                .parse()
                .ok()
                .filter(|n| (1..=schedule::MAX_EVERY).contains(n))
                .ok_or(BAD_REPEAT)?;
        }
        if folders::parse_date(&self.until) != Ok(None) {
            rule.until = Some(schedule::parse_date(&self.until).ok_or(BAD_WHEN)?);
        }
        if repeat == Repeat::Weekly {
            let days = [
                &self.d0, &self.d1, &self.d2, &self.d3, &self.d4, &self.d5, &self.d6,
            ];
            for (i, _) in days.iter().enumerate().filter(|(_, d)| d.is_some()) {
                rule.weekdays |= 1 << i;
            }
            // Ohne Auswahl: am Wochentag des ersten Datums.
            if rule.weekdays == 0 {
                rule.weekdays = schedule::weekday_bit(start.weekday());
            }
        }
        Ok(rule)
    }
}

/// Erinnerung an einer Karte anlegen.
pub async fn create(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(f): Form<NewForm>,
) -> Response {
    let res = change(&state, &current, &f.csrf, false, None, {
        let (rule, for_all) = (f.rule(), f.who == "alle");
        move |c, uid| match rule {
            Ok(r) => reminders::create(c, uid, id, for_all, &r, token::now()),
            Err(m) => Ok(Err(Refused::No(m))),
        }
    });
    match res.await {
        Ok(_) => done(false, &format!("/karte/{id}?ok=erinnerung#erinnerungen")),
        Err(r) => r,
    }
}

/// Fällige Erinnerung abhaken.
pub async fn dismiss(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(f): Form<CsrfForm>,
) -> Response {
    let res = change(&state, &current, &f.csrf, false, None, move |c, uid| {
        reminders::dismiss(c, uid, id).map(Ok)
    });
    match res.await {
        Ok(()) => done(false, "/erinnerungen"),
        Err(r) => r,
    }
}

/// Formular: später erinnern.
#[derive(Debug, Deserialize)]
pub struct LaterForm {
    csrf: String,
    later: String,
}

/// Fällige Erinnerung verschieben.
pub async fn snooze(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(f): Form<LaterForm>,
) -> Response {
    let Some(later) = Later::parse(&f.later) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let res = change(&state, &current, &f.csrf, false, None, move |c, uid| {
        reminders::snooze(c, uid, id, later, token::now())
    });
    match res.await {
        Ok(()) => done(false, "/erinnerungen?ok=spaeter"),
        Err(r) => r,
    }
}

/// Formular: aussetzen, fortsetzen oder löschen.
#[derive(Debug, Deserialize)]
pub struct ChangeForm {
    csrf: String,
    /// `ja`: aussetzen.
    #[serde(default)]
    on: String,
    /// `karte`: zurück zur Karte statt zur Liste.
    #[serde(default)]
    from: String,
}

async fn apply(
    state: &AppState,
    current: &Current,
    id: i64,
    f: ChangeForm,
    what: Change,
) -> Response {
    let res = change(state, current, &f.csrf, false, None, move |c, uid| {
        reminders::change(c, uid, id, what, token::now())
    });
    let deleted = what == Change::Delete;
    match res.await {
        Ok(card) if f.from == "karte" => {
            let ok = if deleted { "?ok=erinnerung-weg" } else { "" };
            done(false, &format!("/karte/{card}{ok}#erinnerungen"))
        }
        Ok(_) if deleted => done(false, "/erinnerungen?ok=geloescht"),
        Ok(_) => done(false, "/erinnerungen"),
        Err(r) => r,
    }
}

/// Aussetzen oder fortsetzen.
pub async fn pause(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(f): Form<ChangeForm>,
) -> Response {
    let on = f.on == "ja";
    apply(&state, &current, id, f, Change::Pause(on)).await
}

/// Löschen.
pub async fn delete(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(f): Form<ChangeForm>,
) -> Response {
    apply(&state, &current, id, f, Change::Delete).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_form_becomes_a_rule() {
        let form = |repeat: &str, every: &str, until: &str| NewForm {
            // Ein Dienstag.
            date: "2027-01-05".into(),
            time: "09:00".into(),
            repeat: repeat.into(),
            every: every.into(),
            until: until.into(),
            ..NewForm::default()
        };
        // Bei „einmal“ zählt der Rest nicht, auch wenn dort Unsinn steht.
        assert_eq!(form("once", "x", "x").rule().unwrap().every, 1);
        let weekly = form("weekly", "2", "2027-12-31").rule().unwrap();
        assert_eq!((weekly.every, weekly.weekdays), (2, 0b10));
        assert!(weekly.until.is_some());
        let chosen = NewForm {
            d0: Some("ja".into()),
            d6: Some("ja".into()),
            ..form("weekly", "", "")
        };
        assert_eq!(chosen.rule().unwrap().weekdays, 0b100_0001);
        for (repeat, every, until, want) in [
            ("daily", "0", "", BAD_REPEAT),
            ("daily", "100", "", BAD_REPEAT),
            ("hourly", "1", "", BAD_REPEAT),
            ("daily", "1", "morgen", BAD_WHEN),
        ] {
            assert_eq!(form(repeat, every, until).rule(), Err(want));
        }
    }
}
