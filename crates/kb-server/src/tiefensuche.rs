//! Seite „Tiefensuche“, Reiter neben der normalen Suche.
//!
//! Die Seite schickt das Formular per Skript und liest die Antwort Zeile für
//! Zeile, während die Suche läuft (`tiefensuche.js`). Es gibt keine Kennung und
//! kein „Zurück“: Mit der Verbindung endet die Suche ([`deep`]). Suchwörter
//! stehen nur in der Anfrage, Treffer nur in der Antwort.
//!
//! Jede Zeile beginnt mit ihrer Art, danach Felder mit Tabulator. Fertiges HTML
//! kommt aus Vorlagen, die alles maskieren.

use std::{sync::Arc, time::Duration};

use askama::Template;
use axum::{
    Extension, Form,
    body::{Body, Bytes},
    extract::State,
    http::{HeaderName, StatusCode, header},
    response::{IntoResponse, Response},
};
use kb_text::fold::Place;
use serde::Deserialize;
use tokio::sync::mpsc;

use crate::{
    app::AppState,
    deep::{self, DeepHit, Event, Job, Scope},
    live::Events,
    pages::{self, Layout, Section},
    search,
    session::Current,
    suche::Row,
};

/// So lange wartet eine neue Suche darauf, dass die vorige derselben Person
/// endet, etwa nach dem Neuladen der Seite.
const OWN_WAIT: Duration = Duration::from_secs(8);
/// So oft kommt ein Lebenszeichen. Daran merkt der Server auch, dass niemand
/// mehr zuhört.
const HEARTBEAT: Duration = Duration::from_secs(3);
/// So lange darf der Browser eine Zeile nicht abnehmen.
const STALL: Duration = Duration::from_secs(60);

#[derive(Template)]
#[template(path = "tiefensuche.html")]
struct DeepPage {
    layout: Layout,
    csrf: String,
    ready: bool,
    tab: &'static str,
}

/// Leere Seite.
pub async fn page(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
) -> Response {
    pages::render(&DeepPage {
        layout: Layout::new(&state, Some(Section::Suche), &current),
        csrf: current.csrf.clone(),
        ready: state.deep.ready(),
        tab: "tief",
    })
}

/// Formular der Tiefensuche.
#[derive(Deserialize)]
pub struct DeepForm {
    csrf: String,
    #[serde(default)]
    q: String,
    #[serde(default)]
    wo: String,
}

#[derive(Template)]
#[template(path = "tiefensuche_treffer.html")]
struct HitLine {
    h: Row,
    secret: bool,
    places: Vec<(String, Vec<kb_text::fold::Piece>)>,
    more: bool,
    partial: bool,
}

#[derive(Template)]
#[template(
    source = "<li><a href=\"/eintrag/{{ id }}\" target=\"_blank\" rel=\"noopener\">{{ title }}</a> <span class=\"hint\">{{ why }}</span></li>",
    ext = "html"
)]
struct UnreadLine {
    id: i64,
    title: String,
    why: &'static str,
}

/// Eine Zeile aus Art und Feld. Zeilenumbrüche im HTML bedeuten nichts.
fn line(kind: &str, rest: &str) -> String {
    format!("{kind}\t{}\n", rest.replace(['\n', '\r'], " "))
}

fn html(kind: &str, t: &impl Template) -> Option<String> {
    match t.render() {
        Ok(h) => Some(line(kind, &h)),
        Err(e) => {
            tracing::error!(error = %e, "Tiefensuche: Vorlage");
            None
        }
    }
}

fn hit_line(found: DeepHit, words: &[String]) -> Option<String> {
    let DeepHit {
        hit,
        secret,
        places,
        more,
        partial,
    } = found;
    let shown = search::show_in(&hit, words, None, Place::Anywhere);
    html(
        "treffer",
        &HitLine {
            h: Row::new(hit, shown, ""),
            secret,
            places,
            more,
            partial,
        },
    )
}

fn event_line(e: Event, words: &[String]) -> Option<String> {
    match e {
        Event::Waiting => Some(line("warten", "")),
        Event::Progress(done, total, page) => {
            let (at, of) = page.unwrap_or((0, 0));
            Some(format!("stand\t{done}\t{total}\t{at}\t{of}\n"))
        }
        Event::Hit(h) => hit_line(*h, words),
        Event::Unread(id, title, why) => html(
            "ungelesen",
            &UnreadLine {
                id,
                title,
                why: why.label(),
            },
        ),
        Event::End => Some(line("ende", "")),
        Event::Broken => Some(line(
            "abbruch",
            "Die Suche wurde abgebrochen und ist nicht vollständig. Bist du noch angemeldet?",
        )),
    }
}

fn answer(body: Body) -> Response {
    (
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            // nginx soll Treffer nicht sammeln.
            (HeaderName::from_static("x-accel-buffering"), "no"),
        ],
        body,
    )
        .into_response()
}

/// Sucht und antwortet, solange jemand zuhört.
pub async fn search(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Form(form): Form<DeepForm>,
) -> Response {
    if !current.csrf_ok(&form.csrf) {
        return pages::csrf_failed(&state);
    }
    let Some(db) = state.store.db().filter(|_| state.deep.ready()) else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let refuse = |why: &str| answer(Body::from(line("fehler", why)));
    let words = match search::parse(form.q.trim()) {
        Ok(w) if w.is_empty() => return refuse("Bitte mindestens ein Suchwort eingeben."),
        Ok(w) => w,
        Err(e) => return refuse(e.message()),
    };
    let scope = match form.wo.as_str() {
        "alles" => Scope::All,
        "privat" => Scope::Private,
        _ => Scope::Shared,
    };
    let Some(own) = deep::OWN.take(current.user.id, OWN_WAIT).await else {
        return refuse(
            "Bei dir läuft schon eine Tiefensuche, vielleicht in einem anderen Tab. \
             Halte sie dort zuerst an.",
        );
    };
    let job = Job {
        db,
        reader: state.deep.clone(),
        ticket: current.ticket(state.config.session),
        words: words.clone(),
        scope,
    };
    let live = state.live.clone();
    let (tx, rx) = mpsc::channel::<Bytes>(4);
    tokio::spawn(async move {
        let _own = own;
        // Was zuerst endet, beendet alles: die Suche, der Browser oder der Server.
        tokio::select! {
            () = report(job, &words, &tx) => {}
            () = tx.closed() => {}
            () = live.stopped() => {}
        }
    });
    answer(Body::new(Events(rx)))
}

async fn report(job: Job, words: &[String], tx: &mpsc::Sender<Bytes>) {
    let (events, mut incoming) = mpsc::channel(1);
    let forward = async {
        loop {
            let text = match tokio::time::timeout(HEARTBEAT, incoming.recv()).await {
                Ok(None) => return,
                Ok(Some(e)) => event_line(e, words),
                Err(_) => Some("\n".to_owned()),
            };
            let Some(text) = text else { continue };
            match tokio::time::timeout(STALL, tx.send(text.into())).await {
                Ok(Ok(())) => {}
                _ => return,
            }
        }
    };
    // Hört `forward` auf, scheitert das nächste Melden und die Suche endet.
    tokio::pin!(forward);
    let run = job.run(events);
    tokio::pin!(run);
    tokio::select! {
        () = &mut forward => {}
        () = &mut run => forward.await,
    }
}
