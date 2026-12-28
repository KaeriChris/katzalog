#!/usr/bin/env bash
# Prüft am laufenden Container, was nicht gehen darf. Jede Prüfung unterscheidet
# „abgelehnt“ von „gar nicht erreicht“: Ein toter Server besteht hier nicht.
# `! befehl` taugt dafür nicht, denn `bash -e` bricht daran nie ab.
set -euo pipefail

adresse="${1:?Aufruf: rauchtest-verbote.sh <Host:Port> <Image>}"
image="${2:?Aufruf: rauchtest-verbote.sh <Host:Port> <Image>}"
fehler() { echo "::error::$1"; exit 1; }

kopf="$(curl -fsSk -m 20 --tlsv1.3 -D - -o /dev/null "https://$adresse/anmelden")" \
  || fehler "HTTPS mit TLS 1.3 geht nicht"
if grep -qi '^server:' <<<"$kopf"; then fehler "Die Antwort nennt die Server-Software"; fi

# 35: Der Server hat den Handshake abgelehnt.
code=0
curl -sk -m 20 --tls-max 1.2 -o /dev/null "https://$adresse/anmelden" || code=$?
[ "$code" = 35 ] || fehler "TLS 1.2 wird nicht abgelehnt (curl: $code)"

# Ohne TLS darf keine HTTP-Antwort kommen. 7 und 28: nicht erreicht.
code=0
status="$(curl -s -m 20 -o /dev/null -w '%{http_code}' "http://$adresse/anmelden")" || code=$?
case "$code" in
  0 | 7 | 28) fehler "HTTP ohne TLS wird nicht abgelehnt (curl: $code, Status: $status)" ;;
esac
[ "$status" = 000 ] || fehler "HTTP ohne TLS wird beantwortet (Status: $status)"

# Das normale Image kennt den Demo-Modus nicht.
code=0
ausgabe="$(timeout 60 docker run --rm "$image" demo 2>&1)" || code=$?
[ "$code" = 1 ] || fehler "Der Befehl „demo“ endet mit $code statt 1"
grep -q 'Unbekannter Befehl' <<<"$ausgabe" || fehler "Der Befehl „demo“ wird nicht abgelehnt"
echo "Alles Verbotene wird abgelehnt"
