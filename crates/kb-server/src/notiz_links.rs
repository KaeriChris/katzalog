//! Links zwischen Notizen im Editor: Notizen zum Verlinken suchen und Titel zu
//! Nummern liefern.
//!
//! Beides ist ein POST, damit weder Suchwörter noch Nummern in einer Adresse
//! stehen. Die Antwort ist Text, je Notiz eine Zeile mit Feldern, die ein Tab
//! trennt. Es kommt nur vor, was die Person lesen darf; gemerkt wird nichts.

use std::{collections::BTreeSet, sync::Arc};

use axum::{
    Extension, Form,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Deserialize;

use crate::{
    app::AppState,
    eintrag::space_label,
    fold::MIN_PART,
    links,
    notiz::db_error,
    pages,
    search::{self, Filter, Form as Kind},
    session::Current,
    suche,
};

/// Zu so vielen Nummern gibt es auf einmal Titel.
const MAX_IDS: usize = 1000;

/// Setzt eine Zeile zusammen. Titel und Namen enthalten keine Steuerzeichen;
/// zur Sicherheit wird jedes zum Leerzeichen.
fn line(fields: &[&str]) -> String {
    let clean = |f: &&str| f.replace(char::is_control, " ");
    let mut out = fields.iter().map(clean).collect::<Vec<_>>().join("\t");
    out.push('\n');
    out
}

/// Suche nach Notizen beim Tippen. Ein angefangenes letztes Wort, das für die
/// Suche nach Wortteilen zu kurz ist, muss ein Wort im Titel beginnen. Was sich
/// nicht suchen lässt, ergibt `None`.
fn query(raw: &str) -> Option<(Vec<String>, Filter)> {
    let mut words = search::parse(raw).ok()?;
    let typing = !raw.ends_with(char::is_whitespace);
    let filter = Filter {
        form: Some(Kind::Note),
        title_word: words.pop_if(|w| typing && w.chars().count() < MIN_PART),
        ..Filter::default()
    };
    Some((words, filter))
}

/// Eingabe hinter `[[`.
#[derive(Deserialize)]
pub struct OfferForm {
    csrf: String,
    q: String,
}

/// Notizen zur Eingabe, ohne Eingabe die zuletzt geänderten: Nummer, Titel,
/// Bereich.
pub async fn offers(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Form(form): Form<OfferForm>,
) -> Response {
    if !current.csrf_ok(&form.csrf) {
        return pages::csrf_failed(&state);
    }
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let Some((words, filter)) = query(&form.q) else {
        return String::new().into_response();
    };
    let uid = current.user.id;
    let Some(slot) = suche::slot(uid).await else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    let found = db
        .call(move |c| {
            // Wandert mit, damit der Platz bis zum Ende der Arbeit belegt bleibt.
            let _slot = slot;
            search::find(c, uid, &words, &filter, 0)
        })
        .await;
    match found {
        Ok(found) => {
            let row = |h: &search::Hit| {
                let space = space_label(h.private, &h.space_name);
                line(&[&h.id.to_string(), &h.title, &space])
            };
            found
                .hits
                .iter()
                .map(row)
                .collect::<String>()
                .into_response()
        }
        Err(e) => db_error(&e),
    }
}

/// Nummern, durch Komma getrennt.
#[derive(Deserialize)]
pub struct TitleForm {
    csrf: String,
    ids: String,
}

/// Titel zu Nummern: Nummer, Titel. Was fehlt, gibt es nicht oder ist verborgen.
pub async fn titles(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Form(form): Form<TitleForm>,
) -> Response {
    if !current.csrf_ok(&form.csrf) {
        return pages::csrf_failed(&state);
    }
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let ids: Result<BTreeSet<i64>, _> = form.ids.split(',').map(str::parse).collect();
    let Some(ids) = ids.ok().filter(|ids| ids.len() <= MAX_IDS) else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    let uid = current.user.id;
    match db.call(move |c| links::titles(c, uid, &ids)).await {
        Ok(titles) => titles
            .iter()
            .map(|(id, title)| line(&[&id.to_string(), title]))
            .collect::<String>()
            .into_response(),
        Err(e) => db_error(&e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        cards::tests::{card, with_board},
        notes,
    };

    #[tokio::test]
    async fn a_short_started_word_looks_at_titles() {
        with_board(|c, w| {
            for (title, body) in [("KI", "x"), ("Plan Beet", "x"), ("Kiste", "Plan")] {
                notes::create(c, w.anna, w.space, title, body)?.unwrap();
            }
            card(c, &w, 0, "Kino");
            let find = |raw: &str| -> Vec<String> {
                let (words, filter) = query(raw).unwrap();
                let found = search::find(c, w.bob, &words, &filter, 0).unwrap();
                let mut titles: Vec<_> = found.hits.into_iter().map(|h| h.title).collect();
                titles.sort_unstable();
                titles
            };
            assert_eq!(find(""), ["KI", "Kiste", "Plan Beet"]);
            assert_eq!(find("ki"), ["KI", "Kiste"]);
            assert_eq!(find("ki "), ["KI"]);
            assert_eq!(find("b"), ["Plan Beet"]);
            assert!(find("x").is_empty() && find("la").is_empty());
            assert_eq!(find("Plan"), ["Kiste", "Plan Beet"]);
            assert_eq!(find("Plan B"), ["Plan Beet"]);
            assert!(query("...").is_none());
            Ok(())
        })
        .await;
    }

    #[test]
    fn one_line_per_note() {
        assert_eq!(line(&["5", "a\tb\nc", "Team"]), "5\ta b c\tTeam\n");
    }
}
