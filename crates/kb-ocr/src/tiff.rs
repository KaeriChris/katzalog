//! TIFF, auch mehrseitig, als Graustufenbilder. Farbpaletten und Fax-Kompression der
//! Gruppe 3 kennt die Bibliothek nicht, solche Seiten gelten als nicht lesbar.

use std::io::Cursor;

use image::{DynamicImage, GrayImage, metadata::Orientation};
use tiff::{
    ColorType,
    decoder::{Decoder, DecodingResult},
    tags::Tag,
};

use crate::scan::MAX_SIDE;

/// Mehr Bildpunkte passen nicht in den Speicher.
const MAX_PIXELS: u64 = 200_000_000;
/// So viele Seiten werden höchstens angesehen.
const MAX_PAGES: u32 = 10_000;

/// Die Kennungen am Anfang: beide Byte-Reihenfolgen, klassisch und BigTIFF.
const MAGIC: [&[u8]; 4] = [b"II*\0", b"MM\0*", b"II+\0", b"MM\0+"];

pub fn is_tiff(input: &[u8]) -> bool {
    MAGIC.iter().any(|m| input.starts_with(m))
}

/// Geöffnetes TIFF.
pub struct Pages<'a> {
    decoder: Decoder<Cursor<&'a [u8]>>,
    first: bool,
    /// Ließen sich alle Seiten finden?
    pub whole: bool,
    /// Zahl der Seiten, ohne Vorschaubilder.
    pub count: u32,
}

impl<'a> Pages<'a> {
    pub fn open(input: &'a [u8]) -> Result<Self, String> {
        let open = || Decoder::new(Cursor::new(input)).map_err(|_| "TIFF nicht lesbar".to_owned());
        let mut all = Self {
            decoder: open()?,
            first: true,
            whole: true,
            count: 0,
        };
        let mut count = 0;
        while all.step() {
            count += 1;
            if count >= MAX_PAGES {
                all.whole = false;
                break;
            }
        }
        Ok(Self {
            decoder: open()?,
            first: true,
            whole: all.whole,
            count,
        })
    }

    /// Geht zur nächsten Seite.
    fn step(&mut self) -> bool {
        loop {
            if !std::mem::take(&mut self.first) {
                if !self.decoder.more_images() {
                    return false;
                }
                if self.decoder.next_image().is_err() {
                    self.whole = false;
                    return false;
                }
            }
            // Bit 0: verkleinerte Fassung einer anderen Seite.
            let kind = self.decoder.find_tag_unsigned::<u32>(Tag::NewSubfileType);
            if kind.ok().flatten().unwrap_or(0) & 1 == 0 {
                return true;
            }
        }
    }

    /// Bild der nächsten Seite.
    pub fn next(&mut self) -> Option<Result<GrayImage, String>> {
        self.step().then(|| self.picture())
    }

    fn picture(&mut self) -> Result<GrayImage, String> {
        let bad = |_| "Seite nicht lesbar".to_owned();
        let d = &mut self.decoder;
        let (w, h) = d.dimensions().map_err(bad)?;
        if w > MAX_SIDE || h > MAX_SIDE || u64::from(w) * u64::from(h) > MAX_PIXELS {
            return Err("Seite zu groß".into());
        }
        let color = d.colortype().map_err(bad)?;
        // Liegen die Farben in getrennten Ebenen, kommt nur die erste. Zum Lesen reicht sie.
        let planes = d.image_buffer_layout().map_err(bad)?.planes;
        let turn = d.find_tag_unsigned::<u8>(Tag::Orientation).ok().flatten();
        let samples: Vec<u8> = match d.read_image().map_err(bad)? {
            DecodingResult::U8(v) => v,
            DecodingResult::U16(v) => v.into_iter().map(high).collect(),
            _ => return Err("Farbtiefe nicht lesbar".into()),
        };
        let gray = gray(&samples, w, color, planes > 1);
        drop(samples);
        let img = gray.and_then(|g| GrayImage::from_raw(w, h, g));
        let mut img = DynamicImage::ImageLuma8(img.ok_or("Farben nicht lesbar")?);
        if let Some(turn) = turn.and_then(Orientation::from_exif) {
            img.apply_orientation(turn);
        }
        Ok(img.into_luma8())
    }
}

fn high(v: u16) -> u8 {
    let [high, _] = v.to_be_bytes();
    high
}

/// Ein Byte je Bildpunkt, dunkel bis hell.
fn gray(samples: &[u8], width: u32, color: ColorType, planar: bool) -> Option<Vec<u8>> {
    let width = usize::try_from(width).ok().filter(|w| *w > 0)?;
    let depth = color.bit_depth();
    let per_pixel = if planar {
        1
    } else {
        usize::from(color.num_samples())
    };
    let unpacked;
    let samples = match depth {
        8 | 16 => samples,
        1 | 2 | 4 if per_pixel == 1 => {
            unpacked = unpack(samples, width, depth);
            &unpacked
        }
        _ => return None,
    };
    let pixels = samples.chunks_exact(per_pixel);
    let max = u32::from(u8::MAX);
    let luma = |r: u8, g: u8, b: u8| {
        let [r, g, b] = [r, g, b].map(u32::from);
        (r * 299 + g * 587 + b * 114) / 1000
    };
    let on_white = |v: u32, a: u8| (v * u32::from(a) + max * (max - u32::from(a))) / max;
    let byte = |v: u32| u8::try_from(v).unwrap_or(u8::MAX);
    // Kleinere Tiefen auf den ganzen Bereich strecken.
    let stretch = |v: u8| match depth {
        1 => v * 255,
        2 => v * 85,
        4 => v * 17,
        _ => v,
    };
    Some(match color {
        ColorType::Gray(_) => samples.iter().map(|v| stretch(*v)).collect(),
        _ if planar => samples.to_vec(),
        _ => pixels
            .map(|p| match *p {
                [v, a] => byte(on_white(u32::from(v), a)),
                // Helligkeit zuerst, die Farbe zählt nicht.
                [y, _, _] if matches!(color, ColorType::YCbCr(_) | ColorType::Lab(_)) => y,
                [r, g, b] => byte(luma(r, g, b)),
                [c, m, y, k] if matches!(color, ColorType::CMYK(_)) => {
                    byte((max - luma(c, m, y)) * (max - u32::from(k)) / max)
                }
                [r, g, b, a] => byte(on_white(luma(r, g, b), a)),
                [v, ..] => v,
                [] => u8::MAX,
            })
            .collect(),
    })
}

/// Mehrere Bildpunkte je Byte, jede Zeile beginnt mit einem neuen Byte.
fn unpack(samples: &[u8], width: usize, depth: u8) -> Vec<u8> {
    let per_byte = usize::from(8 / depth);
    let mask = (1u8 << depth) - 1;
    let mut out = Vec::with_capacity(samples.len() * per_byte);
    for row in samples.chunks(width.div_ceil(per_byte)) {
        let values = row
            .iter()
            .flat_map(|b| (1..=8 / depth).map(move |i| b >> (8 - depth * i) & mask));
        out.extend(values.take(width));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_become_gray() {
        let g = |s: &[u8], w, c| gray(s, w, c, false).unwrap();
        assert_eq!(
            g(&[0b1010_0000, 0b0100_0000], 3, ColorType::Gray(1)),
            [255, 0, 255, 0, 255, 0]
        );
        assert_eq!(g(&[0x0F, 0xF0], 3, ColorType::Gray(4)), [0, 255, 255]);
        assert_eq!(g(&[0, 0, 0, 255, 255, 255], 2, ColorType::RGB(8)), [0, 255]);
        assert_eq!(g(&[0, 0, 0, 0], 1, ColorType::RGBA(8)), [255]);
        assert_eq!(
            g(&[0, 0, 0, 0, 0, 0, 0, 255], 2, ColorType::CMYK(8)),
            [255, 0]
        );
        assert!(gray(&[0], 1, ColorType::RGB(4), false).is_none());
    }
}
