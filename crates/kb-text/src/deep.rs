//! Nachrichten zwischen dem Server und `kb-ocr`, dem Hilfsprozess der Tiefensuche.
//!
//! Hinein gehen die Suchwörter und eine Datei. Heraus kommt nie der ganze Text,
//! nur der Fortschritt und am Ende höchstens [`MAX_PLACES`] kurze Auszüge.

/// Höchstzahl Suchwörter; [`Report::seen`] hat ein Bit je Wort.
pub const MAX_WORDS: usize = 8;
/// Höchstzahl Auszüge je Datei.
pub const MAX_PLACES: usize = 5;
/// Längster Kopf einer Anfrage in Byte. 200 Zeichen Eingabe passen gefaltet hinein.
const MAX_HEADER: usize = 16 * 1024;
/// Längster Auszug in Byte.
const MAX_EXCERPT: usize = 4 * 1024;

/// Was in einer Datei zu suchen ist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    /// Gefaltete Suchwörter.
    pub words: Vec<String>,
    /// Je Wort: Muss es im Inhalt stehen? Sonst steht es schon in den Angaben.
    pub needed: Vec<bool>,
}

impl Request {
    /// Kopf vor der Datei: Länge, dann je Wort „nötig“, Länge und Text.
    pub fn encode(&self) -> Option<Vec<u8>> {
        if self.words.is_empty()
            || self.words.len() > MAX_WORDS
            || self.needed.len() != self.words.len()
        {
            return None;
        }
        let mut body = Vec::new();
        for (word, needed) in self.words.iter().zip(&self.needed) {
            body.push(u8::from(*needed));
            body.extend_from_slice(&u16::try_from(word.len()).ok()?.to_le_bytes());
            body.extend_from_slice(word.as_bytes());
        }
        let mut out = u32::try_from(body.len()).ok()?.to_le_bytes().to_vec();
        out.append(&mut body);
        (out.len() <= MAX_HEADER).then_some(out)
    }

    /// Trennt den Kopf von der Datei.
    pub fn decode(input: &[u8]) -> Option<(Self, &[u8])> {
        let mut rest = input;
        let len = usize::try_from(u32::from_le_bytes(array(&mut rest)?)).ok()?;
        if len > MAX_HEADER {
            return None;
        }
        let mut head = take(&mut rest, len)?;
        let (mut words, mut needed) = (Vec::new(), Vec::new());
        while !head.is_empty() {
            needed.push(flag(&mut head)?);
            let n = usize::from(u16::from_le_bytes(array(&mut head)?));
            words.push(String::from_utf8(take(&mut head, n)?.to_vec()).ok()?);
        }
        let ok = (1..=MAX_WORDS).contains(&words.len()) && words.iter().all(|w| !w.is_empty());
        ok.then_some((Self { words, needed }, rest))
    }
}

/// Eine Fundstelle.
#[derive(Clone, PartialEq, Eq)]
pub struct Found {
    /// Name des Anhangs, in dem sie steht, sonst leer.
    pub part: String,
    /// Seite ab 1, oder 0 ohne Seiten.
    pub page: u32,
    /// Genauer Ort in Word und Excel, etwa `Tabelle „Kosten“`, sonst leer.
    pub spot: String,
    /// Auszug, eine Zeile.
    pub text: String,
}

impl std::fmt::Debug for Found {
    // Inhalte gehören in kein Protokoll.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Found(Seite {})", self.page)
    }
}

/// Ergebnis für eine Datei.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Report {
    /// Alle nötigen Wörter gefunden?
    pub hit: bool,
    /// Welche Wörter im Inhalt stehen: ein Bit je Wort, das erste ist das niedrigste.
    pub seen: u8,
    /// Ganz gelesen? Sonst griff eine Grenze.
    pub complete: bool,
    /// Auszüge, höchstens [`MAX_PLACES`].
    pub places: Vec<Found>,
    /// Es gibt weitere Fundstellen.
    pub more: bool,
    /// Verschiedene Anhänge einer Nachricht, die nicht gelesen sind.
    pub attachments: u32,
}

impl Report {
    /// Steht das Wort Nummer `i` im Inhalt?
    pub fn has(&self, i: usize) -> bool {
        i < MAX_WORDS && self.seen >> i & 1 == 1
    }
}

/// Eine Meldung von `kb-ocr`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    /// Liest jetzt Seite `.0` von `.1`.
    Page(u32, u32),
    /// Liest jetzt die Textebene einer PDF-Seite. Kommt danach lange nichts, hängt
    /// der Leser.
    Layer,
    /// Liest jetzt Anhang `.0` einer Nachricht, gezählt ab 1.
    Part(u32),
    /// Ergebnis bis hierher. Kommt mehrmals, die letzte Meldung zählt.
    Found(Report),
}

const PAGE: u8 = b'S';
const LAYER: u8 = b'T';
const PART: u8 = b'A';
const DONE: u8 = b'E';
/// Längster Name eines Anhangs oder Orts in Byte: 200 Zeichen.
const MAX_NAME: usize = 800;
/// Art und Länge vor jeder Meldung.
pub const FRAME: usize = 5;
/// Längste Meldung nach dem Rahmen.
pub const MAX_BODY: usize = MAX_PLACES * (MAX_EXCERPT + 2 * MAX_NAME + 10) + 8;

impl Message {
    /// Art, Länge, Inhalt.
    pub fn encode(&self) -> Option<Vec<u8>> {
        let mut body = Vec::new();
        let kind = match self {
            Self::Page(at, of) => {
                body.extend_from_slice(&at.to_le_bytes());
                body.extend_from_slice(&of.to_le_bytes());
                PAGE
            }
            Self::Layer => LAYER,
            Self::Part(part) => {
                body.extend_from_slice(&part.to_le_bytes());
                PART
            }
            Self::Found(r) => {
                body.extend([r.hit, r.complete, r.more].map(u8::from));
                body.push(r.seen);
                body.extend_from_slice(&r.attachments.to_le_bytes());
                for p in r.places.iter().take(MAX_PLACES) {
                    body.extend_from_slice(&p.page.to_le_bytes());
                    for (text, max) in [
                        (&p.part, MAX_NAME),
                        (&p.spot, MAX_NAME),
                        (&p.text, MAX_EXCERPT),
                    ] {
                        let text = text.get(..text.floor_char_boundary(max))?;
                        body.extend_from_slice(&u16::try_from(text.len()).ok()?.to_le_bytes());
                        body.extend_from_slice(text.as_bytes());
                    }
                }
                DONE
            }
        };
        let mut out = vec![kind];
        out.extend_from_slice(&u32::try_from(body.len()).ok()?.to_le_bytes());
        out.append(&mut body);
        Some(out)
    }

    /// Länge des Inhalts aus dem Rahmen; `None`, wenn er zu lang wäre.
    pub fn body_len(frame: [u8; FRAME]) -> Option<usize> {
        let [_, len @ ..] = frame;
        let len = usize::try_from(u32::from_le_bytes(len)).ok()?;
        (len <= MAX_BODY).then_some(len)
    }

    /// Liest den Inhalt streng: Jede Länge wird geprüft, am Ende darf nichts
    /// übrig sein. Dem Hilfsprozess wird nicht blind vertraut.
    pub fn decode(kind: u8, mut body: &[u8]) -> Option<Self> {
        let rest = &mut body;
        let out = match kind {
            PAGE => Self::Page(
                u32::from_le_bytes(array(rest)?),
                u32::from_le_bytes(array(rest)?),
            ),
            LAYER => Self::Layer,
            PART => Self::Part(u32::from_le_bytes(array(rest)?)),
            DONE => {
                let (hit, complete, more) = (flag(rest)?, flag(rest)?, flag(rest)?);
                let [seen] = array(rest)?;
                let attachments = u32::from_le_bytes(array(rest)?);
                let mut places = Vec::new();
                while !rest.is_empty() {
                    let page = u32::from_le_bytes(array(rest)?);
                    if places.len() >= MAX_PLACES {
                        return None;
                    }
                    let part = visible(rest, MAX_NAME)?;
                    let spot = visible(rest, MAX_NAME)?;
                    let text = visible(rest, MAX_EXCERPT)?;
                    places.push(Found {
                        part,
                        page,
                        spot,
                        text,
                    });
                }
                Self::Found(Report {
                    hit,
                    seen,
                    complete,
                    places,
                    more,
                    attachments,
                })
            }
            _ => return None,
        };
        rest.is_empty().then_some(out)
    }
}

fn take<'a>(rest: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (head, tail) = rest.split_at_checked(n)?;
    *rest = tail;
    Some(head)
}

/// Länge und Text, ohne unsichtbare Zeichen.
fn visible(rest: &mut &[u8], max: usize) -> Option<String> {
    let n = usize::from(u16::from_le_bytes(array(rest)?));
    let text = std::str::from_utf8(take(rest, n).filter(|_| n <= max)?).ok()?;
    Some(text.chars().filter(|c| !crate::is_hidden(*c)).collect())
}

fn array<const N: usize>(rest: &mut &[u8]) -> Option<[u8; N]> {
    take(rest, N)?.try_into().ok()
}

fn flag(rest: &mut &[u8]) -> Option<bool> {
    match take(rest, 1)? {
        [0] => Some(false),
        [1] => Some(true),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_survive_the_trip() {
        let r = Request {
            words: vec!["strom".into(), "7 3 2025".into()],
            needed: vec![true, false],
        };
        let mut bytes = r.encode().unwrap();
        bytes.extend_from_slice(b"%PDF");
        assert_eq!(Request::decode(&bytes).unwrap(), (r.clone(), &b"%PDF"[..]));
        for n in 0..bytes.len() - 4 {
            assert!(Request::decode(&bytes[..n]).is_none(), "{n}");
        }
        for (words, needed) in [
            (vec![], vec![]),
            (r.words.clone(), vec![true]),
            (vec!["a".to_owned(); 9], vec![true; 9]),
        ] {
            assert!(Request { words, needed }.encode().is_none());
        }
    }

    #[test]
    fn messages_are_read_strictly() {
        let done = Message::Found(Report {
            hit: true,
            seen: 0b101,
            complete: false,
            more: true,
            attachments: 2,
            places: vec![Found {
                part: "Größe.pdf".into(),
                page: 3,
                spot: "Tabelle „Kosten“".into(),
                text: "… Größe …".into(),
            }],
        });
        for m in [Message::Page(2, 9), Message::Part(4), done.clone()] {
            let bytes = m.encode().unwrap();
            let (frame, body) = bytes.split_at(FRAME);
            let len = Message::body_len(frame.try_into().unwrap()).unwrap();
            assert_eq!(len, body.len());
            assert_eq!(Message::decode(frame[0], body), Some(m));
            assert!(Message::decode(frame[0], &body[..len - 1]).is_none());
            assert!(Message::decode(frame[0], &[body, b"x"].concat()).is_none());
        }
        let layer = Message::Layer.encode().unwrap();
        assert_eq!(layer, [LAYER, 0, 0, 0, 0]);
        assert_eq!(Message::decode(LAYER, &[]), Some(Message::Layer));
        assert!(Message::decode(b'?', &[]).is_none());
        assert!(Message::body_len([b'E', 255, 255, 255, 255]).is_none());
        assert!(!format!("{done:?}").contains("Größe"));
        // Zu viele Auszüge.
        let place = [1, 0, 0, 0, 0, 0, 0, 0, 1, 0, b'a'];
        let many = [&[1, 1, 1, 0, 0, 0, 0, 0][..], &place.repeat(MAX_PLACES + 1)].concat();
        assert!(Message::decode(DONE, &many).is_none());
    }
}
