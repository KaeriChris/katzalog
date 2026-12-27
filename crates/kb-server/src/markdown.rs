//! Markdown zu HTML für Notizen, mit Erlaubnisliste statt Bereinigung.
//!
//! `pulldown-cmark` zerlegt den Text in Bausteine; nur bekannte Bausteine
//! werden zu HTML. Rohes HTML aus der Notiz wird nie übernommen, sondern als
//! Text gezeigt. Links nur mit `http`, `https`, `mailto` oder relativ;
//! Bilder werden zu Links (nichts wird automatisch geladen). Nur in Notizen
//! erscheinen Bilder aus der Ablage ([`render_note`]). Links auf Notizen ohne
//! eigenen Text (`[](/notiz/5)`) zeigen den Titel, aber nur, wenn ihn der
//! Aufrufer für diese Person mitgibt. Ohne Stil-, Klassen- und ID-Attribute:
//! Tabellen-Ausrichtung und Code-Sprache fallen weg. Wiki-Links sind aus
//! (RUSTSEC-2026-0433).

use std::collections::{BTreeMap, BTreeSet};

use pulldown_cmark::{CodeBlockKind, CowStr, Event, LinkType, Options, Parser, Tag, TagEnd};

/// Längste Notiz in Zeichen.
pub const MAX_NOTE: usize = 200_000;

/// Erlaubte Ziel-Adresse für Links: keine Steuer- oder Leerzeichen; mit
/// Schema nur `http`, `https`, `mailto`.
pub fn safe_url(url: &str) -> bool {
    if url.is_empty() || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    let scheme_end = url.find(':');
    let path_start = url.find(['/', '?', '#']);
    match (scheme_end, path_start) {
        // Doppelpunkt vor dem ersten `/?#`: Schema.
        (Some(s), p) if p.is_none_or(|p| s < p) => {
            let scheme = url.get(..s).unwrap_or_default().to_ascii_lowercase();
            matches!(scheme.as_str(), "http" | "https" | "mailto")
        }
        _ => true,
    }
}

/// Was aus einem geöffneten Link oder Bild geworden ist.
enum Open {
    Link,
    Dropped,
}

const OPTIONS: Options = Options::ENABLE_TABLES
    .union(Options::ENABLE_STRIKETHROUGH)
    .union(Options::ENABLE_TASKLISTS);

/// Titel von Notizen, die eine Person lesen darf.
pub type Titles = BTreeMap<i64, String>;

/// Text eines Links auf eine Notiz, die es nicht gibt oder die man nicht lesen
/// darf. Bewusst derselbe, damit er nichts verrät.
pub const NO_NOTE: &str = "Notiz nicht verfügbar";

/// So viele Titel setzt eine Anzeige höchstens ein, damit viele kurze Links
/// auf einen langen Titel keine riesige Seite ergeben.
const MAX_TITLES: usize = 2000;

/// Nummer aus `/eintrag/<Nummer>`, der Adresse eines Bildes aus der Ablage.
fn entry_of(url: &str) -> Option<i64> {
    number_after("/eintrag/", url)
}

/// Nummer aus `/notiz/<Nummer>`.
fn note_of(url: &str) -> Option<i64> {
    number_after("/notiz/", url)
}

/// Alles andere (Zusätze, andere Server, führende Nullen) ist keine Nummer.
fn number_after(path: &str, url: &str) -> Option<i64> {
    let id = url.strip_prefix(path)?;
    let plain = id.bytes().all(|b| b.is_ascii_digit()) && !id.starts_with('0');
    plain.then(|| id.parse().ok()).flatten()
}

/// Einträge, die eine Notiz als Bild zeigt.
pub fn images(src: &str) -> BTreeSet<i64> {
    Parser::new_ext(src, OPTIONS)
        .filter_map(|ev| match ev {
            Event::Start(Tag::Image { dest_url, .. }) => entry_of(&dest_url),
            _ => None,
        })
        .collect()
}

/// Notizen, auf die ein Text verlinkt. Ein Bild mit so einer Adresse zählt
/// mit, weil es als Link erscheint.
pub fn note_links(src: &str) -> BTreeSet<i64> {
    Parser::new_ext(src, OPTIONS)
        .filter_map(|ev| match ev {
            Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }) => {
                note_of(&dest_url)
            }
            _ => None,
        })
        .collect()
}

/// Maskiert Text für HTML, auch in doppelten Anführungszeichen.
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Bild aus der Ablage, während seine Beschreibung gelesen wird.
struct Picture {
    id: i64,
    alt: String,
    /// Bilder in der Beschreibung, die noch offen sind.
    inner: usize,
}

impl Picture {
    /// Nur die Vorschau wird geladen, nie das Original. Wer den Eintrag nicht
    /// lesen darf, bekommt sie nicht und sieht die Beschreibung.
    fn html(&self, linked: bool) -> String {
        let Self { id, alt, .. } = self;
        let img = format!(
            r#"<img src="/eintrag/{id}/vorschau/gross" alt="{}" loading="lazy">"#,
            escape(alt)
        );
        if linked {
            img
        } else {
            format!(r#"<a href="/eintrag/{id}">{img}</a>"#)
        }
    }
}

/// Rendert Markdown als HTML (ohne umschließendes Element). `titles` enthält
/// die Titel zu [`note_links`], die der Leser sehen darf.
pub fn render(src: &str, titles: &Titles) -> String {
    to_html(src, titles, false)
}

/// Wie [`render`], zeigt aber Bilder aus der Ablage: `![Text](/eintrag/5)`.
pub fn render_note(src: &str, titles: &Titles) -> String {
    to_html(src, titles, true)
}

fn to_html(src: &str, titles: &Titles, pictures: bool) -> String {
    let mut open: Vec<Open> = Vec::new();
    let mut picture: Option<Picture> = None;
    // Notiz, deren Link gerade aufging und noch keinen Text hat.
    let mut bare: Option<i64> = None;
    let mut left = MAX_TITLES;
    let events = Parser::new_ext(src, OPTIONS).filter_map(|ev| {
        if let Some(p) = &mut picture {
            match ev {
                Event::Start(Tag::Image { .. }) => p.inner += 1,
                Event::End(TagEnd::Image) if p.inner > 0 => p.inner -= 1,
                Event::End(TagEnd::Image) => {
                    let linked = open.iter().any(|o| matches!(o, Open::Link));
                    let html = p.html(linked);
                    picture = None;
                    return Some(Event::InlineHtml(html.into()));
                }
                Event::Text(t) | Event::Code(t) | Event::Html(t) | Event::InlineHtml(t) => {
                    p.alt.push_str(&t);
                }
                Event::SoftBreak | Event::HardBreak => p.alt.push(' '),
                _ => {}
            }
            return None;
        }
        if pictures
            && let Event::Start(Tag::Image { dest_url, .. }) = &ev
            && let Some(id) = entry_of(dest_url)
        {
            // Ein Bild ist auch Inhalt eines Links.
            bare = None;
            picture = Some(Picture {
                id,
                alt: String::new(),
                inner: 0,
            });
            return None;
        }
        match (&ev, bare.take()) {
            (Event::End(TagEnd::Link | TagEnd::Image), Some(id)) => {
                open.pop();
                let title = match titles.get(&id) {
                    Some(_) if left == 0 => "Notiz",
                    Some(t) => {
                        left -= 1;
                        t
                    }
                    None => NO_NOTE,
                };
                return Some(Event::InlineHtml(format!("{}</a>", escape(title)).into()));
            }
            (Event::Start(Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. }), _) => {
                bare = note_of(dest_url)
            }
            _ => {}
        }
        allowed(ev, &mut open)
    });
    let mut out = String::with_capacity(src.len() + src.len() / 2);
    pulldown_cmark::html::push_html(&mut out, events);
    out
}

/// Lässt nur bekannte Bausteine durch.
fn allowed<'a>(ev: Event<'a>, open: &mut Vec<Open>) -> Option<Event<'a>> {
    match ev {
        Event::Html(h) | Event::InlineHtml(h) => Some(Event::Text(h)),
        Event::TaskListMarker(done) => Some(Event::Text(CowStr::Borrowed(if done {
            "☑ "
        } else {
            "☐ "
        }))),
        Event::Start(Tag::Link {
            link_type,
            dest_url,
            title,
            id,
        }) => {
            if safe_url(&dest_url) {
                open.push(Open::Link);
                // Art bleibt: E-Mail-Autolinks bekommen so ihr `mailto:`.
                Some(Event::Start(Tag::Link {
                    link_type,
                    dest_url,
                    title,
                    id,
                }))
            } else {
                open.push(Open::Dropped);
                None
            }
        }
        Event::Start(Tag::Image {
            dest_url, title, ..
        }) => {
            if safe_url(&dest_url) {
                open.push(Open::Link);
                Some(Event::Start(Tag::Link {
                    link_type: LinkType::Inline,
                    dest_url,
                    title,
                    id: CowStr::Borrowed(""),
                }))
            } else {
                open.push(Open::Dropped);
                None
            }
        }
        Event::End(TagEnd::Link | TagEnd::Image) => match open.pop() {
            Some(Open::Link) => Some(Event::End(TagEnd::Link)),
            _ => None,
        },
        Event::Start(Tag::Table(cols)) => Some(Event::Start(Tag::Table(vec![
            pulldown_cmark::Alignment::None;
            cols.len()
        ]))),
        Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(_))) => Some(Event::Start(
            Tag::CodeBlock(CodeBlockKind::Fenced(CowStr::Borrowed(""))),
        )),
        Event::Start(Tag::Heading { level, .. }) => Some(Event::Start(Tag::Heading {
            level,
            id: None,
            classes: Vec::new(),
            attrs: Vec::new(),
        })),
        // Nicht eingeschaltet; sicherheitshalber als Text.
        Event::InlineMath(t) | Event::DisplayMath(t) => Some(Event::Text(t)),
        Event::Start(
            Tag::FootnoteDefinition(_)
            | Tag::MetadataBlock(_)
            | Tag::DefinitionList
            | Tag::DefinitionListTitle
            | Tag::DefinitionListDefinition
            | Tag::Superscript
            | Tag::Subscript,
        ) => None,
        Event::End(
            TagEnd::FootnoteDefinition
            | TagEnd::MetadataBlock(_)
            | TagEnd::DefinitionList
            | TagEnd::DefinitionListTitle
            | TagEnd::DefinitionListDefinition
            | TagEnd::Superscript
            | TagEnd::Subscript,
        ) => None,
        Event::FootnoteReference(t) => Some(Event::Text(t)),
        other => Some(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render(src: &str) -> String {
        super::render(src, &Titles::new())
    }

    fn render_note(src: &str) -> String {
        super::render_note(src, &Titles::new())
    }

    #[test]
    fn raw_html_is_text() {
        let h = render("Hallo <script>alert(1)</script>\n\n<img src=x onerror=alert(1)>\n");
        assert!(!h.contains("<script") && !h.contains("<img"), "{h}");
        assert!(h.contains("&lt;script&gt;"));
    }

    #[test]
    fn only_safe_links() {
        for bad in [
            "[x](javascript:alert(1))",
            "[x](JaVaScRiPt:alert(1))",
            "[x](<java\tscript:alert(1)>)",
            "[x](data:text/html,<b>)",
            "[x](vbscript:msgbox)",
            "<javascript:alert(1)>",
            "[x][r]\n\n[r]: javascript:alert(1)",
        ] {
            let h = render(bad);
            assert!(!h.contains("href"), "{bad} -> {h}");
            assert!(
                h.contains('x') || h.contains("javascript"),
                "Text bleibt: {h}"
            );
        }
        let h = render(
            "[a](https://example.org/?q=\"x\") [b](/eintrag/5) <mailto:a@b.de> <anna@firma.de>",
        );
        assert!(
            h.contains(r#"href="https://example.org/?q=%22x%22""#),
            "{h}"
        );
        assert!(h.contains(r#"href="/eintrag/5""#));
        assert!(h.contains(r#"href="mailto:a@b.de""#));
        assert!(h.contains(r#"href="mailto:anna@firma.de""#), "{h}");
    }

    #[test]
    fn images_become_links_and_attrs_are_dropped() {
        let h = render(
            "![Bild](https://example.org/a.png)\n\n| a | b |\n|:--|--:|\n| 1 | 2 |\n\n```js\nx\n```\n\n# T {#id .cls}\n\n- [x] fertig\n",
        );
        assert!(!h.contains("<img"), "{h}");
        assert!(
            h.contains(r#"<a href="https://example.org/a.png">Bild</a>"#),
            "{h}"
        );
        assert!(
            !h.contains("style") && !h.contains("class") && !h.contains("id="),
            "{h}"
        );
        assert!(h.contains("<table>") && h.contains("☑ fertig"));
    }

    #[test]
    fn notes_show_pictures_from_the_store() {
        assert_eq!(
            render_note("![Plan *A* \"<b>\"](/eintrag/5)").trim(),
            r#"<p><a href="/eintrag/5"><img src="/eintrag/5/vorschau/gross" alt="Plan A &quot;&lt;b&gt;&quot;" loading="lazy"></a></p>"#
        );
        // Im Link steht kein zweiter Link, ein Bild in der Beschreibung zählt nicht.
        assert_eq!(
            render_note("[![a](/eintrag/5)](https://x.de) ![b ![c](/eintrag/6)](/eintrag/7) d")
                .trim(),
            "<p><a href=\"https://x.de\"><img src=\"/eintrag/5/vorschau/gross\" alt=\"a\" loading=\"lazy\"></a> \
             <a href=\"/eintrag/7\"><img src=\"/eintrag/7/vorschau/gross\" alt=\"b c\" loading=\"lazy\"></a> d</p>"
        );
        // Außerhalb von Notizen bleibt es ein Link.
        assert!(!render("![a](/eintrag/5)").contains("<img"));
        for other in [
            "https://x.de/eintrag/5",
            "//x.de/eintrag/5",
            "/eintrag/",
            "/eintrag/05",
            "/eintrag/+5",
            "/eintrag/5/datei",
            "/eintrag/5?x",
            "/eintrag/99999999999999999999",
            "/abmelden",
            "javascript:alert(1)",
        ] {
            let src = format!("![a]({other})");
            assert!(!render_note(&src).contains("<img"), "{other}");
            assert!(images(&src).is_empty(), "{other}");
        }
    }

    #[test]
    fn pictures_are_listed_once_and_not_from_code() {
        let src = "![a](/eintrag/7) ![b][r] ![c](/eintrag/7) `![d](/eintrag/8)`\n\n    ![e](/eintrag/9)\n\n[r]: /eintrag/3\n";
        assert_eq!(images(src).into_iter().collect::<Vec<_>>(), [3, 7]);
    }

    #[test]
    fn links_to_notes_show_the_title_the_reader_may_see() {
        let titles = Titles::from([(5, "Plan <b> & \"x\"".to_owned())]);
        let show = |src: &str| super::render_note(src, &titles).trim().to_owned();
        let link = r#"<a href="/notiz/5">Plan &lt;b&gt; &amp; &quot;x&quot;</a>"#;
        for src in ["[](/notiz/5)", "[][r]\n\n[r]: /notiz/5", "![](/notiz/5)"] {
            assert_eq!(show(src), format!("<p>{link}</p>"), "{src}");
        }
        assert_eq!(
            super::render("[](/notiz/5)", &titles).trim(),
            show("[](/notiz/5)")
        );
        // Fehlt oder verborgen: derselbe Text. Eigener Text bleibt.
        assert_eq!(
            show("a [](/notiz/6) b [**mein** Text](/notiz/5)"),
            "<p>a <a href=\"/notiz/6\">Notiz nicht verfügbar</a> b \
             <a href=\"/notiz/5\"><strong>mein</strong> Text</a></p>"
        );
        // Ein Bild im Link ist sein Inhalt, andere leere Links bleiben leer.
        let h = show("[![a](/eintrag/7)](/notiz/5) [](/eintrag/5)");
        assert!(!h.contains("Plan") && h.contains("alt=\"a\""), "{h}");
        // Viele Links auf einen Titel blähen die Seite nicht auf.
        let h = show(&"[](/notiz/5) ".repeat(MAX_TITLES + 3));
        assert_eq!(h.matches("Plan").count(), MAX_TITLES);
        assert_eq!(h.matches(">Notiz</a>").count(), 3);
    }

    #[test]
    fn links_to_notes_are_listed_once_and_not_from_code() {
        let src = "[a](/notiz/7) [](/notiz/3) [b][r] ![c](/notiz/4) `[d](/notiz/8)`\n\n    [e](/notiz/9)\n\n\
                   [x](/notiz/05) [x](/notiz/5/verlauf) [x](https://x.de/notiz/5) [x](/eintrag/6) \\[](/notiz/1)\n\n[r]: /notiz/7\n";
        assert_eq!(note_links(src).into_iter().collect::<Vec<_>>(), [3, 4, 7]);
    }

    #[test]
    fn urls() {
        assert!(safe_url("https://x.de/a:b"));
        assert!(safe_url("/a:b"));
        assert!(safe_url("#oben"));
        assert!(safe_url("seite?x=a:b"));
        assert!(!safe_url("javascript:x"));
        assert!(!safe_url(" javascript:x"));
        assert!(!safe_url("ftp://x"));
        assert!(!safe_url(""));
    }
}
