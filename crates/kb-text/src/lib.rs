//! Was Server und Hilfsprozesse gemeinsam brauchen: die Vergleichsform für die
//! Suche und die Nachrichten der Tiefensuche.

/// Endungen, deren Inhalt als Klartext gelesen wird (ohne JSON).
pub const TEXT_EXTENSIONS: [&str; 12] = [
    "txt", "md", "markdown", "csv", "tsv", "log", "ini", "conf", "toml", "yaml", "yml", "xml",
];

/// Endungen von Word und Excel, die nur die Tiefensuche liest.
pub const OFFICE_EXTENSIONS: [&str; 11] = [
    "docx", "docm", "dotx", "dotm", "doc", "dot", "xlsx", "xlsm", "xltx", "xltm", "xls",
];

pub mod deep;
pub mod fold;

/// Unsichtbare Zeichen, die die Anzeige verfälschen können (Richtungs- und
/// Formatzeichen).
pub fn is_hidden(c: char) -> bool {
    c.is_control()
        || matches!(c,
            '\u{00AD}'                  // weiches Trennzeichen
            | '\u{061C}'                // arabisches Richtungszeichen
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'   // Nullbreite, LRM, RLM
            | '\u{202A}'..='\u{202E}'   // Einbettungen, Überschreibungen
            | '\u{2060}'..='\u{2069}'   // Wortverbinder, Isolates
            | '\u{FEFF}'                // BOM
            | '\u{FFF9}'..='\u{FFFB}')
}
