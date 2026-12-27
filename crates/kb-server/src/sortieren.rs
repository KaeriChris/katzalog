//! Seite „Später sortieren“: Liste mit Auswahl und ein Formular für alle gewählten
//! Dateien (siehe [`crate::sorting`]).

use std::{collections::HashSet, sync::Arc};

use askama::Template;
use axum::{
    Extension, Form,
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Redirect, Response},
};
use serde::Deserialize;

use crate::{
    ablage::{file_icon, parse_id, type_label},
    app::AppState,
    conflicts,
    db::DbError,
    eintrag::{human_size, space_label},
    entries::{self, Filter, Listed, PREVIEW_TYPES},
    folders::{self, Refusal},
    pages::{self, Layout, Section},
    previews,
    session::Current,
    sorting::{self, Action, Report},
    tags, texts, token,
};

const PATH: &str = "/ablage/sortieren";
/// So viele Dateien zeigt eine Seite; mehr nimmt auch das Formular nicht an.
const PAGE: usize = 48;

/// Datei in der Liste.
#[derive(Debug)]
struct Row {
    id: i64,
    title: String,
    space: String,
    size: String,
    when: String,
    /// Vorschaubild vorhanden.
    thumb: bool,
    /// Kurzer Typ, wenn es kein Bild gibt.
    label: String,
    /// Pixel-Zeichen, siehe [`file_icon`].
    icon: &'static str,
    /// Was fehlt, z. B. „Dokumentart“.
    missing: &'static str,
    tags: Vec<String>,
    /// „Ohne Auslesen“.
    secret: bool,
    /// Regeln laufen noch.
    pending: bool,
    /// Regeln widersprechen sich.
    question: bool,
    /// Angehakt (nach einer abgewiesenen Eingabe).
    picked: bool,
}

/// Eingaben zum erneuten Anzeigen.
#[derive(Debug, Default)]
struct Draft {
    picked: HashSet<i64>,
    doc_type: Option<i64>,
    tags: String,
}

impl Draft {
    fn is_type(&self, id: &i64) -> bool {
        self.doc_type == Some(*id)
    }
}

#[derive(Template)]
#[template(path = "sortieren.html")]
struct SortPage {
    layout: Layout,
    csrf: String,
    /// Aktiver Reiter der Ablage.
    tab: &'static str,
    /// Zeigt die mit „passt so“ ausgeblendeten.
    accepted: bool,
    any_accepted: bool,
    rows: Vec<Row>,
    types: Vec<folders::DocType>,
    suggestions: Vec<String>,
    draft: Draft,
    /// Diese Seite der Liste, damit das Formular hierher zurückführt.
    before: Option<i64>,
    more: Option<String>,
    notice: Option<String>,
    error: Option<&'static str>,
}

/// Abfrage-Parameter.
#[derive(Debug, Default, Deserialize)]
pub struct ListQuery {
    /// Nur Einträge mit kleinerer ID (Weiterblättern).
    vor: Option<i64>,
    /// `passt`: die ausgeblendeten.
    ansicht: Option<String>,
    /// Was gerade geschah, dazu die Zahlen aus [`Report`].
    ok: Option<String>,
    #[serde(default)]
    n: usize,
    #[serde(default)]
    weg: usize,
    #[serde(default)]
    voll: usize,
}

const ACCEPTED: &str = "passt";

/// Adresse einer Seite der Liste.
fn url(accepted: bool, before: Option<i64>) -> String {
    let mut args = Vec::new();
    if accepted {
        args.push(format!("ansicht={ACCEPTED}"));
    }
    if let Some(id) = before {
        args.push(format!("vor={id}"));
    }
    match args.len() {
        0 => PATH.into(),
        _ => format!("{PATH}?{}", args.join("&")),
    }
}

fn files(n: usize) -> String {
    match n {
        1 => "1 Datei".into(),
        n => format!("{n} Dateien"),
    }
}

/// Meldung nach einer Änderung.
fn notice(q: &ListQuery) -> Option<String> {
    let done = files(q.n);
    let mut out = match q.ok.as_deref()? {
        _ if q.n == 0 => "Nichts geändert.".to_owned(),
        "art" => format!("{done} einsortiert."),
        "tags" => format!("Tags ergänzt: {done}. Ohne Dokumentart bleiben sie in der Liste."),
        "passt" => format!("Passt so: {done} ausgeblendet."),
        "wieder" => format!("Wieder in der Liste: {done}."),
        _ => return None,
    };
    if q.weg > 0 {
        out += &format!(
            " Übersprungen, weil inzwischen erledigt oder nicht mehr da: {}.",
            files(q.weg)
        );
    }
    if q.voll > 0 {
        out += &format!(
            " Übersprungen, weil es mehr als {} Tags würden: {}.",
            tags::MAX_PER_ENTRY,
            files(q.voll)
        );
    }
    Some(out)
}

fn db_error(e: &DbError) -> Response {
    tracing::error!(error = %e, "Später sortieren: DB-Fehler");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

fn missing(e: &entries::Entry) -> &'static str {
    match (e.doc_type_id, e.filed) {
        (None, true) => "Dokumentart",
        (Some(_), _) => "Ort",
        (None, false) => "Dokumentart und Ort",
    }
}

/// Liste.
pub async fn page(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Query(q): Query<ListQuery>,
) -> Response {
    let view = View {
        accepted: q.ansicht.as_deref() == Some(ACCEPTED),
        before: q.vor,
    };
    show(&state, &current, view, Draft::default(), notice(&q), None).await
}

/// Welcher Teil der Liste.
#[derive(Debug, Clone, Copy, Default)]
struct View {
    accepted: bool,
    before: Option<i64>,
}

async fn show(
    state: &AppState,
    current: &Current,
    view: View,
    draft: Draft,
    notice: Option<String>,
    error: Option<&'static str>,
) -> Response {
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let uid = current.user.id;
    let data = db
        .call(move |c| {
            let filter = if view.accepted {
                Filter::Accepted
            } else {
                Filter::Unsorted
            };
            // Eine Zeile mehr geladen: gibt es sie, gibt es ältere Dateien.
            let limit = i64::try_from(PAGE + 1).unwrap_or(i64::MAX);
            let mut before = view.before;
            let mut listed = entries::query(c, uid, filter, before, limit)?;
            if listed.is_empty() && before.is_some() {
                // Diese Seite ist leer sortiert, weiter vorn ist vielleicht noch etwas.
                before = None;
                listed = entries::query(c, uid, filter, None, limit)?;
            }
            let more = listed.len() > PAGE;
            listed.truncate(PAGE);
            let mut rows = Vec::new();
            for l in listed {
                let id = l.entry.id;
                rows.push((
                    l,
                    tags::of_entry(c, id)?,
                    sorting::rules_pending(c, id)?,
                    !conflicts::choices(c, id)?.is_empty(),
                ));
            }
            Ok((
                rows,
                before,
                more,
                folders::doc_types(c)?,
                tags::suggestions(c, uid)?,
                sorting::any_accepted(c, uid)?,
            ))
        })
        .await;
    let (rows, before, more, types, suggestions, any_accepted) = match data {
        Ok(d) => d,
        Err(e) => return db_error(&e),
    };
    let mut without_preview = false;
    let rows: Vec<Row> = rows
        .into_iter()
        .map(|(l, tags, pending, question)| {
            let Listed {
                entry: e,
                space_name,
                private,
                preview,
            } = l;
            without_preview |= preview.is_none()
                && e.media_type
                    .as_deref()
                    .is_some_and(|t| PREVIEW_TYPES.contains(&t));
            Row {
                id: e.id,
                label: type_label(e.media_type.as_deref(), e.file_name.as_deref()),
                icon: file_icon(e.media_type.as_deref(), e.file_name.as_deref()),
                space: space_label(private, &space_name),
                size: e
                    .blob
                    .as_ref()
                    .map(|b| human_size(b.size))
                    .unwrap_or_default(),
                when: token::format_utc(e.created_at),
                thumb: preview == Some(true),
                missing: missing(&e),
                tags,
                secret: e.secret,
                pending,
                question,
                picked: draft.picked.contains(&e.id),
                title: e.title,
            }
        })
        .collect();
    // Was nach einem Neustart fehlt, im Hintergrund nachholen, wie auf der Ablage.
    if without_preview {
        previews::fill_later(db.clone(), state.extractor.clone());
    }
    texts::fill_later(db, state.extractor.clone());
    let more = rows
        .last()
        .filter(|_| more)
        .map(|r| url(view.accepted, Some(r.id)));
    let status = if error.is_some() {
        StatusCode::UNPROCESSABLE_ENTITY
    } else {
        StatusCode::OK
    };
    pages::render_status(
        &SortPage {
            layout: Layout::new(state, Some(Section::Ablage), current),
            csrf: current.csrf.clone(),
            tab: "sortieren",
            accepted: view.accepted,
            any_accepted,
            rows,
            types,
            suggestions,
            draft,
            before,
            more,
            notice,
            error,
        },
        status,
    )
}

/// Formular, noch ungeprüft. `id` kommt mehrfach vor.
#[derive(Debug, Default)]
struct Raw {
    csrf: String,
    ids: Vec<i64>,
    action: String,
    doc_type: String,
    tags: String,
    before: Option<i64>,
}

impl Raw {
    /// `None` bei unbekannten Feldern oder unsinnigen Nummern.
    fn read(fields: Vec<(String, String)>) -> Option<Self> {
        let mut raw = Self::default();
        for (name, value) in fields {
            match name.as_str() {
                "csrf" => raw.csrf = value,
                "id" => raw.ids.push(parse_id(&value)?),
                "aktion" => raw.action = value,
                "doc_type" => raw.doc_type = value,
                "tags" => raw.tags = value,
                "vor" => raw.before = Some(parse_id(&value)?),
                _ => return None,
            }
        }
        (raw.ids.len() <= PAGE).then_some(raw)
    }

    /// Prüft die Eingaben. `Err`: Meldung für die Seite.
    fn check(&self) -> Result<Action, &'static str> {
        if self.ids.is_empty() {
            return Err("Bitte zuerst Dateien anhaken.");
        }
        match self.action.as_str() {
            "speichern" => {
                let doc_type = match self.doc_type.as_str() {
                    "" => None,
                    v => Some(parse_id(v).ok_or(Refusal::UnknownType.message())?),
                };
                let tags = tags::parse_list(&self.tags).ok_or(
                    "Tags: höchstens 30, je bis 50 Zeichen, durch Kommas getrennt, ohne Steuerzeichen.",
                )?;
                if doc_type.is_none() && tags.is_empty() {
                    return Err("Bitte eine Dokumentart wählen oder Tags eingeben.");
                }
                Ok(Action::Fill { doc_type, tags })
            }
            "passt" => Ok(Action::Accept),
            "wieder" => Ok(Action::Reopen),
            _ => Err("Das Formular war unvollständig. Bitte erneut versuchen."),
        }
    }
}

/// Ändert alle gewählten Dateien.
pub async fn save(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Response {
    let Some(raw) = Raw::read(fields) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if !current.csrf_ok(&raw.csrf) {
        return pages::csrf_failed(&state);
    }
    let view = View {
        accepted: raw.action == "wieder",
        before: raw.before,
    };
    let checked = match raw.check() {
        Ok(action) => {
            let Some(db) = state.store.db() else {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            };
            let (uid, ids, a) = (current.user.id, raw.ids.clone(), action.clone());
            match db.call(move |c| sorting::apply(c, uid, &ids, &a)).await {
                Ok(Ok(report)) => Ok((action, report)),
                Ok(Err(r)) => Err(r.message()),
                Err(e) => return db_error(&e),
            }
        }
        Err(message) => Err(message),
    };
    match checked {
        Ok((action, report)) => {
            let ok = match action {
                Action::Fill {
                    doc_type: Some(_), ..
                } => "art",
                Action::Fill { .. } => "tags",
                Action::Accept => "passt",
                Action::Reopen => "wieder",
            };
            let Report { done, gone, full } = report;
            tracing::info!(by = %current.user.username, what = ok, done, "Später sortieren");
            let base = url(view.accepted, view.before);
            let sep = if base.contains('?') { '&' } else { '?' };
            Redirect::to(&format!(
                "{base}{sep}ok={ok}&n={done}&weg={gone}&voll={full}"
            ))
            .into_response()
        }
        Err(message) => {
            let draft = Draft {
                picked: raw.ids.into_iter().collect(),
                doc_type: parse_id(&raw.doc_type),
                tags: raw.tags,
            };
            show(&state, &current, view, draft, None, Some(message)).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn form_is_checked() {
        let read = |l: &[(&str, &str)]| Raw::read(fields(l));
        assert!(read(&[("id", "x")]).is_none());
        assert!(read(&[("id", "-1")]).is_none());
        assert!(read(&[("fremd", "1")]).is_none());
        let many: Vec<_> = (0..=PAGE).map(|i| ("id".into(), i.to_string())).collect();
        assert!(Raw::read(many).is_none(), "mehr als eine Seite");

        let check = |l: &[(&str, &str)]| read(l).unwrap().check();
        assert!(check(&[("aktion", "passt")]).is_err(), "nichts gewählt");
        assert!(check(&[("id", "1"), ("aktion", "speichern")]).is_err());
        assert!(check(&[("id", "1"), ("aktion", "anderes")]).is_err());
        assert!(check(&[("id", "1"), ("aktion", "speichern"), ("doc_type", "x")]).is_err());
        assert_eq!(
            check(&[
                ("id", "1"),
                ("id", "2"),
                ("aktion", "speichern"),
                ("doc_type", "3"),
                ("tags", "Strom, strom"),
            ]),
            Ok(Action::Fill {
                doc_type: Some(3),
                tags: vec!["Strom".into()]
            })
        );
        // Beim Ausblenden zählen die übrigen Felder nicht.
        assert_eq!(
            check(&[("id", "1"), ("aktion", "passt"), ("tags", "\u{7}")]),
            Ok(Action::Accept)
        );
    }

    #[test]
    fn notices_name_what_was_skipped() {
        let q = |ok: &str, n, weg, voll| {
            notice(&ListQuery {
                ok: Some(ok.into()),
                n,
                weg,
                voll,
                ..ListQuery::default()
            })
        };
        assert_eq!(q("art", 1, 0, 0).unwrap(), "1 Datei einsortiert.");
        assert!(
            q("art", 2, 1, 0)
                .unwrap()
                .contains("nicht mehr da: 1 Datei.")
        );
        assert!(q("tags", 0, 0, 2).unwrap().starts_with("Nichts geändert."));
        assert_eq!(q("<b>", 1, 0, 0), None);
        assert_eq!(url(true, Some(7)), "/ablage/sortieren?ansicht=passt&vor=7");
    }
}
