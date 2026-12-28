// Erzeugt alle Fremd-Dateien in ../ aus den Paketen der package-lock.json:
// CodeMirror wird gebaut, pdf.js und SortableJS unverändert übernommen. Alte
// Fassungen verschwinden dabei. Danach darf sich im Repository nichts geändert
// haben, sonst scheitert die CI.
import { copyFileSync, readFileSync, readdirSync, rmSync } from "node:fs";
import { buildSync } from "esbuild";

const version = (name) =>
  JSON.parse(readFileSync(`node_modules/${name}/package.json`, "utf8")).version;

for (const f of readdirSync("..")) {
  if (/\.m?js$/.test(f)) rmSync(`../${f}`);
}

buildSync({
  entryPoints: ["entry.mjs"],
  bundle: true,
  minify: true,
  format: "esm",
  target: "es2022",
  legalComments: "none",
  outfile: "../codemirror-6.min.mjs",
});

copyFileSync(
  "node_modules/sortablejs/Sortable.min.js",
  `../sortable-${version("sortablejs")}.min.js`,
);
for (const f of [
  "build/pdf.min.mjs",
  "build/pdf.worker.min.mjs",
  "wasm/openjpeg_nowasm_fallback.js",
  "wasm/jbig2_nowasm_fallback.js",
]) {
  copyFileSync(
    `node_modules/pdfjs-dist/${f}`,
    `../pdfjs-${version("pdfjs-dist")}-${f.split("/").pop()}`,
  );
}
