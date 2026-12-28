# Eingebaute Fremd-Bibliotheken

Jede Datei ist in fester Version eingecheckt. Die SHA-256-Prüfsumme steht zusätzlich
im Code (`src/assets.rs`) und wird von einem Test geprüft; eine veränderte Datei lässt
die CI scheitern.

| Datei | Herkunft | Version | Lizenz | SHA-256 |
| --- | --- | --- | --- | --- |
| `sortable-1.15.7.min.js` | npm `sortablejs`, `Sortable.min.js` (Tarball-Integrität `sha512-Kk8wLQPlS+yi1ZEf48a4+fzHa4yxjC30M/Sr2AnQu+f/MPwvvX9XjZ6OWejiz8crBsLwSq8GHqaxaET7u6ux0A==` gegen die Registry geprüft) | 1.15.7 | MIT (`sortable-LICENSE`) | `bf4241bc73fef7f11c59a283a69fe8051cdd31c6d8ff5a2b9ba219e7831fcf76` |
| `codemirror-6.min.mjs` | aus npm-Paketen gebaut, siehe unten | 6, genaue Stände in `npm/package-lock.json` | MIT (`codemirror-LICENSE`) | `868b8abceeac65e3eb1369756d1c96ed34ba3b2b32d0398d71b653aaa927b39d` |
| `pdfjs-6.5.438-pdf.min.mjs` | npm `pdfjs-dist` 6.5.438, `build/pdf.min.mjs` (Tarball-Integrität `sha512-vg8Pw1x+AFKy4AMDvhuWl5cOYV8d698UoEANoFFhc79hqXDnZQqnOXoxw3HG907WHOg1JYOvLhP756boddFxpA==` gegen die Registry geprüft) | 6.5.438 | Apache-2.0 (`pdfjs-LICENSE`) | `3a88402882cfa3e7e72c2c9b5149f52f0f88baf1c5b62aa11a41abdbc2072440` |
| `pdfjs-6.5.438-pdf.worker.min.mjs` | dieselbe Quelle, `build/pdf.worker.min.mjs` | 6.5.438 | Apache-2.0 (`pdfjs-LICENSE`) | `1e64c8240e54735ec5913b37acd5134747799cb8c6bb3777c70adbc01232d2aa` |
| `pdfjs-6.5.438-openjpeg_nowasm_fallback.js` | dieselbe Quelle, `wasm/openjpeg_nowasm_fallback.js` (JPEG 2000 ohne WebAssembly) | 6.5.438 | BSD-2-Clause und Apache-2.0 (`pdfjs-openjpeg-LICENSE`) | `2855f1590e7fd7abbbf204cd13a5c09d30c92fe2c9313fb72b64aa763fe8b4f3` |
| `pdfjs-6.5.438-jbig2_nowasm_fallback.js` | dieselbe Quelle, `wasm/jbig2_nowasm_fallback.js` (JBIG2 ohne WebAssembly) | 6.5.438 | BSD-3-Clause und Apache-2.0 (`pdfjs-jbig2-LICENSE`) | `70150223396487e1ccfef7eac61fc780074ad7fcc9e843b702a8a3bc23107494` |

pdf.js läuft ohne WebAssembly (`useWasm: false`), weil die CSP kein
`'wasm-unsafe-eval'` erlaubt; die `.wasm`-Dateien sind deshalb nicht eingebaut.
Ebenfalls nicht eingebaut: Viewer-Oberfläche, Text- und Link-Ebene, Skript-Sandbox
(`pdf.sandbox`), Standardschriften und CMaps.

## Herkunft und Schwachstellen

`npm/package.json` nennt alle Bibliotheken, `npm/package-lock.json` die genauen Stände
mit Prüfsummen. `npm/build.mjs` erzeugt daraus alle Dateien hier: CodeMirror gibt es nur
als einzelne Module (`npm/entry.mjs` zählt auf, was der Editor braucht), `esbuild` macht
eine Datei daraus; pdf.js und SortableJS werden unverändert übernommen. Die CI macht das
nach und scheitert, wenn nicht Byte für Byte dasselbe herauskommt.

Die CI fragt außerdem bei jedem PR und jeden Montag die npm-Datenbank nach bekannten
Schwachstellen (`npm/audit.mjs`). Eine Meldung lässt sie scheitern. Betrifft sie die App
nicht, kommt sie dort mit Grund und Frist in die Ausnahmen.

Andere Fassung einbauen: Version in `npm/package.json` ändern, dann

```sh
cd npm
npm install --ignore-scripts
npm run build
node audit.mjs
```

Danach Prüfsummen hier und in `src/assets.rs` nachziehen, bei pdf.js und SortableJS auch
die Dateinamen und die Lizenzdateien.

Node.js ist nur dafür nötig, weder zum Bauen des Images noch im Betrieb.
