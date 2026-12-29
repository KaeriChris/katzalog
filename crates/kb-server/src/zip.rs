//! ZIP-Archiv schreiben, ohne es zwischenzuspeichern.
//!
//! Dateien kommen unkomprimiert hinein: Das Meiste (PDF, Bilder, Office) ist schon
//! gepackt. Größe und Prüfsumme stehen vor dem Inhalt, damit jedes Programm das
//! Archiv auch der Reihe nach lesen kann. Ab 4 GiB oder 65535 Dateien schreibt es
//! die Felder nach ZIP64.

use jiff::{Timestamp, tz::TimeZone};

/// Ab hier passt ein Wert nicht mehr in 32 Bit und steht im Zusatzfeld.
const MAX32: u64 = 0xFFFF_FFFF;
const MAX16: u64 = 0xFFFF;
/// Kennung des Zusatzfelds für ZIP64.
const ZIP64: u16 = 1;

/// Was über eine Datei im Archiv steht.
#[derive(Debug, Clone, Copy)]
pub struct Meta {
    /// Byte.
    pub size: u64,
    /// CRC-32 des Inhalts.
    pub crc: u32,
    /// Zeitpunkt (Unix-Sekunden).
    pub time: i64,
}

/// Erzeugt Köpfe und Verzeichnis eines Archivs. Den Inhalt der Dateien schickt der
/// Aufrufer selbst, genau `Meta::size` Byte nach dem Kopf.
#[derive(Debug)]
pub struct Writer {
    zone: TimeZone,
    /// Byte bisher, samt Inhalten.
    offset: u64,
    /// Zentrales Verzeichnis, wächst mit jeder Datei.
    index: Vec<u8>,
    count: u64,
}

fn put(out: &mut Vec<u8>, parts: &[&[u8]]) {
    parts.iter().for_each(|p| out.extend_from_slice(p));
}

/// Wert für ein 32-Bit-Feld; passt er nicht, kommt er zu `extra`.
fn narrow(v: u64, extra: &mut Vec<u8>) -> [u8; 4] {
    match u32::try_from(v) {
        Ok(n) if v < MAX32 => n.to_le_bytes(),
        _ => {
            extra.extend_from_slice(&v.to_le_bytes());
            [0xFF; 4]
        }
    }
}

/// Zusatzfeld für ZIP64; leer, wenn nichts hineingehört.
fn zip64(values: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    if !values.is_empty() {
        put(
            &mut out,
            &[&ZIP64.to_le_bytes(), &short(values.len()), values],
        );
    }
    out
}

/// Länge als 16-Bit-Feld. Pfade sind durch `MAX_PATH` begrenzt.
fn short(n: usize) -> [u8; 2] {
    u16::try_from(n).unwrap_or(u16::MAX).to_le_bytes()
}

/// Längster Pfad im Archiv in Byte.
pub const MAX_PATH: usize = 60_000;

impl Writer {
    /// `zone`: ZIP kennt nur Ortszeit.
    pub fn new(zone: TimeZone) -> Self {
        Self {
            zone,
            offset: 0,
            index: Vec::new(),
            count: 0,
        }
    }

    /// Zeit und Datum im DOS-Format (ab 1980, auf 2 Sekunden genau).
    fn dos_time(&self, ts: i64) -> [u8; 4] {
        let at = Timestamp::from_second(ts).unwrap_or(Timestamp::UNIX_EPOCH);
        let at = self.zone.to_datetime(at);
        let part = |v: i8| u32::from(v.unsigned_abs());
        let year = u32::try_from(i32::from(at.year()) - 1980)
            .unwrap_or(0)
            .min(127);
        let (month, day) = if at.year() < 1980 {
            (1, 1)
        } else {
            (part(at.month()), part(at.day()))
        };
        let time = part(at.hour()) << 11 | part(at.minute()) << 5 | (part(at.second()) / 2);
        let date = year << 9 | month << 5 | day;
        (date << 16 | time).to_le_bytes()
    }

    /// Kopf einer Datei, direkt vor ihrem Inhalt. Ein Pfad mit `/` am Ende ist ein
    /// Ordner. `path` ist höchstens [`MAX_PATH`] lang.
    pub fn begin(&mut self, path: &str, m: Meta) -> Vec<u8> {
        let name = path.as_bytes();
        let dir = path.ends_with('/');
        let time = self.dos_time(m.time);
        // Bit 11: Namen in UTF-8. Verfahren 0: nicht komprimiert.
        let flags_method: [u8; 4] = [0, 0b1000, 0, 0];
        let crc = m.crc.to_le_bytes();
        let sizes = |extra: &mut Vec<u8>| {
            // Im Kopf müssen beide Größen zusammen ins Zusatzfeld.
            [narrow(m.size, extra), narrow(m.size, extra)].concat()
        };
        let version = |extra: &[u8]| if extra.is_empty() { [20, 0] } else { [45, 0] };

        let mut extra = Vec::new();
        let size = sizes(&mut extra);
        let extra = zip64(&extra);
        let mut head = Vec::with_capacity(30 + name.len() + extra.len());
        put(
            &mut head,
            &[
                b"PK\x03\x04",
                &version(&extra),
                &flags_method,
                &time,
                &crc,
                &size,
                &short(name.len()),
                &short(extra.len()),
                name,
                &extra,
            ],
        );

        let mut extra = Vec::new();
        let size = sizes(&mut extra);
        let start = narrow(self.offset, &mut extra);
        let extra = zip64(&extra);
        // Rechte im Unix-Format, dazu die Kennung für Ordner unter Windows.
        let attributes: u32 = if dir {
            0o040_755 << 16 | 0x10
        } else {
            0o100_644 << 16
        };
        put(
            &mut self.index,
            &[
                b"PK\x01\x02",
                // Erzeugt unter Unix (3), Fassung 4.5.
                &[45, 3],
                &version(&extra),
                &flags_method,
                &time,
                &crc,
                &size,
                &short(name.len()),
                &short(extra.len()),
                // Kommentar, Datenträger, interne Angaben.
                &[0; 6],
                &attributes.to_le_bytes(),
                &start,
                name,
                &extra,
            ],
        );
        self.count += 1;
        self.offset += head.len() as u64 + m.size;
        head
    }

    /// Verzeichnis am Ende des Archivs.
    pub fn finish(self) -> Vec<u8> {
        let (start, size) = (self.offset, self.index.len() as u64);
        let mut out = self.index;
        if self.count >= MAX16 || size >= MAX32 || start >= MAX32 {
            let count = self.count.to_le_bytes();
            put(
                &mut out,
                &[
                    b"PK\x06\x06",
                    &44_u64.to_le_bytes(),
                    &[45, 3, 45, 0],
                    &[0; 8],
                    &count,
                    &count,
                    &size.to_le_bytes(),
                    &start.to_le_bytes(),
                    b"PK\x06\x07",
                    &[0; 4],
                    &(start + size).to_le_bytes(),
                    &1_u32.to_le_bytes(),
                ],
            );
        }
        let count = u16::try_from(self.count).unwrap_or(u16::MAX).to_le_bytes();
        let mut unused = Vec::new();
        put(
            &mut out,
            &[
                b"PK\x05\x06",
                &[0; 4],
                &count,
                &count,
                &narrow(size, &mut unused),
                &narrow(start, &mut unused),
                &[0; 2],
            ],
        );
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn meta(size: u64) -> Meta {
        Meta {
            size,
            crc: 7,
            // 28.12.2026, 09:00:10 UTC.
            time: 1_798_448_410,
        }
    }

    #[test]
    fn times_are_local_and_clamped() {
        let w = Writer::new(TimeZone::get("Europe/Berlin").unwrap());
        let split = |ts| {
            let v = u32::from_le_bytes(w.dos_time(ts));
            let (d, t) = (v >> 16, v & 0xFFFF);
            let date = (1980 + (d >> 9), d >> 5 & 15, d & 31);
            (date, (t >> 11, t >> 5 & 63, (t & 31) * 2))
        };
        assert_eq!(split(1_798_448_410), ((2026, 12, 28), (10, 0, 10)));
        assert_eq!(split(0).0, (1980, 1, 1));
        assert_eq!(split(i64::MAX).0, (1980, 1, 1));
    }

    /// Kleine Werte bleiben im alten Format, große stehen im Zusatzfeld.
    #[test]
    fn large_values_move_to_zip64() {
        let mut w = Writer::new(TimeZone::UTC);
        assert_eq!(w.begin("a", meta(5)).len(), 31);
        let size = MAX32 + 9;
        let big = w.begin("b", meta(size));
        assert_eq!(big[18..26], [0xFF; 8]);
        assert_eq!(big[31..35], [1, 0, 16, 0]);
        assert_eq!(big[35..43], size.to_le_bytes());
        w.begin("c", meta(1));
        let start = w.offset;
        let end = w.finish();
        assert_eq!(end.windows(4).filter(|x| x == b"PK\x01\x02").count(), 3);
        let at = |sig: &[u8]| end.windows(4).position(|x| x == sig).unwrap();
        let z = at(b"PK\x06\x06");
        assert_eq!(end[z + 24..z + 32], 3_u64.to_le_bytes());
        assert_eq!(end[z + 48..z + 56], start.to_le_bytes());
        let l = at(b"PK\x06\x07");
        assert_eq!(end[l + 8..l + 16], (start + z as u64).to_le_bytes());
        assert_eq!(end.len(), at(b"PK\x05\x06") + 22);
    }
}
