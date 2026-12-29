//! Seite einer Karte: Beschreibung, Checkliste, Termin, Zuständige, Tags,
//! verschieben und löschen.

use std::sync::Arc;

use askama::Template;
use axum::{
    Extension, Form,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde::Deserialize;

use crate::{
    app::AppState,
    aufgaben,
    auth::CsrfForm,
    boards::{self, List, Refused},
    boardseite::{
        self, Cost, change, db_error, delete_confirmed, done, from_script, parse_before, refused,
    },
    cards::{self, Answer, Card, Check, CheckChange, Member, Person, Place},
    comments::{self, Comment},
    eintrag::space_label,
    entries,
    erinnerung::{NewReminder, ReminderView},
    groups, links,
    live::LiveView,
    markdown::{self, Titles},
    notes::Saved,
    notiz::{self, DeleteForm, Notice},
    pages::{self, Layout},
    quota::{At, Usage},
    reminders, schedule,
    session::Current,
    spaces::Role,
    suche::german_date,
    tags, token,
    verknuepfen::TargetView,
};

#[derive(Template)]
#[template(path = "karte.html")]
struct CardPage {
    layout: Layout,
    csrf: String,
    id: i64,
    card: Card,
    space_name: String,
    created: String,
    updated: Option<String>,
    due: Option<String>,
    /// Beschreibung als HTML.
    html: String,
    lists: Vec<List>,
    checks: Vec<Check>,
    members: Vec<Member>,
    /// Wer noch zugewiesen werden kann.
    others: Vec<Person>,
    /// Gruppen zum Zuweisen: Nummer und Name.
    groups: Vec<(i64, String)>,
    /// Eigene Antwort, wenn das Konto zugewiesen ist.
    my_answer: Option<Answer>,
    reminders: Vec<ReminderView>,
    new_reminder: NewReminder,
    can_write: bool,
    /// Kommentieren, abhaken, erledigt markieren.
    can_work: bool,
    /// Selbst übernehmen, ohne sonst etwas ändern zu dürfen.
    can_take: bool,
    /// Aus dem Archiv holen und von dort löschen.
    can_restore: bool,
    me: i64,
    archived: Option<String>,
    /// Verliehen am, für die Anzeige.
    lent: Option<String>,
    tags: Vec<String>,
    tags_action: String,
    suggestions: Vec<String>,
    draft: Draft,
    max: usize,
    /// Verknüpfte Notizen und Dateien, die das Konto lesen darf.
    links: Vec<TargetView>,
    comments: Vec<CommentView>,
    /// Text für „Neuer Kommentar“, wenn er nicht gespeichert werden konnte.
    new_comment: CommentDraft,
    max_comment: usize,
    live: LiveView,
    notice: Option<&'static str>,
}

/// Inhalt des Formulars „Bearbeiten“.
#[derive(Debug)]
struct Draft {
    title: String,
    body: String,
    /// Stand, auf dem der Text beruht.
    stand: i64,
    /// Aufgeklappt mit dieser Meldung: Speichern ging nicht.
    error: Option<&'static str>,
}

/// Text eines Kommentars im Formular.
#[derive(Debug, Default)]
struct CommentDraft {
    /// Kommentar, der geändert werden sollte; `None`: ein neuer.
    id: Option<i64>,
    body: String,
    /// Speichern ging nicht.
    error: Option<&'static str>,
}

/// Kommentar auf der Seite.
#[derive(Debug)]
struct CommentView {
    id: i64,
    author: Option<Person>,
    when: String,
    edited: Option<String>,
    html: String,
    /// Formular zum Ändern, nur beim eigenen Kommentar.
    form: Option<CommentDraft>,
    can_delete: bool,
}

/// Eingaben, die nicht gespeichert werden konnten und stehen bleiben.
#[derive(Debug, Default)]
struct Drafts {
    card: Option<Draft>,
    comment: Option<CommentDraft>,
}

/// Bereitet die Kommentare für `user` auf. Ein Entwurf ersetzt den Text im
/// Formular seines Kommentars.
fn comment_views(
    all: Vec<Comment>,
    card: &Card,
    user: i64,
    draft: &mut Option<CommentDraft>,
    titles: &Titles,
) -> Vec<CommentView> {
    let can_work = card.can_work();
    let view = |m: Comment| {
        let author = m.author.as_ref().map(|p| p.id);
        let own = can_work && author == Some(user);
        CommentView {
            form: own.then(|| {
                draft
                    .take_if(|d| d.id == Some(m.id))
                    .unwrap_or_else(|| CommentDraft {
                        id: Some(m.id),
                        body: m.body.clone(),
                        error: None,
                    })
            }),
            can_delete: can_work && comments::may_delete(card, author, user),
            id: m.id,
            author: m.author,
            when: token::format_utc(m.created_at),
            edited: m.edited_at.map(token::format_utc),
            html: markdown::render(&m.body, titles),
        }
    };
    all.into_iter().map(view).collect()
}

impl CardPage {
    fn list_title(&self) -> &str {
        self.lists
            .iter()
            .find(|l| l.id == self.card.list_id)
            .map_or("", |l| l.title.as_str())
    }

    fn checked(&self) -> usize {
        self.checks.iter().filter(|c| c.done).count()
    }
}

async fn show(
    state: &AppState,
    current: &Current,
    id: i64,
    notice: Option<&'static str>,
    mut drafts: Drafts,
    status: StatusCode,
) -> Response {
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let uid = current.user.id;
    let loaded = db
        .call(move |c| {
            let card = match cards::get(c, uid, id, Role::Read)? {
                Ok(k) => k,
                Err(d) => return Ok(Err(d)),
            };
            let can_write = card.can_edit();
            let members = cards::members(c, id)?;
            let (mut others, mut suggestions, mut groups) = (Vec::new(), Vec::new(), Vec::new());
            if can_write {
                others = cards::assignable(c, card.board.space.id)?;
                // Wer abgelehnt hat, lässt sich noch einmal fragen.
                others.retain(|p| {
                    !members
                        .iter()
                        .any(|m| m.person == *p && m.answer != Answer::Declined)
                });
                if !card.board.space.is_private() {
                    groups = groups::names(c)?;
                }
                suggestions = tags::suggestions(c, uid)?;
            }
            let lists = boards::lists(c, card.board.id)?;
            let comments = comments::of_card(c, id)?;
            let texts = comments.iter().map(|m| &*m.body).chain([&*card.body]);
            let titles = links::titles_in(c, uid, texts)?;
            let rest = (
                cards::checks(c, id)?,
                tags::of_entry(c, id)?,
                comments,
                links::of_card(c, uid, id)?,
                titles,
            );
            let zone = schedule::zone(c)?;
            let planned: Vec<_> = reminders::of_card(c, uid, id)?
                .into_iter()
                .map(|r| ReminderView::new(r, &zone))
                .collect();
            let new_reminder =
                NewReminder::new(card.due.as_deref(), schedule::zone_name(c)?, &zone);
            let team = (members, others, groups, planned, new_reminder);
            Ok(Ok((card, lists, team, suggestions, rest)))
        })
        .await;
    let (
        card,
        lists,
        (members, others, groups, reminders, new_reminder),
        suggestions,
        (checks, tag_list, all_comments, linked, titles),
    ) = match loaded {
        Ok(Ok(v)) => v,
        Ok(Err(d)) => return refused(state, current, d.into(), false),
        Err(e) => return db_error(&e),
    };
    // Der neue Stand ist jetzt zu sehen, erst ab hier darf er ersetzt werden.
    if let Some(d) = drafts
        .card
        .as_mut()
        .filter(|_| status == StatusCode::CONFLICT)
    {
        d.stand = card.version;
    }
    let revision = card.revision;
    let comments = comment_views(all_comments, &card, uid, &mut drafts.comment, &titles);
    let e = &card.entry;
    pages::render_status(
        &CardPage {
            layout: boardseite::layout(state, current, card.board.space.team),
            csrf: current.csrf.clone(),
            id,
            space_name: space_label(card.board.space.is_private(), &card.board.space.name),
            created: token::format_utc(e.created_at),
            updated: (e.updated_at != e.created_at).then(|| token::format_utc(e.updated_at)),
            due: card.due.as_deref().map(german_date),
            html: markdown::render(&card.body, &titles),
            can_write: card.can_edit(),
            can_work: card.can_work(),
            can_take: !card.can_edit() && card.can_take(),
            can_restore: card.archived_at.is_some() && card.board.space.role >= Role::Write,
            me: uid,
            archived: card.archived_at.map(token::format_utc),
            lent: card
                .loan
                .as_ref()
                .map(|l| format!("{}, {}", german_date(&l.lent_on), l.lent_at)),
            draft: drafts.card.unwrap_or_else(|| Draft {
                title: e.title.clone(),
                body: card.body.clone(),
                stand: card.version,
                error: None,
            }),
            card,
            lists,
            checks,
            my_answer: members
                .iter()
                .find(|m| m.person.id == uid)
                .map(|m| m.answer),
            members,
            others,
            groups,
            reminders,
            new_reminder,
            tags: tag_list,
            tags_action: format!("/eintrag/{id}/tags"),
            suggestions,
            max: cards::MAX_BODY,
            links: linked.into_iter().map(TargetView::from).collect(),
            comments,
            new_comment: drafts.comment.unwrap_or_default(),
            max_comment: comments::MAX_BODY,
            live: LiveView::new(format!("/karte/{id}/live"), revision),
            notice,
        },
        status,
    )
}

/// Karte ansehen.
pub async fn page(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Query(q): Query<Notice>,
) -> Response {
    let notice = match q.ok.as_deref() {
        Some("gespeichert") => Some("Gespeichert."),
        Some("verschoben") => Some("Verschoben."),
        Some("tags") => Some("Tags gespeichert."),
        Some("angenommen") => Some("Aufgabe angenommen."),
        Some("abgelehnt") => Some("Aufgabe abgelehnt."),
        Some("erinnerung") => Some("Erinnerung angelegt."),
        Some("archiviert") => Some("Liegt jetzt im Archiv."),
        Some("zurueck") => Some("Zurück auf dem Board."),
        Some("erinnerung-weg") => Some("Erinnerung gelöscht."),
        _ => None,
    };
    show(
        &state,
        &current,
        id,
        notice,
        Drafts::default(),
        StatusCode::OK,
    )
    .await
}

/// Zurück zur Karte nach einer Änderung.
fn back(id: i64, res: Result<(), Response>, ok: &str) -> Response {
    match res {
        Ok(()) => done(false, &format!("/karte/{id}{ok}")),
        Err(r) => r,
    }
}

/// Formular: Titel und Beschreibung.
#[derive(Debug, Deserialize)]
pub struct EditForm {
    csrf: String,
    title: String,
    body: String,
    /// Stand, den das Formular gezeigt hat.
    stand: i64,
}

const CONFLICT: &str = "Noch nicht gespeichert: Jemand hat diese Karte geändert, während du sie bearbeitet hast. Oben steht der neue Stand, im Formular dein Text. Übernimm, was bleiben soll, und speichere dann.";

/// Titel und Beschreibung speichern. Geht das nicht, bleibt der eigene Text im
/// Formular stehen.
pub async fn save(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(f): Form<EditForm>,
) -> Response {
    if !current.csrf_ok(&f.csrf) {
        return pages::csrf_failed(&state);
    }
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let uid = current.user.id;
    let (title, body, new_body) = (f.title.clone(), f.body.clone(), f.body.clone());
    let res = notiz::store_sized(
        &db,
        uid,
        At::Entry(id),
        move |c| cards::growth(c, uid, id, &new_body),
        move |c| cards::update(c, uid, id, f.stand, &title, &body),
    );
    let (error, status) = match res.await {
        Ok(Ok(Ok(Saved::Done | Saved::Unchanged))) => {
            return done(false, &format!("/karte/{id}?ok=gespeichert"));
        }
        Ok(Ok(Ok(Saved::Conflict))) => (CONFLICT, StatusCode::CONFLICT),
        // Kontingent voll oder Eingabe ungültig.
        Ok(Err(m) | Ok(Err(Refused::No(m)))) => (m, StatusCode::UNPROCESSABLE_ENTITY),
        // Wer nicht schreiben darf, bekommt keine Seite mit Formular.
        Ok(Ok(Err(denied))) => return refused(&state, &current, denied, false),
        Err(e) => return db_error(&e),
    };
    let draft = Draft {
        title: f.title.chars().take(entries::MAX_TITLE).collect(),
        body: f.body.chars().take(cards::MAX_BODY).collect(),
        stand: f.stand,
        error: Some(error),
    };
    let drafts = Drafts {
        card: Some(draft),
        ..Drafts::default()
    };
    show(&state, &current, id, None, drafts, status).await
}

/// Formular: Termin.
#[derive(Debug, Deserialize)]
pub struct DueForm {
    csrf: String,
    /// `JJJJ-MM-TT`; leer: kein Termin.
    #[serde(default)]
    date: String,
}

/// Termin setzen oder entfernen.
pub async fn due(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(f): Form<DueForm>,
) -> Response {
    let res = change(&state, &current, &f.csrf, false, None, move |c, uid| {
        cards::set_due(c, uid, id, &f.date)
    });
    back(id, res.await, "?ok=gespeichert")
}

/// Formular: erledigt oder offen (Karte, Punkt der Checkliste). Der gewünschte
/// Stand steht dabei, damit doppeltes Absenden nichts umdreht.
#[derive(Debug, Deserialize)]
pub struct DoneForm {
    csrf: String,
    /// `ja` oder `nein`.
    done: String,
}

/// Karte erledigt oder wieder offen.
pub async fn set_done(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(f): Form<DoneForm>,
) -> Response {
    let on = f.done == "ja";
    let res = change(&state, &current, &f.csrf, false, None, move |c, uid| {
        cards::set_done(c, uid, id, on)
    });
    back(id, res.await, "")
}

/// Formular: Karte verschieben.
#[derive(Debug, Deserialize)]
pub struct MoveForm {
    csrf: String,
    list: i64,
    /// `oben`; sonst gilt `before`.
    #[serde(default)]
    place: String,
    /// Vor diese Karte; leer: ganz unten.
    #[serde(default)]
    before: String,
}

/// Karte verschieben.
pub async fn move_to(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    headers: HeaderMap,
    Form(f): Form<MoveForm>,
) -> Response {
    let script = from_script(&headers);
    let res = change(&state, &current, &f.csrf, script, None, move |c, uid| {
        let place = match parse_before(&f.before) {
            _ if f.place == "oben" => Place::Top,
            Ok(Some(b)) => Place::Before(b),
            Ok(None) => Place::Bottom,
            Err(r) => return Ok(Err(r)),
        };
        cards::move_to(c, uid, id, f.list, place)
    });
    match res.await {
        Ok(()) => done(script, &format!("/karte/{id}?ok=verschoben")),
        Err(r) => r,
    }
}

/// Formular: zuständig oder nicht mehr.
#[derive(Debug, Deserialize)]
pub struct AssignForm {
    csrf: String,
    user: i64,
    /// `ja` oder `nein`.
    on: String,
    /// Seite, auf der das Formular stand; leer: die Karte.
    #[serde(default)]
    from: String,
}

/// Zuständige ändern.
pub async fn assign(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(f): Form<AssignForm>,
) -> Response {
    let on = f.on == "ja";
    let res = change(&state, &current, &f.csrf, false, None, move |c, uid| {
        cards::assign(c, uid, id, f.user, on)
    });
    match (res.await, aufgaben::back_to(&f.from)) {
        (Ok(()), Some(to)) => done(false, &format!("{to}?ok=zugewiesen")),
        (res, _) => back(id, res, "#zustaendig"),
    }
}

/// Formular: Gruppe zuweisen.
#[derive(Debug, Deserialize)]
pub struct GroupForm {
    csrf: String,
    group: i64,
}

/// Alle aus einer Gruppe zuweisen.
pub async fn assign_group(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(f): Form<GroupForm>,
) -> Response {
    let res = change(&state, &current, &f.csrf, false, None, move |c, uid| {
        cards::assign_group(c, uid, id, f.group)
    });
    back(id, res.await, "#zustaendig")
}

/// Formular: annehmen oder ablehnen.
#[derive(Debug, Deserialize)]
pub struct AnswerForm {
    csrf: String,
    /// `ja` oder `nein`.
    accept: String,
    /// Wie bei [`AssignForm`].
    #[serde(default)]
    from: String,
}

/// Eigene Zuweisung annehmen oder ablehnen.
pub async fn answer(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(f): Form<AnswerForm>,
) -> Response {
    let accept = f.accept == "ja";
    let res = change(&state, &current, &f.csrf, false, None, move |c, uid| {
        cards::answer(c, uid, id, accept)
    });
    let ok = if accept {
        "?ok=angenommen"
    } else {
        "?ok=abgelehnt"
    };
    match (res.await, aufgaben::back_to(&f.from)) {
        (Ok(()), Some(to)) => done(false, &format!("{to}{ok}")),
        (res, _) => back(id, res, ok),
    }
}

/// Formular: neuer Punkt.
#[derive(Debug, Deserialize)]
pub struct CheckForm {
    csrf: String,
    text: String,
}

/// Punkt an die Checkliste hängen.
pub async fn add_check(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(f): Form<CheckForm>,
) -> Response {
    let cost = Some(Cost {
        at: At::Entry(id),
        bytes: f.text.len(),
        entries: 0,
    });
    let res = change(&state, &current, &f.csrf, false, cost, move |c, uid| {
        cards::add_check(c, uid, id, &f.text)
    });
    back(id, res.await, "#checkliste")
}

/// Punkt abhaken oder wieder öffnen.
pub async fn set_check(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path((id, check)): Path<(i64, i64)>,
    Form(f): Form<DoneForm>,
) -> Response {
    let what = CheckChange::Done(f.done == "ja");
    let res = change(&state, &current, &f.csrf, false, None, move |c, uid| {
        cards::change_check(c, uid, id, check, what)
    });
    back(id, res.await, "#checkliste")
}

/// Punkt löschen.
pub async fn delete_check(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path((id, check)): Path<(i64, i64)>,
    Form(f): Form<CsrfForm>,
) -> Response {
    let res = change(&state, &current, &f.csrf, false, None, move |c, uid| {
        cards::change_check(c, uid, id, check, CheckChange::Delete)
    });
    back(id, res.await, "#checkliste")
}

/// Formular: Text eines Kommentars.
#[derive(Debug, Deserialize)]
pub struct CommentForm {
    csrf: String,
    body: String,
}

/// Speichert einen neuen Kommentar oder ändert den eigenen Kommentar `comment`.
/// Geht das nicht, bleibt der Text im Formular stehen.
async fn store_comment(
    state: &AppState,
    current: &Current,
    id: i64,
    comment: Option<i64>,
    f: CommentForm,
) -> Response {
    if !current.csrf_ok(&f.csrf) {
        return pages::csrf_failed(state);
    }
    let Some(db) = state.store.db() else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let uid = current.user.id;
    let (body, new_body) = (f.body.clone(), f.body.clone());
    let res = notiz::store_sized(
        &db,
        uid,
        At::Entry(id),
        move |c| match comment {
            Some(m) => comments::growth(c, uid, id, m, &new_body),
            None => Ok(Usage {
                bytes: new_body.len() as u64,
                entries: 0,
            }),
        },
        move |c| match comment {
            Some(m) => comments::edit(c, uid, id, m, &body),
            None => comments::add(c, uid, id, &body),
        },
    );
    let error = match res.await {
        Ok(Ok(Ok(()))) => {
            let at = comment.map_or_else(|| "kommentare".into(), |m| format!("kommentar-{m}"));
            return done(false, &format!("/karte/{id}#{at}"));
        }
        // Speicherplatz voll oder Eingabe ungültig.
        Ok(Err(m) | Ok(Err(Refused::No(m)))) => m,
        Ok(Ok(Err(denied))) => return refused(state, current, denied, false),
        Err(e) => return db_error(&e),
    };
    let drafts = Drafts {
        comment: Some(CommentDraft {
            id: comment,
            body: f.body.chars().take(comments::MAX_BODY).collect(),
            error: Some(error),
        }),
        ..Drafts::default()
    };
    let status = StatusCode::UNPROCESSABLE_ENTITY;
    show(state, current, id, None, drafts, status).await
}

/// Kommentar schreiben.
pub async fn add_comment(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(f): Form<CommentForm>,
) -> Response {
    store_comment(&state, &current, id, None, f).await
}

/// Eigenen Kommentar ändern.
pub async fn edit_comment(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path((id, comment)): Path<(i64, i64)>,
    Form(f): Form<CommentForm>,
) -> Response {
    store_comment(&state, &current, id, Some(comment), f).await
}

/// Kommentar löschen.
pub async fn delete_comment(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path((id, comment)): Path<(i64, i64)>,
    Form(f): Form<DeleteForm>,
) -> Response {
    let res = delete_confirmed(&state, &current, &f, move |c, uid| {
        comments::delete(c, uid, id, comment)
    })
    .await;
    if res.is_ok() {
        tracing::info!(card = id, comment, by = %current.user.username, "Kommentar gelöscht");
    }
    back(id, res, "#kommentare")
}

/// Karte löschen.
pub async fn delete(
    State(state): State<Arc<AppState>>,
    Extension(current): Extension<Current>,
    Path(id): Path<i64>,
    Form(f): Form<DeleteForm>,
) -> Response {
    let res = delete_confirmed(&state, &current, &f, move |c, uid| {
        cards::delete(c, uid, id)
    });
    match res.await {
        Ok(board) => {
            tracing::info!(card = id, board, by = %current.user.username, "Karte gelöscht");
            done(false, &format!("/board/{board}?ok=karte-weg"))
        }
        Err(r) => r,
    }
}
