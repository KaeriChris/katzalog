//! Word und Excel: erkennt die Fassung und gibt Text und Bilder weiter.

use std::{io::Cursor, time::Instant};

use crate::{doc, ooxml, xls};

/// Anfang der alten Formate und verschlüsselter neuer Dateien (Compound File).
const CFB: &[u8] = b"\xD0\xCF\x11\xE0\xA1\xB1\x1A\xE1";
/// Anfang der neuen Formate (ZIP).
const ZIP: &[u8] = b"PK\x03\x04";
/// Größter Datenstrom einer alten Datei; sie selbst ist höchstens 100 MB groß.
const MAX_STREAM: u64 = 100 * 1024 * 1024;

pub type Old<'a> = cfb::CompoundFile<Cursor<&'a [u8]>>;

/// Nimmt auf, was die Leser finden.
pub trait Sink {
    /// Was jetzt kommt, steht hier, etwa `Tabelle „Kosten“`. Leer: im Text.
    fn place(&mut self, spot: &str);
    fn text(&mut self, text: &str);
    /// Der letzte Text in anderer Schreibweise.
    fn again(&mut self, text: &str);
    /// Eingefügtes Bild, in irgendeinem Format. `false`, wenn kein weiteres mehr zählt.
    fn picture(&mut self, data: &[u8]) -> bool;
    /// Etwas ließ sich nicht lesen.
    fn missing(&mut self);
    /// Bis wann gelesen wird.
    fn until(&self) -> Instant;
    /// Ist die Zeit um?
    fn late(&self) -> bool {
        Instant::now() >= self.until()
    }
}

/// Könnte das eine Word- oder Excel-Datei sein?
pub fn is_office(input: &[u8]) -> bool {
    input.starts_with(ZIP) || input.starts_with(CFB)
}

/// Liest eine Datei. Ob es Word oder Excel ist, sagt ihr Inhalt, nicht der Name.
pub fn read(input: &[u8], out: &mut impl Sink) -> Result<(), String> {
    if input.starts_with(ZIP) {
        return ooxml::read(input, out);
    }
    if !input.starts_with(CFB) {
        return Err("weder Word noch Excel".into());
    }
    let mut file = Old::open(Cursor::new(input)).map_err(|_| "Compound File kaputt")?;
    if file.is_stream("/WordDocument") {
        doc::read(&mut file, out)
    } else if file.is_stream("/Workbook") {
        xls::read(&mut file, out)
    } else {
        // Auch neue Dateien mit Passwort.
        Err("verschlüsselt oder zu alt".into())
    }
}

/// Inhalt eines Datenstroms.
pub fn stream(file: &mut Old<'_>, path: &str) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut out = Vec::new();
    let stream = file.open_stream(path).ok()?;
    stream.take(MAX_STREAM).read_to_end(&mut out).ok()?;
    Some(out)
}

/// Bilder in den Zeichnungsdaten alter Dateien (MS-ODRAW, `OfficeArtBlip`): Kopf mit
/// Art und Länge, eine oder zwei Kennungen zu 16 Byte, ein Byte, dann das Bild.
pub fn blips(data: &[u8], out: &mut impl Sink) {
    let mut at = 0;
    while let Some(head) = data.get(at..at + 8) {
        let [options, more, lo, hi, len @ ..] = head else {
            return;
        };
        let (kind, two) = (u16::from_le_bytes([*lo, *hi]), options & 0x10 != 0);
        let len = len.try_into().map(u32::from_le_bytes).unwrap_or_default();
        let end = (at + 8).saturating_add(usize::try_from(len).unwrap_or(usize::MAX));
        // EMF, WMF, PICT und DIB liest hier niemand.
        let exact = u16::from_le_bytes([options & 0xEF, *more]);
        let unreadable = matches!(
            (kind, exact),
            (0xF01A, 0x3D40) | (0xF01B, 0x2160) | (0xF01C, 0x5420) | (0xF01F, 0x7A80)
        );
        if unreadable && end <= data.len() {
            out.missing();
            at = end;
            continue;
        }
        // JPEG, PNG, TIFF, JPEG in CMYK.
        if matches!(kind, 0xF01D | 0xF01E | 0xF029 | 0xF02A) {
            let start = at + 8 + if two { 33 } else { 17 };
            let blip = data.get(start..end);
            if let Some(blip) = blip.filter(|b| image::guess_format(b).is_ok()) {
                if !out.picture(blip) {
                    return;
                }
                at = end;
                continue;
            }
        }
        at += 1;
    }
}

/// Zahl aus zwei oder vier Byte an einer Stelle.
pub fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    let bytes = data.get(at..)?.first_chunk()?;
    Some(u16::from_le_bytes(*bytes))
}

pub fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..)?.first_chunk()?;
    Some(u32::from_le_bytes(*bytes))
}

/// Wie [`u32_at`], für Stellen und Längen.
pub fn size_at(data: &[u8], at: usize) -> Option<usize> {
    usize::try_from(u32_at(data, at)?).ok()
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Schreibt mit, was ein Leser meldet.
    #[derive(Debug, Default)]
    pub struct Seen {
        pub spot: String,
        pub texts: Vec<(String, String)>,
        pub again: String,
        pub pictures: Vec<(String, Vec<u8>)>,
        pub missing: bool,
    }

    impl Sink for Seen {
        fn place(&mut self, spot: &str) {
            spot.clone_into(&mut self.spot);
        }
        fn text(&mut self, text: &str) {
            self.texts.push((self.spot.clone(), text.to_owned()));
        }
        fn again(&mut self, text: &str) {
            self.again.push_str(text);
        }
        fn picture(&mut self, data: &[u8]) -> bool {
            self.pictures.push((self.spot.clone(), data.to_vec()));
            true
        }
        fn missing(&mut self) {
            self.missing = true;
        }
        fn until(&self) -> Instant {
            Instant::now() + std::time::Duration::from_secs(60)
        }
    }

    #[test]
    fn pictures_are_found_in_drawing_data() {
        let png = b"\x89PNG\r\n\x1a\nBild";
        let blip = |options: u8, ids: usize| {
            let len = u32::try_from(ids + 1 + png.len()).unwrap();
            let head = [&[options, 0x6E, 0x1E, 0xF0][..], &len.to_le_bytes()].concat();
            [&head[..], &vec![7; ids + 1], png].concat()
        };
        let data = [b"xyz".to_vec(), blip(0, 16), blip(0x10, 32), vec![0; 5]].concat();
        let mut seen = Seen::default();
        blips(&data, &mut seen);
        let all: Vec<_> = seen.pictures.iter().map(|(_, p)| &p[..]).collect();
        assert_eq!(all, [png, png]);
        assert!(!seen.missing);
        for n in 0..data.len() {
            blips(&data[..n], &mut Seen::default());
        }
        let emf = [0x50, 0x3D, 0x1A, 0xF0, 2, 0, 0, 0, 1, 2];
        blips(&emf, &mut seen);
        assert!(seen.missing);
    }
}
