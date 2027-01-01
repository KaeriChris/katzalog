//! Vom Bild zum Text: Größe anpassen, erkennen, gedrehte Seiten aufrichten.

use std::io::Cursor;

use image::{
    DynamicImage, GrayImage, ImageDecoder, ImageFormat, ImageReader, Limits, imageops,
    imageops::FilterType,
};

use crate::tesseract::{Recognized, Tesseract};

/// Höchste Kantenlänge eines Bildes.
pub const MAX_SIDE: u32 = 16_384;
/// Höchster Speicher für das Dekodieren.
const MAX_ALLOC: u64 = 400 * 1024 * 1024;
/// Längste Kante, mit der erkannt wird: A4 mit gut 300 dpi.
const LONGEST: u32 = 3600;
/// Kleinere Bilder (Bildschirmfotos) werden vergrößert, sonst ist die Schrift zu klein.
const SMALL: u32 = 1600;
/// Ab dieser Kante wird schlichter verkleinert; das feine Verfahren bräuchte zu viel
/// Speicher.
const HUGE: u32 = 5400;
/// Darunter gilt das Ergebnis als unsicher.
const SURE: i32 = 60;
/// So viele Zeichen braucht ein Ergebnis, damit sich das Drehen lohnt.
const MIN_LETTERS: usize = 20;

/// Dekodiert PNG, JPEG oder WebP, dreht nach der EXIF-Angabe und macht Graustufen
/// daraus. Durchsichtiges wird weiß.
pub fn decode(input: &[u8]) -> Result<GrayImage, String> {
    let format = image::guess_format(input).map_err(|_| "kein Bild".to_owned())?;
    if !matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP
    ) {
        return Err("nur PNG, JPEG und WebP".into());
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    let mut reader = ImageReader::with_format(Cursor::new(input), format);
    reader.limits(limits);
    let bad = |_| "Bild nicht lesbar".to_owned();
    let mut decoder = reader.into_decoder().map_err(bad)?;
    let orientation = decoder.orientation().map_err(bad)?;
    let mut img = DynamicImage::from_decoder(decoder).map_err(bad)?;
    img.apply_orientation(orientation);
    Ok(if img.color().has_alpha() {
        on_white(&img.into_luma_alpha8())
    } else {
        img.into_luma8()
    })
}

fn on_white(img: &image::GrayAlphaImage) -> GrayImage {
    GrayImage::from_fn(img.width(), img.height(), |x, y| {
        let [l, a] = img.get_pixel(x, y).0.map(u32::from);
        let v = (l * a + 255 * (255 - a)) / 255;
        image::Luma([u8::try_from(v).unwrap_or(u8::MAX)])
    })
}

/// Bringt ein Bild auf eine Größe, mit der die Erkennung gut arbeitet.
pub fn fit(img: GrayImage) -> GrayImage {
    let (w, h) = img.dimensions();
    let long = w.max(h);
    if long == 0 {
        return img;
    }
    let target = if long > LONGEST {
        LONGEST
    } else if long < SMALL {
        (long * 3).min(LONGEST)
    } else {
        return img;
    };
    let side = |n: u32| {
        let n = u64::from(n) * u64::from(target) / u64::from(long);
        u32::try_from(n).unwrap_or(target).max(1)
    };
    if long > HUGE {
        imageops::thumbnail(&img, side(w), side(h))
    } else {
        imageops::resize(&img, side(w), side(h), FilterType::CatmullRom)
    }
}

/// Erkennt den Text. Ist das Ergebnis unsicher, liegt die Seite oft quer oder
/// steht auf dem Kopf: Dann zählt die beste der vier Richtungen.
pub fn read(ocr: &mut Tesseract, img: &GrayImage) -> String {
    let Some(first) = look(ocr, img) else {
        return String::new();
    };
    if first.confidence >= SURE || letters(&first.text) < MIN_LETTERS {
        return join_lines(&first.text);
    }
    let mut best = first;
    for turn in [imageops::rotate90, imageops::rotate270, imageops::rotate180] {
        match look(ocr, &turn(img)) {
            Some(r) if r.confidence > best.confidence && letters(&r.text) >= MIN_LETTERS => {
                best = r;
            }
            _ => {}
        }
        if best.confidence >= SURE {
            break;
        }
    }
    join_lines(&best.text)
}

fn look(ocr: &mut Tesseract, img: &GrayImage) -> Option<Recognized> {
    ocr.read(img.as_raw(), img.width(), img.height(), 300)
}

fn letters(text: &str) -> usize {
    text.chars().filter(|c| c.is_alphanumeric()).count()
}

/// Setzt am Zeilenende getrennte Wörter wieder zusammen („Strom-“, „rechnung“).
/// „Strom- und Gaszähler“ bleibt getrennt. Ein weicher Trennstrich (U+00AD) am
/// Zeilenende steht immer mitten im Wort.
pub fn join_lines(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((head, mark)) = rest
        .find(['-', '\u{2010}', '\u{AD}'])
        .and_then(|at| rest.split_at_checked(at))
    {
        let mut tail = mark.chars();
        let mark = tail.next().unwrap_or_default();
        let tail = tail.as_str();
        let next = tail.trim_start();
        let gap = tail.get(..tail.len() - next.len()).unwrap_or_default();
        let word = next.split(|c: char| !c.is_alphanumeric()).next();
        let split = gap.contains(['\n', '\r'])
            && (mark == '\u{AD}'
                || head.chars().next_back().is_some_and(char::is_alphabetic)
                    && next.chars().next().is_some_and(char::is_lowercase)
                    && !matches!(word, Some("und" | "oder" | "bzw" | "and" | "or")));
        out.push_str(head);
        if split {
            rest = next;
        } else {
            out.push(mark);
            rest = tail;
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_words_are_joined() {
        assert_eq!(
            join_lines("Strom-\nrechnung\nE-\nMail 3-\n4"),
            "Stromrechnung\nE-\nMail 3-\n4"
        );
        assert_eq!(
            join_lines("Strom- \n\n rechnung Strom-\nund Gas E-Mail"),
            "Stromrechnung Strom-\nund Gas E-Mail"
        );
        assert_eq!(
            join_lines("Strom-\rrechnung Strom\u{AD}\r\nrechnung A\u{AD}B C\u{2010}D"),
            "Stromrechnung Stromrechnung A\u{AD}B C\u{2010}D"
        );
    }

    #[test]
    fn sizes_suit_the_recognition() {
        let size = |w, h| fit(GrayImage::new(w, h)).dimensions();
        assert_eq!(size(2480, 3508), (2480, 3508));
        assert_eq!(size(7200, 1000), (3600, 500));
        assert_eq!(size(400, 300), (1200, 900));
        assert_eq!(size(0, 0), (0, 0));
        assert_eq!(size(16_000, 1), (3600, 1));
    }

    #[test]
    fn transparent_becomes_white() {
        let img = image::GrayAlphaImage::from_raw(3, 1, vec![0, 0, 0, 255, 100, 255]).unwrap();
        assert_eq!(on_white(&img).as_raw(), &[255, 0, 100]);
    }
}
