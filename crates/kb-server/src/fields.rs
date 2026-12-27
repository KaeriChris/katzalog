//! Eigene Felder je Dokumentart (Eingabemasken), zum Beispiel „Betrag“ bei
//! Rechnungen.
//!
//! Welche Felder es gibt, legt nur der Admin fest (`felder.rs`). Ausfüllen ist
//! nie Pflicht. Werte hängen am Eintrag; Rechte prüft der Aufrufer dort. Bekommt
//! ein Eintrag eine andere Dokumentart, bleiben seine Werte stehen und sichtbar.

use rusqlite::{Connection, OptionalExtension, params};

use crate::{
    db::DbError,
    fold::{fold, fold_date},
    folders::{self, Refusal},
    suche::german_date,
    text, token,
};

/// Höchstzahl Felder je Dokumentart.
pub const MAX_FIELDS: usize = 20;
/// Längster Wert in Zeichen.
pub const MAX_VALUE: usize = 200;
/// Höchstzahl Möglichkeiten einer Auswahl.
pub const MAX_OPTIONS: usize = 50;
/// Höchstzahl Werte in einem Formular.
pub const MAX_INPUTS: usize = 200;
/// Name eines Formularfelds: das hier und die Nummer.
const INPUT: &str = "feld-";
/// Längster ganzer Teil einer Zahl. Mit den Nachkommastellen zusammen bleiben es
/// höchstens 15 Ziffern, so weit vergleicht SQLite genau.
const MAX_WHOLE: usize = 12;

/// Art eines Felds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Eine Zeile Text.
    Text,
    /// Betrag in Euro.
    Amount,
    /// Zahl, höchstens drei Nachkommastellen.
    Number,
    /// Datum.
    Date,
    /// Eine Möglichkeit aus einer Liste.
    Choice,
}

impl Kind {
    /// Alle in Anzeigereihenfolge.
    pub const ALL: [Self; 5] = [
        Self::Text,
        Self::Amount,
        Self::Number,
        Self::Date,
        Self::Choice,
    ];

    /// Wert in Datenbank und Formularen.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Amount => "amount",
            Self::Number => "number",
            Self::Date => "date",
            Self::Choice => "choice",
        }
    }

    /// Gegenstück zu [`Self::as_str`].
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }

    /// Anzeige.
    pub fn label(self) -> &'static str {
        match self {
            Self::Text => "Text",
            Self::Amount => "Betrag (€)",
            Self::Number => "Zahl",
            Self::Date => "Datum",
            Self::Choice => "Auswahl",
        }
    }

    /// Prüft eine nicht leere Eingabe und bringt sie in die gespeicherte
    /// Schreibweise. Ob eine Auswahl zur Liste passt, prüft [`check`].
    pub fn normalize(self, raw: &str) -> Result<String, Refusal> {
        match self {
            Self::Text | Self::Choice => text::line(raw, 1, MAX_VALUE).ok_or(Refusal::BadValue),
            Self::Amount => {
                let t = raw.trim();
                let t = t
                    .strip_suffix('€')
                    .or_else(|| t.strip_suffix("EUR"))
                    .unwrap_or(t);
                let n = decimal(t, 2).ok_or(Refusal::BadAmount)?;
                let cents = n.split_once('.').map_or(0, |(_, c)| c.len());
                Ok(match cents {
                    0 => format!("{n}.00"),
                    1 => format!("{n}0"),
                    _ => n,
                })
            }
            Self::Number => decimal(raw, 3).ok_or(Refusal::BadNumber),
            Self::Date => date(raw).ok_or(Refusal::BadDate),
        }
    }

    /// Gespeicherter Wert zum Lesen, z. B. „1.234,56 €“.
    pub fn display(self, value: &str) -> String {
        match self {
            Self::Text | Self::Choice => value.to_owned(),
            Self::Amount => format!("{} €", grouped(value)),
            Self::Number => value.replace('.', ","),
            Self::Date => german_date(value),
        }
    }

    /// Gespeicherter Wert fürs Eingabefeld.
    pub fn input(self, value: &str) -> String {
        match self {
            Self::Amount | Self::Number => value.replace('.', ","),
            Self::Text | Self::Choice | Self::Date => value.to_owned(),
        }
    }

    /// Wert gefaltet für den Suchindex, in allen üblichen Schreibweisen.
    pub fn indexed(self, value: &str) -> String {
        match self {
            Self::Text | Self::Choice => fold(value),
            Self::Date => fold_date(value),
            Self::Amount | Self::Number => {
                let (plain, long) = (fold(value), fold(&grouped(value)));
                if plain == long {
                    plain
                } else {
                    format!("{plain} \n {long}")
                }
            }
        }
    }
}

/// Liest eine Dezimalzahl in deutscher Schreibweise (`1.234,56`). Ein einzelner
/// Punkt zählt als Komma, wenn er keine Tausender trennen kann (`12.50`, `0.125`).
/// Ergebnis ohne überflüssige Nullen, mit Punkt.
pub fn decimal(raw: &str, places: usize) -> Option<String> {
    let t = raw.trim();
    let (minus, t) = match t.strip_prefix(['-', '−']) {
        Some(rest) => (true, rest),
        None => (false, t),
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let (whole, part) = match t.split_once(',') {
        Some((w, p)) if digits(p) => (w, p),
        Some(_) => return None,
        None => match t.split_once('.') {
            Some((w, p)) if digits(p) && (p.len() != 3 || w == "0") => (w, p),
            _ => (t, ""),
        },
    };
    let mut groups = whole.split('.');
    let first = groups.next()?;
    let mut joined = first.to_owned();
    let mut grouped = false;
    for g in groups {
        if g.len() != 3 {
            return None;
        }
        grouped = true;
        joined.push_str(g);
    }
    if !digits(&joined)
        || first.is_empty()
        || (grouped && (first.len() > 3 || first.starts_with('0')))
    {
        return None;
    }
    let whole = joined.trim_start_matches('0');
    let part = part.trim_end_matches('0');
    if whole.len() > MAX_WHOLE || part.len() > places {
        return None;
    }
    let whole = if whole.is_empty() { "0" } else { whole };
    let minus = if minus && (whole != "0" || !part.is_empty()) {
        "-"
    } else {
        ""
    };
    Some(if part.is_empty() {
        format!("{minus}{whole}")
    } else {
        format!("{minus}{whole}.{part}")
    })
}

/// Liest ein Datum als `JJJJ-MM-TT` oder `TT.MM.JJJJ`.
pub fn date(raw: &str) -> Option<String> {
    let t = raw.trim();
    let mut parts = t.split('.');
    let iso = match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(d), Some(m), Some(y), None)
            if y.len() == 4 && [d, m].iter().all(|p| (1..=2).contains(&p.len())) =>
        {
            format!("{y}-{m:0>2}-{d:0>2}")
        }
        _ => t.to_owned(),
    };
    folders::parse_date(&iso).ok().flatten()
}

/// Gespeicherte Zahl mit Komma und Tausenderpunkten.
fn grouped(value: &str) -> String {
    let (minus, v) = match value.strip_prefix('-') {
        Some(v) => ("-", v),
        None => ("", value),
    };
    let (whole, part) = v.split_once('.').unwrap_or((v, ""));
    let mut out = String::from(minus);
    for (i, c) in whole.chars().enumerate() {
        if i > 0 && (whole.len() - i).is_multiple_of(3) {
            out.push('.');
        }
        out.push(c);
    }
    if !part.is_empty() {
        out.push(',');
        out.push_str(part);
    }
    out
}

/// Für Trigger und Abfragen: [`Kind::indexed`] nach dem Namen der Art.
pub fn index_text(kind: &str, value: &str) -> String {
    Kind::parse(kind).map_or_else(String::new, |k| k.indexed(value))
}

/// Ein Feld einer Dokumentart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    /// Nummer.
    pub id: i64,
    /// Name.
    pub name: String,
    /// Art.
    pub kind: Kind,
    /// Möglichkeiten einer Auswahl.
    pub options: Vec<String>,
}

impl Field {
    /// Name im Formular.
    pub fn input_name(&self) -> String {
        format!("{INPUT}{}", self.id)
    }
}

/// Eine Dokumentart mit ihren Feldern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeFields {
    /// Nummer der Dokumentart.
    pub doc_type: i64,
    /// Name der Dokumentart.
    pub name: String,
    /// Felder in ihrer Reihenfolge.
    pub fields: Vec<Field>,
}

fn unknown_kind(column: usize) -> rusqlite::Error {
    rusqlite::Error::InvalidColumnType(column, "kind".into(), rusqlite::types::Type::Text)
}

fn read_field(r: &rusqlite::Row<'_>) -> rusqlite::Result<Field> {
    Ok(Field {
        id: r.get(0)?,
        name: r.get(1)?,
        kind: Kind::parse(&r.get::<_, String>(2)?).ok_or_else(|| unknown_kind(2))?,
        options: r.get::<_, String>(3)?.lines().map(str::to_owned).collect(),
    })
}

/// Alle Dokumentarten mit Feldern, alphabetisch.
pub fn by_type(c: &Connection) -> Result<Vec<TypeFields>, DbError> {
    let mut stmt = c.prepare(
        "SELECT f.id, f.name, f.kind, f.options, d.id, d.name \
         FROM type_fields f JOIN doc_types d ON d.id = f.doc_type_id \
         ORDER BY d.name COLLATE NOCASE, d.id, f.position, f.id",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((read_field(r)?, r.get::<_, i64>(4)?, r.get::<_, String>(5)?))
    })?;
    let mut out: Vec<TypeFields> = Vec::new();
    for row in rows {
        let (field, doc_type, name) = row?;
        match out.last_mut() {
            Some(t) if t.doc_type == doc_type => t.fields.push(field),
            _ => out.push(TypeFields {
                doc_type,
                name,
                fields: vec![field],
            }),
        }
    }
    Ok(out)
}

fn field(c: &Connection, id: i64) -> Result<Option<Field>, DbError> {
    Ok(c.query_row(
        "SELECT id, name, kind, options FROM type_fields WHERE id = ?1",
        [id],
        read_field,
    )
    .optional()?)
}

// ------------------------------------------------------------ Werte

/// Wert eines Eintrags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Value {
    /// Nummer des Felds.
    pub field: i64,
    /// Name des Felds.
    pub name: String,
    /// Art.
    pub kind: Kind,
    /// Gespeicherter Wert.
    pub value: String,
}

/// Alle Werte eines Eintrags, nach Dokumentart und Reihenfolge der Felder.
pub fn of_entry(c: &Connection, entry: i64) -> Result<Vec<Value>, DbError> {
    let mut stmt = c.prepare(
        "SELECT f.id, f.name, f.kind, v.value FROM entry_fields v \
         JOIN type_fields f ON f.id = v.field_id JOIN doc_types d ON d.id = f.doc_type_id \
         JOIN entries e ON e.id = v.entry_id WHERE v.entry_id = ?1 \
         ORDER BY d.id IS NOT e.doc_type_id, d.name COLLATE NOCASE, d.id, f.position, f.id",
    )?;
    let rows = stmt.query_map([entry], |r| {
        Ok(Value {
            field: r.get(0)?,
            name: r.get(1)?,
            kind: Kind::parse(&r.get::<_, String>(2)?).ok_or_else(|| unknown_kind(2))?,
            value: r.get(3)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Geprüfte Werte je Feld; `None` löscht den Wert.
pub type Checked = Vec<(i64, Option<String>)>;

/// Nummer des Felds aus dem Namen im Formular.
pub fn input_id(name: &str) -> Option<i64> {
    crate::ablage::parse_id(name.strip_prefix(INPUT)?)
}

/// Prüft Eingaben zu Feldern; leere ergeben `None` und löschen den Wert. Mit
/// `entry` darf eine Auswahl auch so bleiben, wie sie dort steht, selbst wenn es
/// die Möglichkeit nicht mehr gibt.
pub fn check(
    c: &Connection,
    entry: Option<i64>,
    raw: &[(i64, String)],
) -> Result<Result<Checked, Refusal>, DbError> {
    if raw.len() > MAX_INPUTS {
        return Ok(Err(Refusal::BadValue));
    }
    let mut out = Vec::with_capacity(raw.len());
    for (id, value) in raw {
        let empty = value.trim().is_empty();
        let Some(f) = field(c, *id)? else {
            if empty {
                continue;
            }
            return Ok(Err(Refusal::UnknownField));
        };
        if empty {
            out.push((*id, None));
            continue;
        }
        let v = match f.kind.normalize(value) {
            Ok(v) => v,
            Err(r) => return Ok(Err(r)),
        };
        if f.kind == Kind::Choice && !f.options.contains(&v) {
            let kept: Option<String> = c
                .query_row(
                    "SELECT value FROM entry_fields WHERE entry_id = ?1 AND field_id = ?2",
                    params![entry, id],
                    |r| r.get(0),
                )
                .optional()?;
            if kept.as_ref() != Some(&v) {
                return Ok(Err(Refusal::UnknownChoice));
            }
        }
        out.push((*id, Some(v)));
    }
    Ok(Ok(out))
}

/// Schreibt geprüfte Werte ([`check`]); nicht genannte Felder bleiben, wie sie
/// sind. Ein inzwischen gelöschtes Feld wird übergangen.
pub fn store(c: &Connection, entry: i64, values: &[(i64, Option<String>)]) -> Result<(), DbError> {
    for (field, value) in values {
        match value {
            Some(v) => c.execute(
                "INSERT INTO entry_fields (entry_id, field_id, value) \
                 SELECT ?1, id, ?3 FROM type_fields WHERE id = ?2 \
                 ON CONFLICT (entry_id, field_id) DO UPDATE SET value = excluded.value \
                 WHERE value <> excluded.value",
                params![entry, field, v],
            )?,
            None => c.execute(
                "DELETE FROM entry_fields WHERE entry_id = ?1 AND field_id = ?2",
                params![entry, field],
            )?,
        };
    }
    Ok(())
}

// ------------------------------------------------------------ Eingabemaske

/// Ein Feld im Formular.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Input {
    /// Das Feld; bei einer Auswahl mit dem jetzigen Wert in der Liste.
    pub field: Field,
    /// Vorbelegung.
    pub value: String,
    /// Der Wert ist abgewiesen worden.
    pub bad: bool,
}

/// Felder einer Dokumentart im Formular.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mask {
    /// Nummer der Dokumentart.
    pub doc_type: i64,
    /// Name der Dokumentart.
    pub name: String,
    /// Felder.
    pub inputs: Vec<Input>,
    /// Gehört zur gewählten Dokumentart.
    pub current: bool,
    /// Hat Werte und bleibt deshalb auch bei einer anderen Dokumentart sichtbar.
    pub filled: bool,
}

/// Baut die Eingabemasken aller Dokumentarten.
pub fn masks(types: Vec<TypeFields>, chosen: Option<i64>, values: &[Value]) -> Vec<Mask> {
    types
        .into_iter()
        .map(|t| {
            let inputs: Vec<Input> = t
                .fields
                .into_iter()
                .map(|mut field| {
                    let value = values.iter().find(|v| v.field == field.id);
                    let value = value.map_or_else(String::new, |v| field.kind.input(&v.value));
                    if field.kind == Kind::Choice
                        && !value.is_empty()
                        && !field.options.contains(&value)
                    {
                        field.options.push(value.clone());
                    }
                    Input {
                        field,
                        value,
                        bad: false,
                    }
                })
                .collect();
            Mask {
                current: chosen == Some(t.doc_type),
                filled: inputs.iter().any(|i| !i.value.is_empty()),
                doc_type: t.doc_type,
                name: t.name,
                inputs,
            }
        })
        .collect()
}

/// Setzt abgewiesene Eingaben wieder ein, damit nichts neu getippt werden muss.
pub fn refill(masks: &mut [Mask], raw: &[(i64, String)]) {
    for m in masks {
        for i in &mut m.inputs {
            if let Some((_, value)) = raw.iter().find(|(id, _)| *id == i.field.id) {
                i.bad = !value.trim().is_empty() && i.field.kind.normalize(value).is_err();
                i.value = value.clone();
                m.filled |= !value.trim().is_empty();
            }
        }
    }
}

// ------------------------------------------------------------ Verwaltung

/// Liest die Möglichkeiten einer Auswahl, je Zeile eine. Leere Zeilen und
/// Wiederholungen entfallen.
fn parse_options(kind: Kind, raw: &str) -> Result<String, Refusal> {
    if kind != Kind::Choice {
        return Ok(String::new());
    }
    let mut out: Vec<String> = Vec::new();
    for l in raw.lines().filter(|l| !l.trim().is_empty()) {
        let l = text::line(l, 1, folders::MAX_NAME).ok_or(Refusal::BadOptions)?;
        if !out.contains(&l) {
            out.push(l);
        }
        if out.len() > MAX_OPTIONS {
            return Err(Refusal::BadOptions);
        }
    }
    if out.is_empty() {
        return Err(Refusal::BadOptions);
    }
    Ok(out.join("\n"))
}

fn taken(c: &Connection, doc_type: i64, name: &str, except: i64) -> Result<bool, DbError> {
    Ok(c.query_row(
        "SELECT EXISTS (SELECT 1 FROM type_fields \
         WHERE doc_type_id = ?1 AND name = ?2 AND id <> ?3)",
        params![doc_type, name, except],
        |r| r.get(0),
    )?)
}

/// Dokumentart, zu der ein Feld gehört.
pub fn type_of(c: &Connection, id: i64) -> Result<Option<i64>, DbError> {
    Ok(c.query_row(
        "SELECT doc_type_id FROM type_fields WHERE id = ?1",
        [id],
        |r| r.get(0),
    )
    .optional()?)
}

/// Ein Feld und die Zahl der Einträge, die es ausfüllen.
pub type Counted = (Field, i64);

/// Felder einer Dokumentart, je mit der Zahl der Einträge, die es ausfüllen.
/// `None`, wenn es die Dokumentart nicht gibt; sonst mit ihrem Namen.
pub fn for_admin(c: &Connection, doc_type: i64) -> Result<Option<(String, Vec<Counted>)>, DbError> {
    let name = c
        .query_row(
            "SELECT name FROM doc_types WHERE id = ?1",
            [doc_type],
            |r| r.get(0),
        )
        .optional()?;
    let Some(name) = name else {
        return Ok(None);
    };
    let mut stmt = c.prepare(
        "SELECT id, name, kind, options, \
         (SELECT count(*) FROM entry_fields v WHERE v.field_id = f.id) \
         FROM type_fields f WHERE doc_type_id = ?1 ORDER BY position, id",
    )?;
    let rows = stmt.query_map([doc_type], |r| Ok((read_field(r)?, r.get(4)?)))?;
    Ok(Some((name, rows.collect::<Result<_, _>>()?)))
}

/// Legt ein Feld am Ende der Maske an. Rechte prüft der Aufrufer (nur Admin).
pub fn add(
    c: &mut Connection,
    doc_type: i64,
    name: &str,
    kind: Kind,
    options: &str,
) -> Result<Result<i64, Refusal>, DbError> {
    let Some(name) = folders::normalize_name(name) else {
        return Ok(Err(Refusal::BadName));
    };
    let options = match parse_options(kind, options) {
        Ok(o) => o,
        Err(r) => return Ok(Err(r)),
    };
    let tx = c.transaction()?;
    if let Err(r) = folders::check_doc_type(&tx, Some(doc_type))? {
        return Ok(Err(r));
    }
    let (count, last): (i64, i64) = tx.query_row(
        "SELECT count(*), coalesce(max(position), 0) FROM type_fields WHERE doc_type_id = ?1",
        [doc_type],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if usize::try_from(count).unwrap_or(usize::MAX) >= MAX_FIELDS {
        return Ok(Err(Refusal::TooManyFields));
    }
    if taken(&tx, doc_type, &name, 0)? {
        return Ok(Err(Refusal::Taken));
    }
    tx.execute(
        "INSERT INTO type_fields (id, doc_type_id, name, kind, options, position, created_at) \
         VALUES ((SELECT id + 1 FROM last_ids WHERE name = 'type_fields'), \
         ?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            doc_type,
            name,
            kind.as_str(),
            options,
            last + 1,
            token::now()
        ],
    )?;
    let id = tx.last_insert_rowid();
    tx.commit()?;
    Ok(Ok(id))
}

/// Ändert Name und Möglichkeiten. Werte, die es in der Auswahl nicht mehr gibt,
/// bleiben an ihren Einträgen. `false`, wenn es das Feld nicht gibt.
pub fn update(
    c: &mut Connection,
    id: i64,
    name: &str,
    options: &str,
) -> Result<Result<bool, Refusal>, DbError> {
    let Some(name) = folders::normalize_name(name) else {
        return Ok(Err(Refusal::BadName));
    };
    let tx = c.transaction()?;
    let (Some(f), Some(doc_type)) = (field(&tx, id)?, type_of(&tx, id)?) else {
        return Ok(Ok(false));
    };
    let options = match parse_options(f.kind, options) {
        Ok(o) => o,
        Err(r) => return Ok(Err(r)),
    };
    if taken(&tx, doc_type, &name, id)? {
        return Ok(Err(Refusal::Taken));
    }
    tx.execute(
        "UPDATE type_fields SET name = ?2, options = ?3 WHERE id = ?1",
        params![id, name, options],
    )?;
    tx.commit()?;
    Ok(Ok(true))
}

/// Tauscht ein Feld mit seinem Nachbarn. Am Rand passiert nichts. `false`, wenn
/// es das Feld nicht gibt.
pub fn shift(c: &mut Connection, id: i64, up: bool) -> Result<bool, DbError> {
    let tx = c.transaction()?;
    let Some(doc_type) = type_of(&tx, id)? else {
        return Ok(false);
    };
    let mut ids: Vec<i64> = tx
        .prepare("SELECT id FROM type_fields WHERE doc_type_id = ?1 ORDER BY position, id")?
        .query_map([doc_type], |r| r.get(0))?
        .collect::<Result<_, _>>()?;
    let at = ids.iter().position(|i| *i == id).unwrap_or_default();
    let to = if up { at.checked_sub(1) } else { Some(at + 1) };
    if let Some(to) = to.filter(|t| *t < ids.len()) {
        ids.swap(at, to);
        for (i, id) in ids.iter().enumerate() {
            tx.execute(
                "UPDATE type_fields SET position = ?2 WHERE id = ?1",
                params![id, i64::try_from(i + 1).unwrap_or(i64::MAX)],
            )?;
        }
        tx.commit()?;
    }
    Ok(true)
}

/// Löscht ein Feld samt allen Werten. Sind Einträge ausgefüllt, nur mit
/// `confirmed`. `false`, wenn es das Feld nicht gibt.
pub fn delete(
    c: &mut Connection,
    id: i64,
    confirmed: bool,
) -> Result<Result<bool, Refusal>, DbError> {
    let tx = c.transaction()?;
    let used: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM entry_fields WHERE field_id = ?1)",
        [id],
        |r| r.get(0),
    )?;
    if used && !confirmed {
        return Ok(Err(Refusal::FieldInUse));
    }
    let n = tx.execute("DELETE FROM type_fields WHERE id = ?1", [id])?;
    tx.commit()?;
    if used {
        crate::db::flush_deleted(c);
    }
    Ok(Ok(n == 1))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        db::Db,
        entries::{self, Details, NewFile},
        keys::MasterKey,
        search::{self, Bound, FieldFilter, Filter},
        spaces::{self, Role},
        users,
    };

    #[test]
    fn numbers_in_german_spelling() {
        for (raw, want) in [
            ("1.234,56", "1234.56"),
            ("1234,56", "1234.56"),
            ("12.50", "12.5"),
            ("1.234", "1234"),
            ("0.500", "0.5"),
            ("0012", "12"),
            ("-0,0", "0"),
            ("−3,1", "-3.1"),
            ("999999999999,99", "999999999999.99"),
        ] {
            assert_eq!(decimal(raw, 2).as_deref(), Some(want), "{raw}");
        }
        for bad in [
            "",
            "-",
            ",5",
            "5,",
            "1,2,3",
            "1,234.56",
            "1.23,4",
            "1234.567",
            ".5",
            "1e5",
            "+1",
            "1 000",
            "12.34.567",
            "0,001",
            "1000000000000",
            "١",
        ] {
            assert_eq!(decimal(bad, 2), None, "{bad}");
        }
    }

    #[test]
    fn values_have_one_spelling() {
        let n = |k: Kind, s: &str| k.normalize(s).ok();
        assert_eq!(n(Kind::Amount, "84").as_deref(), Some("84.00"));
        assert_eq!(n(Kind::Amount, "84,5 €").as_deref(), Some("84.50"));
        assert_eq!(n(Kind::Amount, "84,00 EUR").as_deref(), Some("84.00"));
        assert_eq!(n(Kind::Number, "0,125").as_deref(), Some("0.125"));
        assert_eq!(n(Kind::Date, "7.3.2025").as_deref(), Some("2025-03-07"));
        for bad in ["31.02.2025", "1.1.25", "morgen", "1.2.3.2025"] {
            assert_eq!(n(Kind::Date, bad), None, "{bad}");
        }
        assert_eq!(n(Kind::Text, "a\u{202E}b"), None);
        assert_eq!(n(Kind::Text, &"x".repeat(MAX_VALUE + 1)), None);
        assert_eq!(Kind::Amount.display("-1234567.80"), "-1.234.567,80 €");
        assert_eq!(Kind::Number.display("2025"), "2025");
        assert_eq!(Kind::Date.display("2025-03-07"), "07.03.2025");
        assert_eq!(
            Bound::parse("1.5.2025"),
            Some(Bound::Date("2025-05-01".into()))
        );
        for b in ["100", "1234,5", "0,125", "100 €", "2025-05-01"] {
            let b = Bound::parse(b).unwrap();
            assert_eq!(Bound::parse(&b.input()), Some(b));
        }
    }

    struct World {
        _dir: tempfile::TempDir,
        db: Db,
        anna: i64,
        bob: i64,
        team: i64,
        own: i64,
        bill: i64,
        letter: i64,
    }

    async fn world() -> World {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(dir.path(), &MasterKey::from_derived(&[6; 32])).unwrap();
        let (anna, bob, team, own, bill, letter) = db
            .call(|c| {
                let anna = users::create(c, "anna", "Anna", "$argon2id$dummy-hash-xx", false)?;
                let bob = users::create(c, "bob", "Bob", "$argon2id$dummy-hash-xx", false)?;
                let team = spaces::create_shared(c, anna, "Team")?.unwrap();
                spaces::change_member(c, team, spaces::Change::Add(bob, Role::Read))?.unwrap();
                let own =
                    c.query_row("SELECT id FROM spaces WHERE owner_id = ?1", [anna], |r| {
                        r.get(0)
                    })?;
                let id = |name: &str| {
                    c.query_row("SELECT id FROM doc_types WHERE name = ?1", [name], |r| {
                        r.get::<_, i64>(0)
                    })
                };
                Ok((anna, bob, team, own, id("Rechnung")?, id("Brief")?))
            })
            .await
            .unwrap();
        World {
            _dir: dir,
            db,
            anna,
            bob,
            team,
            own,
            bill,
            letter,
        }
    }

    impl World {
        /// Nummer eines vorgegebenen Felds der Rechnung.
        async fn field(&self, name: &'static str) -> i64 {
            let bill = self.bill;
            self.db
                .call(move |c| {
                    let (_, list) = for_admin(c, bill)?.unwrap();
                    Ok(list.iter().find(|f| f.0.name == name).unwrap().0.id)
                })
                .await
                .unwrap()
        }

        async fn bill(&self, space: i64, title: &str, raw: &[(i64, &str)]) -> i64 {
            let raw: Vec<_> = raw.iter().map(|(i, v)| (*i, (*v).to_owned())).collect();
            let fields = self
                .db
                .call(move |c| check(c, None, &raw))
                .await
                .unwrap()
                .unwrap();
            let f = NewFile {
                space_id: space,
                title: title.into(),
                file_name: None,
                media_type: None,
                place: Some(Details {
                    doc_type: Some(self.bill),
                    fields,
                    ..Details::default()
                }),
                parent: None,
            };
            entries::store_file(&self.db, self.anna, f, title.as_bytes(), 1000)
                .await
                .unwrap()
                .unwrap()
                .id
        }

        async fn find(&self, user: i64, words: &str, field: Option<FieldFilter>) -> Vec<i64> {
            let words = search::parse(words).unwrap();
            let filter = Filter {
                field,
                ..Filter::default()
            };
            self.db
                .call(move |c| {
                    let found = search::run(c, user, &words, &filter, 0)?;
                    let mut ids: Vec<_> = found.hits.iter().map(|h| h.id).collect();
                    ids.sort_unstable();
                    Ok(ids)
                })
                .await
                .unwrap()
        }

        async fn values(&self, id: i64) -> Vec<String> {
            let v = self.db.call(move |c| of_entry(c, id)).await.unwrap();
            v.into_iter().map(|v| v.value).collect()
        }
    }

    fn filter(field: i64, text: Option<&str>, from: Option<&str>, to: Option<&str>) -> FieldFilter {
        let bound = |s: Option<&str>| s.map(|s| Bound::parse(s).unwrap());
        FieldFilter {
            field,
            text: text.map(Into::into),
            from: bound(from),
            to: bound(to),
        }
    }

    #[tokio::test]
    async fn found_by_word_and_by_filter_only_where_readable() {
        let w = world().await;
        let (amount, firm) = (w.field("Betrag").await, w.field("Firma").await);
        let small = w
            .bill(w.team, "a", &[(amount, "9,50"), (firm, "Bäckerei Müller")])
            .await;
        let large = w.bill(w.team, "b", &[(amount, "1.234,56")]).await;
        let private = w
            .bill(w.own, "c", &[(amount, "100"), (firm, "Müller KG")])
            .await;
        let empty = w.bill(w.team, "d", &[(amount, " ")]).await;
        assert!(w.values(empty).await.is_empty());

        for q in ["1234,56", "1.234,56", "\"1.234,56 €\""] {
            assert_eq!(w.find(w.anna, q, None).await, [large], "{q}");
        }
        assert_eq!(w.find(w.anna, "mueller", None).await, [small, private]);
        assert_eq!(w.find(w.bob, "mueller", None).await, [small]);

        let cases = [
            (
                filter(amount, None, None, None),
                vec![small, large, private],
            ),
            // Als Zahl verglichen, nicht als Text.
            (filter(amount, None, Some("10"), None), vec![large, private]),
            (
                filter(amount, None, Some("9,5"), Some("100")),
                vec![small, private],
            ),
            (filter(firm, Some("müller kg"), None, None), vec![private]),
            (filter(firm, None, Some("1"), None), vec![]),
            (filter(amount, None, Some("1.1.2025"), None), vec![]),
            (filter(9999, None, None, None), vec![]),
        ];
        for (f, want) in cases {
            assert_eq!(w.find(w.anna, "", Some(f.clone())).await, want, "{f:?}");
            let shared: Vec<_> = want.into_iter().filter(|i| *i != private).collect();
            assert_eq!(
                w.find(w.bob, "", Some(f.clone())).await,
                shared,
                "Bob {f:?}"
            );
        }
    }

    #[tokio::test]
    async fn values_survive_another_type_until_emptied() {
        let w = world().await;
        let (amount, firm) = (w.field("Betrag").await, w.field("Firma").await);
        let id = w.bill(w.team, "a", &[(amount, "5"), (firm, "Alt")]).await;
        let (anna, letter, bill) = (w.anna, w.letter, w.bill);
        let classify = async |doc_type, fields: Vec<(i64, Option<String>)>| {
            let d = Details {
                doc_type: Some(doc_type),
                fields,
                ..Details::default()
            };
            w.db.call(move |c| entries::classify(c, anna, id, &d))
                .await
                .unwrap()
                .unwrap()
                .unwrap();
        };
        classify(letter, vec![]).await;
        assert_eq!(w.values(id).await, ["5.00", "Alt"]);
        let masks =
            w.db.call(move |c| Ok(masks(by_type(c)?, Some(letter), &of_entry(c, id)?)))
                .await
                .unwrap();
        let shown: Vec<_> = masks.iter().filter(|m| m.current || m.filled).collect();
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].inputs[0].value, "5,00");
        // Solange ein Wert daran hängt, bleibt die Dokumentart.
        w.db.call(move |c| {
            c.execute("DELETE FROM folders WHERE fixed_ref = ?1", [bill])?;
            assert_eq!(folders::delete_doc_type(c, bill)?, Err(Refusal::InUse));
            Ok(())
        })
        .await
        .unwrap();
        classify(letter, vec![(firm, None), (amount, Some("6.00".into()))]).await;
        assert_eq!(w.values(id).await, ["6.00"]);
        assert!(w.find(anna, "alt", None).await.is_empty(), "nicht im Index");
        assert_eq!(w.find(anna, "\"6,00\"", None).await, [id]);
        w.db.call(move |c| {
            assert_eq!(delete(c, amount, false)?, Err(Refusal::FieldInUse));
            assert_eq!(delete(c, amount, true)?, Ok(true));
            assert_eq!(delete(c, amount, true)?, Ok(false));
            // Ein gelöschtes Feld: leer egal, ausgefüllt abgelehnt.
            assert_eq!(check(c, None, &[(amount, String::new())])?, Ok(vec![]));
            let old = check(c, None, &[(amount, "1".into())])?;
            assert_eq!(old, Err(Refusal::UnknownField));
            store(c, id, &[(amount, Some("1.00".into()))])
        })
        .await
        .unwrap();
        assert!(w.values(id).await.is_empty());
        assert!(w.find(anna, "\"6,00\"", None).await.is_empty());
        let gone = w.db.call(move |c| entries::delete(c, anna, id)).await;
        assert_eq!(gone.unwrap(), Ok(()));
    }

    #[tokio::test]
    async fn admin_shapes_the_mask() {
        let w = world().await;
        let id = w.bill(w.team, "a", &[]).await;
        let letter = w.letter;
        w.db.call(move |c| {
            let names = |c: &Connection| -> Vec<String> {
                let (_, list) = for_admin(c, letter).unwrap().unwrap();
                list.into_iter().map(|f| f.0.name).collect()
            };
            let a = add(c, letter, "Aktenzeichen", Kind::Text, "egal")?.unwrap();
            let b = add(
                c,
                letter,
                "Status",
                Kind::Choice,
                "offen\r\n\n erledigt \noffen",
            )?
            .unwrap();
            let again = add(c, letter, "STATUS", Kind::Text, "")?;
            assert_eq!(again, Err(Refusal::Taken));
            let none = add(c, letter, "Leer", Kind::Choice, " \n")?;
            assert_eq!(none, Err(Refusal::BadOptions));
            assert_eq!(add(c, 999, "x", Kind::Text, "")?, Err(Refusal::UnknownType));
            assert_eq!(field(c, b)?.unwrap().options, ["offen", "erledigt"]);
            assert!(field(c, a)?.unwrap().options.is_empty());

            assert!(shift(c, b, true)?);
            assert_eq!(names(c), ["Status", "Aktenzeichen"]);
            assert!(shift(c, b, true)?, "am Rand passiert nichts");
            assert!(shift(c, b, false)?);
            assert_eq!(names(c), ["Aktenzeichen", "Status"]);

            let bad = check(c, Some(id), &[(b, "anders".into())])?;
            assert_eq!(bad, Err(Refusal::UnknownChoice));
            let good = check(c, Some(id), &[(b, "offen".into())])?.unwrap();
            store(c, id, &good)?;
            // Entfällt die Möglichkeit, bleibt sie nur dort, wo sie schon steht.
            assert_eq!(update(c, b, "Stand", "erledigt")?, Ok(true));
            assert!(check(c, Some(id), &[(b, "offen".into())])?.is_ok());
            let new = check(c, None, &[(b, "offen".into())])?;
            assert_eq!(new, Err(Refusal::UnknownChoice));
            assert_eq!(update(c, a, "stand", "")?, Err(Refusal::Taken));

            for i in 2..MAX_FIELDS {
                add(c, letter, &format!("F{i}"), Kind::Text, "")?.unwrap();
            }
            let more = add(c, letter, "Zu viel", Kind::Text, "")?;
            assert_eq!(more, Err(Refusal::TooManyFields));
            Ok(())
        })
        .await
        .unwrap();
    }
}
