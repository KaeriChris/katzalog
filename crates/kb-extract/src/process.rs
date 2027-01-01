//! Gemeinsames der Hilfsprozesse: Eingabe lesen, Fehler und Abstürze melden.

use std::{
    io::{Read, Write},
    process::ExitCode,
};

/// Höchstgröße der Eingabe (der Hauptprozess begrenzt zusätzlich).
pub const MAX_INPUT: u64 = 100 * 1024 * 1024;

/// Liest stdin bis zum Ende; bei einem Fehler kommt der Exit-Code zurück.
pub fn read_input() -> Result<Vec<u8>, ExitCode> {
    let mut input = Vec::new();
    if std::io::stdin()
        .take(MAX_INPUT + 1)
        .read_to_end(&mut input)
        .is_err()
    {
        return Err(report_error(5, "Eingabe nicht lesbar"));
    }
    if input.len() as u64 > MAX_INPUT {
        return Err(report_error(4, "Eingabe zu groß"));
    }
    Ok(input)
}

/// Meldet Panics in Parsern (kaputte Dateien) sauber als „nicht lesbar“. Der
/// Standard-Hook bräuchte Systemaufrufe (z. B. gettid), die Seccomp verbietet.
/// Nur der Ort, nie die Meldung: sie kann Inhalte der Datei enthalten.
pub fn report_panics() {
    std::panic::set_hook(Box::new(|info| {
        let place = info
            .location()
            .map(|l| format!(" ({}:{})", l.file(), l.line()))
            .unwrap_or_default();
        let _ = writeln!(std::io::stderr(), "error: Parser-Fehler{place}");
        std::process::exit(5);
    }));
}

/// Schreibt eine Meldung nach stderr und liefert den Exit-Code.
pub fn report_error(code: u8, msg: &str) -> ExitCode {
    let _ = writeln!(std::io::stderr(), "error: {msg}");
    ExitCode::from(code)
}
