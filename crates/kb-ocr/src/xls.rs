//! Excel 97 bis 2003 (.xls, MS-XLS, BIFF8): eine Kette von Datensätzen aus Art,
//! Länge und höchstens 8 KB Inhalt. Längeres geht in `CONTINUE` weiter.

use encoding_rs::{UTF_16LE, WINDOWS_1252};

use crate::{
    cells::{Format, Rows},
    office::{Old, Sink, blips, size_at, stream, u16_at, u32_at},
    ooxml::{give, margin, truth},
};

const FORMULA: u16 = 0x0006;
const EOF: u16 = 0x000A;
const HEADER: u16 = 0x0014;
const FOOTER: u16 = 0x0015;
const DATE_MODE: u16 = 0x0022;
const FILE_PASS: u16 = 0x002F;
const CONTINUE: u16 = 0x003C;
const BOUND_SHEET: u16 = 0x0085;
const MUL_RK: u16 = 0x00BD;
const XF: u16 = 0x00E0;
const DRAWINGS: u16 = 0x00EB;
const SST: u16 = 0x00FC;
const LABEL_SST: u16 = 0x00FD;
const TEXT_BOX: u16 = 0x01B6;
const NUMBER: u16 = 0x0203;
const LABEL: u16 = 0x0204;
const BOOL_ERR: u16 = 0x0205;
const STRING: u16 = 0x0207;
const RK: u16 = 0x027E;
const FORMAT: u16 = 0x041E;
const BOF: u16 = 0x0809;
/// Fassung in `BOF`.
const BIFF8: u16 = 0x0600;

/// Ein Datensatz samt Fortsetzungen.
struct Record<'a> {
    kind: u16,
    parts: Vec<&'a [u8]>,
}

impl<'a> Record<'a> {
    fn data(&self) -> &'a [u8] {
        self.parts.first().copied().unwrap_or_default()
    }
}

/// Die Datensätze ab einer Stelle.
struct Records<'a>(&'a [u8]);

impl<'a> Records<'a> {
    fn take(&mut self) -> Option<(u16, &'a [u8])> {
        let (kind, len) = (u16_at(self.0, 0)?, u16_at(self.0, 2)?);
        let data = self.0.get(4..4 + usize::from(len))?;
        self.0 = self.0.get(4 + data.len()..).unwrap_or_default();
        Some((kind, data))
    }
}

impl<'a> Iterator for Records<'a> {
    type Item = Record<'a>;

    fn next(&mut self) -> Option<Record<'a>> {
        let (kind, data) = self.take()?;
        let mut parts = vec![data];
        while u16_at(self.0, 0) == Some(CONTINUE) {
            parts.push(self.take()?.1);
        }
        Some(Record { kind, parts })
    }
}

/// Liest über die Grenzen von Fortsetzungen hinweg.
struct Bytes<'a, 'r> {
    now: &'a [u8],
    rest: std::slice::Iter<'r, &'a [u8]>,
}

impl<'a, 'r> Bytes<'a, 'r> {
    fn new(parts: &'r [&'a [u8]], skip: usize) -> Self {
        let mut rest = parts.iter();
        let now = rest.next().and_then(|p| p.get(skip..)).unwrap_or_default();
        Self { now, rest }
    }

    fn byte(&mut self) -> Option<u8> {
        while self.now.is_empty() {
            self.now = self.rest.next()?;
        }
        let (first, rest) = self.now.split_first()?;
        self.now = rest;
        Some(*first)
    }

    fn number<const N: usize>(&mut self) -> Option<usize> {
        let mut out = 0;
        for i in 0..N {
            out |= usize::from(self.byte()?) << (8 * i);
        }
        Some(out)
    }

    fn skip(&mut self, mut n: usize) -> Option<()> {
        while n > self.now.len() {
            n -= self.now.len();
            self.now = self.rest.next()?;
        }
        self.now = self.now.get(n..)?;
        Some(())
    }

    /// `chars` Zeichen; `wide`: zwei Byte je Zeichen. Jede Fortsetzung sagt neu, wie
    /// breit ihre Zeichen sind.
    fn chars(&mut self, mut chars: usize, mut wide: bool) -> Option<String> {
        let mut out = String::new();
        loop {
            let size = if wide { 2 } else { 1 };
            let n = chars.min(self.now.len() / size);
            let (text, rest) = self.now.split_at_checked(n * size)?;
            out.push_str(&decode(text, wide));
            (self.now, chars) = (rest, chars - n);
            if chars == 0 {
                return Some(out);
            }
            let (flags, rest) = self.rest.next()?.split_first()?;
            (self.now, wide) = (rest, flags & 1 != 0);
        }
    }

    /// Text mit Länge davor (`N` Byte), dazu Schriftwechsel und Lautschrift.
    fn string<const N: usize>(&mut self) -> Option<String> {
        let chars = self.number::<N>()?;
        let flags = self.byte()?;
        let runs = if flags & 8 == 0 {
            0
        } else {
            self.number::<2>()?
        };
        let extra = if flags & 4 == 0 {
            0
        } else {
            self.number::<4>()?
        };
        let text = self.chars(chars, flags & 1 != 0)?;
        self.skip(runs * 4)?;
        self.skip(extra)?;
        Some(text)
    }
}

fn decode(text: &[u8], wide: bool) -> String {
    let encoding = if wide { UTF_16LE } else { WINDOWS_1252 };
    encoding.decode_without_bom_handling(text).0.into_owned()
}

/// Zahl in vier Byte: gekürzter Bruch oder ganze Zahl, auf Wunsch durch 100.
fn rk(v: u32) -> f64 {
    let number = if v & 2 == 0 {
        f64::from_bits(u64::from(v & !3) << 32)
    } else {
        f64::from(v.cast_signed() >> 2)
    };
    if v & 1 == 0 { number } else { number / 100.0 }
}

pub fn read(file: &mut Old<'_>, out: &mut impl Sink) -> Result<(), String> {
    let data = stream(file, "/Workbook").ok_or("Tabelle fehlt")?;
    let book = Book::read(&data, out)?;
    for (name, at) in &book.sheets {
        let spot = format!("Tabelle „{name}“");
        out.place(&spot);
        out.text(name);
        match data.get(*at..) {
            Some(rest) => book.read_sheet(&spot, Records(rest), out),
            None => out.missing(),
        }
    }
    // Eingebettete Dateien.
    let has = |prefix: &str| {
        let list = file.read_root_storage();
        list.into_iter().any(|e| e.name().starts_with(prefix))
    };
    if has("MBD") || has("LNK") {
        out.missing();
    }
    out.place("Bild");
    let drawings = Records(&data)
        .filter(|r| r.kind == DRAWINGS)
        .flat_map(|r| r.parts);
    blips(&drawings.collect::<Vec<_>>().concat(), out);
    Ok(())
}

#[derive(Default)]
struct Book {
    mac: bool,
    shared: Vec<String>,
    /// Zahlenformat je Zellstil.
    formats: Vec<Format>,
    /// Name und Stelle im Strom.
    sheets: Vec<(String, usize)>,
}

impl Book {
    fn read(data: &[u8], out: &mut impl Sink) -> Result<Self, String> {
        let mut records = Records(data);
        let first = records.next().ok_or("leer")?;
        if first.kind != BOF || u16_at(first.data(), 0) != Some(BIFF8) {
            return Err("kein Excel ab 97".into());
        }
        let (mut book, mut own, mut styles) = (Self::default(), Vec::new(), Vec::new());
        for r in records {
            let data = r.data();
            match r.kind {
                EOF => break,
                FILE_PASS => return Err("verschlüsselt".into()),
                DATE_MODE => book.mac = u16_at(data, 0) == Some(1),
                FORMAT => {
                    if let (Some(id), Some(code)) =
                        (u16_at(data, 0), Bytes::new(&r.parts, 2).string::<2>())
                    {
                        own.push((id, Format::parse(&code)));
                    }
                }
                XF => styles.push(u16_at(data, 2).unwrap_or(0)),
                BOUND_SHEET => {
                    if let (Some(at), Some(name)) =
                        (size_at(data, 0), Bytes::new(&r.parts, 6).string::<1>())
                    {
                        book.sheets.push((name, at));
                    }
                }
                SST => {
                    let count = size_at(data, 4).unwrap_or(0);
                    let mut bytes = Bytes::new(&r.parts, 8);
                    for _ in 0..count {
                        let Some(text) = bytes.string::<2>().filter(|_| !out.late()) else {
                            out.missing();
                            break;
                        };
                        book.shared.push(text);
                    }
                }
                _ => {}
            }
        }
        let format = |id: &u16| {
            let found = own.iter().find(|(i, _)| i == id);
            found.map_or_else(|| Format::builtin(u32::from(*id)), |(_, f)| *f)
        };
        book.formats = styles.iter().map(format).collect();
        Ok(book)
    }

    fn read_sheet(&self, spot: &str, records: Records<'_>, out: &mut impl Sink) {
        let (mut rows, mut row, mut boxes) = (Rows::default(), None, String::new());
        // Diagramme auf dem Blatt sind eigene Abschnitte darin.
        let (mut depth, mut ended) = (0u32, false);
        for (n, r) in records.enumerate() {
            if n % 1000 == 999 && out.late() {
                break;
            }
            let data = r.data();
            if matches!(
                r.kind,
                FORMULA | MUL_RK | LABEL_SST | NUMBER | LABEL | BOOL_ERR | RK
            ) {
                let here = u16_at(data, 0);
                if row.is_some()
                    && row != here
                    && let Some(full) = rows.end_row()
                {
                    give(&full, out);
                }
                row = here;
            }
            match r.kind {
                BOF => depth += 1,
                EOF => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        ended = true;
                        break;
                    }
                }
                HEADER | FOOTER if !data.is_empty() => {
                    let text = Bytes::new(&r.parts, 0).string::<2>().unwrap_or_default();
                    rows.text(&margin(&text));
                    if let Some(full) = rows.end_row() {
                        give(&full, out);
                    }
                }
                TEXT_BOX => {
                    // Der Text steht in den Fortsetzungen, danach die Schriftwechsel.
                    let chars = u16_at(data, 10).map_or(0, usize::from);
                    if chars > 0 {
                        let rest = r.parts.get(1..).unwrap_or_default().iter();
                        let text = Bytes { now: &[], rest }.chars(chars, false);
                        boxes.push_str(&text.unwrap_or_default());
                        boxes.push('\n');
                    }
                }
                _ => self.cell(&r, &mut rows),
            }
        }
        give(&rows, out);
        if !ended {
            out.missing();
        }
        if !boxes.is_empty() {
            // Kommentare und Textfelder sehen hier gleich aus.
            out.place(&format!("{spot}, Kommentar oder Textfeld"));
            out.text(&boxes);
        }
    }

    fn cell(&self, r: &Record<'_>, rows: &mut Rows) {
        let data = r.data();
        let mut number = |style: Option<u16>, v: Option<f64>| {
            let format = style.and_then(|s| self.formats.get(usize::from(s)));
            if let Some(v) = v {
                rows.number(v, format.copied().unwrap_or_default(), self.mac);
            }
        };
        let float = |at: usize| {
            let bytes = data.get(at..)?.first_chunk()?;
            Some(f64::from_le_bytes(*bytes))
        };
        match r.kind {
            NUMBER => number(u16_at(data, 4), float(6)),
            RK => number(u16_at(data, 4), u32_at(data, 6).map(rk)),
            MUL_RK => {
                // Am Ende steht noch die letzte Spalte.
                for cell in data.get(4..).unwrap_or_default().as_chunks::<6>().0 {
                    number(u16_at(cell, 0), u32_at(cell, 2).map(rk));
                }
            }
            FORMULA => match data.get(6..14) {
                // Text folgt in einem eigenen Datensatz, Fehler zählen nicht.
                Some([1, _, yes, .., 0xFF, 0xFF]) => rows.text(truth(*yes == 1)),
                Some([.., 0xFF, 0xFF]) | None => {}
                Some(_) => number(u16_at(data, 4), float(6)),
            },
            BOOL_ERR => {
                if let Some([yes, 0]) = data.get(6..8) {
                    rows.text(truth(*yes == 1));
                }
            }
            LABEL_SST => {
                let at = size_at(data, 6);
                rows.text(at.and_then(|i| self.shared.get(i)).map_or("", |s| s));
            }
            LABEL => rows.text(&Bytes::new(&r.parts, 6).string::<2>().unwrap_or_default()),
            STRING => rows.text(&Bytes::new(&r.parts, 0).string::<2>().unwrap_or_default()),
            _ => {}
        }
    }
}
