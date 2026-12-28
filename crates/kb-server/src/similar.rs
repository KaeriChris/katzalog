//! „Ähnliche Inhalte“: findet Einträge, die vom selben handeln, auch wenn kein
//! gesuchtes Wort darin steht.
//!
//! **Was verglichen wird:** nur Gespeichertes. Von jedem Eintrag die Angaben
//! (Titel, Tags, Dokumentart, Absender, Beschreibung, Dateiname), von Notizen und
//! Karten auch der Text, von Dateien der Text nur mit Inhaltssuche. Bei „Ohne
//! Auslesen“ zählen allein die Angaben. Lange Texte werden in Abschnitte geteilt.
//!
//! **Wer was findet:** wie in [`search`]: Jede Abfrage filtert mit
//! [`spaces::READABLE_IDS_SQL`], und Text aus Dateien zählt nur bei Einträgen mit
//! Inhaltssuche. Die Ähnlichkeit hängt nur von den beiden Texten ab, nie von
//! anderen Einträgen.
//!
//! Suchanfragen und ihre Vektoren werden nirgends gespeichert.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};

use rusqlite::{Connection, OptionalExtension, params, params_from_iter, types::Value};

use crate::{
    db::{self, Db, DbError},
    embedder::{EmbedError, Embedder, Role, Vector, WIDTH},
    fields,
    search::{self, Filter, Hit},
    spaces, tags,
    text::shorten,
};

/// Treffer, die höchstens gezeigt werden.
pub const SHOWN: usize = 5;
/// So ähnlich muss ein Eintrag der Suchanfrage mindestens sein. Mit deutschen
/// Testanfragen ermittelt: Darunter überwiegt Unpassendes.
pub const MIN_QUERY: f32 = 0.2;
/// Dasselbe zwischen zwei Einträgen; gespeicherte Texte ähneln sich stärker.
pub const MIN_ENTRY: f32 = 0.35;
/// Länge eines Abschnitts in Zeichen.
const PASSAGE: usize = 900;
/// Abschnitte je Text. Was dahinter steht, findet nur die Wortsuche.
const MAX_PASSAGES: usize = 100;
/// So viele Abschnitte eines Eintrags suchen nach ähnlichen Einträgen.
const OWN_PASSAGES: usize = 8;
/// Länge der gezeigten Stelle in Zeichen.
const EXCERPT: usize = 280;
/// Nach so vielen Fehlschlägen macht der Hintergrundlauf erst eine Pause. Dann
/// liegt es wohl nicht am Text.
const MAX_FAILURES: u32 = 3;
/// Danach kommt ein fehlgeschlagener Text noch einmal dran.
const RETRY: Duration = Duration::from_secs(60 * 60);
/// So viele Bytes an Vektoren liest eine Abfrage am Stück. Dazwischen kommen
/// andere an die Datenbank.
const BATCH: usize = 4 * 1024 * 1024;
/// Bis zu dieser Länge (Zeichen) stehen die Angaben mit dem Anfang des Textes in
/// einem Abschnitt. Längere bekommen eigene, denn das Modell liest nur 512 Token.
const SHORT_DETAILS: usize = 300;
/// Pause, bis der Hintergrundlauf ohne Anlass wieder nachsieht.
const TICK: Duration = Duration::from_secs(60);

/// Schlüssel in `meta`: ausgeschaltet, wenn vorhanden.
const OFF_KEY: &str = "similar_off";
/// Schlüssel in `meta`: Stand, mit dem die Vektoren berechnet wurden.
const VERSION_KEY: &str = "similar_version";
/// Modell und Aufteilung der Texte. Ändert sich eines davon, hier hochzählen: Dann
/// werden alle Vektoren neu berechnet.
const VERSION: &str = "multilingual-e5-small-int8/1";

/// Beim Öffnen der Datenbank: verwirft Vektoren eines anderen Standes. Gibt
/// zurück, ob die Funktion eingeschaltet ist.
pub fn prepare(c: &mut Connection) -> Result<bool, DbError> {
    if db::meta_get(c, VERSION_KEY)?.as_deref() != Some(VERSION) {
        let tx = c.transaction()?;
        clear(&tx)?;
        db::meta_set(&tx, VERSION_KEY, Some(VERSION))?;
        tx.commit()?;
    }
    Ok(db::meta_get(c, OFF_KEY)?.is_none())
}

/// Schaltet die Funktion ein oder aus. Ausgeschaltet bleibt kein Vektor liegen.
pub fn switch(c: &mut Connection, on: bool) -> Result<(), DbError> {
    let tx = c.transaction()?;
    db::meta_set(&tx, OFF_KEY, (!on).then_some("1"))?;
    if !on {
        clear(&tx)?;
    }
    tx.commit()?;
    if !on {
        db::flush_deleted(c);
    }
    Ok(())
}

fn clear(c: &Connection) -> Result<(), DbError> {
    c.execute("DELETE FROM similar_entries", [])?;
    c.execute("DELETE FROM similar_texts", [])?;
    Ok(())
}

// ------------------------------------------------------------- Abschnitte

/// Teilt einen Text in Abschnitte, möglichst an Absätzen, Satzenden oder
/// Leerzeichen. Immer gleich: Die Nummer eines Abschnitts genügt, um ihn
/// wiederzufinden.
fn passages(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = text.trim();
    while !rest.is_empty() && out.len() < MAX_PASSAGES {
        let limit = rest.char_indices().nth(PASSAGE).map(|(i, _)| i);
        let end = limit.map_or(rest.len(), |limit| {
            let window = rest.get(..limit).unwrap_or(rest);
            let late = |i: &usize| *i > limit / 2;
            ["\n\n", "\n", ". ", " "]
                .iter()
                .find_map(|s| window.rfind(s).map(|i| i + s.len()).filter(late))
                .unwrap_or(limit)
        });
        let (part, tail) = rest.split_at_checked(end).unwrap_or((rest, ""));
        if part.chars().any(char::is_alphanumeric) {
            out.push(part.trim());
        }
        rest = tail.trim_start();
    }
    out
}

/// Angaben und eigener Text eines Eintrags.
struct Entry {
    title: String,
    /// Weitere Angaben, je Zeile eine.
    details: String,
    /// Text einer Notiz oder Karte.
    body: String,
}

impl Entry {
    fn load(c: &Connection, id: i64) -> Result<Option<Self>, DbError> {
        let row = c
            .query_row(
                "SELECT e.title, d.name, e.sender, e.note, e.file_name, \
                    CASE WHEN e.secret = 0 THEN coalesce( \
                        (SELECT body FROM notes WHERE entry_id = e.id), \
                        (SELECT k.body || coalesce((SELECT group_concat(char(10, 10) || m.body, '') \
                             FROM (SELECT body FROM card_comments WHERE card_id = k.entry_id \
                                   ORDER BY id) m), '') \
                         FROM cards k WHERE k.entry_id = e.id)) END \
                 FROM entries e LEFT JOIN doc_types d ON d.id = e.doc_type_id WHERE e.id = ?1",
                [id],
                |r| {
                    let title: String = r.get(0)?;
                    let details: [Option<String>; 4] =
                        [r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?];
                    Ok((title, details, r.get::<_, Option<String>>(5)?))
                },
            )
            .optional()?;
        let Some((title, details, body)) = row else {
            return Ok(None);
        };
        let mut lines = vec![tags::of_entry(c, id)?.join(", ")];
        // Der Titel einer Datei ist oft ihr Name.
        lines.extend(details.into_iter().flatten().filter(|d| *d != title));
        // Zahlen und Daten sagen nichts darüber, wovon ein Eintrag handelt.
        let own = fields::of_entry(c, id)?.into_iter();
        lines.extend(
            own.filter(|v| matches!(v.kind, fields::Kind::Text | fields::Kind::Choice))
                .map(|v| v.value),
        );
        lines.retain(|l| !l.trim().is_empty());
        Ok(Some(Self {
            title,
            details: lines.join("\n"),
            body: body.unwrap_or_default(),
        }))
    }

    /// Texte für das Modell, je mit der Stelle, die ein Treffer zeigt (keine bei
    /// Angaben). Alle beginnen mit dem Titel, damit auch ein Abschnitt aus der
    /// Mitte sagt, wovon er handelt.
    fn parts(&self) -> Vec<(String, Option<&str>)> {
        let mut body = passages(&self.body).into_iter();
        let with_title = |p: &str| format!("{}\n{p}", self.title);
        let mut out = Vec::new();
        if self.details.chars().count() <= SHORT_DETAILS {
            let start = body.next();
            let lines = [&self.title, &self.details, start.unwrap_or_default()];
            let lines: Vec<&str> = lines.into_iter().filter(|l| !l.is_empty()).collect();
            out.push((lines.join("\n"), start));
        } else {
            out.extend(
                passages(&self.details)
                    .into_iter()
                    .map(|p| (with_title(p), None)),
            );
        }
        out.extend(body.map(|p| (with_title(p), Some(p))));
        out
    }

    fn texts(&self) -> Vec<String> {
        self.parts().into_iter().map(|(text, _)| text).collect()
    }
}

/// Woher Vektoren stammen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Source {
    /// Angaben und eigener Text eines Eintrags.
    Entry(i64),
    /// Text einer Datei (Nummer des Blobs). Er enthält keine Angaben, denn
    /// mehrere Einträge mit verschiedenen Rechten können dieselbe Datei haben.
    Text(i64),
}

impl Source {
    /// Texte für das Modell; `None`, wenn es die Quelle nicht mehr gibt.
    fn texts(self, c: &Connection) -> Result<Option<Vec<String>>, DbError> {
        Ok(match self {
            Self::Entry(id) => Entry::load(c, id)?.map(|e| e.texts()),
            Self::Text(blob) => {
                file_text(c, blob)?.map(|t| passages(&t).iter().map(|p| (*p).to_owned()).collect())
            }
        })
    }

    fn save(self, c: &Connection, vectors: &[u8]) -> Result<(), DbError> {
        let (sql, id) = match self {
            Self::Entry(id) => (
                "INSERT OR REPLACE INTO similar_entries (entry_id, vectors) VALUES (?1, ?2)",
                id,
            ),
            Self::Text(id) => (
                "INSERT OR REPLACE INTO similar_texts (blob_id, vectors) VALUES (?1, ?2)",
                id,
            ),
        };
        c.execute(sql, params![id, vectors])?;
        Ok(())
    }
}

fn file_text(c: &Connection, blob: i64) -> Result<Option<String>, DbError> {
    let mut stmt = c.prepare("SELECT body FROM texts WHERE blob_id = ?1")?;
    Ok(stmt
        .query_row([blob], |r| r.get::<_, Option<String>>(0))
        .optional()?
        .flatten())
}

// ------------------------------------------------------------ Hintergrund

/// Nächste Quelle ohne Vektoren, neueste zuerst.
fn next_missing(c: &Connection, skip: &HashSet<Source>) -> Result<Option<Source>, DbError> {
    let find = |sql: &str, source: fn(i64) -> Source| -> Result<Option<Source>, DbError> {
        let mut stmt = c.prepare(sql)?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        for id in rows {
            let s = source(id?);
            if !skip.contains(&s) {
                return Ok(Some(s));
            }
        }
        Ok(None)
    };
    let entry = find(
        "SELECT id FROM entries e WHERE NOT EXISTS \
             (SELECT 1 FROM similar_entries s WHERE s.entry_id = e.id) ORDER BY id DESC",
        Source::Entry,
    )?;
    if entry.is_some() {
        return Ok(entry);
    }
    find(
        "SELECT blob_id FROM texts t INDEXED BY texts_read WHERE body IS NOT NULL AND NOT EXISTS \
             (SELECT 1 FROM similar_texts s WHERE s.blob_id = t.blob_id) ORDER BY blob_id DESC",
        Source::Text,
    )
}

/// Berechnet fehlende Vektoren, solange es welche gibt.
async fn fill(
    db: &Db,
    embedder: &Embedder,
    skip: &mut HashMap<Source, Instant>,
) -> Result<(), DbError> {
    let mut failures = 0;
    while db.similar() && db.blobs().disk().background() {
        skip.retain(|_, since| since.elapsed() < RETRY);
        let known: HashSet<Source> = skip.keys().copied().collect();
        let next = db.call(move |c| {
            let Some(source) = next_missing(c, &known)? else {
                return Ok(None);
            };
            Ok(source.texts(c)?.map(|texts| (source, texts)))
        });
        let Some((source, texts)) = next.await? else {
            return Ok(());
        };
        let mut vectors = Vec::with_capacity(texts.len() * WIDTH);
        let mut failed = false;
        for text in &texts {
            let start = Instant::now();
            match embedder.embed(Role::Passage, text).await {
                Ok(v) => vectors.extend(v.0.iter().map(|n| n.cast_unsigned())),
                Err(e @ EmbedError::Start(_)) => {
                    tracing::error!(error = %e, "Ähnliche Inhalte: später erneut");
                    return Ok(());
                }
                Err(e) => {
                    tracing::warn!(error = %e, "Ähnliche Inhalte: Eintrag übersprungen");
                    failed = true;
                    break;
                }
            }
            if !db.similar() {
                return Ok(());
            }
            // Höchstens die halbe Zeit rechnen, der Rest gehört allen anderen.
            tokio::time::sleep(start.elapsed().min(Duration::from_secs(2))).await;
        }
        if failed {
            // Eine Weile auslassen; sonst käme immer wieder derselbe Text dran.
            skip.insert(source, Instant::now());
            failures += 1;
            if failures >= MAX_FAILURES {
                tokio::time::sleep(TICK).await;
                return Ok(());
            }
            continue;
        }
        let live = db.clone();
        db.call(move |c| {
            let tx = c.transaction()?;
            // Hat sich die Quelle inzwischen geändert, kommt sie noch einmal dran.
            if live.similar() && source.texts(&tx)?.as_ref() == Some(&texts) {
                source.save(&tx, &vectors)?;
            }
            tx.commit()?;
            Ok(())
        })
        .await?;
    }
    Ok(())
}

/// Hält die Vektoren im Hintergrund aktuell.
pub async fn keep_filled(state: Arc<crate::app::AppState>) {
    if !state.embedder.available() {
        tracing::warn!("Sprachmodell fehlt, „Ähnliche Inhalte“ bleibt aus");
        return;
    }
    let mut skip = HashMap::new();
    loop {
        // Gesperrt oder in der Einrichtung gibt es noch keine Datenbank.
        let Some(db) = state.store.db() else {
            tokio::time::sleep(Duration::from_secs(5)).await;
            continue;
        };
        let mut changes = db.changes();
        if let Err(e) = fill(&db, &state.embedder, &mut skip).await {
            tracing::error!(error = %e, "Ähnliche Inhalte: DB-Fehler");
        }
        state.embedder.rest().await;
        // Änderungen kommen oft in Schüben.
        let _ = tokio::time::timeout(TICK, changes.changed()).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
    }
}

// ------------------------------------------------------------------ Suche

/// Ähnlichkeit zweier Vektoren von -1 bis 1 (Kosinus des Winkels).
fn similarity(a: &[i8; WIDTH], b: &[u8; WIDTH]) -> f32 {
    let (mut dot, mut aa, mut bb) = (0i32, 0i32, 0i32);
    // Höchstens 384 × 127², passt sicher in 32 Bit.
    for (a, b) in a.iter().zip(b) {
        let (a, b) = (i32::from(*a), i32::from(b.cast_signed()));
        dot = dot.wrapping_add(a.wrapping_mul(b));
        aa = aa.wrapping_add(a.wrapping_mul(a));
        bb = bb.wrapping_add(b.wrapping_mul(b));
    }
    #[expect(clippy::cast_precision_loss, reason = "Näherung genügt")]
    let (dot, lengths) = (dot as f32, (aa as f32).sqrt() * (bb as f32).sqrt());
    if lengths > 0.0 { dot / lengths } else { 0.0 }
}

/// Ähnlichste Stelle eines Eintrags.
#[derive(Debug, Clone, Copy)]
struct Near {
    entry: i64,
    score: f32,
    source: Source,
    /// Nummer des Abschnitts in der Quelle.
    passage: usize,
}

/// Bedingung, unter der der Text einer Datei zu einem Eintrag zählt.
const CONTENT_SQL: &str = "e.secret = 0 AND e.content_search = 1";

/// Was verglichen wird: für wen, womit und unter welchen Bedingungen.
#[derive(Clone)]
struct Wanted {
    user: i64,
    vectors: Arc<[Vector]>,
    filter: Filter,
    min: f32,
}

/// Beste Stelle je Eintrag.
type Best = BTreeMap<i64, Near>;

/// Vergleicht lesbare Einträge ab der Nummer nach `after`, höchstens [`BATCH`].
/// `texts` wählt die Texte aus Dateien statt der Angaben. Gibt die Nummer zurück,
/// nach der es weitergeht.
fn compare(
    c: &Connection,
    wanted: &Wanted,
    texts: bool,
    after: i64,
    best: &mut Best,
) -> Result<Option<i64>, DbError> {
    let mut args = vec![Value::Integer(wanted.user), Value::Integer(after)];
    let conds: String = wanted
        .filter
        .conditions(&mut |v| {
            args.push(v);
            format!("?{}", args.len())
        })
        .iter()
        .map(|c| format!(" AND {c}"))
        .collect();
    let (join, content) = if texts {
        (
            "similar_texts s ON s.blob_id = e.blob_id",
            format!(" AND {CONTENT_SQL}"),
        )
    } else {
        ("similar_entries s ON s.entry_id = e.id", String::new())
    };
    // `CROSS JOIN` hält SQLite an die Reihenfolge der Nummern, ohne zu sortieren.
    let mut stmt = c.prepare(&format!(
        "SELECT e.id, e.blob_id, s.vectors FROM entries e CROSS JOIN {join} \
         WHERE e.id > ?2 AND e.space_id IN ({readable}){content}{conds} ORDER BY e.id",
        readable = spaces::READABLE_IDS_SQL,
    ))?;
    let mut rows = stmt.query(params_from_iter(args))?;
    let mut read = 0usize;
    while let Some(r) = rows.next()? {
        let entry: i64 = r.get(0)?;
        let source = if texts {
            Source::Text(r.get(1)?)
        } else {
            Source::Entry(entry)
        };
        let bytes = r.get_ref(2)?.as_blob().unwrap_or_default();
        for (passage, v) in bytes.as_chunks::<WIDTH>().0.iter().enumerate() {
            let scores = wanted.vectors.iter().map(|w| similarity(&w.0, v));
            let score = scores.fold(f32::NEG_INFINITY, f32::max);
            if score >= wanted.min && best.get(&entry).is_none_or(|b| b.score < score) {
                let near = Near {
                    entry,
                    score,
                    source,
                    passage,
                };
                best.insert(entry, near);
            }
        }
        read = read.saturating_add(bytes.len());
        if read >= BATCH {
            return Ok(Some(entry));
        }
    }
    Ok(None)
}

/// Lesbare Einträge, die einem der Vektoren ähneln, ähnlichste zuerst.
async fn nearest(db: &Db, wanted: Wanted) -> Result<Vec<Near>, DbError> {
    let mut best = Best::new();
    for texts in [false, true] {
        let mut after = Some(i64::MIN);
        while let Some(from) = after {
            let wanted = wanted.clone();
            (best, after) = db
                .call(move |c| {
                    let next = compare(c, &wanted, texts, from, &mut best)?;
                    Ok((best, next))
                })
                .await?;
        }
    }
    let mut out: Vec<Near> = best.into_values().collect();
    out.sort_by(|a, b| b.score.total_cmp(&a.score).then(b.entry.cmp(&a.entry)));
    Ok(out)
}

/// Ähnlicher Eintrag mit der Stelle, die passt.
#[derive(Debug, Clone)]
pub struct Match {
    /// Der Eintrag.
    pub hit: Hit,
    /// Text der Stelle; fehlt, wenn nur die Angaben passen.
    pub excerpt: Option<String>,
}

fn load(c: &Connection, user: i64, near: &[Near]) -> Result<Vec<Match>, DbError> {
    let mut out = Vec::new();
    for n in near {
        // Seit dem Vergleich kann sich alles geändert haben: Leserecht und
        // Inhaltssuche hier noch einmal prüfen.
        let Some(hit) = search::hit(c, user, n.entry)? else {
            continue;
        };
        let short = |p: &str| shorten(p, EXCERPT);
        let excerpt = match n.source {
            Source::Entry(id) => Entry::load(c, id)?.and_then(|e| {
                let parts = e.parts();
                parts.get(n.passage).and_then(|(_, shown)| shown.map(short))
            }),
            Source::Text(blob) => {
                let sql = format!(
                    "SELECT 1 FROM entries e WHERE e.id = ?1 AND e.blob_id = ?2 AND {CONTENT_SQL}"
                );
                if !c.prepare(&sql)?.exists([n.entry, blob])? {
                    continue;
                }
                file_text(c, blob)?.and_then(|t| passages(&t).get(n.passage).copied().map(short))
            }
        };
        out.push(Match { hit, excerpt });
    }
    Ok(out)
}

/// Einträge, die zu einer Suchanfrage passen, ohne dass die Wortsuche sie findet.
pub async fn for_query(
    db: &Db,
    user: i64,
    query: Vector,
    words: Vec<String>,
    filter: Filter,
) -> Result<Vec<Match>, DbError> {
    let wanted = Wanted {
        user,
        vectors: Arc::new([query]),
        filter: filter.clone(),
        min: MIN_QUERY,
    };
    let mut near = nearest(db, wanted).await?;
    db.call(move |c| {
        // Was die Wortsuche findet, steht schon in den Treffern.
        let known = search::ids(c, user, &words, &filter)?;
        near.retain(|n| !known.contains(&n.entry));
        near.truncate(SHOWN);
        load(c, user, &near)
    })
    .await
}

/// Vektoren eines Eintrags; `None`, solange noch welche fehlen.
fn own_vectors(c: &Connection, id: i64) -> Result<Option<Vec<Vector>>, DbError> {
    let details = c
        .query_row(
            "SELECT vectors FROM similar_entries WHERE entry_id = ?1",
            [id],
            |r| r.get::<_, Vec<u8>>(0),
        )
        .optional()?;
    // Außen: Hat er einen Text, der zählt? Innen: Ist der schon berechnet?
    let text = c
        .query_row(
            &format!(
                "SELECT s.vectors FROM entries e \
                 JOIN texts t ON t.blob_id = e.blob_id AND t.body IS NOT NULL \
                 LEFT JOIN similar_texts s ON s.blob_id = t.blob_id \
                 WHERE e.id = ?1 AND {CONTENT_SQL}"
            ),
            [id],
            |r| r.get::<_, Option<Vec<u8>>>(0),
        )
        .optional()?;
    let (Some(details), Some(text)) = (details, text.unwrap_or_else(|| Some(Vec::new()))) else {
        return Ok(None);
    };
    let start = |bytes: &[u8]| -> Vec<Vector> {
        let all = bytes.as_chunks::<WIDTH>().0.iter().take(OWN_PASSAGES);
        all.map(|v| Vector(v.map(u8::cast_signed))).collect()
    };
    Ok(Some([start(&details), start(&text)].concat()))
}

/// Einträge, die einem Eintrag ähneln. Das Leserecht an ihm prüft der Aufrufer.
/// `None`, solange seine Vektoren noch nicht berechnet sind.
pub async fn for_entry(db: &Db, user: i64, id: i64) -> Result<Option<Vec<Match>>, DbError> {
    let Some(own) = db.call(move |c| own_vectors(c, id)).await? else {
        return Ok(None);
    };
    let wanted = Wanted {
        user,
        vectors: own.into(),
        filter: Filter::default(),
        min: MIN_ENTRY,
    };
    let mut near = nearest(db, wanted).await?;
    near.retain(|n| n.entry != id);
    near.truncate(SHOWN);
    db.call(move |c| load(c, user, &near)).await.map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        embedder::tests::constant,
        entries::{self, Details, NewFile},
        keys::MasterKey,
        notes, users,
    };

    #[test]
    fn passages_are_split_at_good_places() {
        assert!(passages("  \n ").is_empty());
        assert!(passages("… --- …").is_empty());
        assert_eq!(passages(" Ein Satz. "), ["Ein Satz."]);
        let paragraph = "Größe ändern. ".repeat(50);
        let text = format!("{paragraph}\n\n{paragraph}\n\n{paragraph}");
        let parts = passages(&text);
        assert_eq!(parts.len(), 3);
        assert!(parts.iter().all(|p| p.ends_with("ändern.")));
        // Ohne Leerzeichen: hart geteilt, nie mitten in einem Zeichen.
        let long = "ß".repeat(PASSAGE * 2 + 1);
        let parts = passages(&long);
        let lengths: Vec<_> = parts.iter().map(|p| p.chars().count()).collect();
        assert_eq!(lengths, [PASSAGE, PASSAGE, 1]);
        assert_eq!(passages(&"Wort ".repeat(100_000)).len(), MAX_PASSAGES);
    }

    #[test]
    fn similarity_is_the_angle() {
        let v = |f: fn(usize) -> i8| -> [i8; WIDTH] { std::array::from_fn(f) };
        let (a, b) = (v(|i| (i % 7) as i8), v(|i| if i < 192 { 127 } else { 0 }));
        let bytes = |v: [i8; WIDTH]| v.map(i8::cast_unsigned);
        assert!((similarity(&a, &bytes(a)) - 1.0).abs() < 1e-5);
        assert!((similarity(&a, &bytes(a.map(|x| -x))) + 1.0).abs() < 1e-5);
        assert!(similarity(&b, &bytes(v(|i| if i < 192 { 0 } else { 5 }))).abs() < 1e-5);
        assert_eq!(similarity(&a, &[0; WIDTH]), 0.0);
    }

    struct World {
        _dir: tempfile::TempDir,
        db: Db,
        anna: i64,
        bob: i64,
        own: i64,
        team: i64,
    }

    async fn world() -> World {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path(), &MasterKey::from_derived(&[6; 32])).unwrap();
        let (anna, bob, own, team) = db
            .call(|c| {
                let anna = users::create(c, "anna", "Anna", "$argon2id$dummy-hash-xx", false)?;
                let bob = users::create(c, "bob", "Bob", "$argon2id$dummy-hash-xx", false)?;
                let team = spaces::create_shared(c, anna, "Team")?.unwrap();
                let read = spaces::Change::Add(bob, spaces::Role::Read);
                spaces::change_member(c, team, read)?.unwrap();
                let own = c.query_row(
                    "SELECT id FROM spaces WHERE kind = 'private' AND owner_id = ?1",
                    [anna],
                    |r| r.get(0),
                )?;
                Ok((anna, bob, own, team))
            })
            .await
            .unwrap();
        World {
            _dir: dir,
            db,
            anna,
            bob,
            own,
            team,
        }
    }

    impl World {
        async fn file(&self, space: i64, title: &str, body: &'static str, place: Details) -> i64 {
            let f = NewFile {
                space_id: space,
                title: title.into(),
                file_name: Some(format!("{title}.txt")),
                media_type: None,
                place: Some(place),
                parent: None,
            };
            let id = entries::store_file(&self.db, self.anna, f, body.as_bytes(), 100_000)
                .await
                .unwrap()
                .unwrap()
                .id;
            self.run(move |c| {
                c.execute(
                    "INSERT OR IGNORE INTO texts (blob_id, kind, body, created_at) \
                     SELECT blob_id, 'text', ?2, 0 FROM entries WHERE id = ?1 \
                     AND secret = 0 AND content_search = 1",
                    params![id, body],
                )?;
                Ok(())
            })
            .await;
            id
        }

        async fn run<T: Send + 'static>(
            &self,
            f: impl FnOnce(&mut Connection) -> Result<T, DbError> + Send + 'static,
        ) -> T {
            self.db.call(f).await.unwrap()
        }

        /// Setzt den Vektor einer Quelle: Richtung `axis`.
        async fn set(&self, source: Source, axis: usize) {
            self.run(move |c| source.save(c, &axis_vector(axis).0.map(i8::cast_unsigned)))
                .await;
        }

        async fn blob(&self, id: i64) -> Source {
            let sql = "SELECT blob_id FROM entries WHERE id = ?1";
            Source::Text(
                self.run(move |c| Ok(c.query_row(sql, [id], |r| r.get(0))?))
                    .await,
            )
        }

        async fn found(&self, user: i64, axis: usize, words: &str) -> Vec<String> {
            let words = search::parse(words).unwrap();
            let found = for_query(&self.db, user, axis_vector(axis), words, Filter::default());
            titles(found.await.unwrap())
        }

        async fn missing(&self) -> Option<Source> {
            self.run(|c| next_missing(c, &HashSet::new())).await
        }
    }

    fn titles(found: Vec<Match>) -> Vec<String> {
        found.into_iter().map(|m| m.hit.title).collect()
    }

    fn axis_vector(axis: usize) -> Vector {
        Vector(std::array::from_fn(|i| if i == axis { 127 } else { 0 }))
    }

    fn searchable() -> Details {
        Details {
            content_search: true,
            ..Details::default()
        }
    }

    #[tokio::test]
    async fn only_readable_entries_and_allowed_texts() {
        let w = world().await;
        let secret = Details {
            secret: true,
            ..Details::default()
        };
        let open = w
            .file(w.team, "Offen", "derselbe Inhalt", searchable())
            .await;
        let twin = w
            .file(w.team, "Zwilling", "derselbe Inhalt", Details::default())
            .await;
        let hidden = w.file(w.team, "Geheim", "derselbe Inhalt", secret).await;
        let own = w
            .file(w.own, "Privat", "anderer Inhalt", searchable())
            .await;
        for (n, id) in [open, twin, hidden, own].into_iter().enumerate() {
            w.set(Source::Entry(id), n + 10).await;
        }
        // Der gemeinsame Text zählt nur beim Eintrag mit Inhaltssuche.
        w.set(w.blob(open).await, 1).await;
        assert_eq!(w.found(w.anna, 1, "Suchwort").await, ["Offen"]);
        assert_eq!(w.found(w.bob, 1, "Suchwort").await, ["Offen"]);
        // Über seine Angaben ist auch „Ohne Auslesen“ zu finden.
        assert_eq!(w.found(w.bob, 12, "Suchwort").await, ["Geheim"]);
        // Fremde Bereiche nie, weder Angaben noch Text.
        w.set(w.blob(own).await, 2).await;
        for axis in [2, 13] {
            assert_eq!(w.found(w.anna, axis, "Suchwort").await, ["Privat"]);
            assert!(w.found(w.bob, axis, "Suchwort").await.is_empty());
        }
        // Was die Wortsuche findet, fehlt hier.
        assert!(w.found(w.anna, 1, "offen").await.is_empty());

        // Die gezeigte Stelle stammt aus dem Text der Datei.
        let words = vec!["x".to_owned()];
        let found = for_query(&w.db, w.anna, axis_vector(1), words, Filter::default());
        let excerpt = found.await.unwrap().remove(0).excerpt;
        assert_eq!(excerpt.as_deref(), Some("derselbe Inhalt"));

        // Ähnliche Einträge: nur lesbare, nie der Eintrag selbst.
        w.set(Source::Entry(twin), 13).await;
        let near = async |user, id| {
            for_entry(&w.db, user, id)
                .await
                .unwrap()
                .map(titles)
                .unwrap()
        };
        assert_eq!(near(w.anna, twin).await, ["Privat"]);
        assert!(near(w.bob, twin).await.is_empty());
    }

    #[tokio::test]
    async fn changes_discard_vectors() {
        let w = world().await;
        let (anna, team) = (w.anna, w.team);
        let id = w.file(team, "Rechnung", "Strom", searchable()).await;
        let blob = w.blob(id).await;
        for sql in [
            "UPDATE entries SET title = 'Neu' WHERE id = ?1",
            "UPDATE entries SET note = 'Hinweis' WHERE id = ?1",
            "UPDATE entries SET doc_type_id = 1 WHERE id = ?1",
            "UPDATE doc_types SET name = 'Quittung' WHERE id = 1 AND ?1 > 0",
            "INSERT INTO entry_tags (entry_id, key, tag) VALUES (?1, 'haus', 'Haus')",
            "DELETE FROM entry_tags WHERE entry_id = ?1",
        ] {
            w.set(Source::Entry(id), 0).await;
            w.set(blob, 0).await;
            assert_eq!(w.missing().await, None);
            w.run(move |c| Ok(c.execute(sql, [id])?)).await;
            assert_eq!(w.missing().await, Some(Source::Entry(id)), "{sql}");
        }
        w.set(Source::Entry(id), 0).await;

        // Inhaltssuche aus: Text und Vektoren gehen zusammen.
        w.run(move |c| Ok(entries::set_content_search(c, anna, id, false)?.unwrap()))
            .await;
        let left = "SELECT count(*) FROM similar_texts";
        assert_eq!(
            w.run(move |c| Ok(c.query_row(left, [], |r| r.get::<_, i64>(0))?))
                .await,
            0
        );
        assert_eq!(w.missing().await, None);
    }

    #[tokio::test]
    async fn background_run_fills_and_switch_clears() {
        let w = world().await;
        let id = w.file(w.team, "Rechnung", "Strom", searchable()).await;
        let model = tempfile::tempdir().unwrap();
        let embedder = constant(model.path());
        w.db.blobs().disk().pretend(Some(crate::disk::RESERVE));
        fill(&w.db, &embedder, &mut HashMap::new()).await.unwrap();
        assert_eq!(w.missing().await, Some(Source::Entry(id)));
        w.db.blobs().disk().pretend(None);
        fill(&w.db, &embedder, &mut HashMap::new()).await.unwrap();
        assert_eq!(w.missing().await, None);
        let count = || {
            let sql = "SELECT (SELECT count(*) FROM similar_entries) \
                       + (SELECT count(*) FROM similar_texts)";
            w.run(move |c| Ok(c.query_row(sql, [], |r| r.get::<_, i64>(0))?))
        };
        assert_eq!(count().await, 2);

        w.db.set_similar(false).await.unwrap();
        assert_eq!(count().await, 0);
        fill(&w.db, &embedder, &mut HashMap::new()).await.unwrap();
        assert_eq!(count().await, 0);
        assert!(!w.run(prepare).await, "bleibt aus");

        w.db.set_similar(true).await.unwrap();
        assert_eq!(w.missing().await, Some(Source::Entry(id)));
        // Anderes Modell: alles neu.
        fill(&w.db, &embedder, &mut HashMap::new()).await.unwrap();
        w.run(|c| db::meta_set(c, VERSION_KEY, Some("alt"))).await;
        assert!(w.run(prepare).await);
        assert_eq!(count().await, 0);
    }

    #[tokio::test]
    async fn notes_carry_title_and_text() {
        let w = world().await;
        let (anna, own) = (w.anna, w.own);
        let body = format!(
            "Erster Absatz. {}\n\nLetzter Absatz.",
            "Mehr Text. ".repeat(90)
        );
        let texts = w
            .run(move |c| {
                let id = notes::create(c, anna, own, "Heizung", &body)?.unwrap();
                Source::Entry(id).texts(c)
            })
            .await
            .unwrap();
        assert_eq!(texts.len(), 2);
        assert!(texts[0].starts_with("Heizung\nErster Absatz."));
        assert!(texts[1].starts_with("Heizung\n") && texts[1].ends_with("Letzter Absatz."));
    }

    #[tokio::test]
    async fn cards_include_comments() {
        crate::cards::tests::with_board(|c, w| {
            let k = crate::cards::tests::card(c, &w, 0, "Umzug");
            let source = Source::Entry(k);
            let fresh = |c: &Connection| next_missing(c, &HashSet::new()).unwrap().is_none();
            source.save(c, &[1; WIDTH])?;
            assert!(fresh(c));
            crate::comments::add(c, w.anna, k, "Halteverbot beantragen")?.unwrap();
            assert!(!fresh(c), "neuer Kommentar");
            assert_eq!(source.texts(c)?.unwrap(), ["Umzug\nHalteverbot beantragen"]);
            source.save(c, &[1; WIDTH])?;
            // Verschieben ändert den Inhalt nicht.
            c.execute("UPDATE cards SET position = 99 WHERE entry_id = ?1", [k])?;
            assert!(fresh(c));
            c.execute("UPDATE cards SET body = 'Kartons' WHERE entry_id = ?1", [k])?;
            assert!(!fresh(c), "neue Beschreibung");
            // Mit der Karte gehen auch ihre Vektoren.
            source.save(c, &[1; WIDTH])?;
            c.execute("DELETE FROM cards WHERE entry_id = ?1", [k])?;
            assert!(fresh(c));
            Ok(())
        })
        .await;
    }

    #[test]
    fn long_details_get_their_own_passages() {
        let mut e = Entry {
            title: "Titel".into(),
            details: "Kurz".into(),
            body: "Text".into(),
        };
        assert_eq!(e.parts(), [("Titel\nKurz\nText".into(), Some("Text"))]);
        e.details = "Wort ".repeat(300);
        let parts = e.parts();
        assert_eq!(parts.len(), 3);
        assert!(
            parts
                .iter()
                .all(|(t, _)| t.starts_with("Titel\n") && t.len() < 920)
        );
        let shown: Vec<_> = parts.iter().map(|(_, s)| *s).collect();
        assert_eq!(shown, [None, None, Some("Text")]);
    }

    #[tokio::test]
    async fn word_hits_do_not_crowd_out_others() {
        let w = world().await;
        for n in 0..30 {
            let id = w
                .file(w.own, &format!("Rechnung {n}"), "x", Details::default())
                .await;
            w.set(Source::Entry(id), 1).await;
        }
        let other = w.file(w.own, "Beleg", "x", Details::default()).await;
        let mut near = axis_vector(1);
        near.0[2] = 127;
        w.run(move |c| Source::Entry(other).save(c, &near.0.map(i8::cast_unsigned)))
            .await;
        assert_eq!(w.found(w.anna, 1, "rechnung").await, ["Beleg"]);
    }

    #[tokio::test]
    async fn large_collections_are_read_in_batches() {
        let w = world().await;
        let first = w.file(w.own, "Erster", "eins", searchable()).await;
        let last = w.file(w.own, "Letzter", "zwei", searchable()).await;
        let mut big = vec![0; BATCH.next_multiple_of(WIDTH)];
        big[2] = 127;
        for id in [first, last] {
            let (source, big) = (w.blob(id).await, big.clone());
            w.run(move |c| source.save(c, &big)).await;
        }
        assert_eq!(w.found(w.anna, 2, "y").await, ["Letzter", "Erster"]);
    }

    #[tokio::test]
    async fn entries_wait_for_the_text_of_their_file() {
        let w = world().await;
        let id = w.file(w.own, "Scan", "Strom", searchable()).await;
        assert!(for_entry(&w.db, w.anna, id).await.unwrap().is_none());
        w.set(Source::Entry(id), 1).await;
        assert!(for_entry(&w.db, w.anna, id).await.unwrap().is_none());
        w.set(w.blob(id).await, 1).await;
        assert!(for_entry(&w.db, w.anna, id).await.unwrap().is_some());
    }

    #[tokio::test]
    async fn failed_texts_are_skipped_for_a_while() {
        let w = world().await;
        let id = w.file(w.own, "Scan", "Strom", Details::default()).await;
        let mut skip = HashMap::from([(Source::Entry(id), Instant::now())]);
        let model = tempfile::tempdir().unwrap();
        let embedder = constant(model.path());
        fill(&w.db, &embedder, &mut skip).await.unwrap();
        assert_eq!(w.missing().await, Some(Source::Entry(id)));
        *skip.get_mut(&Source::Entry(id)).unwrap() = Instant::now() - RETRY;
        fill(&w.db, &embedder, &mut skip).await.unwrap();
        assert_eq!(w.missing().await, None);
    }
}
