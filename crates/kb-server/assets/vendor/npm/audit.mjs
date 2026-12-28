// Prüft die Pakete der package-lock.json gegen die bekannten Schwachstellen in der
// npm-Datenbank. Jede Meldung lässt die CI scheitern, außer sie steht hier mit Grund
// und Frist. Scheitert die Abfrage selbst, gilt das auch als Fehler.
import { spawnSync } from "node:child_process";
import { pathToFileURL } from "node:url";

/** Geduldete Meldungen, z. B. { id: "GHSA-…", grund: "…", bis: "2027-03-31" }. */
const AUSNAHMEN = [];

/** Liefert die Fehler zu einer Ausgabe von `npm audit --json`. */
export function pruefen(bericht, ausnahmen, heute) {
  if (!bericht?.vulnerabilities || !bericht.metadata?.dependencies?.total) {
    return [`Keine verwertbare Antwort: ${JSON.stringify(bericht?.error ?? bericht)}`];
  }
  const fehler = [];
  const gemeldet = new Set();
  for (const [paket, v] of Object.entries(bericht.vulnerabilities)) {
    // Texte in `via` nennen nur andere betroffene Pakete, die selbst in der Liste stehen.
    for (const m of v.via.filter((m) => typeof m === "object")) {
      const id = m.url.split("/").pop();
      if (gemeldet.has(id)) continue;
      gemeldet.add(id);
      const a = ausnahmen.find((a) => a.id === id);
      if (a?.grund && a.bis >= heute) {
        console.log(`geduldet bis ${a.bis}: ${id} (${a.grund})`);
      } else {
        fehler.push(`${paket}: ${m.title} (${m.severity}), ${m.url}${a ? ", Frist abgelaufen" : ""}`);
      }
    }
  }
  if (Object.keys(bericht.vulnerabilities).length > 0 && gemeldet.size === 0) {
    fehler.push("Meldungen ohne Einzelheiten, bitte `npm audit` ansehen");
  }
  for (const a of ausnahmen.filter((a) => !gemeldet.has(a.id))) {
    fehler.push(`Ausnahme ${a.id} wird nicht mehr gebraucht`);
  }
  return fehler;
}

if (import.meta.url === pathToFileURL(process.argv[1]).href) {
  const { stdout } = spawnSync("npm", ["audit", "--json"], { encoding: "utf8" });
  let bericht;
  try {
    bericht = JSON.parse(stdout);
  } catch {
    bericht = undefined;
  }
  const fehler = pruefen(bericht, AUSNAHMEN, new Date().toISOString().slice(0, 10));
  for (const f of fehler) console.error(`::error::${f}`);
  if (fehler.length > 0) process.exit(1);
  console.log(`${bericht.metadata.dependencies.total} Pakete, keine offenen Meldungen`);
}
