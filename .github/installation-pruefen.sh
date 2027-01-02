#!/usr/bin/env bash
# Prüft den kurzen Weg: compose.yaml starten, sonst nichts. Erwartet KB_IMAGE, KB_PORT
# und KB_TRUST_GATEWAY=true in der Umgebung und räumt am Ende die Volumes weg.
set -euo pipefail

dienst=knowledgebase
fehler() { echo "::error::$1"; exit 1; }
schluessel() { docker compose exec -T "$dienst" cat /key/master_key; }
bereit() {
  local stand=""
  for _ in $(seq 1 30); do
    stand="$(docker inspect -f '{{.State.Health.Status}}' "$(docker compose ps -q "$dienst")")"
    [ "$stand" = healthy ] && return 0
    sleep 2
  done
  fehler "Nicht bereit (Stand: $stand)"
}

[ ! -e .env ] || fehler "Hier liegt eine .env, geprüft wird ohne"
docker compose up -d --pull never
bereit
log="$(docker compose logs "$dienst")"
grep -q 'Einrichtungs-Code: ' <<<"$log" || fehler "Kein Einrichtungs-Code im Log"
grep -q 'Neuer Hauptschlüssel angelegt' <<<"$log" || fehler "Kein Hinweis auf den neuen Schlüssel"
erst="$(schluessel)"
[ "${#erst}" = 64 ] || fehler "Der Schlüssel hat ${#erst} statt 64 Zeichen"
if grep -qF "$erst" <<<"$log"; then fehler "Der Schlüssel steht im Log"; fi
ziel="$(curl -fsSkL -m 20 -o /dev/null -w '%{url_effective}' "http://127.0.0.1:$KB_PORT/")"
[ "$ziel" = "https://127.0.0.1:$KB_PORT/einrichtung" ] || fehler "http:// führt zu $ziel"

# Ein neuer Container behält Schlüssel und Daten.
docker compose up -d --pull never --force-recreate
bereit
[ "$(schluessel)" = "$erst" ] || fehler "Der Schlüssel hat sich geändert"

# Fehlt der Schlüssel zu vorhandenen Daten, startet die App nicht und legt keinen an.
docker compose run --rm -T --entrypoint rm "$dienst" -f /key/master_key
docker compose stop
code=0
ausgabe="$(timeout 60 docker compose run --rm -T "$dienst" 2>&1)" || code=$?
[ "$code" = 1 ] || fehler "Start ohne Schlüssel endet mit $code statt 1"
grep -q 'Der Hauptschlüssel fehlt' <<<"$ausgabe" || fehler "Keine klare Meldung zum Schlüssel"
[ -z "$(docker compose run --rm -T --entrypoint ls "$dienst" -A /key)" ] || fehler "Neuer Schlüssel trotz Daten"
docker compose down -v
echo "Installation ohne Vorbereitung geht"
