//! kb-ocr – isolierter Hilfsprozess der Tiefensuche.
//!
//! Aufruf: `kb-ocr <text|json|msg|pdf|scan|image>`. Über stdin kommen die
//! Suchwörter und eine Datei ([`kb_text::deep`]). Der Prozess liest sie, sucht
//! und gibt nur kurze Auszüge zurück; der ganze Text verlässt ihn nie. Er sperrt
//! sich vor dem Lesen der Eingabe selbst ein, kann nichts speichern und endet
//! nach genau einer Datei. `scan` ist ein PDF, dessen Textebene nicht lesbar war.
//!
//! Exit-Codes wie bei `kb-extract`: 0 = ok, 2 = Aufruf falsch, 3 = Sandbox
//! fehlgeschlagen, 4 = Eingabe zu groß, 5 = nicht lesbar, 7 = Texterkennung
//! nicht ladbar.

mod pdf;
mod scan;
mod tesseract;

use std::{
    ffi::CStr,
    io::Write,
    process::ExitCode,
    sync::Mutex,
    time::{Duration, Instant},
};

use kb_extract::{
    msg,
    process::{read_input, report_error, report_panics},
    sandbox, text,
};
use kb_text::{
    deep::{Found, MAX_PLACES, Message, Report, Request},
    fold::{self, Place},
};
use pdf::Picture;
use tesseract::Tesseract;

/// Sprachdaten aus den Debian-Paketen `tesseract-ocr-deu` und `tesseract-ocr-eng`.
const DATA: &CStr = c"/usr/share/tesseract-ocr/5/tessdata";
const LANGUAGES: &CStr = c"deu+eng";
/// So lange wird an einer Datei höchstens gelesen; danach zählt, was da ist.
const TIME: Duration = Duration::from_secs(10 * 60);
/// Harte Grenze der Rechenzeit, falls eine einzelne Seite nicht endet.
const CPU_SECONDS: u64 = 12 * 60;
/// Exit-Code: Texterkennung nicht ladbar.
const NO_OCR: u8 = 7;

/// Art der Datei.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Text,
    Json,
    Msg,
    Pdf,
    Scan,
    Image,
    /// Versucht nach dem Einsperren eine Datei zu öffnen und muss dabei enden.
    SelftestOpen,
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["text"] => Mode::Text,
        ["json"] => Mode::Json,
        ["msg"] => Mode::Msg,
        ["pdf"] => Mode::Pdf,
        ["scan"] => Mode::Scan,
        ["image"] => Mode::Image,
        ["selftest-open"] => Mode::SelftestOpen,
        _ => return report_error(2, "Aufruf: kb-ocr <text|json|msg|pdf|scan|image>"),
    };
    report_panics();
    save_found();
    let mut ocr = match mode {
        Mode::Text | Mode::Json | Mode::Msg => None,
        _ => match Tesseract::load(DATA, LANGUAGES) {
            Ok(t) => Some(t),
            Err(e) => return report_error(NO_OCR, e),
        },
    };
    let limits = sandbox::Limits {
        cpu_seconds: CPU_SECONDS,
        ..sandbox::Limits::default()
    };
    match sandbox::apply(limits) {
        Ok(report) => {
            let _ = writeln!(std::io::stderr(), "{report}");
        }
        Err(e) => return report_error(3, &e.to_string()),
    }
    if mode == Mode::SelftestOpen {
        // Darf nie zurückkehren: openat ist nicht erlaubt.
        let _ = std::fs::File::open("/etc/hostname");
        return report_error(3, "Sandbox offen");
    }
    let input = match read_input() {
        Ok(i) => i,
        Err(code) => return code,
    };
    let Some((request, file)) = Request::decode(&input) else {
        return report_error(2, "Anfrage ungültig");
    };
    let mut search = Search::new(&request);
    if let Err(e) = read(mode, file, ocr.as_mut(), &mut search) {
        return report_error(5, &e);
    }
    if send(&Message::Done(search.report(true))) {
        ExitCode::SUCCESS
    } else {
        report_error(5, "Ausgabe fehlgeschlagen")
    }
}

/// Fertige Meldung mit dem, was bisher gefunden ist, als „nur zum Teil gelesen“.
static FOUND: Mutex<Option<Vec<u8>>> = Mutex::new(None);

fn keep(report: Option<&Report>) {
    if let Ok(mut f) = FOUND.lock() {
        *f = report.and_then(|r| Message::Done(r.clone()).encode());
    }
}

/// Eine kaputte Seite kann den PDF-Leser zum Absturz bringen. Funde auf den
/// anderen Seiten sollen dann nicht verloren gehen.
fn save_found() {
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if let Some(m) = FOUND.try_lock().ok().and_then(|mut f| f.take())
            && write(&m)
        {
            std::process::exit(0);
        }
        report(info);
    }));
}

fn send(m: &Message) -> bool {
    m.encode().is_some_and(|m| write(&m))
}

fn write(bytes: &[u8]) -> bool {
    let mut out = std::io::stdout().lock();
    out.write_all(bytes).and_then(|()| out.flush()).is_ok()
}

/// Liest die Datei und gibt jeden Abschnitt an `search`.
fn read(
    mode: Mode,
    file: &[u8],
    ocr: Option<&mut Tesseract>,
    search: &mut Search<'_>,
) -> Result<(), String> {
    let whole = match mode {
        Mode::Text => text::plain(file),
        Mode::Json => text::json(file),
        Mode::Msg => msg::read(file),
        Mode::Image => {
            let ocr = ocr.ok_or("ohne Texterkennung")?;
            search.add(0, &scan::read(ocr, &scan::fit(scan::decode(file)?)));
            return Ok(());
        }
        Mode::Pdf | Mode::Scan => {
            let ocr = ocr.ok_or("ohne Texterkennung")?;
            return read_pdf(mode, file, ocr, search);
        }
        Mode::SelftestOpen => return Err("nur ein Test".into()),
    };
    // Gekürzt hat der Leser still; das soll die Trefferliste sagen können.
    let whole = whole?;
    search.complete = whole.len() + 4 < text::MAX_TEXT;
    search.add(0, &String::from_utf8_lossy(&whole));
    Ok(())
}

fn read_pdf(
    mode: Mode,
    file: &[u8],
    ocr: &mut Tesseract,
    search: &mut Search<'_>,
) -> Result<(), String> {
    let start = Instant::now();
    let texts = if mode == Mode::Pdf {
        text::pdf_pages(file)?
    } else {
        Vec::new()
    };
    let document = pdf::Document::open(file);
    let count = texts.len().max(document.len());
    if count == 0 {
        return Err("PDF nicht lesbar".into());
    }
    let number = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    for (at, layer) in texts.iter().enumerate() {
        search.add(number(at + 1), layer);
    }
    for at in 0..count {
        if start.elapsed() > TIME {
            search.complete = false;
            break;
        }
        // Der Server merkt daran, dass es weitergeht.
        if !send(&Message::Page(number(at + 1), number(count))) {
            return Err("Ausgabe fehlgeschlagen".into());
        }
        let layer = texts.get(at).map_or("", String::as_str);
        keep(Some(&search.report(false)));
        match document.picture(at, layer) {
            Picture::NotNeeded => {}
            Picture::Broken => search.complete = false,
            Picture::Read(img) => {
                search.add_recognized(number(at + 1), layer, &scan::read(ocr, &img));
            }
        }
    }
    keep(None);
    Ok(())
}

/// Sammelt Fundstellen, ohne den Text aufzuheben.
struct Search<'a> {
    request: &'a Request,
    /// Je Wort: schon gefunden?
    seen: Vec<bool>,
    places: Vec<Found>,
    more: bool,
    complete: bool,
}

impl<'a> Search<'a> {
    fn new(request: &'a Request) -> Self {
        Self {
            request,
            seen: vec![false; request.words.len()],
            places: Vec::new(),
            more: false,
            complete: true,
        }
    }

    /// Sucht in einem Abschnitt. Auch Wortteile zählen: „rechnung“ findet
    /// „Stromrechnung“.
    fn add(&mut self, page: u32, text: &str) {
        self.add_words(page, text, &self.request.words);
    }

    fn add_words(&mut self, page: u32, text: &str, words: &[String]) {
        let folded = fold::fold(text);
        for (word, seen) in self.request.words.iter().zip(&mut self.seen) {
            if fold::contains(&folded, word, Place::Anywhere) {
                *seen = true;
            }
        }
        let mut from = 0;
        while let Some((text, end)) = fold::passage(text, words, Place::Anywhere, from) {
            if self.places.len() >= MAX_PLACES {
                self.more = true;
                return;
            }
            self.places.push(Found { page, text });
            from = end;
        }
    }

    /// Erkannter Text einer Seite, deren Textebene schon durchsucht ist. Gescannte
    /// PDFs tragen oft beides; dieselbe Stelle soll nicht doppelt erscheinen.
    fn add_recognized(&mut self, page: u32, layer: &str, text: &str) {
        let (layer, folded) = (fold::fold(layer), fold::fold(text));
        let (mut new, mut lost) = (Vec::new(), false);
        for w in &self.request.words {
            let [before, now] = [&layer, &folded].map(|t| fold::count(t, w, Place::Anywhere));
            if now > before {
                new.push(w.clone());
            }
            lost |= before > 0 && now == 0;
        }
        if new.is_empty() {
            return;
        }
        if lost {
            // Die Erkennung hat etwas überlesen: Beides behalten.
            self.add_words(page, text, &new);
        } else {
            self.places.retain(|p| p.page != page);
            self.add(page, text);
        }
    }

    /// Ergebnis bis hierher; `all` sagt, ob die Datei zu Ende gelesen ist.
    fn report(&self, all: bool) -> Report {
        let needed = self.request.needed.iter().zip(&self.seen);
        let hit = needed.into_iter().all(|(needed, seen)| *seen || !needed);
        let mut places = if hit { self.places.clone() } else { Vec::new() };
        places.sort_by_key(|p| p.page);
        Report {
            hit,
            complete: all && self.complete,
            more: hit && self.more,
            places,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(words: &[(&str, bool)]) -> Request {
        Request {
            words: words.iter().map(|w| fold::fold(w.0)).collect(),
            needed: words.iter().map(|w| w.1).collect(),
        }
    }

    #[test]
    fn every_needed_word_must_appear_somewhere() {
        let r = request(&[("rechnung", true), ("Müller", true), ("2025", false)]);
        let mut s = Search::new(&r);
        s.add(1, "Die Stromrechnung");
        s.add(2, "nichts");
        s.add(3, "an Frau Mueller");
        let done = s.report(true);
        assert!(done.hit && done.complete && !done.more);
        assert_eq!(
            done.places.iter().map(|p| p.page).collect::<Vec<_>>(),
            [1, 3]
        );
        // Ohne Treffer bleibt der Text im Prozess.
        let mut s = Search::new(&r);
        s.add(1, "Die Stromrechnung");
        assert_eq!(s.report(true).places, []);
    }

    #[test]
    fn places_are_limited() {
        let r = request(&[("katze", true)]);
        let mut s = Search::new(&r);
        s.add(0, &format!("Katze {}", "wort ".repeat(100)).repeat(30));
        let done = s.report(true);
        assert_eq!(done.places.len(), MAX_PLACES);
        assert!(done.more);
    }

    #[test]
    fn a_text_layer_is_not_reported_twice() {
        let r = request(&[("katze", true)]);
        let mut s = Search::new(&r);
        s.add(1, "Eine Katze");
        s.add_recognized(1, "Eine Katze", "Eine Katze");
        assert_eq!(s.places.len(), 1);
        // Mehr im Bild als in der Textebene: Das Bild gilt.
        s.add_recognized(1, "Eine Katze", "Die Katze und die Katze");
        assert_eq!(s.places.len(), 1);
        assert!(s.places[0].text.starts_with("Die"));
        // Wörter, die nur in der Textebene stehen, behalten ihre Stelle.
        let r = request(&[("it", true), ("seite", true)]);
        let mut s = Search::new(&r);
        s.add(1, "Die IT");
        s.add_recognized(1, "Die IT", "Die 1T mit Seite");
        let texts: Vec<_> = s.places.iter().map(|p| &*p.text).collect();
        assert_eq!(texts, ["Die IT", "Die 1T mit Seite"]);
    }
}
