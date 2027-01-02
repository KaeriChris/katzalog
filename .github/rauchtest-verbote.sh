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

# Ohne TLS darf nur die Umleitung auf HTTPS kommen, ohne Inhalt und ohne Cookie.
antwort="$(curl -s -m 20 -i "http://$adresse/anmelden" | tr -d '\r')" || fehler "HTTP ohne TLS: keine Antwort"
grep -q '^HTTP/1.1 307 ' <<<"$antwort" || fehler "HTTP ohne TLS wird nicht umgeleitet"
grep -qix "location: https://$adresse/anmelden" <<<"$antwort" || fehler "Umleitung zeigt auf ein falsches Ziel"
if grep -qi '^set-cookie:' <<<"$antwort"; then fehler "Cookie ohne TLS"; fi
[ -z "$(sed '1,/^$/d' <<<"$antwort")" ] || fehler "Inhalt ohne TLS"
for art in "-d a=b" "-H Host:evil.example"; do
  # shellcheck disable=SC2086 # zwei Wörter: Option und Wert
  status="$(curl -s -m 20 $art -o /dev/null -w '%{http_code}' "http://$adresse/anmelden")" || fehler "HTTP ohne TLS: keine Antwort"
  [ "$status" = 400 ] || fehler "HTTP ohne TLS ($art): Status $status statt 400"
done

# Das normale Image kennt den Demo-Modus nicht.
code=0
ausgabe="$(timeout 60 docker run --rm "$image" demo 2>&1)" || code=$?
[ "$code" = 1 ] || fehler "Der Befehl demo endet mit $code statt 1"
grep -q 'Unbekannter Befehl' <<<"$ausgabe" || fehler "Der Befehl demo wird nicht abgelehnt"
echo "Alles Verbotene wird abgelehnt"
