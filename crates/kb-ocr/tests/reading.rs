//! `kb-ocr` als Prozess: Texterkennung in der Sandbox, Grenzen und kaputte Dateien.

#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use std::{
    io::Write,
    os::unix::process::ExitStatusExt,
    process::{Command, ExitStatus, Stdio},
};

use image::GrayImage;
use kb_text::{
    deep::{FRAME, Message, Report, Request},
    fold::fold,
};

/// Vier Zeilen Deutsch und Englisch, nur als Bild.
const SCAN: &[u8] = include_bytes!("scan.png");
/// Aus LibreOffice, mit Kopfzeile, Kommentar, gelöschtem Text und [`SCAN`].
const DOC: &[u8] = include_bytes!("brief.doc");
/// Ebenso, zwei Blätter, das zweite ausgeblendet und mit vielen Texten.
const XLS: &[u8] = include_bytes!("tabelle.xls");
/// Drei Seiten: [`SCAN`], leer, [`SCAN`] kopfüber.
const TIFF: &[u8] = include_bytes!("seiten.tif");

fn run(mode: &str, words: &[&str], file: &[u8]) -> (ExitStatus, Vec<Message>) {
    run_with(&[mode], words, file)
}

fn run_with(args: &[&str], words: &[&str], file: &[u8]) -> (ExitStatus, Vec<Message>) {
    let request = Request {
        words: words.iter().map(|w| fold(w)).collect(),
        needed: vec![true; words.len()],
    };
    let mut child = Command::new(env!("CARGO_BIN_EXE_kb-ocr"))
        .args(args)
        .env_clear()
        .env("OMP_THREAD_LIMIT", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let input = [&request.encode().unwrap(), file].concat();
    // Endet der Prozess vorher, ist ein Schreibfehler erwartbar.
    let writer = std::thread::spawn(move || stdin.write_all(&input));
    let out = child.wait_with_output().unwrap();
    let _ = writer.join().unwrap();
    let (mut rest, mut messages) = (&out.stdout[..], Vec::new());
    while !rest.is_empty() {
        let (frame, tail) = rest.split_at(FRAME);
        let len = Message::body_len(frame.try_into().unwrap()).unwrap();
        messages.push(Message::decode(frame[0], &tail[..len]).unwrap());
        rest = &tail[len..];
    }
    (out.status, messages)
}

fn report(mode: &str, words: &[&str], file: &[u8]) -> Report {
    let (status, messages) = run(mode, words, file);
    assert!(status.success(), "{status:?}");
    match messages.into_iter().last() {
        Some(Message::Found(r)) => r,
        m => panic!("{m:?}"),
    }
}

/// PDF mit einer Seite: die Bilder untereinander, dazu `text` als Textebene.
/// `inline` setzt sie mitten in die Zeichenbefehle.
fn pdf_of(images: &[GrayImage], text: &str, inline: bool) -> Vec<u8> {
    pdf_with(images, text, inline, "")
}

/// Wie [`pdf_of`], dazu Angaben der Seite.
fn pdf_with(images: &[GrayImage], text: &str, inline: bool, page: &str) -> Vec<u8> {
    let object = |head: &str, data: &[u8]| {
        let head = format!("<< {head} /Length {} >>\nstream\n", data.len());
        [head.as_bytes(), data, b"\nendstream"].concat()
    };
    let total: u32 = images.iter().map(GrayImage::height).sum();
    let (mut content, mut names, mut top) = (Vec::new(), String::new(), 0);
    let mut pictures = Vec::new();
    for (i, img) in images.iter().enumerate() {
        let (w, h) = img.dimensions();
        let scale = |n: u32| f64::from(n) * 150.0 / f64::from(total);
        let (height, y) = (scale(h), 150.0 - scale(top + h));
        top += h;
        content.extend_from_slice(format!("q 600 0 0 {height} 0 {y} cm ").as_bytes());
        if inline {
            content.extend_from_slice(format!("BI /W {w} /H {h} /CS /G /BPC 8 ID ").as_bytes());
            content.extend_from_slice(img.as_raw());
            content.extend_from_slice(b"\nEI Q\n");
        } else {
            content.extend_from_slice(format!("/I{i} Do Q\n").as_bytes());
            names += &format!("/I{i} {} 0 R ", i + 6);
            let head = format!(
                "/Type /XObject /Subtype /Image /Width {w} /Height {h} \
                 /ColorSpace /DeviceGray /BitsPerComponent 8"
            );
            pictures.push(object(&head, img.as_raw()));
        }
    }
    content.extend_from_slice(format!("BT /F 12 Tf 20 200 Td ({text}) Tj ET").as_bytes());
    let mut objects = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 300] {page} /Contents 4 0 R \
             /Resources << /XObject << {names}>> /Font << /F 5 0 R >> >> >>"
        )
        .into_bytes(),
        object("", &content),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
    ];
    objects.append(&mut pictures);
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(o);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(
        format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes(),
    );
    for o in &offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            offsets.len() + 1
        )
        .as_bytes(),
    );
    out
}

fn pdf(img: &GrayImage, text: &str) -> Vec<u8> {
    pdf_of(std::slice::from_ref(img), text, false)
}

fn scan() -> GrayImage {
    image::load_from_memory(SCAN).unwrap().into_luma8()
}

#[test]
fn pictures_are_read_in_german_and_english() {
    let found = report("image", &["Zählerstand", "warranty"], SCAN);
    assert!(found.hit && found.complete);
    let text: String = found.places.iter().map(|p| &*p.text).collect();
    for want in ["Zählerstand", "überweisen", "warranty"] {
        assert!(text.contains(want), "{text}");
    }
    assert_eq!(
        report("image", &["Giraffe"], SCAN),
        Report {
            complete: true,
            ..Report::default()
        }
    );
}

#[test]
fn every_page_of_a_tiff_is_read() {
    let found = report("tiff", &["Zählerstand"], TIFF);
    assert!(found.hit && found.complete);
    let pages: Vec<_> = found.places.iter().map(|p| p.page).collect();
    assert_eq!(pages, [1, 3]);
    let (_, messages) = run("tiff", &["Zählerstand"], TIFF);
    assert!(messages.contains(&Message::Page(3, 3)));
}

#[test]
fn old_word_files_are_read_with_their_pictures() {
    let place = |word: &str| {
        let found = report("office", &[word], DOC);
        assert!(found.complete, "{word}");
        found.places.into_iter().next().map(|p| (p.spot, p.text))
    };
    for word in ["Kündigung", "Birne", "Größe"] {
        let (spot, text) = place(word).unwrap();
        assert!(spot.is_empty() && text.contains(word), "{word}: {text}");
    }
    assert_eq!(place("Zählerstand").unwrap().0, "Bild");
    // Gelöscht, Kopfzeile, Kommentar.
    for word in ["Geloeschtwort", "Briefkopfzeile", "Nashorn"] {
        assert_eq!(place(word), None, "{word}");
    }
}

#[test]
fn old_excel_files_are_read_like_excel_shows_them() {
    let spot = |word: &str| {
        let found = report("office", &[word], XLS);
        assert!(found.hit && found.complete, "{word}: {found:?}");
        found.places[0].spot.clone()
    };
    for word in [
        "Stromrechnung",
        "07.03.2025",
        "7.3.2025",
        "1.234,50",
        "1234,5",
        "19",
        "01234",
        "7000",
        "WAHR",
    ] {
        assert_eq!(spot(word), "Tabelle „Kosten“", "{word}");
    }
    assert_eq!(spot("warranty"), "Bild");
    // Ausgeblendetes Blatt, Kommentar, Kopfzeile.
    for word in ["Übergröße", "Giraffe", "Kopfzeilenwort"] {
        let found = report("office", &[word], XLS);
        assert!(!found.hit && found.complete, "{word}: {found:?}");
    }
}

#[test]
fn turned_pictures_are_read_too() {
    let turned = image::imageops::rotate180(&scan());
    let mut png = std::io::Cursor::new(Vec::new());
    turned.write_to(&mut png, image::ImageFormat::Png).unwrap();
    assert!(report("image", &["Zählerstand"], png.get_ref()).hit);
}

#[test]
fn scanned_pages_combine_picture_and_text_layer() {
    let file = pdf(
        &scan(),
        "Anschreiben zum Vertrag mit vielen Worten auf der ersten Seite",
    );
    let found = report("pdf", &["Zählerstand", "Anschreiben"], &file);
    assert!(found.hit, "{found:?}");
    assert!(found.places.iter().all(|p| p.page == 1));
    assert!(report("scan", &["Zählerstand"], &file).hit);
    let (_, messages) = run("pdf", &["Zählerstand"], &file);
    let first = [Message::Layer, Message::Layer, Message::Page(1, 1)];
    assert_eq!(messages[..3], first);
    // Ohne Zeit für die Texterkennung bleibt es bei dem, was bis dahin da ist.
    let (status, messages) = run_with(&["scan", "0"], &["Zählerstand"], &file);
    assert!(status.success());
    let Some(Message::Found(r)) = messages.last() else {
        panic!("{messages:?}");
    };
    assert!(!r.complete && !r.hit);
}

#[test]
fn too_many_form_fields_are_reported() {
    let field = "<< /Subtype /Widget /FT /Tx /V (Katze) >> ";
    let text = "Genug Buchstaben, damit die Textebene der Seite genuegt: Strom";
    for (n, whole) in [(2000, true), (2001, false)] {
        let fields = format!("/Annots [{}]", field.repeat(n));
        let found = report("pdf", &["Katze"], &pdf_with(&[], text, false, &fields));
        assert!(found.hit, "{n}");
        assert_eq!(found.complete, whole, "{n}");
    }
}

#[test]
fn split_words_form_fields_and_comments_are_found() {
    let text = "Genug Buchstaben, damit die Textebene der Seite genuegt: Strom-) Tj \
                0 -14 Td (rechnung";
    let fields = "/Annots [<< /Subtype /Widget /FT /Tx /V (M\\374ller) /Rect [0 0 9 9] >> \
                  << /Subtype /Widget /Parent << /FT /Ch /V [(Katze) <FEFF004B00F6006C006E>] >> >> \
                  << /Subtype /FreeText /Contents (Anmerkung) >> \
                  << /FT /Ch /V (DE) /Opt [[(AT) (Austria)] [(DE) (Deutschland)]] >> \
                  << /V (\\227koda) /Parent << /Parent << /Parent << /Parent << /T (x) >> >> >> >> >>]";
    let file = pdf_with(&[], text, false, fields);
    for word in [
        "Stromrechnung",
        "Müller",
        "Katze",
        "Köln",
        "Anmerkung",
        "Deutschland",
        "Škoda",
    ] {
        let found = report("pdf", &[word], &file);
        assert!(found.hit && found.complete, "{word}: {found:?}");
        assert_eq!(found.places.len(), 1, "{word}: {found:?}");
    }
    assert!(!report("pdf", &["Austria"], &file).hit, "nicht gewählt");
    assert!(report("text", &["Stromrechnung"], b"Strom-\nrechnung").hit);
}

#[test]
fn split_and_inline_pictures_count_too() {
    let (img, stamp) = (
        scan(),
        "Eingegangen und geprueft, Ablage im Ordner fuer das Quartal",
    );
    let (w, h) = img.dimensions();
    let strips: Vec<_> = (0..h)
        .step_by(64)
        .map(|y| image::imageops::crop_imm(&img, 0, y, w, 64.min(h - y)).to_image())
        .collect();
    assert!(report("pdf", &["Zählerstand"], &pdf_of(&strips, stamp, false)).hit);
    assert!(report("pdf", &["Zählerstand"], &pdf_of(&[img], stamp, true)).hit);
}

#[test]
fn a_picture_that_cannot_be_shown_makes_the_result_partial() {
    let file = pdf(
        &scan(),
        "Anschreiben zum Vertrag mit vielen Worten auf der ersten Seite",
    );
    let text = String::from_utf8_lossy(&file).into_owned();
    let at = text.find("/ColorSpace").unwrap();
    let mut bad = file;
    bad[at..at + 23].copy_from_slice(b"/Filter   /DCTDecode   ");
    let found = report("pdf", &["Anschreiben"], &bad);
    assert!(found.hit && !found.complete, "{found:?}");
    // Was auf der Seite sonst zu sehen ist, wird trotzdem erkannt.
    let mut bad = pdf_of(&[scan(), scan()], "", false);
    let broken = bad.windows(11).rposition(|w| w == b"/ColorSpace").unwrap();
    bad[broken..broken + 23].copy_from_slice(b"/Filter   /DCTDecode   ");
    let found = report("pdf", &["Zählerstand"], &bad);
    assert!(found.hit && !found.complete, "{found:?}");
}

#[test]
fn huge_pictures_fit_into_the_memory() {
    let mut img = GrayImage::from_pixel(12_000, 12_000, image::Luma([255]));
    let big = image::imageops::resize(&scan(), 10_200, 2520, image::imageops::FilterType::Triangle);
    image::imageops::replace(&mut img, &big, 800, 3000);
    let mut png = std::io::Cursor::new(Vec::new());
    img.write_to(&mut png, image::ImageFormat::Png).unwrap();
    assert!(report("image", &["Zählerstand"], png.get_ref()).hit);
}

#[test]
fn opening_files_is_impossible() {
    // SIGSYS: vom Seccomp-Filter beendet.
    assert_eq!(run("selftest-open", &["x"], b"").0.signal(), Some(31));
}

#[test]
fn broken_files_end_cleanly() {
    let small = image::imageops::thumbnail(&scan(), 500, 124);
    let files = [
        ("image", SCAN.to_vec()),
        ("pdf", pdf(&small, "Text")),
        ("scan", pdf(&small, "")),
        ("tiff", TIFF.to_vec()),
        ("office", DOC.to_vec()),
        ("office", XLS.to_vec()),
    ];
    for (mode, file) in files {
        for n in 1..=6 {
            let mut bad = file.clone();
            let step = bad.len() / (3 * n) + 1;
            for b in bad.iter_mut().skip(30 * n).step_by(step) {
                *b = b.wrapping_add(u8::try_from(37 * n % 256).unwrap());
            }
            if n > 4 {
                bad.truncate(bad.len() / n);
            }
            let (status, _) = run(mode, &["Zählerstand"], &bad);
            assert!(
                matches!(status.code(), Some(0 | 5)),
                "{mode} {n}: {status:?}"
            );
        }
    }
    for mode in [
        "text", "json", "msg", "pdf", "scan", "image", "tiff", "office",
    ] {
        assert_eq!(run(mode, &["x"], b"\0\x01\x02").0.code(), Some(5), "{mode}");
    }
}
