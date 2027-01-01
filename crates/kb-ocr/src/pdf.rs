//! PDF: Textebene je Seite, und Seiten mit Bildern zusätzlich als Bild erkennen.

use std::{
    collections::HashSet,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use hayro::{
    PixmapSettings, RenderCache, RenderSettings,
    hayro_interpret::{InterpreterSettings, InterpreterWarning},
    hayro_syntax::{
        Pdf,
        content::{TypedIter, ops::TypedInstruction},
        object::{Array, Dict, Name, Stream, String as PdfString},
        page::{Page, Resources},
    },
    render,
    vello_cpu::color::palette::css::WHITE,
};
use image::GrayImage;
use kb_extract::text;

/// Auflösung zum Erkennen.
const SCALE: f32 = 300.0 / 72.0;
/// Längste Kante beim Rendern in Pixeln.
const LONGEST: f32 = 3600.0;
/// Ab so vielen Pixeln kann ein Bild Text enthalten, der zählt; Logos und Linien
/// bleiben darunter.
const MIN_PIXELS: i64 = 200_000;
/// Mit weniger Zeichen gilt eine Seite als Bild, auch wenn keins zu finden ist.
const MIN_LETTERS: usize = 40;
/// So tief werden verschachtelte Inhalte nach Bildern durchsucht.
const DEPTH: usize = 4;
/// So viele übergeordnete Felder darf ein Formularfeld haben.
const PARENTS: usize = 32;
/// Die Zeichen 0x80 bis 0x9E in PDFDocEncoding.
const SPECIAL: &str = "•†‡…—–ƒ⁄‹›−‰„“”‘’‚™ﬁﬂŁŒŠŸŽıłœšž";
/// Höchstzahl Objekte, die dabei je Seite angesehen werden.
const MAX_OBJECTS: usize = 2000;

/// Geöffnetes PDF. Fehlt es, blieb nur die Textebene lesbar.
pub struct Document(Option<Pdf>);

impl Document {
    /// Öffnet ein PDF zum Rendern.
    pub fn open(input: &[u8]) -> Self {
        Self(Pdf::new(Arc::new(input.to_vec())).ok())
    }

    /// Seiten, die sich rendern lassen.
    pub fn len(&self) -> usize {
        self.0.as_ref().map_or(0, |p| p.pages().len())
    }

    /// Bild der Seite, wenn sie erkannt werden muss; `text` ist ihre Textebene.
    pub fn picture(&self, at: usize, text: &str) -> Picture {
        let Some(page) = self.0.as_ref().and_then(|p| p.pages().get(at)) else {
            return Picture::Broken;
        };
        let letters = text.chars().filter(|c| c.is_alphanumeric()).count();
        if letters >= MIN_LETTERS && !Count::default().has_picture(page) {
            return Picture::NotNeeded;
        }
        draw(page).map_or(Picture::Broken, |(img, whole)| Picture::Read(img, whole))
    }

    /// Ausgefüllte Formularfelder und Kommentare der Seite, je Zeile einer. Sie
    /// stehen nicht in der Textebene. Dazu, ob das alle sind.
    pub fn notes(&self, at: usize) -> (String, bool) {
        let Some(page) = self.0.as_ref().and_then(|p| p.pages().get(at)) else {
            return (String::new(), true);
        };
        let (mut out, mut whole) = (String::new(), true);
        let list = page.raw().get::<Array<'_>>("Annots");
        let list = list.iter().flat_map(Array::filter_iter::<Dict<'_>>);
        for (n, note) in list.enumerate() {
            if n >= MAX_OBJECTS || out.len() > text::MAX_TEXT {
                return (out, false);
            }
            if let Some(s) = note.get::<PdfString<'_>>("Contents") {
                push(&mut out, &s);
            }
            whole &= field(note, &mut out);
        }
        (out, whole)
    }
}

/// Wert eines Formularfelds. Er darf auch an einem übergeordneten Feld stehen.
/// `false`, wenn etwas davon fehlt.
fn field(mut at: Dict<'_>, out: &mut String) -> bool {
    let (mut values, mut options) = (None, None);
    let mut whole = true;
    for _ in 0..PARENTS {
        if values.is_none() {
            values = value(&at, &mut whole);
        }
        options = options.or_else(|| at.get::<Array<'_>>("Opt"));
        if let Some(parent) = at.get::<Dict<'_>>("Parent") {
            at = parent;
            continue;
        }
        let values = values.unwrap_or_default();
        for v in &values {
            push(out, v);
        }
        // Bei einer Auswahl steht im Wert oft ein Kürzel. Zu sehen ist der Text dazu.
        let options = options.iter().flat_map(Array::filter_iter::<Array<'_>>);
        for (n, option) in options.enumerate() {
            if n >= MAX_OBJECTS {
                return values.is_empty() && whole;
            }
            let mut pair = option.filter_iter::<PdfString<'_>>();
            if let (Some(short), Some(shown)) = (pair.next(), pair.next())
                && values.contains(&*short)
            {
                push(out, &shown);
            }
        }
        return whole;
    }
    false
}

/// Der Wert an genau dieser Stelle: ein Text, mehrere oder ein Datenstrom.
fn value(at: &Dict<'_>, whole: &mut bool) -> Option<HashSet<Vec<u8>>> {
    if let Some(s) = at.get::<PdfString<'_>>("V") {
        return Some(HashSet::from([s.to_vec()]));
    }
    if let Some(list) = at.get::<Array<'_>>("V") {
        let mut list = list.filter_iter::<PdfString<'_>>();
        let values = list.by_ref().take(MAX_OBJECTS).map(|s| s.to_vec());
        let values = values.collect();
        *whole &= list.next().is_none();
        return Some(values);
    }
    let text = at.get::<Stream<'_>>("V")?.decoded();
    *whole &= text.is_ok();
    Some(text.iter().map(|s| s.to_vec()).collect())
}

fn push(out: &mut String, raw: &[u8]) {
    let marked = [&b"\xFE\xFF"[..], b"\xFF\xFE"]
        .iter()
        .any(|m| raw.starts_with(m));
    if marked || std::str::from_utf8(raw).is_ok() {
        out.push_str(&text::decode(raw));
    } else {
        // PDFDocEncoding: wie Latin-1, bis auf diesen Abschnitt.
        out.extend(raw.iter().map(|b| match b {
            0x80..=0x9E => SPECIAL.chars().nth(usize::from(b - 0x80)).unwrap_or(' '),
            0xA0 => '€',
            b => char::from(*b),
        }));
    }
    out.push('\n');
}

/// Was von einer Seite als Bild zu lesen ist.
pub enum Picture {
    /// Die Textebene genügt.
    NotNeeded,
    /// Dieses Bild, und ob alles darauf zu sehen ist. Sonst fehlt ein Bild der Seite.
    Read(GrayImage, bool),
    /// Die Seite lässt sich nicht darstellen.
    Broken,
}

/// Zählt die Bildpunkte einer Seite. Scanner zerlegen Seiten gern in Streifen,
/// deshalb zählen alle Bilder zusammen.
#[derive(Default)]
struct Count {
    pixels: i64,
    objects: usize,
}

impl Count {
    fn has_picture(mut self, page: &Page<'_>) -> bool {
        self.inline(page.typed_operations());
        self.listed(page.resources(), DEPTH);
        self.enough()
    }

    /// Auch wahr, wenn es zu viel zum Zählen ist: lieber erkennen als übersehen.
    fn enough(&self) -> bool {
        self.pixels >= MIN_PIXELS || self.objects > MAX_OBJECTS
    }

    fn add(&mut self, image: &Dict<'_>) {
        let side = |long: &str, short: &str| {
            let n = image.get::<i64>(long).or_else(|| image.get::<i64>(short));
            n.unwrap_or(0).clamp(0, 1 << 20)
        };
        self.pixels += side("Width", "W") * side("Height", "H");
    }

    /// Bilder mitten in den Zeichenbefehlen.
    fn inline(&mut self, mut operations: TypedIter<'_>) {
        while let Some(op) = operations.next() {
            if let TypedInstruction::InlineImage(i) = op {
                self.add(i.0.dict());
                if self.enough() {
                    return;
                }
            }
        }
    }

    /// Bilder in der Objektliste, auch in verschachtelten Inhalten.
    fn listed(&mut self, r: &Resources<'_>, depth: usize) {
        for key in r.x_objects.keys() {
            self.objects += 1;
            if self.enough() {
                return;
            }
            let Some(object) = r.x_objects.get::<Stream<'_>>(&*key) else {
                continue;
            };
            let dict = object.dict();
            self.add(dict);
            if depth == 0
                || dict
                    .get::<Name<'_>>("Subtype")
                    .is_none_or(|n| &*n != b"Form")
            {
                continue;
            }
            if let Ok(content) = object.decoded() {
                self.inline(TypedIter::new(&content));
            }
            if let Some(inner) = dict.get::<Dict<'_>>("Resources") {
                self.listed(&Resources::new(inner), depth - 1);
            }
        }
    }
}

fn draw(page: &Page<'_>) -> Option<(GrayImage, bool)> {
    let (w, h) = page.render_dimensions();
    if !(w >= 1.0 && h >= 1.0) {
        return None;
    }
    let scale = SCALE.min(LONGEST / w.max(h));
    // Ein schmaler Streifen hätte sonst keine Pixel.
    if w * scale < 1.0 || h * scale < 1.0 {
        return None;
    }
    let target = PixmapSettings {
        x_scale: scale,
        y_scale: scale,
        bg_color: WHITE,
    };
    let broken = Arc::new(AtomicBool::new(false));
    let seen = broken.clone();
    let settings = InterpreterSettings {
        warning_sink: Arc::new(move |w| {
            if matches!(w, InterpreterWarning::ImageDecodeFailure) {
                seen.store(true, Ordering::Relaxed);
            }
        }),
        ..InterpreterSettings::default()
    };
    let pixels = render(
        page,
        &RenderCache::new(),
        &settings,
        &RenderSettings::default(),
        &target,
    );
    let (w, h) = (u32::from(pixels.width()), u32::from(pixels.height()));
    // Auf weißem Grund ist alles deckend, vormultiplizierte Werte sind also die echten.
    let gray = pixels
        .data_as_u8_slice()
        .as_chunks::<4>()
        .0
        .iter()
        .map(|&[r, g, b, _]| {
            let [r, g, b] = [r, g, b].map(u32::from);
            u8::try_from((r * 299 + g * 587 + b * 114) / 1000).unwrap_or(u8::MAX)
        });
    let whole = !broken.load(Ordering::Relaxed);
    GrayImage::from_raw(w, h, gray.collect()).map(|img| (img, whole))
}
