# Katzalog

Selbst gehosteter Wissensspeicher in einem Container: Notizen, Boards, Aufgaben mit Erinnerungen, Ablage für Dateien und Screenshots, Suche. Komplett offline, mehrere Benutzer, Web-Oberfläche, auf Debian 13.

> Fassung für kleine Teams. Dabei sind Benutzer, eine gemeinsame Ablage für alle, ein privater Bereich je Konto, Dateiablage mit Ordnern, Regeln zum Sortieren, Tags, Notizen mit Versionen, Boards mit Aufgaben und Erinnerungen, eine Verleihliste für Geräte, Suche (auch nach ähnlichen Inhalten), Links zwischen Notizen sowie Backup und Export als ZIP.

Das Projekt hat keine Lizenz. Es gibt keinen Support; Issues und Pull Requests von außen sind nicht vorgesehen. Das Repository nutzt Git-Objekte mit SHA-256 (Git ab 2.30).

Bis `0.1.0-beta.3` hieß die App Knowledgebase und das Repository `pupiknows`. Was beim Umstieg zu tun ist: [Update](docs/installation.md#von-knowledgebase-zu-katzalog).

## Installieren

Mit dem fertigen Image oder selbst gebaut, samt Update und Backup: [`docs/installation.md`](docs/installation.md).

## Ausprobieren

Mini-Demo mit Beispieldaten: `docker compose -f compose.demo.yaml up --build`, dann https://localhost:8443. Details und Demo-Konten: [`docs/betrieb.md`](docs/betrieb.md#mini-demo-zum-ausprobieren). Nie mit echten Daten benutzen.

## Aufbau

| Pfad | Inhalt |
| --- | --- |
| `crates/kb-server` | Hauptprozess (`knowledgebase`): Webserver, Oberfläche, Datenbank |
| `crates/kb-extract` | isolierter Hilfsprozess (`kb-extract`): liest hochgeladene Dateien und rechnet mit dem Sprachmodell, läuft mit Landlock, Seccomp und Limits |
| `crates/kb-ocr` | isolierter Hilfsprozess der Tiefensuche (`kb-ocr`): liest eine Datei mit Texterkennung (Tesseract), sucht darin und endet |
| `crates/kb-text` | Textvergleich und Nachrichten, die Server und Hilfsprozesse teilen |
| `docs/` | [Installation, Update, Backup](docs/installation.md), [Betrieb](docs/betrieb.md), [Kryptografie](docs/kryptografie.md) |
| `CHANGELOG.md` | Änderungen je Version, Text der Releases |

## Entwickeln

Voraussetzung: Rust laut `rust-toolchain.toml` (rustup installiert die Version automatisch). Für die Texterkennung unter Debian oder Ubuntu: `apt install libtesseract-dev tesseract-ocr-deu tesseract-ocr-eng`.

```sh
cargo build --locked --all-features   # vor den Tests: sie starten kb-extract und kb-ocr
cargo test --locked --all-features
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo fmt --check
```

Regeln: kein `unsafe` (außer begründet und dokumentiert in `kb-ocr/src/tesseract.rs`), keine `unwrap`/`expect`/`panic` im Produktionscode, jede neue Abhängigkeit braucht eine Begründung im PR.
