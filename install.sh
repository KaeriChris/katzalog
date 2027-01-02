#!/bin/sh
# Installiert Katzalog mit Docker Compose. Freiwillig: Die Schritte stehen auch in
# docs/installation.md und gehen von Hand genauso.
#
#   sh install.sh [Ordner]        (ohne Angabe: ./katzalog)
#
# Holt compose.yaml, startet und zeigt Adresse, Einrichtungs-Code und Fingerabdruck.
# Liegt im Ordner schon eine .env, gilt sie. Eine vorhandene Installation bleibt, wie
# sie ist.
set -eu

VERSION=1.2.0
QUELLE="https://raw.githubusercontent.com/KaeriChris/katzalog/v$VERSION/compose.yaml"
DIENST=knowledgebase

fehler() {
  printf 'Fehler: %s\n' "$1" >&2
  exit 1
}

holen() {
  if command -v curl >/dev/null 2>&1; then
    curl -fsSL --proto '=https' --proto-redir '=https' -o "$2" "$1"
  elif command -v wget >/dev/null 2>&1; then
    wget -q -O "$2" "$1"
  else
    fehler 'curl oder wget fehlt.'
  fi
}

# Adresse für den Browser: die feste aus .env, sonst die erste des Servers.
adresse() {
  offen="$(docker compose port "$DIENST" 8080)"
  host="${offen%:*}"
  if [ "$host" = 0.0.0.0 ]; then
    host="$(hostname -I 2>/dev/null | cut -d ' ' -f 1)"
  fi
  printf '%s:%s' "${host:-<Adresse des Servers>}" "${offen##*:}"
}

warten() {
  i=0
  while [ "$i" -lt 60 ]; do
    id="$(docker compose ps -q "$DIENST")"
    stand="$(docker inspect -f '{{.State.Health.Status}}' "$id" 2>/dev/null || true)"
    if [ "$stand" = healthy ]; then return 0; fi
    sleep 2
    i=$((i + 1))
  done
  docker compose logs --tail 20 "$DIENST" >&2
  fehler 'Katzalog ist nicht gestartet. Der Grund steht im Log oben.'
}

# Alles in einer Funktion: Bricht das Herunterladen dieses Skripts ab, läuft nichts.
main() {
  ordner="${1:-katzalog}"
  command -v docker >/dev/null 2>&1 || fehler 'Docker fehlt.'
  docker compose version >/dev/null 2>&1 || fehler 'Docker Compose fehlt (Befehl „docker compose“).'
  docker info >/dev/null 2>&1 \
    || fehler 'Kein Zugriff auf Docker. Läuft es, und darf dieses Konto es benutzen (sonst sudo)?'
  if [ -e "$ordner/compose.yaml" ]; then
    fehler "In $ordner liegt schon eine compose.yaml. Für ein Update siehe docs/installation.md."
  fi
  if docker volume inspect "${DIENST}_kb-data" >/dev/null 2>&1; then
    fehler 'Hier gibt es schon Daten von Katzalog. Für ein Update siehe docs/installation.md.'
  fi

  mkdir -p "$ordner"
  cd "$ordner"
  holen "$QUELLE" compose.yaml.neu || fehler "$QUELLE lässt sich nicht laden."
  mv compose.yaml.neu compose.yaml
  docker compose pull
  docker compose up -d
  echo 'Warte, bis Katzalog bereit ist …'
  warten

  log="$(docker compose logs --no-log-prefix "$DIENST")"
  code="$(printf '%s\n' "$log" | sed -n 's/.*Einrichtungs-Code: \([A-Z0-9-]*\).*/\1/p' | tail -n 1)"
  finger="$(printf '%s\n' "$log" | sed -n 's/.*Fingerabdruck.*sha256=\([^ ]*\).*/\1/p' | tail -n 1)"
  cat <<ENDE

Katzalog läuft.

  Im Browser öffnen:   https://$(adresse)/
  Einrichtungs-Code:   ${code:-siehe docker compose logs $DIENST}

Der Browser warnt einmal vor dem Zertifikat. Dessen SHA-256-Fingerabdruck:
  ${finger:-siehe docker compose logs $DIENST}

Jetzt den Hauptschlüssel sichern, ohne ihn sind Daten und Backups nicht lesbar:
  cd $(pwd) && docker compose exec $DIENST cat /key/master_key
ENDE
}

main "$@"
