#!/usr/bin/env bash
# Liest Git-Tags (`v…`, einer je Zeile) und gibt die höchste Version des Kanals aus.
# Kanäle: `alpha`, `beta` und `latest` (Versionen ohne Zusatz).
set -euo pipefail

case "${1:?Aufruf: neueste-im-kanal.sh <Kanal>}" in
  latest) muster='^v[0-9]+\.[0-9]+\.[0-9]+$' ;;
  alpha | beta) muster="^v[0-9]+\\.[0-9]+\\.[0-9]+-$1(\\.[0-9]+)?\$" ;;
  *) echo "Unbekannter Kanal: $1" >&2; exit 1 ;;
esac
grep -E "$muster" | sort -V | tail -n 1 | cut -c 2-
