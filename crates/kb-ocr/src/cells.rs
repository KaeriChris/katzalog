//! Zellen einer Tabelle als Text, wie Excel sie zeigt.
//!
//! In der Datei steht für den 7.3.2025 nur 45723. Jede Zahl kommt deshalb in
//! mehreren Schreibweisen vor, damit sie sich so finden lässt, wie man sie tippt.

use std::ops::Range;

/// Schreibweisen je Zelle; die erste ist die angezeigte.
pub const FORMS: usize = 5;
/// Ab so viel Text ist ein Abschnitt fertig.
const CHUNK: usize = 256 * 1024;
/// Mehr Nachkommastellen oder führende Nullen schreibt niemand.
const MAX_DIGITS: usize = 30;
/// Der 1.1.10000 als Excel-Datum.
const LAST_DAY: f64 = 2_958_466.0;
/// Tage vom 30.12.1899 bis zum 1.1.1970.
const TO_1970: i64 = 25_569;
/// Um so viele Tage später beginnt die Zählung in Dateien alter Macs.
const MAC: i64 = 1462;

const MONTHS: [&str; 12] = [
    "Januar",
    "Februar",
    "März",
    "April",
    "Mai",
    "Juni",
    "Juli",
    "August",
    "September",
    "Oktober",
    "November",
    "Dezember",
];

/// Was ein Zahlenformat aus einer Zahl macht.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Format {
    /// Standard und alles, was hier nicht vorkommt.
    #[default]
    General,
    /// Feste Stellen.
    Number {
        /// Mindestzahl Stellen vor dem Komma („00000“ bei Postleitzahlen).
        whole: usize,
        decimals: usize,
        thousands: bool,
        percent: bool,
    },
    Date {
        time: bool,
        /// Jahr mit zwei Stellen.
        short: bool,
    },
    Time,
    /// Dauer, auch über 24 Stunden.
    Duration,
}

impl Format {
    /// Die eingebauten Formate, deren Code nicht in der Datei steht.
    pub fn builtin(id: u32) -> Self {
        let number = |decimals, thousands, percent| Self::Number {
            whole: 1,
            decimals,
            thousands,
            percent,
        };
        match id {
            1 => number(0, false, false),
            2 => number(2, false, false),
            3 | 5 | 6 | 37 | 38 | 41 | 42 => number(0, true, false),
            4 | 7 | 8 | 39 | 40 | 43 | 44 => number(2, true, false),
            9 => number(0, false, true),
            10 => number(2, false, true),
            14..=17 | 27..=31 | 36 | 50..=54 | 57 | 58 => Self::Date {
                time: false,
                short: false,
            },
            22 => Self::Date {
                time: true,
                short: false,
            },
            18..=21 | 32..=35 | 45 | 47 | 55 | 56 => Self::Time,
            46 => Self::Duration,
            _ => Self::General,
        }
    }

    /// Liest einen Code wie `#,##0.00 "€"` oder `dd/mm/yyyy`. Es zählt der erste
    /// Abschnitt, der für positive Zahlen.
    pub fn parse(code: &str) -> Self {
        let (mut plain, mut duration) = (String::new(), false);
        let mut chars = code.chars();
        while let Some(c) = chars.next() {
            match c {
                '"' => drop(chars.by_ref().find(|c| *c == '"')),
                '\\' | '_' | '*' => drop(chars.next()),
                '[' => {
                    let inner: String = chars.by_ref().take_while(|c| *c != ']').collect();
                    duration |= matches!(inner.to_ascii_lowercase().as_str(), "h" | "hh")
                        || matches!(inner.to_ascii_lowercase().as_str(), "m" | "mm" | "s" | "ss");
                }
                ';' => break,
                c => plain.push(c.to_ascii_lowercase()),
            }
        }
        if duration {
            return Self::Duration;
        }
        if plain.contains("general") || plain.contains("standard") || plain.contains('@') {
            return Self::General;
        }
        let time = plain.contains(['h', 's']);
        if plain.contains(['d', 'y']) || plain.contains('m') && !time {
            return Self::Date {
                time,
                short: plain.contains("yy") && !plain.contains("yyy"),
            };
        }
        if time {
            return Self::Time;
        }
        // Wissenschaftlich, Brüche oder gar keine Ziffern.
        if plain.contains(['e', '/']) || !plain.contains(['0', '#', '?']) {
            return Self::General;
        }
        let (whole, decimals) = plain.split_once('.').unwrap_or((&plain, ""));
        let zeros = |s: &str| s.matches('0').count().min(MAX_DIGITS);
        Self::Number {
            whole: zeros(whole),
            decimals: decimals.matches(['0', '#', '?']).count().min(MAX_DIGITS),
            // Ein Komma am Ende teilt durch 1000, das trennt keine Stellen.
            thousands: whole.trim_end().trim_end_matches(',').contains(','),
            percent: plain.contains('%'),
        }
    }

    /// Alle Schreibweisen von `v`. `mac`: Die Datei zählt Tage ab 1904.
    pub fn show(self, v: f64, mac: bool) -> [String; FORMS] {
        let all = |s: String| std::array::from_fn(|_| s.clone());
        if !v.is_finite() {
            return all(String::new());
        }
        let (decimals, whole, thousands, percent) = match self {
            Self::General => (None, 1, false, false),
            Self::Number {
                whole,
                decimals,
                thousands,
                percent,
            } => (Some(decimals), whole, thousands, percent),
            _ if !(0.0..LAST_DAY).contains(&v) => (None, 1, false, false),
            Self::Date { time, short } => return dates(v, time, short, mac),
            Self::Time => return clocks(seconds(v) % 86_400),
            Self::Duration => return clocks(seconds(v)),
        };
        let shown = if percent { v * 100.0 } else { v };
        let fixed = |thousands| match decimals {
            Some(n) => digits(&round(shown, n), whole, thousands),
            None => plain(shown),
        };
        let cents = decimals.filter(|n| *n > 0).unwrap_or(2);
        let mut first = fixed(thousands);
        if percent {
            first.push_str(" %");
        }
        [
            first,
            fixed(false),
            plain(shown),
            digits(&round(shown, cents), 1, true),
            plain(v),
        ]
    }
}

/// So genau, wie Excel rechnet: 15 Stellen.
fn exact(v: f64) -> f64 {
    format!("{v:.14e}").parse().unwrap_or(v)
}

/// Rundet wie Excel: auf Basis der 15 Stellen, ab 5 vom Nullpunkt weg.
fn round(v: f64, decimals: usize) -> String {
    let all = exact(v).to_string();
    let (whole, rest) = all.split_once('.').unwrap_or((&all, ""));
    let Some((kept, [next, ..])) = rest.as_bytes().split_at_checked(decimals) else {
        let end = if decimals == 0 { "" } else { "." };
        return format!("{whole}{end}{rest:0<decimals$}");
    };
    let mut out = whole.as_bytes().to_vec();
    if decimals > 0 {
        out.push(b'.');
        out.extend_from_slice(kept);
    }
    if *next >= b'5' {
        let mut carry = true;
        for d in out.iter_mut().rev().filter(|d| d.is_ascii_digit()) {
            carry = *d == b'9';
            *d = if carry { b'0' } else { *d + 1 };
            if !carry {
                break;
            }
        }
        if carry {
            out.insert(usize::from(v < 0.0), b'1');
        }
    }
    String::from_utf8(out).unwrap_or(all)
}

/// Ohne feste Stellen: 15 Stellen, ohne Nullen am Ende.
fn plain(v: f64) -> String {
    let v = exact(v);
    if v != 0.0 && !(1e-9..1e21).contains(&v.abs()) {
        return format!("{v:E}").replace('.', ",");
    }
    digits(&v.to_string(), 1, false)
}

/// Setzt Komma, führende Nullen und Punkte nach je drei Stellen.
fn digits(number: &str, least: usize, thousands: bool) -> String {
    let (sign, number) = match number.strip_prefix('-') {
        Some(n) => ("-", n),
        None => ("", number),
    };
    let (whole, rest) = number.split_once('.').unwrap_or((number, ""));
    let whole = format!("{whole:0>least$}");
    let mut out = sign.to_owned();
    for (i, c) in whole.chars().enumerate() {
        if thousands && i > 0 && (whole.len() - i).is_multiple_of(3) {
            out.push('.');
        }
        out.push(c);
    }
    if !rest.is_empty() {
        out.push(',');
        out.push_str(rest);
    }
    out
}

#[allow(clippy::cast_possible_truncation)]
fn seconds(days: f64) -> i64 {
    // Vorher auf höchstens `LAST_DAY` begrenzt, passt also.
    (days * 86_400.0).round() as i64
}

/// Uhrzeit mit und ohne führende Null und Sekunden.
fn clocks(s: i64) -> [String; FORMS] {
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    let end = if s == 0 {
        String::new()
    } else {
        format!(":{s:02}")
    };
    [
        format!("{h:02}:{m:02}{end}"),
        format!("{h}:{m:02}{end}"),
        format!("{h:02}:{m:02}:{s:02}"),
        format!("{h}:{m:02}:{s:02}"),
        format!("{h}:{m:02}{end}"),
    ]
}

fn dates(v: f64, time: bool, short: bool, mac: bool) -> [String; FORMS] {
    let all = seconds(v);
    let mut day = all / 86_400;
    if mac {
        day += MAC;
    } else if day < 60 {
        // Excel kennt einen 29.2.1900, den es nie gab.
        day += 1;
    }
    let (y, m, d) = civil(day - TO_1970);
    let yy = y % 100;
    let name = usize::try_from(m - 1).ok().and_then(|m| MONTHS.get(m));
    let long = format!("{d:02}.{m:02}.{y}");
    let brief = format!("{d:02}.{m:02}.{yy:02}");
    let forms = [
        if short { brief } else { long.clone() },
        format!("{d}.{m}.{y}"),
        format!("{d}. {} {y}", name.unwrap_or(&"")),
        format!("{y}-{m:02}-{d:02}"),
        if short {
            long
        } else {
            format!("{d}.{m}.{yy:02}")
        },
    ];
    if time {
        let mut clocks = clocks(all % 86_400).into_iter();
        forms.map(|f| format!("{f} {}", clocks.next().unwrap_or_default()))
    } else {
        forms
    }
}

/// Tage seit 1970-01-01 → Jahr, Monat, Tag (Algorithmus von H. Hinnant).
fn civil(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, doy - (153 * mp + 2) / 5 + 1)
}

/// Sammelt die Zellen eines Tabellenblatts, eine Zeile je Zeile.
#[derive(Debug, Default)]
pub struct Rows {
    forms: [String; FORMS],
    /// Unterscheiden sich die Schreibweisen?
    varied: bool,
}

impl Rows {
    pub fn text(&mut self, text: &str) {
        for f in &mut self.forms {
            f.push_str(text);
            f.push('\t');
        }
    }

    pub fn number(&mut self, v: f64, format: Format, mac: bool) {
        for (f, text) in self.forms.iter_mut().zip(format.show(v, mac)) {
            f.push_str(&text);
            f.push('\t');
        }
        self.varied = true;
    }

    /// Ende einer Zeile. Ist genug beisammen, kommt der Abschnitt zurück.
    pub fn end_row(&mut self) -> Option<Self> {
        for f in &mut self.forms {
            f.push('\n');
        }
        let [first, ..] = &self.forms;
        (first.len() >= CHUNK).then(|| std::mem::take(self))
    }

    /// Der Text, wie Excel ihn zeigt.
    pub fn shown(&self) -> &str {
        let [first, ..] = &self.forms;
        first
    }

    /// Dasselbe in den anderen Schreibweisen.
    pub fn others(&self) -> &[String] {
        const OTHERS: Range<usize> = 1..FORMS;
        self.forms
            .get(OTHERS)
            .filter(|_| self.varied)
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(code: &str, v: f64) -> [String; FORMS] {
        Format::parse(code).show(v, false)
    }

    #[test]
    fn numbers_look_like_in_excel() {
        let first = |code, v| show(code, v)[0].clone();
        assert_eq!(first("General", 1234.5), "1234,5");
        assert_eq!(first("General", 0.1 + 0.2), "0,3");
        assert_eq!(first("General", -7.0), "-7");
        assert_eq!(first("#,##0.00\\ \"€\"", 1234.5), "1.234,50");
        assert_eq!(first("#,##0.00 [$€-407];[Red]-0", 1e6), "1.000.000,00");
        assert_eq!(first("00000", 1234.0), "01234");
        assert_eq!(first("0%", 0.19), "19 %");
        assert_eq!(first("0.00E+00", 1234.5), "1234,5");
        assert_eq!(
            show("#,##0.00", 1234.5)[1..],
            ["1234,50", "1234,5", "1.234,50", "1234,5"]
        );
        assert_eq!(show("General", 1e300)[0], "1E300");
        assert_eq!(show("0", f64::NAN)[0], "");
        // Gerundet wird wie in Excel, nicht wie im Rechner.
        assert_eq!(first("0.00", 2.675), "2,68");
        assert_eq!(first("0.00", 1.005), "1,01");
        assert_eq!(first("0", 2.5), "3");
        assert_eq!(first("0", -9.5), "-10");
        assert_eq!(first("#,##0.0", 999.95), "1.000,0");
        assert_eq!(first("0.000", 7.0), "7,000");
        assert_eq!(first("0", 7.4), "7");
    }

    #[test]
    fn dates_look_like_in_excel() {
        let all = show("dd/mm/yyyy", 45_723.0);
        assert_eq!(
            all,
            [
                "07.03.2025",
                "7.3.2025",
                "7. März 2025",
                "2025-03-07",
                "7.3.25"
            ]
        );
        assert_eq!(show("dd/mm/yy;@", 45_723.0)[0], "07.03.25");
        assert_eq!(
            show("d/m/yyyy\\ h:mm", 45_723.604_166_7)[0],
            "07.03.2025 14:30"
        );
        assert_eq!(show("[$-407]mmm\\ yy", 45_723.0)[2], "7. März 2025");
        assert_eq!(
            show("[h]:mm", 0.3125),
            ["07:30", "7:30", "07:30:00", "7:30:00", "7:30"]
        );
        assert_eq!(show("[h]:mm", 1.5)[0], "36:00");
        assert_eq!(show("dd/mm/yyyy", 1.0)[0], "01.01.1900");
        assert_eq!(show("dd/mm/yyyy", 61.0)[0], "01.03.1900");
        assert_eq!(show("dd/mm/yyyy", -1.0)[0], "-1");
        let mac = Format::builtin(14).show(44_261.0, true);
        assert_eq!(mac[0], "07.03.2025");
    }
}
