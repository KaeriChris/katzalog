#!/usr/bin/env bash
# Sagt, wie weit das Release einer Version ist: „neu“ (kein Git-Tag) oder
# „angefangen“ (Git-Tag auf genau diesem Commit). Steht der Tag auf einem anderen
# Commit, endet das Skript mit Fehler.
set -euo pipefail

version="${1:?Aufruf: release-stand.sh <Version> <Commit>}"
commit="${2:?Aufruf: release-stand.sh <Version> <Commit>}"
# Die Abfrage liefert alle Tags, die so anfangen.
tags="$(gh api "repos/$GITHUB_REPOSITORY/git/matching-refs/tags/v$version" \
  --jq '.[] | .ref + " " + .object.sha')"
da="$(awk -v ref="refs/tags/v$version" '$1 == ref { print $2 }' <<<"$tags")"
case "$da" in
  "") echo neu ;;
  "$commit") echo angefangen ;;
  *)
    echo "::error::v$version gibt es schon, auf einem anderen Commit. Erst die Version in Cargo.toml erhöhen." >&2
    exit 1
    ;;
esac
