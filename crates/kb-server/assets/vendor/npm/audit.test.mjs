// node --test: Schlägt die Schwachstellenprüfung wirklich an?
import assert from "node:assert/strict";
import { test } from "node:test";
import { pruefen } from "./audit.mjs";

const HEUTE = "2027-01-15";
const metadata = { dependencies: { total: 3 } };
const meldung = { title: "Skript im PDF", severity: "high", url: "https://github.com/advisories/GHSA-aaaa-bbbb-cccc" };
const betroffen = {
  metadata,
  vulnerabilities: { "pdfjs-dist": { via: [meldung] }, darueber: { via: ["pdfjs-dist"] } },
};
const ausnahme = { id: "GHSA-aaaa-bbbb-cccc", grund: "nicht betroffen", bis: "2027-01-15" };

test("ohne Meldung grün", () => {
  assert.deepEqual(pruefen({ metadata, vulnerabilities: {} }, [], HEUTE), []);
});
test("eine Meldung ist ein Fehler, einmal je Schwachstelle", () => {
  assert.equal(pruefen(betroffen, [], HEUTE).length, 1);
});
test("Ausnahmen gelten nur mit Grund und bis zur Frist", () => {
  assert.deepEqual(pruefen(betroffen, [ausnahme], HEUTE), []);
  assert.equal(pruefen(betroffen, [ausnahme], "2027-01-16").length, 1);
  assert.equal(pruefen(betroffen, [{ ...ausnahme, grund: "" }], HEUTE).length, 1);
});
test("überflüssige Ausnahmen fallen auf", () => {
  assert.equal(pruefen({ metadata, vulnerabilities: {} }, [ausnahme], HEUTE).length, 1);
});
test("keine Antwort ist ein Fehler", () => {
  for (const b of [undefined, {}, { error: { code: "ENOTFOUND" } }, { vulnerabilities: {} }]) {
    assert.equal(pruefen(b, [], HEUTE).length, 1);
  }
});
