//! „Ähnliche Inhalte“ zu einer Suche und „Ähnliche Einträge“ zu einem Eintrag.
//!
//! Die Suchseite zeigt ihre Treffer sofort und holt den Block danach von hier
//! (`similar.js`); ohne Skript führt ein Link auf dieselbe Seite. In der Adresse
//! steht wie bei jeder Suche nur ihre zufällige Kennung.

use std::sync::Arc;

use askama::Template;
use axum::{
    Extension,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};

use crate::{
    app::AppState,
    embedder::{EmbedError, Role as Text},
    entries::{self, Kind},
    fold::Piece,
    pages::{self, Layout, Section},
    recent,
    search::Shown,
    session::Current,
    similar::{self, Match},
    slots::Slots,
    spaces::Role,
    suche::{self, Row, Search},
};

/// Gleichzeitige Vergleiche insgesamt und je Konto. Eigene Plätze, damit die
/// Wortsuche nie auf das Sprachmodell wartet.
static SLOTS: Slots = Slots::new(4, 2);

#[derive(Template)]
#[template(path = "aehnlich.html")]
struct SimilarPage {
    layout: Layout,
    title: String,
    /// Wohin es zurückgeht: Adresse und Beschriftung.
    from: (String, String),
    /// Statt der Treffer, etwa wenn es keine gibt.
    message: &'static str,
    rows: Vec<Row>,
}

/// Der gefundene Abschnitt ist nur ein Ausschnitt, hervorzuheben gibt es nichts.
fn rows(found: Vec<Match>, search: &str) -> Vec<Row> {
    let plain = |text: String| vec![Piece { text, hit: false }];
    found
        .into_iter()
        .map(|m| {
            let shown = Shown {
                title: plain(m.hit.title.clone()),
                found: m
                    .excerpt
                    .into_iter()
                    .map(|t| ("Passende Stelle".to_owned(), plain(t)))
                    .collect(),
                content_only: false,
            };
            Row::new(m.hit, shown, search)
        })
        .collect()
}

fn failed(e: &dyn std::fmt::Display) -> Response {
    tracing::error!(error = %e, "Ähnliche Inhalte: Fehler");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

/// Einträge, die zu einer gemerkten Suche passen, ohne ihre Wörter zu enthalten.
pub async fn for_search(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<String>,
) -> Response {
    let query = state.recent.query(current.token_hash, &id);
    let (Some(db), Some(query), true) = (state.store.db(), query, state.similar()) else {
        return pages::not_found(State(state), Some(Extension(current))).await;
    };
    let (search, words, error) = Search::parse(&query);
    if error.is_some() || words.is_empty() {
        return pages::not_found(State(state), Some(Extension(current))).await;
    }
    let uid = current.user.id;
    let Some(slot) = SLOTS.take(uid, suche::WAIT).await else {
        return suche::busy(&state, &current);
    };
    // Eigener Task: Bricht der Browser ab, rechnet das Modell zu Ende und der Platz
    // bleibt so lange belegt. Sonst ließen sich beliebig viele Anfragen anstauen.
    let embedder = state.embedder.clone();
    let work = tokio::spawn(async move {
        let _slot = slot;
        let vector = embedder.embed(Text::Query, &search.q).await?;
        Ok(similar::for_query(&db, uid, vector, words, search.filter).await)
    });
    let found = match work.await {
        Ok(Ok(found)) => found,
        Ok(Err::<_, EmbedError>(e)) => return failed(&e),
        Err(e) => return failed(&e),
    };
    match found {
        Ok(found) => pages::render_status(
            &SimilarPage {
                layout: Layout::new(&state, Some(Section::Suche), &current),
                title: "Ähnliche Inhalte".into(),
                from: (recent::url(&id, 1), "Zurück zu den Treffern".into()),
                message: "Nichts weiter gefunden, das zur Suche passt.",
                rows: rows(found, &id),
            },
            StatusCode::OK,
        ),
        Err(e) => failed(&e),
    }
}

/// Einträge, die einem Eintrag ähneln.
pub async fn for_entry(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
) -> Response {
    let (Some(db), true) = (state.store.db(), state.similar()) else {
        return pages::not_found(State(state), Some(Extension(current))).await;
    };
    let uid = current.user.id;
    let Some(_slot) = SLOTS.take(uid, suche::WAIT).await else {
        return suche::busy(&state, &current);
    };
    let entry = match db.call(move |c| entries::get(c, uid, id, Role::Read)).await {
        Ok(Ok(entry)) => entry,
        Ok(Err(_)) => return pages::not_found(State(state), Some(Extension(current))).await,
        Err(e) => return failed(&e),
    };
    let found = match similar::for_entry(&db, uid, id).await {
        Ok(found) => found,
        Err(e) => return failed(&e),
    };
    let href = match entry.kind {
        Kind::Note => format!("/notiz/{id}"),
        Kind::Card => format!("/karte/{id}"),
        Kind::File | Kind::Mail => format!("/eintrag/{id}"),
    };
    pages::render_status(
        &SimilarPage {
            layout: Layout::new(&state, None, &current),
            title: "Ähnliche Einträge".into(),
            from: (href, entry.title),
            message: if found.is_some() {
                "Kein anderer Eintrag ähnelt diesem genug."
            } else {
                "Dieser Eintrag wird gerade noch verglichen. Bitte später neu laden."
            },
            rows: rows(found.unwrap_or_default(), ""),
        },
        StatusCode::OK,
    )
}
