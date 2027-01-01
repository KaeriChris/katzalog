//! Word 97 bis 2003 (.doc, MS-DOC).
//!
//! Der Text liegt in Stücken im Strom `WordDocument`, hintereinander Haupttext,
//! Fußnoten, Kopfzeilen, Kommentare, Endnoten und Textfelder. Kopfzeilen und
//! Kommentare bleiben weg. Eine Tabelle in
//! `0Table` oder `1Table` nennt die Stücke.

use std::ops::Range;

use encoding_rs::{UTF_16LE, WINDOWS_1252};

use crate::office::{Old, Sink, blips, size_at, stream, u16_at};

const MAGIC: u16 = 0xA5EC;
/// Älter ist Word 95, dort ist alles anders aufgebaut.
const WORD_97: u16 = 0xC1;
/// Seiten mit Zeichenformaten sind 512 Byte groß.
const PAGE: usize = 512;
/// Formatangabe „gelöscht“ der Änderungsverfolgung.
const DELETED: u16 = 0x0800;
/// So viel Text geht auf einmal weiter.
const CHUNK: usize = 1024 * 1024;

pub fn read(file: &mut Old<'_>, out: &mut impl Sink) -> Result<(), String> {
    let main = stream(file, "/WordDocument").ok_or("Text fehlt")?;
    let flags = u16_at(&main, 0x0A).ok_or("Kopf fehlt")?;
    if u16_at(&main, 0) != Some(MAGIC) || u16_at(&main, 2).is_none_or(|v| v < WORD_97) {
        return Err("kein Word ab 97".into());
    }
    if flags & 0x0100 != 0 {
        return Err("verschlüsselt".into());
    }
    let table = if flags & 0x0200 == 0 {
        "/0Table"
    } else {
        "/1Table"
    };
    let table = stream(file, table).ok_or("Tabelle fehlt")?;
    let pieces = pieces(&main, &table).ok_or("Stücke nicht lesbar")?;
    let deleted = deleted(&main, &table);
    out.place("");
    let mut text = Text::default();
    for piece in &pieces {
        let Some(bytes) = main.get(piece.at.clone()) else {
            out.missing();
            continue;
        };
        for (range, gone) in split(&piece.at, &deleted) {
            let part = (range.start - piece.at.start)..(range.end - piece.at.start);
            if let Some(bytes) = bytes.get(part).filter(|_| !gone) {
                let encoding = if piece.wide { UTF_16LE } else { WINDOWS_1252 };
                text.push(&encoding.decode_without_bom_handling(bytes).0);
            }
            if text.out.len() >= CHUNK {
                // Nur ganze Absätze, damit kein Wort zerreißt.
                let end = text.out.rfind('\n').map_or(text.out.len(), |at| at + 1);
                let rest = text.out.split_off(end);
                out.text(&std::mem::replace(&mut text.out, rest));
            }
            if out.late() {
                out.missing();
                return Ok(());
            }
        }
    }
    out.text(&text.out);
    // Eingebettete Dateien. Manche Programme legen den Ordner auch leer an.
    if file
        .read_storage("/ObjectPool")
        .is_ok_and(|mut list| list.next().is_some())
    {
        out.missing();
    }
    // Eingefügte Bilder liegen in `Data`, frei schwebende hinter dem Text.
    let data = stream(file, "/Data").unwrap_or_default();
    out.place("Bild");
    for data in [&data, &main] {
        blips(data, out);
    }
    Ok(())
}

/// Ein Stück Text im Strom.
struct Piece {
    at: Range<usize>,
    /// Zwei Byte je Zeichen?
    wide: bool,
}

/// `Clx`: erst Formate (Kennung 1), dann die Stücke (Kennung 2).
fn pieces(main: &[u8], table: &[u8]) -> Option<Vec<Piece>> {
    let start = size_at(main, 0x01A2)?;
    let len = size_at(main, 0x01A6)?;
    let mut clx = table.get(start..start.checked_add(len)?)?;
    while let [1, rest @ ..] = clx {
        clx = rest.get(2 + usize::from(u16_at(rest, 0)?)..)?;
    }
    let [2, rest @ ..] = clx else { return None };
    let list = rest.get(4..size_at(rest, 0)?.checked_add(4)?)?;
    let count = list.len().checked_sub(4)? / 12;
    let wanted = wanted(main)?;
    let mut out = Vec::new();
    for i in 0..count {
        let (from, to) = (size_at(list, i * 4)?, size_at(list, i * 4 + 4)?);
        to.checked_sub(from)?;
        let place = size_at(list, (count + 1) * 4 + i * 8 + 2)?;
        let wide = place & 0x4000_0000 == 0;
        let place = place & 0x3FFF_FFFF;
        let (start, size) = if wide { (place, 2) } else { (place / 2, 1) };
        for part in &wanted {
            let (first, last) = (part.start.max(from), part.end.min(to));
            if first < last {
                let at = |char: usize| start.checked_add((char - from).checked_mul(size)?);
                out.push(Piece {
                    at: at(first)?..at(last)?,
                    wide,
                });
            }
        }
    }
    Some(out)
}

/// Zeichen, die zählen. Der Kopf nennt die Länge jedes Teils, in der Reihenfolge des
/// Textes: Haupttext, Fußnoten, Kopfzeilen, Unbenutztes, Kommentare, Endnoten,
/// Textfelder, Textfelder der Kopfzeilen.
fn wanted(main: &[u8]) -> Option<Vec<Range<usize>>> {
    const PARTS: [bool; 8] = [true, true, false, false, false, true, true, false];
    let (mut out, mut at) = (Vec::new(), 0usize);
    for (i, wanted) in PARTS.into_iter().enumerate() {
        let end = at.checked_add(size_at(main, 0x4C + i * 4)?)?;
        if wanted {
            out.push(at..end);
        }
        at = end;
    }
    Some(out)
}

/// Stellen im Strom, deren Text als gelöscht markiert ist, aufsteigend.
fn deleted(main: &[u8], table: &[u8]) -> Vec<Range<usize>> {
    let pages = || {
        let (start, len) = (size_at(main, 0x00FA)?, size_at(main, 0x00FE)?);
        let list = table.get(start..start.checked_add(len)?)?;
        let count = list.len().checked_sub(4)? / 8;
        let pages = list.get((count + 1) * 4..)?.as_chunks::<4>().0;
        Some(pages.iter().map(|n| u32::from_le_bytes(*n) & 0x003F_FFFF))
    };
    let mut out = Vec::new();
    for page in pages().into_iter().flatten() {
        let at = usize::try_from(page).unwrap_or(usize::MAX);
        let at = at.saturating_mul(PAGE);
        let Some(page) = main.get(at..at.saturating_add(PAGE)) else {
            continue;
        };
        runs(page, &mut out);
    }
    out.sort_by_key(|r: &Range<usize>| r.start);
    out
}

/// Eine Seite: Grenzen der Abschnitte, dann je Abschnitt ein Byte, wo sein Format
/// steht; das letzte Byte ist ihre Zahl.
fn runs(page: &[u8], out: &mut Vec<Range<usize>>) {
    let count = page.last().copied().map_or(0, usize::from);
    for i in 0..count {
        let (from, to) = (size_at(page, i * 4), size_at(page, i * 4 + 4));
        let (Some(from), Some(to)) = (from, to) else {
            return;
        };
        let place = page.get((count + 1) * 4 + i).copied().unwrap_or(0);
        let place = usize::from(place) * 2;
        let Some([len, rest @ ..]) = page.get(place..).filter(|_| place > 0) else {
            continue;
        };
        let format = rest.get(..usize::from(*len)).unwrap_or(rest);
        if from < to && is_deleted(format) {
            out.push(from..to);
        }
    }
}

/// Formatangaben: je zwei Byte Kennung, dann ein Wert, dessen Länge in ihr steht.
fn is_deleted(mut format: &[u8]) -> bool {
    while let Some(id) = u16_at(format, 0) {
        let value = format.get(2..).unwrap_or_default();
        if id == DELETED {
            return value.first() == Some(&1);
        }
        let len = match id >> 13 {
            0 | 1 => 1,
            2 | 4 | 5 => 2,
            3 => 4,
            6 => 1 + value.first().copied().map_or(0, usize::from),
            _ => 3,
        };
        format = value.get(len..).unwrap_or_default();
    }
    false
}

/// Zerlegt ein Stück an den gelöschten Stellen.
fn split(piece: &Range<usize>, deleted: &[Range<usize>]) -> Vec<(Range<usize>, bool)> {
    let first = deleted.partition_point(|d| d.end <= piece.start);
    let (mut out, mut at) = (Vec::new(), piece.start);
    for d in deleted.get(first..).unwrap_or_default() {
        if d.start >= piece.end {
            break;
        }
        let (from, to) = (d.start.max(at), d.end.min(piece.end));
        if from >= to {
            continue;
        }
        out.push((at..from, false));
        out.push((from..to, true));
        at = to;
    }
    out.push((at..piece.end, false));
    out
}

/// Übersetzt Steuerzeichen. Von Feldern zählt das Ergebnis, nicht der Befehl.
#[derive(Default)]
struct Text {
    out: String,
    /// Je offenem Feld: noch im Befehl?
    fields: Vec<bool>,
}

impl Text {
    fn push(&mut self, text: &str) {
        for c in text.chars() {
            match c {
                '\x13' => self.fields.push(true),
                '\x14' => {
                    if let Some(f) = self.fields.last_mut() {
                        *f = false;
                    }
                }
                '\x15' => drop(self.fields.pop()),
                _ if self.fields.contains(&true) => {}
                '\r' | '\x0B' | '\x0C' | '\x0E' => self.out.push('\n'),
                '\x07' | '\t' => self.out.push('\t'),
                '\x1E' => self.out.push('-'),
                // Platzhalter für Bilder, Fußnoten und Kommentare; weiche Trennung.
                c if c < ' ' => {}
                c => self.out.push(c),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_show_their_result() {
        let mut t = Text::default();
        t.push("Siehe \x13 HYPERLINK \"x\" \x13 IF \x14a\x15\x14hier\x15.\rZelle\x07E\x1EMail\x01");
        assert_eq!(t.out, "Siehe hier.\nZelle\tE-Mail");
    }

    #[test]
    fn deleted_places_are_cut_out() {
        assert_eq!(
            split(&(10..30), &[2..5, 8..12, 20..25, 40..50]),
            [
                (10..10, false),
                (10..12, true),
                (12..20, false),
                (20..25, true),
                (25..30, false)
            ]
        );
        assert!(is_deleted(&[0x35, 0x08, 1, 0x00, 0x08, 1]));
        assert!(!is_deleted(&[0x00, 0x08, 0]));
        assert!(!is_deleted(&[0x0F, 0xC6, 9, 1]));
    }
}
