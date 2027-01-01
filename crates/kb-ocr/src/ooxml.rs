//! Word und Excel ab 2007 (.docx, .xlsx und ihre Vorlagen): ZIP mit XML darin.
//!
//! Gelesen wird, was die Verweise zwischen den Teilen nennen. Kommentare, Kopf- und
//! Fußzeilen, ausgeblendete Blätter, gelöschter Text der Änderungsverfolgung, Formeln
//! und Makros zählen nicht.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    io::{BufRead, BufReader, Cursor, Read},
    time::Instant,
};

use quick_xml::{
    XmlVersion,
    events::{BytesRef, BytesStart, Event},
};

use crate::{
    cells::{Format, Rows},
    office::Sink,
};

/// So viel Text geht auf einmal weiter.
const CHUNK: usize = 1024 * 1024;
/// Größtes Bild.
const MAX_PICTURE: u64 = 100 * 1024 * 1024;
/// Höchstens so viel Text haben alle mehrfach benutzten Zellen zusammen.
const MAX_SHARED: usize = 200 * 1024 * 1024;
/// Höchstzahl Teile, die angesehen werden.
const MAX_PARTS: usize = 20_000;

/// Hier steht doppelter, gelöschter oder gar kein Text.
const SKIP: [&str; 5] = ["Fallback", "del", "moveFrom", "rPh", "tabs"];

/// Verweis auf einen anderen Teil.
struct Link {
    id: String,
    /// Letztes Stück der Art, etwa `footer`.
    kind: String,
    path: String,
}

struct Package<'a> {
    zip: zip::ZipArchive<Cursor<&'a [u8]>>,
    /// Nummer je Pfad, klein geschrieben: Manche Programme nehmen es nicht genau.
    names: HashMap<String, usize>,
    until: Instant,
    /// Waren Verweise nicht lesbar? Dann fehlen vielleicht ganze Teile.
    broken: bool,
}

fn key(path: &str) -> String {
    path.trim_start_matches('/')
        .replace('\\', "/")
        .to_lowercase()
}

impl<'a> Package<'a> {
    fn open(input: &'a [u8], until: Instant) -> Result<Self, String> {
        let zip = zip::ZipArchive::new(Cursor::new(input)).map_err(|_| "ZIP nicht lesbar")?;
        let names = (0..zip.len())
            .filter_map(|i| Some((key(&zip.name_for_index(i)?.ok()?), i)))
            .collect();
        Ok(Self {
            zip,
            names,
            until,
            broken: false,
        })
    }

    fn part(&mut self, path: &str) -> Option<impl BufRead + use<'_, 'a>> {
        let at = *self.names.get(&key(path))?;
        Some(BufReader::new(self.zip.by_index(at).ok()?))
    }

    /// Verweise eines Teils, der leere Pfad steht für die ganze Datei.
    fn links(&mut self, path: &str) -> Vec<Link> {
        let until = self.until;
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
        let path = format!("{dir}/_rels/{name}.rels");
        // Viele Teile verweisen auf nichts.
        if !self.names.contains_key(&key(&path)) {
            return Vec::new();
        }
        let Some(part) = self.part(&path) else {
            self.broken = true;
            return Vec::new();
        };
        let mut links = Vec::new();
        // Was bis zu einem Fehler da war, zählt.
        let read = walk(part, until, |e| {
            if let Event::Start(s) | Event::Empty(s) = &e
                && s.local_name().into_inner() == "Relationship"
                && attribute(s, "TargetMode").as_deref() != Some("External")
                && let (Some(kind), Some(target)) = (attribute(s, "Type"), attribute(s, "Target"))
            {
                links.push(Link {
                    id: attribute(s, "Id").unwrap_or_default(),
                    kind: kind.rsplit('/').next().unwrap_or_default().to_owned(),
                    path: resolve(dir, &target),
                });
            }
            links.len() < MAX_PARTS
        });
        self.broken |= read.is_err();
        links
    }
}

/// Pfad eines Verweises aus dem Ordner `dir`.
fn resolve(dir: &str, target: &str) -> String {
    let all = match target.strip_prefix('/') {
        Some(t) => t.to_owned(),
        None => format!("{dir}/{target}"),
    };
    let mut path = Vec::new();
    for step in all.split('/') {
        match step {
            "" | "." => {}
            ".." => drop(path.pop()),
            s => path.push(s),
        }
    }
    path.join("/")
}

/// Geht durch das XML, solange `f` mag und Zeit ist.
fn walk(
    xml: impl BufRead,
    until: Instant,
    mut f: impl FnMut(Event<'_>) -> bool,
) -> Result<(), String> {
    let mut reader = quick_xml::Reader::from_reader(xml);
    reader.config_mut().allow_dangling_amp = true;
    let mut buf = Vec::new();
    for n in 0u64.. {
        if n.is_multiple_of(4096) && Instant::now() >= until {
            return Err("Zeit um".into());
        }
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => return Ok(()),
            Ok(e) => {
                if !f(e) {
                    return Ok(());
                }
            }
            Err(_) => return Err("XML kaputt".into()),
        }
    }
    Ok(())
}

/// Wert eines Attributs, ohne auf sein Kürzel davor zu achten.
fn attribute(s: &BytesStart<'_>, name: &str) -> Option<String> {
    let mut all = s.attributes();
    let mut all = all.with_checks(false).flatten();
    let found = all.find(|a| a.key.local_name().into_inner() == name)?;
    let value = found.normalized_value(XmlVersion::Implicit1_0).ok()?;
    Some(value.into_owned())
}

/// `&amp;` und `&#252;`.
fn reference(r: &BytesRef<'_>, out: &mut String) {
    if let Ok(Some(c)) = r.resolve_char_ref() {
        out.push(c);
        return;
    }
    out.push_str(match &*r.xml10_content() {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        _ => " ",
    });
}

/// Überspringt Teile, in denen nichts zu lesen ist. Wahr, solange das so ist.
#[derive(Default)]
struct Skip(usize);

impl Skip {
    fn covers(&mut self, e: &Event<'_>) -> bool {
        match e {
            Event::Start(s) if self.0 > 0 || SKIP.contains(&s.local_name().into_inner()) => {
                self.0 += 1;
            }
            Event::End(_) if self.0 > 0 => {
                self.0 -= 1;
                return true;
            }
            _ => {}
        }
        self.0 > 0
    }
}

pub fn read(input: &[u8], out: &mut impl Sink) -> Result<(), String> {
    let mut file = Package::open(input, out.until())?;
    let root = file.links("").into_iter();
    let mut main = root.filter(|l| l.kind == "officeDocument").map(|l| l.path);
    let main = main.next().ok_or("kein Office-Dokument")?;
    let mut kind = String::new();
    let part = file.part(&main).ok_or("Hauptteil fehlt")?;
    walk(part, out.until(), |e| {
        if let Event::Start(s) = e {
            s.local_name().into_inner().clone_into(&mut kind);
        }
        kind.is_empty()
    })?;
    match kind.as_str() {
        "document" => word(&mut file, main, out),
        "workbook" => excel(&mut file, &main, out),
        _ => Err("weder Word noch Excel".into()),
    }
}

/// Liest, was an einem Teil hängt: Fußnoten, Textfelder, Diagramme, Bilder.
struct Rest {
    seen: HashSet<String>,
    /// Ort und Pfad. Bilder kommen zuletzt, sie dauern am längsten.
    pictures: Vec<(String, String)>,
    /// Was in Zeichnungen und Diagrammen zu lesen ist. In Excel stehen die Zahlen
    /// eines Diagramms schon in der Tabelle.
    tags: &'static [&'static str],
}

impl Rest {
    fn new(tags: &'static [&'static str]) -> Self {
        Self {
            seen: HashSet::new(),
            pictures: Vec::new(),
            tags,
        }
    }

    /// `spot` ist der Ort von `from`, leer bei Word. `shown` nennt die Bilder darin.
    fn follow(
        &mut self,
        file: &mut Package<'_>,
        from: String,
        shown: Vec<String>,
        spot: &str,
        out: &mut impl Sink,
    ) {
        let place = |name: &str| {
            if spot.is_empty() {
                name.to_owned()
            } else {
                format!("{spot}, {name}")
            }
        };
        let mut todo = VecDeque::from([(from, shown)]);
        while let Some((path, shown)) = todo.pop_front() {
            let from_chart = path.contains("/charts/");
            let links = file.links(&path);
            let image = |id: &String| links.iter().find(|l| l.kind == "image" && l.id == *id);
            for link in shown.iter().filter_map(image) {
                if self.seen.insert(key(&link.path)) {
                    self.pictures.push((place("Bild"), link.path.clone()));
                }
            }
            for link in links {
                if out.late() || self.seen.len() >= MAX_PARTS {
                    return out.missing();
                }
                let name = match link.kind.as_str() {
                    "footnotes" => "Fußnote",
                    "endnotes" => "Endnote",
                    "chart" | "chartEx" => "Diagramm",
                    "drawing" | "diagramData" => "Zeichnung",
                    // Die Zahlen eines Diagramms stehen auch in ihm selbst.
                    "package" if from_chart => continue,
                    // Eingebettete Dateien.
                    "package" | "oleObject" | "aFChunk" | "subDocument" => {
                        out.missing();
                        continue;
                    }
                    _ => continue,
                };
                if !self.seen.insert(key(&link.path)) {
                    continue;
                }
                out.place(&place(name));
                let shown = match file.part(&link.path) {
                    Some(part) => read_text(part, self.tags, out),
                    None => {
                        out.missing();
                        continue;
                    }
                };
                todo.push_back((link.path, shown));
            }
        }
    }

    fn show_pictures(self, file: &mut Package<'_>, out: &mut impl Sink) {
        for (spot, path) in self.pictures {
            let mut data = Vec::new();
            let read = file
                .part(&path)
                .map(|p| p.take(MAX_PICTURE).read_to_end(&mut data));
            if out.late() || !matches!(read, Some(Ok(_))) {
                out.missing();
                continue;
            }
            out.place(&spot);
            if !out.picture(&data) {
                break;
            }
        }
        if file.broken {
            out.missing();
        }
    }
}

fn word(file: &mut Package<'_>, main: String, out: &mut impl Sink) -> Result<(), String> {
    out.place("");
    let part = file.part(&main).ok_or("Hauptteil fehlt")?;
    let shown = read_text(part, &["t"], out);
    let mut rest = Rest::new(&["t", "v"]);
    rest.follow(file, main, shown, "", out);
    rest.show_pictures(file, out);
    Ok(())
}

/// Text in Word, Zeichnungen und Diagrammen: alles, was direkt in einem der `tags`
/// steht. Gibt ihn in Abschnitten weiter und nennt die Bilder, in ihrer Reihenfolge.
fn read_text(xml: impl BufRead, tags: &[&str], out: &mut impl Sink) -> Vec<String> {
    let mut pictures = Vec::new();
    let (mut text, mut skip, mut inside) = (String::new(), Skip::default(), false);
    let read = walk(xml, out.until(), |e| {
        if skip.covers(&e) {
            return true;
        }
        if let Event::Start(s) | Event::Empty(s) = &e
            && pictures.len() < MAX_PARTS
        {
            pictures.extend(match s.local_name().into_inner() {
                "blip" => attribute(s, "embed"),
                "imagedata" => attribute(s, "id"),
                _ => None,
            });
        }
        match e {
            Event::Start(s) => {
                inside = tags.contains(&s.local_name().into_inner());
            }
            Event::Empty(s) => match s.local_name().into_inner() {
                "tab" => text.push('\t'),
                "br" | "cr" => text.push('\n'),
                "noBreakHyphen" => text.push('-'),
                _ => {}
            },
            Event::Text(t) if inside => text.push_str(&t.xml10_content()),
            Event::CData(t) if inside => text.push_str(&t.xml10_content()),
            Event::GeneralRef(r) if inside => reference(&r, &mut text),
            Event::End(end) => {
                inside = false;
                match end.local_name().into_inner() {
                    "p" => text.push('\n'),
                    "tc" | "v" => text.push('\t'),
                    _ => {}
                }
                // Nur nach ganzen Absätzen, damit kein Wort zerreißt.
                if text.len() >= CHUNK && text.ends_with('\n') {
                    out.text(&std::mem::take(&mut text));
                }
            }
            _ => {}
        }
        true
    });
    out.text(&text);
    if read.is_err() {
        out.missing();
    }
    pictures
}

fn excel(file: &mut Package<'_>, main: &str, out: &mut impl Sink) -> Result<(), String> {
    let (mut sheets, mut mac) = (Vec::new(), false);
    let part = file.part(main).ok_or("Hauptteil fehlt")?;
    walk(part, out.until(), |e| {
        if let Event::Start(s) | Event::Empty(s) = &e {
            match s.local_name().into_inner() {
                "sheet" if attribute(s, "state").is_none_or(|s| s == "visible") => {
                    let name = attribute(s, "name").unwrap_or_default();
                    sheets.push((name, attribute(s, "id").unwrap_or_default()));
                }
                "workbookPr" => {
                    mac = matches!(attribute(s, "date1904").as_deref(), Some("1" | "true"));
                }
                _ => {}
            }
        }
        sheets.len() < MAX_PARTS
    })?;
    let links = file.links(main);
    let path = |kind: &str| links.iter().find(|l| l.kind == kind).map(|l| &*l.path);
    let mut book = Book {
        mac,
        shared: Vec::new(),
        formats: Vec::new(),
    };
    if let Some(path) = path("sharedStrings") {
        match file.part(path) {
            Some(part) => book.read_shared(part, out),
            None => out.missing(),
        }
    }
    if let Some(path) = path("styles") {
        match file.part(path) {
            Some(part) => book.read_styles(part, out),
            None => out.missing(),
        }
    }
    let mut rest = Rest::new(&["t"]);
    let mut pages = Vec::new();
    for (name, id) in sheets {
        let spot = format!("Tabelle „{name}“");
        out.place(&spot);
        out.text(&name);
        let Some(link) = links.iter().find(|l| l.id == id) else {
            out.missing();
            continue;
        };
        // Diagrammblätter haben keine Zellen, nur ihren Anhang.
        if link.kind == "worksheet" {
            match file.part(&link.path) {
                Some(part) => book.read_sheet(part, out),
                None => out.missing(),
            }
        }
        pages.push((link.path.clone(), spot));
    }
    for (path, spot) in pages {
        rest.follow(file, path, Vec::new(), &spot, out);
    }
    rest.show_pictures(file, out);
    Ok(())
}

struct Book {
    mac: bool,
    /// Texte, auf die Zellen mit einer Nummer verweisen.
    shared: Vec<Box<str>>,
    /// Zahlenformat je Zellstil.
    formats: Vec<Format>,
}

impl Book {
    fn read_shared(&mut self, xml: impl BufRead, out: &mut impl Sink) {
        let (mut skip, mut text, mut inside) = (Skip::default(), String::new(), false);
        let (mut total, mut full) = (0, false);
        let read = walk(xml, out.until(), |e| {
            if skip.covers(&e) {
                return true;
            }
            match e {
                Event::Start(s) => inside = s.local_name().into_inner() == "t",
                Event::Text(t) if inside => text.push_str(&t.xml10_content()),
                Event::CData(t) if inside => text.push_str(&t.xml10_content()),
                Event::GeneralRef(r) if inside => reference(&r, &mut text),
                // Leere Texte zählen mit, sonst stimmen die Nummern nicht.
                Event::Empty(s) if s.local_name().into_inner() == "si" => {
                    self.shared.push("".into());
                }
                Event::End(end) => {
                    inside = false;
                    if end.local_name().into_inner() == "si" {
                        total += text.len() + size_of::<Box<str>>();
                        self.shared.push(std::mem::take(&mut text).into());
                        full = total > MAX_SHARED;
                    }
                }
                _ => {}
            }
            !full
        });
        if full || read.is_err() {
            out.missing();
        }
    }

    fn read_styles(&mut self, xml: impl BufRead, out: &mut impl Sink) {
        let (mut own, mut inside) = (HashMap::new(), false);
        let read = walk(xml, out.until(), |e| {
            match &e {
                Event::Start(s) | Event::Empty(s) => {
                    let id = || attribute(s, "numFmtId").and_then(|i| i.parse::<u32>().ok());
                    match s.local_name().into_inner() {
                        "numFmt" => {
                            if let (Some(id), Some(code)) = (id(), attribute(s, "formatCode")) {
                                own.insert(id, Format::parse(&code));
                            }
                        }
                        "cellXfs" => inside = true,
                        "xf" if inside => {
                            let id = id().unwrap_or(0);
                            let format = own.get(&id).copied();
                            self.formats
                                .push(format.unwrap_or_else(|| Format::builtin(id)));
                        }
                        _ => {}
                    }
                }
                Event::End(end) if end.local_name().into_inner() == "cellXfs" => inside = false,
                _ => {}
            }
            self.formats.len() < MAX_PARTS * 10
        });
        if read.is_err() {
            out.missing();
        }
    }

    fn read_sheet(&self, xml: impl BufRead, out: &mut impl Sink) {
        let (mut rows, mut skip, mut text) = (Rows::default(), Skip::default(), String::new());
        let (mut kind, mut style, mut inside) = (String::new(), 0, false);
        let read = walk(xml, out.until(), |e| {
            if skip.covers(&e) {
                return true;
            }
            match e {
                Event::Start(s) => match s.local_name().into_inner() {
                    "c" => {
                        kind = attribute(&s, "t").unwrap_or_default();
                        let s = attribute(&s, "s").and_then(|s| s.parse().ok());
                        style = s.unwrap_or(0);
                        text.clear();
                    }
                    "v" | "t" => inside = true,
                    _ => {}
                },
                Event::Text(t) if inside => text.push_str(&t.xml10_content()),
                Event::CData(t) if inside => text.push_str(&t.xml10_content()),
                Event::GeneralRef(r) if inside => reference(&r, &mut text),
                Event::End(end) => {
                    inside = false;
                    match end.local_name().into_inner() {
                        "c" => {
                            self.cell(&kind, style, &text, &mut rows);
                            text.clear();
                        }
                        "row" => {
                            if let Some(full) = rows.end_row() {
                                give(&full, out);
                            }
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
            true
        });
        give(&rows, out);
        if read.is_err() {
            out.missing();
        }
    }

    fn cell(&self, kind: &str, style: usize, text: &str, rows: &mut Rows) {
        match kind {
            "s" => {
                let at = text.trim().parse::<usize>().ok();
                rows.text(at.and_then(|i| self.shared.get(i)).map_or("", |s| s));
            }
            "b" => rows.text(truth(text.trim() == "1")),
            // Fehler wie #NV.
            "e" => {}
            "" | "n" => match text.trim().parse() {
                Ok(v) => {
                    let format = self.formats.get(style).copied();
                    rows.number(v, format.unwrap_or_default(), self.mac);
                }
                Err(_) => rows.text(text),
            },
            _ => rows.text(text),
        }
    }
}

/// So zeigt ein deutsches Excel Ja und Nein.
pub fn truth(yes: bool) -> &'static str {
    if yes { "WAHR" } else { "FALSCH" }
}

/// Gibt Zeilen in allen Schreibweisen weiter.
pub fn give(rows: &Rows, out: &mut impl Sink) {
    out.text(rows.shown());
    for other in rows.others() {
        out.again(other);
    }
}

#[cfg(test)]
pub mod tests {
    use std::io::Write;

    use super::*;
    use crate::office::tests::Seen;

    pub fn zip(parts: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data) in parts {
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file(*name, options).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn links(list: &[(&str, &str)]) -> Vec<u8> {
        let all = list.iter().enumerate().map(|(i, (kind, target))| {
            format!("<Relationship Id=\"r{i}\" Type=\"http://x/{kind}\" Target=\"{target}\"/>")
        });
        format!("<Relationships>{}</Relationships>", all.collect::<String>()).into_bytes()
    }

    fn seen(parts: &[(&str, &[u8])]) -> Seen {
        let mut seen = Seen::default();
        read(&zip(parts), &mut seen).unwrap();
        seen
    }

    #[test]
    fn word_reads_all_parts_once() {
        let body = "<w:document xmlns:w=\"w\"><w:body>\
            <w:p><w:pPr><w:tabs><w:tab w:val=\"left\"/></w:tabs></w:pPr>\
            <w:r><w:t>Strom</w:t></w:r><w:r><w:t>rechnung &amp; M&#252;ll</w:t><w:tab/></w:r></w:p>\
            <w:p><w:del><w:r><w:delText>weg</w:delText><w:t>weg</w:t></w:r></w:del>\
            <mc:AlternateContent><mc:Choice><w:t>Kasten</w:t></mc:Choice>\
            <mc:Fallback><w:t>Kasten</w:t></mc:Fallback></mc:AlternateContent>\
            <w:instrText>PAGE</w:instrText><a:blip r:embed=\"r6\"/><a:blip r:embed=\"r2\"/></w:p></w:body></w:document>";
        let p = |t: &str| format!("<w:hdr><w:p><w:r><w:t>{t}</w:t></w:r></w:p></w:hdr>");
        let chart = b"<c:chart><a:p><a:t>Titel</a:t></a:p><c:v>12.5</c:v></c:chart>";
        let parts = [
            (
                "_rels/.rels",
                links(&[("officeDocument", "word/document.xml")]),
            ),
            ("word/document.xml", body.into()),
            (
                "word/_rels/document.xml.rels",
                links(&[
                    ("header", "header1.xml"),
                    ("header", "/word/header2.xml"),
                    ("image", "media/a.png"),
                    ("comments", "../word/Comments.xml"),
                    ("chart", "charts/chart1.xml"),
                    ("footnotes", "footnotes.xml"),
                    ("image", "media/b.png"),
                    ("image", "media/ungenutzt.png"),
                ]),
            ),
            ("word/header1.xml", p("Briefkopf").into()),
            ("word/header2.xml", p("Briefkopf").into()),
            ("word/comments.xml", p("Notiz").into()),
            ("word/charts/chart1.xml", chart.to_vec()),
            (
                "word/charts/_rels/chart1.xml.rels",
                links(&[("package", "../embeddings/a.xlsx")]),
            ),
            ("word/footnotes.xml", p("Quelle").into()),
            ("word/media/a.png", b"A".to_vec()),
            ("word/media/b.png", b"B".to_vec()),
        ];
        let mut parts: Vec<_> = parts.iter().map(|(n, d)| (*n, &d[..])).collect();
        let s = seen(&parts);
        let text = |spot: &str, text: &str| (spot.to_owned(), text.to_owned());
        assert_eq!(
            s.texts,
            [
                text("", "Stromrechnung & Müll\t\nKasten\n"),
                text("Diagramm", "Titel\n12.5\t"),
                text("Fußnote", "Quelle\n"),
            ]
        );
        // In der Reihenfolge des Textes.
        assert_eq!(
            s.pictures,
            [text("Bild", "B"), text("Bild", "A")].map(|(s, t)| (s, t.into()))
        );
        assert!(!s.missing);
        // Eine eingebettete Datei oder ein fehlender Teil fällt auf.
        parts.retain(|(n, _)| *n != "word/footnotes.xml");
        assert!(seen(&parts).missing);
    }

    #[test]
    fn excel_shows_cells_like_excel() {
        let sheet = "<worksheet><sheetData>\
            <row><c t=\"s\"><v>1</v></c><c s=\"1\"><v>45723</v></c><c s=\"2\"><v>1234.5</v></c></row>\
            <row><c t=\"inlineStr\"><is><t>direkt</t></is></c><c t=\"b\"><v>1</v></c>\
            <c t=\"str\"><f>A1&amp;\"x\"</f><v>Ergebnis</v></c><c t=\"e\"><v>#N/A</v></c></row></sheetData>\
            <headerFooter><oddHeader>&amp;L&amp;\"Arial,Fett\"&amp;12Geheim &amp;P</oddHeader></headerFooter>\
            </worksheet>";
        let book = "<workbook><workbookPr/><sheets>\
            <sheet name=\"Kosten &amp; mehr\" r:id=\"r0\"/>\
            <sheet name=\"Weg\" state=\"hidden\" r:id=\"r0\"/></sheets></workbook>";
        let styles = "<styleSheet><numFmts><numFmt numFmtId=\"164\" formatCode=\"#,##0.00\\ &quot;€&quot;\"/>\
            </numFmts><cellStyleXfs><xf numFmtId=\"9\"/></cellStyleXfs>\
            <cellXfs><xf numFmtId=\"0\"/><xf numFmtId=\"14\"/><xf numFmtId=\"164\"/></cellXfs></styleSheet>";
        let strings =
            "<sst><si/><si><r><t>Zähler</t></r><r><t>stand</t></r><rPh><t>x</t></rPh></si></sst>";
        let parts = [
            (
                "_rels/.rels",
                links(&[("officeDocument", "/xl/workbook.xml")]),
            ),
            ("xl/workbook.xml", book.into()),
            (
                "xl/_rels/workbook.xml.rels",
                links(&[
                    ("worksheet", "worksheets/sheet1.xml"),
                    ("sharedStrings", "sharedStrings.xml"),
                    ("styles", "styles.xml"),
                ]),
            ),
            ("xl/worksheets/sheet1.xml", sheet.into()),
            (
                "xl/worksheets/_rels/sheet1.xml.rels",
                links(&[("comments", "../comments1.xml")]),
            ),
            (
                "xl/comments1.xml",
                b"<comments><comment><text><r><t>Anmerkung</t></r></text></comment></comments>"
                    .to_vec(),
            ),
            ("xl/sharedStrings.xml", strings.into()),
            ("xl/styles.xml", styles.into()),
        ];
        let parts: Vec<_> = parts.iter().map(|(n, d)| (*n, &d[..])).collect();
        let s = seen(&parts);
        let spot = "Tabelle „Kosten & mehr“";
        let [name, cells] = &s.texts[..] else {
            panic!("{s:?}")
        };
        assert_eq!(name, &(spot.to_owned(), "Kosten & mehr".to_owned()));
        assert_eq!(
            cells.1,
            "Zählerstand\t07.03.2025\t1.234,50\t\ndirekt\tWAHR\tErgebnis\t\n"
        );
        assert!(s.again.contains("7. März 2025\t1234,5\t"), "{}", s.again);
        assert!(!s.missing);
    }

    #[test]
    fn pictures_and_damaged_links_in_excel() {
        let root = links(&[("officeDocument", "b.xml")]);
        let book = b"<workbook><sheets><sheet name=\"A\" r:id=\"r0\"/></sheets></workbook>";
        let drawing = b"<d><a:p><a:t>Kasten</a:t></a:p><a:blip r:embed=\"r0\"/></d>";
        let good = [
            ("_rels/.rels", root),
            ("b.xml", book.to_vec()),
            ("_rels/b.xml.rels", links(&[("worksheet", "s.xml")])),
            ("s.xml", b"<worksheet/>".to_vec()),
            ("_rels/s.xml.rels", links(&[("drawing", "d.xml")])),
            ("d.xml", drawing.to_vec()),
            ("_rels/d.xml.rels", links(&[("image", "i.png")])),
            ("i.png", b"PNG".to_vec()),
        ];
        let seen = |parts: &[(&str, Vec<u8>)]| {
            let parts: Vec<_> = parts.iter().map(|(n, d)| (*n, &d[..])).collect();
            seen(&parts)
        };
        let s = seen(&good);
        assert_eq!(s.pictures[0].0, "Tabelle „A“, Bild", "{s:?}");
        assert!(s.texts.iter().any(|(_, t)| t.contains("Kasten")), "{s:?}");
        let mut bad = good;
        bad[4].1 = b"<Relationships><Relationship></x>".to_vec();
        assert!(seen(&bad).missing);
        bad[2].1 = links(&[("worksheet", "s.xml"), ("sharedStrings", "weg.xml")]);
        bad[4].1 = links(&[]);
        assert!(seen(&bad).missing);
    }

    #[test]
    fn broken_packages_end_cleanly() {
        let read = |parts: &[(&str, &[u8])]| read(&zip(parts), &mut Seen::default());
        assert!(read(&[("a.txt", b"x")]).is_err());
        let rels = links(&[("officeDocument", "main.xml")]);
        assert!(read(&[("_rels/.rels", &rels)]).is_err());
        let main: &[u8] = b"<p:presentation></p:presentation>";
        assert!(read(&[("_rels/.rels", &rels), ("main.xml", main)]).is_err());
        // Mitten im Text abgebrochen: Was da ist, zählt.
        let main: &[u8] = b"<w:document><w:p><w:t>Anfang</w:t></w:p><w:p>&";
        let s = seen(&[("_rels/.rels", &rels), ("main.xml", main)]);
        assert!(s.missing || s.texts[0].1.starts_with("Anfang"), "{s:?}");
    }

    #[test]
    fn paths_are_resolved() {
        assert_eq!(resolve("word/charts", "../media/a.png"), "word/media/a.png");
        assert_eq!(resolve("word", "/xl/./b.xml"), "xl/b.xml");
        assert_eq!(resolve("", "../../a"), "a");
    }
}
