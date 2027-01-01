//! Schmale Anbindung an Tesseract (C-Schnittstelle, Debian-Paket `libtesseract5`).
//!
//! Die Bibliothek bekommt nur fertige Graustufen-Pixel, nie eine Datei: Bilder
//! und PDFs lesen Rust-Bibliotheken. Die Sprachdaten lädt sie, bevor sich der
//! Prozess einsperrt.
#![expect(unsafe_code, reason = "C-Bibliothek")]

use std::{
    ffi::{CStr, c_char, c_int, c_uchar, c_void},
    ptr::NonNull,
    time::Instant,
};

/// Nur das neuronale Netz; andere Daten liegen nicht bei.
const LSTM_ONLY: c_int = 1;
/// Seitenaufteilung automatisch, ohne Erkennung der Drehung.
const AUTO: c_int = 3;

unsafe extern "C" {
    fn TessBaseAPICreate() -> *mut c_void;
    fn TessBaseAPIDelete(api: *mut c_void);
    fn TessBaseAPIInit2(
        api: *mut c_void,
        data_dir: *const c_char,
        language: *const c_char,
        mode: c_int,
    ) -> c_int;
    fn TessBaseAPISetPageSegMode(api: *mut c_void, mode: c_int);
    fn TessBaseAPISetImage(
        api: *mut c_void,
        pixels: *const c_uchar,
        width: c_int,
        height: c_int,
        bytes_per_pixel: c_int,
        bytes_per_line: c_int,
    );
    fn TessBaseAPISetSourceResolution(api: *mut c_void, dpi: c_int);
    fn TessBaseAPIRecognize(api: *mut c_void, monitor: *mut c_void) -> c_int;
    fn TessMonitorCreate() -> *mut c_void;
    fn TessMonitorSetDeadlineMSecs(monitor: *mut c_void, deadline: c_int);
    fn TessMonitorDelete(monitor: *mut c_void);
    fn TessBaseAPIGetUTF8Text(api: *mut c_void) -> *mut c_char;
    fn TessBaseAPIMeanTextConf(api: *mut c_void) -> c_int;
    fn TessBaseAPIClear(api: *mut c_void);
    fn TessDeleteText(text: *const c_char);
}

/// Geladene Texterkennung.
#[derive(Debug)]
pub struct Tesseract {
    api: NonNull<c_void>,
    until: Instant,
}

/// Erkannter Text mit mittlerer Sicherheit von 0 bis 100.
pub struct Recognized {
    pub text: String,
    pub confidence: i32,
}

impl Tesseract {
    /// Lädt die Sprachdaten aus `dir`. Muss vor der Sandbox laufen. Nach `until`
    /// wird nichts mehr erkannt, auch nicht mitten auf einer Seite.
    pub fn load(dir: &CStr, languages: &CStr, until: Instant) -> Result<Self, &'static str> {
        // SAFETY: ohne Voraussetzungen; ein Nullzeiger wird gleich abgefangen.
        let api = unsafe { TessBaseAPICreate() };
        let this = Self {
            api: NonNull::new(api).ok_or("Texterkennung nicht ladbar")?,
            until,
        };
        // SAFETY: gültiges Objekt, beide Texte enden mit Null und leben lange genug.
        let failed = unsafe { TessBaseAPIInit2(api, dir.as_ptr(), languages.as_ptr(), LSTM_ONLY) };
        if failed != 0 {
            return Err("Sprachdaten der Texterkennung nicht lesbar");
        }
        // SAFETY: gültiges, fertig geladenes Objekt.
        unsafe { TessBaseAPISetPageSegMode(api, AUTO) };
        Ok(this)
    }

    /// Bis wann gelesen wird.
    pub fn until(&self) -> Instant {
        self.until
    }

    /// Ist die Zeit um?
    pub fn late(&self) -> bool {
        Instant::now() >= self.until
    }

    /// Liest Text aus einem Graustufenbild, eine Byte je Pixel ohne Lücken. `None`
    /// auch, wenn die Zeit vorher um ist.
    pub fn read(&mut self, pixels: &[u8], width: u32, height: u32, dpi: u16) -> Option<Recognized> {
        let (w, h) = (c_int::try_from(width).ok()?, c_int::try_from(height).ok()?);
        let size = usize::try_from(u64::from(width) * u64::from(height)).ok()?;
        if w == 0 || h == 0 || pixels.len() != size {
            return None;
        }
        let left = self.until.saturating_duration_since(Instant::now());
        let left = c_int::try_from(left.as_millis()).unwrap_or(c_int::MAX);
        if left == 0 {
            return None;
        }
        let api = self.api.as_ptr();
        // SAFETY: `pixels` umfasst genau `w * h` Byte (oben geprüft). Tesseract
        // kopiert sie in `SetImage`.
        unsafe {
            TessBaseAPISetImage(api, pixels.as_ptr(), w, h, 1, w);
            TessBaseAPISetSourceResolution(api, c_int::from(dpi));
        }
        // SAFETY: Bild ist gesetzt. Der Monitor ist nicht null, lebt bis nach der
        // Erkennung und wird genau einmal freigegeben.
        let done = unsafe {
            let monitor = NonNull::new(TessMonitorCreate())?.as_ptr();
            TessMonitorSetDeadlineMSecs(monitor, left);
            let result = TessBaseAPIRecognize(api, monitor);
            TessMonitorDelete(monitor);
            result == 0
        };
        if !done {
            // SAFETY: gültiges Objekt; `Clear` verwirft Bild und Teilergebnis.
            unsafe { TessBaseAPIClear(api) };
            return None;
        }
        // SAFETY: Die Erkennung ist fertig. Das Ergebnis ist null oder ein Text mit Null am Ende.
        let raw = unsafe { TessBaseAPIGetUTF8Text(api) };
        if raw.is_null() {
            return None;
        }
        // SAFETY: nicht null, von Tesseract mit Null beendet; freigegeben wird es
        // erst nach der Kopie und genau einmal.
        let text = unsafe {
            let text = CStr::from_ptr(raw).to_string_lossy().into_owned();
            TessDeleteText(raw);
            text
        };
        // SAFETY: gültiges Objekt nach der Erkennung; `Clear` verwirft Bild und Text.
        let confidence = unsafe {
            let c = TessBaseAPIMeanTextConf(api);
            TessBaseAPIClear(api);
            c
        };
        Some(Recognized { text, confidence })
    }
}

impl Drop for Tesseract {
    fn drop(&mut self) {
        // SAFETY: Das Objekt gehört nur uns und wird danach nicht mehr benutzt.
        unsafe { TessBaseAPIDelete(self.api.as_ptr()) };
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::{DATA, LANGUAGES, scan};

    #[test]
    fn stops_when_the_time_is_up() {
        let img = scan::decode(include_bytes!("../tests/scan.png")).unwrap();
        let read = |left| {
            let mut ocr = Tesseract::load(DATA, LANGUAGES, Instant::now() + left).unwrap();
            let text = ocr.read(img.as_raw(), img.width(), img.height(), 300);
            (text.is_some(), ocr.late())
        };
        assert_eq!(read(Duration::from_secs(600)), (true, false));
        assert_eq!(read(Duration::ZERO), (false, true));
        // Mitten in der Erkennung: das Laden ist vorbei, die Seite noch nicht.
        let mut ocr = Tesseract::load(DATA, LANGUAGES, Instant::now()).unwrap();
        ocr.until = Instant::now() + Duration::from_millis(20);
        assert!(
            ocr.read(img.as_raw(), img.width(), img.height(), 300)
                .is_none()
        );
        // Danach geht es mit der nächsten Seite normal weiter.
        ocr.until = Instant::now() + Duration::from_secs(600);
        assert!(
            ocr.read(img.as_raw(), img.width(), img.height(), 300)
                .is_some()
        );
    }
}
