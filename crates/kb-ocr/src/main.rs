//! kb-ocr – isolierter Hilfsprozess der Tiefensuche.
//!
//! Aufruf: `kb-ocr <Art> [Sekunden] [Anhänge]`, Art ist `text`, `json`, `msg`, `mail`, `pdf`,
//! `scan`, `image`, `tiff` oder `office` (Word und Excel). Über stdin kommen die Suchwörter und eine Datei ([`kb_text::deep`]). Der Prozess liest sie, sucht
//! und gibt nur kurze Auszüge zurück; der ganze Text verlässt ihn nie. Er sperrt
//! sich vor dem Lesen der Eingabe selbst ein, kann nichts speichern und endet
//! nach genau einer Datei. `scan` ist ein PDF, dessen Textebene nicht lesbar war.
//! „Sekunden“ begrenzt die Lesezeit. „Anhänge“ sind bei `mail` die Nummern derer,
//! an denen ein früherer Versuch gescheitert ist, mit Komma getrennt: Einmal
//! genannt, gilt ein PDF als `scan`, zweimal zählt nur seine Textebene; sonst
//! bleibt der Anhang ungelesen.
//!
//! Exit-Codes wie bei `kb-extract`: 0 = ok, 2 = Aufruf falsch, 3 = Sandbox
//! fehlgeschlagen, 4 = Eingabe zu groß, 5 = nicht lesbar, 7 = Texterkennung
//! nicht ladbar.

mod cells;
mod doc;
mod office;
mod ooxml;
mod pdf;
mod scan;
mod tesseract;
mod tiff;
mod xls;

use std::{
    ffi::CStr,
    io::Write,
    process::ExitCode,
    time::{Duration, Instant},
};

use image::ImageFormat;
use kb_extract::{
    msg,
    process::{read_input, report_error, report_panics},
    sandbox, text,
};
use kb_text::{
    OFFICE_EXTENSIONS, TEXT_EXTENSIONS,
    deep::{Found, MAX_PLACES, Message, Report, Request},
    fold::{self, Place},
};
use pdf::Picture;
use tesseract::Tesseract;

/// Sprachdaten aus den Debian-Paketen `tesseract-ocr-deu` und `tesseract-ocr-eng`.
const DATA: &CStr = c"/usr/share/tesseract-ocr/5/tessdata";
const LANGUAGES: &CStr = c"deu+eng";
/// So lange wird an einer Datei höchstens gelesen; danach zählt, was da ist. Der
/// Server beendet den Prozess nach 3 Minuten, bis dahin muss das Ergebnis raus sein.
const TIME: Duration = Duration::from_secs(170);
/// Harte Grenze der Rechenzeit, falls eine einzelne Seite nicht endet.
const CPU_SECONDS: u64 = 3 * 60;
/// So viele Bilder je Word- oder Excel-Datei gehen durch die Texterkennung, die ersten.
/// Mehr würde die Suche zu sehr bremsen.
const MAX_PICTURES: u32 = 3;
/// Bilder in Word und Excel, deren längste Kante höchstens so lang ist, sind Symbole.
const ICON: u32 = 64;
/// Flacher ist keine lesbare Zeile.
const MIN_HEIGHT: u32 = 10;
/// Exit-Code: Texterkennung nicht ladbar.
const NO_OCR: u8 = 7;

/// Art der Datei.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Text,
    Json,
    Msg,
    /// Nachricht samt Anhängen.
    Mail,
    Pdf,
    Scan,
    /// Nur die Textebene eines PDFs, ohne Texterkennung.
    Layers,
    Image,
    /// Auch mehrere Seiten.
    Tiff,
    /// Word oder Excel.
    Office,
    /// Versucht nach dem Einsperren eine Datei zu öffnen und muss dabei enden.
    SelftestOpen,
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (kind, rest) = args.split_at(args.len().min(1));
    let mode = match kind {
        ["text"] => Mode::Text,
        ["json"] => Mode::Json,
        ["msg"] => Mode::Msg,
        ["mail"] => Mode::Mail,
        ["pdf"] => Mode::Pdf,
        ["scan"] => Mode::Scan,
        ["image"] => Mode::Image,
        ["tiff"] => Mode::Tiff,
        ["office"] => Mode::Office,
        ["selftest-open"] => Mode::SelftestOpen,
        _ => {
            return report_error(
                2,
                "Aufruf: kb-ocr <text|json|msg|mail|pdf|scan|image|tiff|office>",
            );
        }
    };
    let time = match rest.first().map(|s| s.parse().map(Duration::from_secs)) {
        None => TIME,
        Some(Ok(t)) => t.min(TIME),
        Some(Err(_)) => return report_error(2, "Zeit ungültig"),
    };
    let failed: Vec<u32> = rest.get(1).map_or_else(Vec::new, |s| {
        s.split(',').filter_map(|n| n.parse().ok()).collect()
    });
    report_panics();
    let mut ocr = match mode {
        Mode::Text | Mode::Json | Mode::Msg => None,
        _ => match Tesseract::load(DATA, LANGUAGES, Instant::now() + time) {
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
    search.failed = failed;
    if let Err(e) = read(mode, file, ocr.as_mut(), &mut search) {
        return report_error(5, &e);
    }
    if send(&Message::Found(search.report(true))) {
        ExitCode::SUCCESS
    } else {
        report_error(5, "Ausgabe fehlgeschlagen")
    }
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
    // Gekürzt hat der Leser still; das soll die Trefferliste sagen können.
    let (whole, cut) = match mode {
        Mode::Text | Mode::Json => {
            let read = if mode == Mode::Text {
                text::plain
            } else {
                text::json
            };
            let whole = read(file)?;
            let cut = whole.len() + 4 >= text::MAX_TEXT;
            (whole, cut)
        }
        Mode::Msg | Mode::Mail => msg::read_checked(file)?,
        Mode::Image => {
            let ocr = ocr.ok_or("ohne Texterkennung")?;
            search.add(0, &scan::read(ocr, &scan::fit(scan::decode(file)?)));
            search.complete &= !ocr.late();
            return Ok(());
        }
        Mode::Pdf | Mode::Scan | Mode::Layers => {
            let ocr = ocr.ok_or("ohne Texterkennung")?;
            return read_pdf(mode, file, ocr, search);
        }
        Mode::Tiff => {
            let ocr = ocr.ok_or("ohne Texterkennung")?;
            return read_tiff(file, ocr, search);
        }
        Mode::Office => {
            let ocr = ocr.ok_or("ohne Texterkennung")?;
            let read = office::read(
                file,
                &mut Office {
                    ocr,
                    search,
                    pictures: 0,
                },
            );
            search.at("");
            return read;
        }
        Mode::SelftestOpen => return Err("nur ein Test".into()),
    };
    search.complete &= !cut;
    search.add_text(0, &String::from_utf8_lossy(&whole));
    search.unread += match (mode, ocr) {
        (Mode::Mail, Some(ocr)) => read_attachments(file, ocr, search),
        (Mode::Mail | Mode::Msg, _) => msg::attachments(file, |_, _| false),
        _ => 0,
    };
    Ok(())
}

/// Durchsucht die Anhänge einer Nachricht und zählt, welche nicht lesbar sind.
/// Anhänge von Anhängen bleiben ungelesen.
fn read_attachments(file: &[u8], ocr: &mut Tesseract, search: &mut Search<'_>) -> u32 {
    let mut number = 0;
    msg::attachments(file, |name, data| {
        number += 1;
        search.enter(number, name);
        if ocr.late() {
            search.complete = false;
            return false;
        }
        let failed = search.failed.iter().filter(|n| **n == number).count();
        let mode = match (attachment_mode(name, data), failed) {
            (Some(m), 0) => m,
            (Some(Mode::Pdf), 1) => Mode::Scan,
            (Some(Mode::Pdf), 2) => Mode::Layers,
            _ => return false,
        };
        // Endet der Prozess an diesem Anhang, zählt beim Server, was bis hierher
        // gefunden ist.
        if !send(&Message::Found(search.report(false))) || !send(&Message::Part(number)) {
            return false;
        }
        match read(mode, data, Some(&mut *ocr), search) {
            // Nur die Textebene ist kaputt.
            Err(_) if mode == Mode::Pdf => read(Mode::Scan, data, Some(&mut *ocr), search).is_ok(),
            r => r.is_ok(),
        }
    })
}

/// Art eines Anhangs, am Inhalt erkannt, Text an der Endung.
fn attachment_mode(name: &str, data: &[u8]) -> Option<Mode> {
    if data.starts_with(b"%PDF-") {
        return Some(Mode::Pdf);
    }
    match image::guess_format(data) {
        Ok(ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP) => return Some(Mode::Image),
        Ok(ImageFormat::Gif) => return None,
        _ => {}
    }
    if tiff::is_tiff(data) {
        return Some(Mode::Tiff);
    }
    let (_, end) = name.rsplit_once('.')?;
    match end.to_ascii_lowercase().as_str() {
        e if OFFICE_EXTENSIONS.contains(&e) && office::is_office(data) => Some(Mode::Office),
        "msg" => Some(Mode::Msg),
        "json" => Some(Mode::Json),
        e if TEXT_EXTENSIONS.contains(&e) => Some(Mode::Text),
        _ => None,
    }
}

fn read_pdf(
    mode: Mode,
    file: &[u8],
    ocr: &mut Tesseract,
    search: &mut Search<'_>,
) -> Result<(), String> {
    let texts = if mode != Mode::Scan {
        // Auch das Öffnen kann hängen.
        let _ = send(&Message::Layer);
        text::pdf_pages(file, || !ocr.late() && send(&Message::Layer))?
    } else {
        Vec::new()
    };
    let document = pdf::Document::open(file);
    let count = texts.len().max(document.len());
    if count == 0 {
        return Err("PDF nicht lesbar".into());
    }
    let number = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    let text = |at: usize| texts.get(at).map_or("", String::as_str);
    let layers: Vec<String> = (0..count)
        .map(|at| {
            let (notes, whole) = document.notes(at);
            search.complete &= whole;
            let layer = format!("{}\n{notes}", text(at));
            search.add_text(number(at + 1), &layer)
        })
        .collect();
    if mode == Mode::Layers {
        search.complete = false;
        return Ok(());
    }
    for (at, layer) in layers.iter().enumerate() {
        if ocr.late() {
            search.complete = false;
            break;
        }
        // Endet der Prozess auf dieser Seite (kaputt oder Zeit um), zählt beim
        // Server, was bis hierher gefunden ist.
        if !send(&Message::Page(number(at + 1), number(count)))
            || !send(&Message::Found(search.report(false)))
        {
            return Err("Ausgabe fehlgeschlagen".into());
        }
        match document.picture(at, text(at)) {
            Picture::NotNeeded => {}
            Picture::Broken => search.complete = false,
            Picture::Read(img, whole) => {
                search.complete &= whole;
                search.add_recognized(number(at + 1), layer, &scan::read(ocr, &img), 0);
            }
        }
        // Vielleicht fehlt ein Teil dieser Seite.
        if ocr.late() {
            search.complete = false;
        }
    }
    Ok(())
}

fn read_tiff(file: &[u8], ocr: &mut Tesseract, search: &mut Search<'_>) -> Result<(), String> {
    let mut pages = tiff::Pages::open(file)?;
    search.complete &= pages.whole;
    let (mut number, mut readable) = (0, false);
    while number < pages.count {
        number += 1;
        if ocr.late() {
            search.complete = false;
            break;
        }
        // Wie bei PDFs: Scheitert diese Seite, zählen die davor. Ohne eine lesbare gilt
        // die Datei als nicht lesbar.
        if !send(&Message::Page(number, pages.count))
            || readable && !send(&Message::Found(search.report(false)))
        {
            return Err("Ausgabe fehlgeschlagen".into());
        }
        match pages.next() {
            Some(Ok(img)) => {
                readable = true;
                search.add(number, &scan::read(ocr, &scan::fit(img)));
                search.complete &= !ocr.late();
            }
            _ => search.complete = false,
        }
    }
    if readable || ocr.late() {
        Ok(())
    } else {
        Err("keine Seite lesbar".into())
    }
}

/// Nimmt Text und Bilder aus Word und Excel auf.
struct Office<'a, 'r> {
    ocr: &'a mut Tesseract,
    search: &'a mut Search<'r>,
    /// So viele Bilder sind gelesen.
    pictures: u32,
}

impl office::Sink for Office<'_, '_> {
    fn place(&mut self, spot: &str) {
        self.search.at(spot);
    }

    fn text(&mut self, text: &str) {
        self.search.add_text(0, text);
    }

    fn again(&mut self, text: &str) {
        self.search.add_variant(text);
    }

    fn picture(&mut self, data: &[u8]) -> bool {
        if self.pictures >= MAX_PICTURES {
            return false;
        }
        // Scheitert das Bild, zählt, was bis hierher gefunden ist.
        if self.late() || !send(&Message::Found(self.search.report(false))) {
            self.missing();
            return false;
        }
        let img = if tiff::is_tiff(data) {
            let first = tiff::Pages::open(data).ok().and_then(|mut p| p.next());
            first.unwrap_or_else(|| Err("TIFF nicht lesbar".into()))
        } else {
            scan::decode(data)
        };
        let Ok(img) = img else {
            self.missing();
            return true;
        };
        // Symbole und Linien.
        let (w, h) = img.dimensions();
        if w.max(h) <= ICON || w.min(h) < MIN_HEIGHT {
            return true;
        }
        self.pictures += 1;
        let text = scan::read(self.ocr, &scan::fit(img));
        self.search.add(0, &text);
        if self.late() {
            self.missing();
        }
        self.pictures < MAX_PICTURES
    }

    fn missing(&mut self) {
        self.search.complete = false;
    }

    fn until(&self) -> Instant {
        self.ocr.until()
    }
}

/// Sammelt Fundstellen, ohne den Text aufzuheben.
struct Search<'a> {
    request: &'a Request,
    /// Je Wort: schon gefunden?
    seen: Vec<bool>,
    /// Nummer des Anhangs (0 = die Datei selbst) und Fundstelle.
    places: Vec<(u32, Found)>,
    more: bool,
    complete: bool,
    /// Nicht gelesene Anhänge.
    unread: u32,
    /// Anhang, der gerade gelesen wird: Nummer und Name.
    part: (u32, String),
    /// Ort darin, siehe [`Found::spot`].
    spot: String,
    /// Anhänge, an denen frühere Versuche gescheitert sind.
    failed: Vec<u32>,
}

impl<'a> Search<'a> {
    fn new(request: &'a Request) -> Self {
        Self {
            request,
            seen: vec![false; request.words.len()],
            places: Vec::new(),
            more: false,
            complete: true,
            unread: 0,
            part: (0, String::new()),
            spot: String::new(),
            failed: Vec::new(),
        }
    }

    /// Was jetzt kommt, steht in diesem Anhang.
    fn enter(&mut self, number: u32, name: &str) {
        self.part = (number, name.to_owned());
        self.at("");
    }

    /// Was jetzt kommt, steht an diesem Ort.
    fn at(&mut self, spot: &str) {
        spot.clone_into(&mut self.spot);
    }

    /// Sucht in einem Abschnitt. Auch Wortteile zählen: „rechnung“ findet
    /// „Stromrechnung“.
    fn add(&mut self, page: u32, text: &str) {
        self.add_words(page, text, &self.request.words);
    }

    /// Wie [`Self::add`], findet aber auch am Zeilenende getrennte Wörter. Gibt den
    /// Text ohne diese Trennungen zurück.
    fn add_text(&mut self, page: u32, text: &str) -> String {
        let from = self.places.len();
        self.add(page, text);
        let joined = scan::join_lines(text);
        self.add_recognized(page, text, &joined, from);
        joined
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
            let (number, part) = self.part.clone();
            let spot = self.spot.clone();
            self.places.push((
                number,
                Found {
                    part,
                    page,
                    spot,
                    text,
                },
            ));
            from = end;
        }
    }

    /// Dieselben Zellen in anderer Schreibweise. Es zählen nur Wörter, die noch
    /// nirgends standen, sonst erschiene alles mehrfach.
    fn add_variant(&mut self, text: &str) {
        let words = self.request.words.iter().zip(&self.seen);
        let new: Vec<_> = words
            .filter(|(_, s)| !**s)
            .map(|(w, _)| w.clone())
            .collect();
        if !new.is_empty() {
            self.add_words(0, text, &new);
        }
    }

    /// Andere Lesart einer Seite, die als `layer` schon durchsucht ist, etwa ihr
    /// erkannter Text. Gescannte PDFs tragen oft beides; dieselbe Stelle soll nicht
    /// doppelt erscheinen. Die Stellen aus `layer` beginnen frühestens bei `from`.
    fn add_recognized(&mut self, page: u32, layer: &str, text: &str, from: usize) {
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
            // Hier fehlt etwas, das dort steht: Beides behalten.
            self.add_words(page, text, &new);
        } else {
            let part = self.part.0;
            let mut at = 0..;
            self.places
                .retain(|(n, p)| at.next() < Some(from) || *n != part || p.page != page);
            self.add(page, text);
        }
    }

    /// Ergebnis bis hierher; `all` sagt, ob die Datei zu Ende gelesen ist.
    fn report(&self, all: bool) -> Report {
        let needed = self.request.needed.iter().zip(&self.seen);
        let hit = needed.into_iter().all(|(needed, seen)| *seen || !needed);
        let seen = self.seen.iter().rev();
        let seen = seen.fold(0, |bits, seen| bits << 1 | u8::from(*seen));
        let mut places = if hit { self.places.clone() } else { Vec::new() };
        places.sort_by_key(|(part, p)| (*part, p.page));
        Report {
            hit,
            seen,
            complete: all && self.complete,
            more: hit && self.more,
            attachments: self.unread,
            places: places.into_iter().map(|(_, p)| p).collect(),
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
            [0, 1, 2, 8].map(|i| done.has(i)),
            [true, true, false, false]
        );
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
        s.add_recognized(1, "Eine Katze", "Eine Katze", 0);
        assert_eq!(s.places.len(), 1);
        // Mehr im Bild als in der Textebene: Das Bild gilt.
        s.add_recognized(1, "Eine Katze", "Die Katze und die Katze", 0);
        assert_eq!(s.places.len(), 1);
        assert!(s.places[0].1.text.starts_with("Die"));
        // Wörter, die nur in der Textebene stehen, behalten ihre Stelle.
        let r = request(&[("it", true), ("seite", true)]);
        let mut s = Search::new(&r);
        s.add(1, "Die IT");
        s.add_recognized(1, "Die IT", "Die 1T mit Seite", 0);
        let texts: Vec<_> = s.places.iter().map(|(_, p)| &*p.text).collect();
        assert_eq!(texts, ["Die IT", "Die 1T mit Seite"]);
        // Ein getrenntes Wort löscht keine Stellen aus anderen Abschnitten.
        let r = request(&[("katze", true)]);
        let mut s = Search::new(&r);
        for (spot, text) in [("A", "Katze"), ("B", "Kat-\nze")] {
            s.at(spot);
            s.add_text(0, text);
        }
        let spots: Vec<_> = s.places.iter().map(|(_, p)| &*p.spot).collect();
        assert_eq!(spots, ["A", "B"]);
    }
}
