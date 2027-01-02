//! Kitty, die Helferin in der Kopfzeile. Texte und Ablauf stehen in `kitty.js`;
//! der Server merkt sich je Konto nur, ob sie an ist, welches Fell sie trägt und
//! welche einmaligen Hinweise schon zu sehen waren.

use std::sync::Arc;

use axum::{
    Extension,
    extract::{Form, State},
    http::StatusCode,
    response::{IntoResponse, Redirect, Response},
};
use rusqlite::{Connection, params};
use serde::Deserialize;

use crate::{
    app::AppState,
    db::{Db, DbError},
    pages,
    quota::{self, Quota},
    session::Current,
};

/// Hinweise, die nur beim ersten Mal kommen.
const TOPICS: [&str; 5] = ["hochladen", "notiz", "karte", "verleih", "tiefensuche"];

/// Felle zur Auswahl: Name im Konto und auf der Seite. Die Zeilen in `kitty.svg`
/// haben dieselbe Reihenfolge, `app.css` ordnet sie zu.
pub const FURS: [(&str, &str); 8] = [
    ("orange", "Orange getigert"),
    ("grau", "Grau getigert"),
    (DEFAULT_FUR, "Schwarz-weiß"),
    ("schwarz", "Ganz schwarz"),
    ("weiss", "Weiß"),
    ("dreifarbig", "Dreifarbig"),
    ("siam", "Siam"),
    ("braun", "Braun getigert"),
];

const DEFAULT_FUR: &str = "schwarz-weiss";

fn known_fur(name: &str) -> Option<&'static str> {
    FURS.into_iter().map(|(n, _)| n).find(|n| *n == name)
}

/// Was die Seiten über Kitty wissen müssen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kitty {
    pub off: bool,
    /// Ein Name aus [`FURS`].
    pub fur: &'static str,
    /// Schon gesehene Hinweise, mit Leerzeichen getrennt.
    pub seen: String,
    /// Ist der private Bereich fast voll? Nur auf der Seite zum Hochladen geprüft.
    pub full: bool,
}

impl Default for Kitty {
    fn default() -> Self {
        Self {
            off: false,
            fur: DEFAULT_FUR,
            seen: String::new(),
            full: false,
        }
    }
}

/// Lädt den Stand eines Kontos. Mit `quota` auch, ob der private Bereich fast voll ist.
pub fn load(c: &Connection, user: i64, quota: Option<Quota>) -> Result<Kitty, DbError> {
    let (off, fur, seen): (bool, String, String) = c.query_row(
        "SELECT kitty_off, kitty_fur, (SELECT coalesce(group_concat(topic, ' '), '') FROM kitty_seen \
         WHERE user_id = ?1) FROM users WHERE id = ?1",
        [user],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )?;
    let full = match quota {
        Some(q) if !off => nearly_full(quota::usage(c, user)?.bytes, q.bytes),
        _ => false,
    };
    Ok(Kitty {
        off,
        fur: known_fur(&fur).unwrap_or(DEFAULT_FUR),
        seen,
        full,
    })
}

/// Ab neun Zehnteln.
fn nearly_full(used: u64, max: u64) -> bool {
    used >= max - max / 10
}

fn mark_seen(c: &Connection, user: i64, topic: &str) -> Result<(), DbError> {
    c.execute(
        "INSERT OR IGNORE INTO kitty_seen (user_id, topic) VALUES (?1, ?2)",
        params![user, topic],
    )?;
    Ok(())
}

fn set_off(c: &Connection, user: i64, off: bool) -> Result<(), DbError> {
    c.execute(
        "UPDATE users SET kitty_off = ?2 WHERE id = ?1",
        params![user, off],
    )?;
    Ok(())
}

fn set_fur(c: &Connection, user: i64, fur: &str) -> Result<(), DbError> {
    c.execute(
        "UPDATE users SET kitty_fur = ?2 WHERE id = ?1",
        params![user, fur],
    )?;
    Ok(())
}

/// Formular: einmaliger Hinweis gesehen.
#[derive(Debug, Deserialize)]
pub struct SeenForm {
    csrf: String,
    topic: String,
}

/// Merkt sich einen gesehenen Hinweis.
pub async fn seen(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Form(form): Form<SeenForm>,
) -> Response {
    if !current.csrf_ok(&form.csrf) {
        return pages::csrf_failed(&state);
    }
    let Some(topic) = TOPICS.into_iter().find(|t| *t == form.topic) else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    let user = current.user.id;
    save(&state, move |c| mark_seen(c, user, topic)).await
}

/// Formular: an oder aus.
#[derive(Debug, Deserialize)]
pub struct SwitchForm {
    csrf: String,
    /// `ja` oder `nein`.
    on: String,
}

/// Schaltet Kitty für das eigene Konto an oder aus.
pub async fn switch(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Form(form): Form<SwitchForm>,
) -> Response {
    if !current.csrf_ok(&form.csrf) {
        return pages::csrf_failed(&state);
    }
    let off = match form.on.as_str() {
        "ja" => false,
        "nein" => true,
        _ => return StatusCode::UNPROCESSABLE_ENTITY.into_response(),
    };
    let user = current.user.id;
    save(&state, move |c| set_off(c, user, off)).await
}

/// Formular: Fell wählen.
#[derive(Debug, Deserialize)]
pub struct FurForm {
    csrf: String,
    fur: String,
}

/// Speichert das Fell für das eigene Konto.
pub async fn wear(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Form(form): Form<FurForm>,
) -> Response {
    if !current.csrf_ok(&form.csrf) {
        return pages::csrf_failed(&state);
    }
    let Some(fur) = known_fur(&form.fur) else {
        return StatusCode::UNPROCESSABLE_ENTITY.into_response();
    };
    let user = current.user.id;
    let saved = save(&state, move |c| set_fur(c, user, fur)).await;
    if saved.status().is_success() {
        Redirect::to("/konto?ok=fell").into_response()
    } else {
        saved
    }
}

async fn save(
    state: &AppState,
    change: impl FnOnce(&Connection) -> Result<(), DbError> + Send + 'static,
) -> Response {
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    match store(&db, change).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => {
            tracing::error!(error = %e, "Kitty: DB-Fehler");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

async fn store(
    db: &Db,
    change: impl FnOnce(&Connection) -> Result<(), DbError> + Send + 'static,
) -> Result<(), DbError> {
    db.call(move |c| change(c)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{keys::MasterKey, users};

    #[tokio::test]
    async fn every_account_has_its_own_state() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path(), &MasterKey::from_derived(&[2; 32])).unwrap();
        db.call(|c| {
            let anna = users::create(c, "anna", "Anna", &"x".repeat(20), false)?;
            let ben = users::create(c, "ben", "Ben", &"x".repeat(20), false)?;
            assert_eq!(load(c, anna, None)?, Kitty::default());

            mark_seen(c, anna, "karte")?;
            mark_seen(c, anna, "karte")?;
            mark_seen(c, anna, "verleih")?;
            set_off(c, anna, true)?;
            set_fur(c, anna, "siam")?;
            let k = load(c, anna, None)?;
            assert_eq!(
                (k.off, k.fur, k.seen.as_str()),
                (true, "siam", "karte verleih")
            );
            assert_eq!(load(c, ben, None)?, Kitty::default());

            // Ein Name, den es nicht (mehr) gibt, bricht keine Seite.
            set_fur(c, ben, "kariert")?;
            assert_eq!(load(c, ben, None)?.fur, DEFAULT_FUR);

            // Ein Kontingent von null ist immer voll. Ausgeschaltet zählt das nicht.
            let none = Quota::new(0, 0, 0);
            assert!(load(c, ben, Some(none))?.full);
            assert!(!load(c, anna, Some(none))?.full);
            assert!(!load(c, ben, Some(Quota::new(5, 5, 5)))?.full);

            users::delete(c, anna)?;
            let left: i64 = c.query_row("SELECT count(*) FROM kitty_seen", [], |r| r.get(0))?;
            assert_eq!(left, 0);
            Ok(())
        })
        .await
        .unwrap();
    }

    #[test]
    fn nearly_full_starts_at_nine_tenths() {
        assert!(!nearly_full(89, 100));
        assert!(nearly_full(90, 100));
        assert!(nearly_full(120, 100));
    }

    /// Jedes Fell hat seine Zeile im Bild, in der Reihenfolge der Liste.
    #[test]
    fn every_fur_is_drawn() {
        let css = include_str!("../assets/app.css");
        for (row, (name, _)) in FURS.iter().enumerate() {
            let rule = format!(".kitty-cat[data-fur=\"{name}\"] {{ --fur: {row}; }}");
            assert!(css.contains(&rule), "{rule}");
        }
    }

    /// Die Seite schickt nur Namen, die der Server kennt, und umgekehrt.
    #[test]
    fn the_page_knows_the_same_topics() {
        let js = include_str!("../assets/kitty.js");
        let (_, rest) = js.split_once("var FIRST = {").unwrap();
        let (block, _) = rest.split_once("};").unwrap();
        let names: Vec<_> = block
            .lines()
            .filter_map(|l| l.trim().split_once(": {").map(|(n, _)| n))
            .collect();
        assert_eq!(names, TOPICS);
    }
}
