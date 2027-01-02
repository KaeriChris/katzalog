# Installation, Update und Backup

Schritt für Schritt vom leeren Server bis zum geprobten Backup. Was die App im Einzelnen tut und alle Einstellungen: [`betrieb.md`](betrieb.md).

## Voraussetzungen

- Linux auf **amd64**, empfohlen Debian 13. Der Kernel braucht Landlock und Seccomp (bei Debian 13 vorhanden); ohne wirksame Seccomp-Sperre startet die App nicht.
- **Docker** mit Compose ab 2.24.4: entweder `sudo apt install docker.io docker-compose` oder die Docker Engine aus dem Docker-Repository. Die Befehle unten braucht ein Konto, das Docker benutzen darf (Gruppe `docker`, gleichbedeutend mit Root-Rechten); sonst `sudo` davor setzen.
- **Speicher:** bis 2 GB RAM für den Container. Platz für die Dateien, dazu je Backup noch einmal so viel (höchstens 5 bleiben liegen).
- Browser ab Mitte 2024 (Chrome/Edge 123, Firefox 121, Safari 17.5).

## Installieren

1. Die Compose-Datei holen und starten:

   ```sh
   mkdir katzalog && cd katzalog
   curl -fLO https://raw.githubusercontent.com/KaeriChris/katzalog/v1.2.0/compose.yaml
   docker compose up -d
   ```

   Mehr braucht es nicht, auch keine `.env`. In Oberflächen wie Portainer den Inhalt der Datei als neuen Stack einfügen, der Stack heißt `knowledgebase`.

2. Im Browser `<Adresse des Servers>:8080` öffnen, zum Beispiel `192.168.1.10:8080`. Die App leitet selbst auf HTTPS um. Der Browser warnt vor dem selbst signierten Zertifikat: den SHA-256-Fingerabdruck im Zertifikatsdialog mit dem aus dem Log vergleichen, dann bestätigen.
3. Den Einrichtungs-Code eingeben und dem Assistenten folgen ([Einrichtung](betrieb.md#einrichtung)). Code und Fingerabdruck zeigt:

   ```sh
   docker compose logs knowledgebase | grep -E 'Einrichtungs-Code|Fingerabdruck'
   ```

4. **Den Hauptschlüssel sichern**, zum Beispiel im Passwort-Manager:

   ```sh
   docker compose exec knowledgebase cat /key/master_key
   ```

   Die App hat ihn beim ersten Start selbst angelegt, im eigenen Volume `kb-key`. **Ohne ihn sind Daten und Backups verloren**, und er steckt in keinem Backup. Nur wer immer den ganzen Server sichert, hat ihn dabei.

Auf dem Server selbst ebenfalls dessen Adresse nehmen, `localhost` wird [abgewiesen](betrieb.md#netz-wer-darf-rein).

### Mit dem Skript

`install.sh` erledigt Schritt 1 und zeigt am Ende Adresse, Code und Fingerabdruck. Es ist nur eine Abkürzung und rührt eine vorhandene Installation nicht an:

```sh
curl -fLO https://raw.githubusercontent.com/KaeriChris/katzalog/v1.2.0/install.sh
sh install.sh
```

### Anpassen

Alles hier ist freiwillig. Werte kommen in eine Datei `.env` neben `compose.yaml`, danach `docker compose up -d`. Alle Werte: [Konfiguration](betrieb.md#konfiguration).

- **Anderer Port:** `KB_PORT=8443`
- **Aufruf über einen Namen:** `KB_TRUSTED_HOSTS=kb.home.arpa`
- **Nur eine Adresse des Servers:** `KB_BIND_ADDRESS=192.168.1.10`. Ohne diese Zeile ist der Port auf allen offen, denn Docker-Ports umgehen `ufw`. Verbindungen von außerhalb privater Netze trennt die App selbst. Hängt der Server direkt am Internet, die Zeile trotzdem setzen, dazu die [Regel gegen ausgehende Verbindungen](betrieb.md#netz-kein-weg-nach-draußen).
- **Genau ein Image festlegen:** Die Zeile `KB_IMAGE=…@sha256:…` steht im Release. Damit startet nur dieses Image, und sie muss bei jedem Update mit. Herkunft prüfen: [Signatur](betrieb.md#versionen-und-releases).
- **Eigenes Zertifikat:** [HTTPS](betrieb.md#https). Mit eigenem Proxy: [Reverse Proxy](#hinter-einem-reverse-proxy).
- **Passphrase statt Schlüssel auf dem Server:** [Tresor-Modus](betrieb.md#tresor-modus-passphrase), nur vor dem ersten Start.

### Eigene Schlüsseldatei

Wer den Schlüssel selbst verwaltet, legt ihn **vor dem ersten Start** an. Er gehört dem Benutzer `10001`, unter dem die App läuft:

```sh
install -d -m 0700 secrets
(umask 077 && head -c 32 /dev/urandom | base64 > secrets/kb_master_key)
sudo chown 10001:10001 secrets/kb_master_key && sudo chmod 0400 secrets/kb_master_key
```

Dazu `compose.override.yaml` neben `compose.yaml`; Compose liest sie von selbst mit:

```yaml
services:
  knowledgebase:
    environment:
      KB_MASTER_KEY_FILE: /run/secrets/kb_master_key
    secrets: [kb_master_key]

secrets:
  kb_master_key:
    file: ./secrets/kb_master_key
```

### Image selbst bauen

Statt der Compose-Datei das ganze Repository holen (Git ab 2.30):

```sh
git clone --branch v1.2.0 https://github.com/KaeriChris/katzalog.git
cd katzalog
echo 'COMPOSE_FILE=compose.yaml:compose.build.yaml' >> .env
docker compose up -d --build   # der erste Bau dauert einige Minuten
```

Mit `COMPOSE_FILE` liest Compose eine eigene `compose.override.yaml` nur mit, wenn sie dort ebenfalls steht.

Der Bau lädt das Sprachmodell (etwa 135 MB) von `huggingface.co` und prüft es gegen eine feste Prüfsumme. Im Betrieb lädt die App nichts nach.

## Hinter einem Reverse Proxy

Der Proxy übernimmt HTTPS, die App hängt nur noch in einem internen Netz ohne Weg nach draußen. Beispiel mit Caddy und eigenem Zertifikat (`secrets/tls.crt`, `secrets/tls.key`), getestet am 23.12.2026.

`compose.override.yaml` neben `compose.yaml`; Compose liest sie von selbst mit:

```yaml
services:
  knowledgebase:
    ports: !reset []
    networks: !override [kb-intern]
  proxy:
    image: caddy:2
    restart: unless-stopped
    ports:
      - "${KB_BIND_ADDRESS:-0.0.0.0}:443:443"
    volumes:
      - ./Caddyfile:/etc/caddy/Caddyfile:ro
      - ./secrets/tls.crt:/certs/tls.crt:ro
      - ./secrets/tls.key:/certs/tls.key:ro
      - caddy-data:/data
    networks:
      kb-intern: { ipv4_address: 172.30.7.2 }
      kb-proxy: {}

networks:
  kb-net: !reset null
  kb-intern:
    internal: true
    ipam:
      # ip_range hält die feste Adresse des Proxys frei.
      config: [{ subnet: 172.30.7.0/24, ip_range: 172.30.7.128/25 }]
  kb-proxy:
    ipam:
      config: [{ subnet: 172.30.8.0/24, gateway: 172.30.8.1 }]

volumes:
  caddy-data:
```

`Caddyfile`:

```
{
	auto_https disable_redirects
}

kb.home.arpa {
	tls /certs/tls.crt /certs/tls.key {
		protocols tls1.3
	}
	header Strict-Transport-Security "max-age=63072000"

	# Ohne echte Quelladresse käme jeder mit der Gateway-Adresse an.
	@gateway remote_ip 172.30.8.1
	abort @gateway

	reverse_proxy knowledgebase:8080
}
```

Zusätzlich in `.env`:

```sh
KB_TLS=off
KB_TRUSTED_PROXIES=172.30.7.2
KB_TRUSTED_HOSTS=kb.home.arpa
```

Die App ist dann unter `https://kb.home.arpa/` erreichbar. Bei `KB_TRUSTED_PROXIES` nur die Adresse des Proxys eintragen, nie ein ganzes Netz mit anderen Rechnern: Wer dort steht, bestimmt, welche Client-Adresse die App sieht.

Die App prüft das Netz des Clients nur anhand dessen, was der Proxy meldet. Er muss also die **echte Quelladresse** sehen. Bei Rootless-Docker mit dem Standard-Porttreiber und bei Aufrufen über `localhost` sieht er stattdessen die Gateway-Adresse des Docker-Netzes, und die gilt der App als privat. Die Regel `@gateway` weist solche Verbindungen ab; ohne sie wäre die App auf einem Server am Internet für jeden erreichbar.

Andere Proxys müssen diese Sperre ebenfalls haben, `Host` unverändert weitergeben, `X-Forwarded-For` setzen und große Uploads zulassen (nginx: `client_max_body_size 512m`, `proxy_request_buffering off`). Für die Live-Aktualisierung darf der Proxy Antworten nicht sammeln und ruhige Verbindungen erst nach mehr als 30 Sekunden trennen; Caddy und nginx tun das ohne weitere Einstellung.

## Update

1. Die Änderungen im [Release](https://github.com/KaeriChris/katzalog/releases) lesen, auch die der übersprungenen Versionen.
2. Unter **Verwaltung → Backup** ein Backup erstellen und herunterladen. Damit geht es zurück, falls etwas nicht stimmt.
3. `compose.yaml` der neuen Version holen, in den bisherigen Ordner (`curl` wie bei der [Installation](#installieren), mit der neuen Versionsnummer). Eigene Anpassungen gehören deshalb in `.env` oder `compose.override.yaml`, nicht in diese Datei.
4. Steht in `.env` eine Zeile `KB_IMAGE`, sie löschen oder durch die aus dem neuen Release ersetzen. Sonst bleibt die alte Version.
5. `docker compose pull && docker compose up -d`
6. Mit `docker compose ps` prüfen, ob nach etwa einer halben Minute `healthy` dasteht, und einmal anmelden. Die Version steht unten auf jeder Seite.

Wer selbst baut: `git fetch --tags && git checkout v<Version>`, dann `docker compose up -d --build`.

Passt die Datenbank nicht mehr zur neuen Version, stellt die App sie beim Start um und legt vorher eine Kopie der Datenbank unter `/data/db/backups/` an (die letzten 5 bleiben). Debian-Updates für das Image kommen mit dem nächsten Release.

### Von 1.1.0 oder älter

Bis `1.1.0` lag der Hauptschlüssel in `secrets/kb_master_key`. Die neue `compose.yaml` sucht ihn im Volume `kb-key`. **Vor Schritt 5 des Updates** die `compose.override.yaml` aus [Eigene Schlüsseldatei](#eigene-schlüsseldatei) anlegen, dann gilt die vorhandene Datei weiter. Einen neuen Schlüssel dafür nicht erzeugen.

Wird das vergessen, passiert den Daten nichts: Die App startet nicht, meldet „Der Hauptschlüssel fehlt“ und legt keinen neuen an. Die Datei nachholen und `docker compose up -d` wiederholen. Im Tresor-Modus ist nichts zu tun.

### Von 0.5.0-beta oder älter

Seit `1.0.0` gibt es nur noch eine gemeinsame Ablage für alle. Das Update ändert deshalb, wer was sieht. **Vorher prüfen:**

- **Alle Konten sehen die gemeinsame Ablage** und dürfen dort ablegen, ändern und löschen. Das gilt auch für Konten, die dort entfernt oder auf „Lesen“ gesetzt waren. Was nicht alle sehen sollen, vor dem Update in einen privaten Bereich verschieben oder herausnehmen.
- **Weitere geteilte Bereiche** bleiben für ihre bisherigen Mitglieder offen, lassen sich danach aber nicht mehr verwalten oder löschen. Am besten vorher auflösen.
- **Abgelehnte Aufgaben** bleiben abgelehnt: Wer abgelehnt hat, ist nicht zuständig. Haben alle abgelehnt, ist die Karte frei. Nur mit `1.0.0` selbst erscheinen sie wieder bei der Person; das Update auf `1.1.0` räumt das auf.
- **Gruppen, die Rolle „Vorgesetzt“ und Bücher** entfallen. Zuweisungen an einzelne Personen und die Notizen bleiben.

Datenbanken und Backups der Fassung `katzalog-enterprise` lassen sich hier nicht verwenden. Die App erkennt sie, startet nicht und ändert nichts.

### Der Name `knowledgebase`

So hieß die App am Anfang. Compose-Projekt, Dienst und Programm heißen weiter so, ebenso die Datenbank, die Backup-Dateien (`knowledgebase-….kbb`) und der Ordner `/opt/knowledgebase`. An ihnen hängen das Volume mit den Daten und eigene Ergänzungen, also nichts davon umbenennen: Mit einem anderen Projektnamen legt Compose ein neues, leeres Volume an. Die Daten sind dann nicht weg, liegen aber noch im alten.

## Zurück auf die alte Version

Eine ältere Version öffnet eine umgestellte Datenbank nicht („kein Downgrade“ im Log). Alles, was seit dem Update dazukam, geht beim Zurückgehen verloren.

**Mit dem Backup von vor dem Update** (empfohlen, enthält auch die Dateien):

1. `docker compose stop`
2. Die `compose.yaml` der alten Version holen und in `.env` die Zeile `KB_IMAGE` aus dem alten Release eintragen. Vor `1.2.0` braucht es dort auch `KB_BIND_ADDRESS`, und der Schlüssel muss in `secrets/kb_master_key` liegen ([Eigene Schlüsseldatei](#eigene-schlüsseldatei), nur mit dem bisherigen statt einem neuen Schlüssel).
3. Das Backup [einspielen](#backup-einspielen) und starten.

**Ohne dieses Backup** bleibt die Kopie der Datenbank, die beim Update entstanden ist. Dateien, die seit dem Update endgültig gelöscht wurden, fehlen dann. Umgekehrt kennt die Kopie Dateien nicht, die seit dem Update dazukamen: Die App löscht sie nach 30 Tagen. Die Befehle unten legen deshalb neben der jetzigen Datenbank auch alle Dateien beiseite (als zweiter Verweis auf dieselben Daten, das braucht kaum Platz). Schritt 1 und 2 wie oben, danach:

```sh
docker compose run --rm --entrypoint ls knowledgebase /data/db/backups
docker compose run --rm --entrypoint sh knowledgebase -ec '
  test -f "/data/db/backups/$1"
  mkdir /data/vor-rueckweg
  cp -al /data/blobs /data/vor-rueckweg/blobs
  mv /data/db/knowledgebase.db* /data/vor-rueckweg/
  cp "/data/db/backups/$1" /data/db/knowledgebase.db
  echo Fertig.' sh pre-migration-v20-1798022016.db
```

Den Namen in der letzten Zeile durch einen aus der Liste ersetzen; `v20` ist der Stand der Datenbank vor dem Update. Erst wenn „Fertig.“ erscheint, mit `docker compose up -d` starten. Läuft alles und wird der neuere Stand nicht mehr gebraucht, den Ordner löschen: `docker compose run --rm --entrypoint rm knowledgebase -r /data/vor-rueckweg`. Bis dahin belegen auch gelöschte Dateien noch Platz.

**Doch wieder vor auf den neueren Stand:** solange `/data/vor-rueckweg` da ist. Was in der Zwischenzeit in der alten Version geändert wurde, fehlt danach. `docker compose stop`, die neuere `compose.yaml` holen und in `.env` die Zeile `KB_IMAGE` anpassen oder löschen, dann:

```sh
docker compose run --rm --entrypoint sh knowledgebase -ec '
  test -f /data/vor-rueckweg/knowledgebase.db
  mkdir /data/vor-vorweg
  mv /data/db/knowledgebase.db* /data/vor-vorweg/
  mv /data/vor-rueckweg/knowledgebase.db* /data/db/
  cp -al --update=none /data/vor-rueckweg/blobs/. /data/blobs/
  echo Fertig.'
```

Nach „Fertig.“ starten. Läuft alles, beide Ordner löschen (`/data/vor-rueckweg` und `/data/vor-vorweg`).

## Backup

Unter **Verwaltung → Backup** erstellen, prüfen und herunterladen, am besten nach festem Rhythmus: Einen Zeitplan gibt es noch nicht. Einzelheiten: [Backups](betrieb.md#backup).

Für den Ernstfall braucht es drei Dinge, getrennt voneinander aufbewahrt:

| Was | Wo es liegt | Im Backup enthalten? |
| --- | --- | --- |
| Backup-Datei (`.kbb`) | heruntergeladen, auf einem anderen Gerät | – |
| Hauptschlüssel oder Passphrase | Passwort-Manager | **nein** |
| `compose.yaml` und, falls vorhanden, `.env`, `compose.override.yaml`, eigenes Zertifikat | Kopie des Ordners, ohne `secrets/kb_master_key` | nein |

Netze und Hostnamen, die in der Oberfläche ergänzt wurden, sind ebenfalls nicht enthalten und werden nach dem Einspielen neu eingetragen.

## Backup einspielen

Geht nur auf dem Server, nicht in der Oberfläche: Ein gekapertes Admin-Konto kann so nicht alles überschreiben.

```sh
docker compose stop
# Backup, das noch im Volume liegt (erst die Namen anzeigen):
docker compose run --rm --entrypoint ls knowledgebase /data/backups
docker compose run --rm knowledgebase restore /data/backups/knowledgebase-20261223-021500.kbb
# oder eine heruntergeladene Datei (muss für alle lesbar sein, sie ist verschlüsselt):
chmod a+r backup.kbb
docker compose run --rm -v "$PWD/backup.kbb:/backup.kbb:ro" knowledgebase restore /backup.kbb
docker compose up -d
```

- Der Befehl prüft das ganze Backup und packt es daneben aus. Erst wenn alles stimmt, tauscht er es gegen die vorhandenen Daten. Passt der Schlüssel nicht oder ist die Datei beschädigt, ändert sich nichts. Wird der Tausch selbst unterbrochen, bringt ihn der nächste Start zu Ende.
- Läuft die App noch, bricht er ab (`/data/lock`). Ein zweiter Server auf demselben Volume startet aus demselben Grund nicht.
- Im Tresor-Modus fragt er nach der Passphrase, die beim Erstellen galt. Sie gilt danach auch wieder für die App.
- Die bisherigen Daten liegen danach unter `/data/before-restore-…`. Wenn alles stimmt, löschen: `docker compose run --rm --entrypoint sh knowledgebase -c 'rm -r /data/before-restore-*'`. Der Platz muss für beide Stände reichen.
- Alle Sitzungen enden. Konten, Passwörter und Rechte sind wieder die vom Zeitpunkt des Backups: seitdem gesperrte Konten und entzogene Rechte prüfen.
- Ein Backup einer älteren Version geht; die Datenbank wird beim nächsten Start angepasst. Eines aus einer neueren Version wird abgelehnt.

### Auf einem neuen Server

1. Die `compose.yaml` holen wie bei der [Installation](#installieren), aber **noch nicht starten**.
2. Den alten Schlüssel zurücklegen, bevor die App einen neuen anlegt:

   ```sh
   docker compose run --rm -T --entrypoint sh knowledgebase -c 'umask 377 && cat > /key/master_key'
   # Schlüssel einfügen, Enter, dann Strg+D
   ```

   Meldet der Befehl „Permission denied“, gibt es dort schon einen Schlüssel, die App lief also schon einmal. Sind darin keine Daten, mit `docker compose down -v` von vorn beginnen.

3. Die heruntergeladene Datei wie oben einspielen, dann `docker compose up -d`. Der Einrichtungs-Assistent entfällt, es gelten die alten Konten.

So lässt sich das Einspielen auch gefahrlos auf einem anderen Rechner proben, bevor es darauf ankommt.

## Entfernen

`docker compose down` entfernt den Container und behält die Daten. **`docker compose down -v` löscht auch alle Daten, die Backups im Volume und den Hauptschlüssel**, endgültig.

## Wenn etwas nicht geht

Zuerst ins Log sehen: `docker compose logs --tail 50 knowledgebase`.

| Zeichen | Ursache und Abhilfe |
| --- | --- |
| `port is already allocated` beim Start | Ein anderes Programm nutzt den Port. In `.env` mit `KB_PORT` einen anderen wählen. |
| `cannot assign requested address` beim Start | `KB_BIND_ADDRESS` ist keine Adresse dieses Servers. |
| Verbindung bricht sofort ab | Das Netz des Geräts ist nicht erlaubt (Log: „nicht erlaubtes Netz“). VPN-Netze in `KB_ALLOWED_NETWORKS` ergänzen. Oder: Aufruf über `localhost` statt über die Adresse des Servers. |
| „Ungültige Anfrage“ oder „Nur über https:// erreichbar“ | Der Name in der Adresszeile fehlt in `KB_TRUSTED_HOSTS`, oder der Proxy setzt kein `X-Forwarded-For`. Der Grund steht im Log (`BadHost`: der Name). Ein Proxy, der die App ohne `KB_TLS=off` über `http://` anspricht, landet in einer Endlos-Umleitung. |
| Startet nicht: „Schlüsseldatei nicht lesbar“ oder „hat Rechte …“ | Besitzer und Rechte setzen wie bei [Eigene Schlüsseldatei](#eigene-schlüsseldatei). |
| Startet nicht: „Der Hauptschlüssel fehlt“ | Es gibt Daten, aber keinen Schlüssel dazu. Nach einem Update: [Von 1.1.0 oder älter](#von-110-oder-älter). Sonst den gesicherten zurücklegen, wie unter [Auf einem neuen Server](#auf-einem-neuen-server), Schritt 2. |
| Startet nicht: „Hauptschlüssel lässt sich nicht anlegen“ | Der Ordner `/key` gehört nicht dem Benutzer `10001`. Das passiert nur mit einem eigenen Ordner statt des Volumes. |
| Startet nicht: „falscher Schlüssel oder beschädigte Datei“ | Der Schlüssel im Volume `kb-key` oder in `secrets/` ist nicht der, mit dem die Daten angelegt wurden. |
| Startet nicht: „kein Downgrade“ | Siehe [Zurück auf die alte Version](#zurück-auf-die-alte-version). |
| Startet nicht: „stammt aus einer anderen Fassung“ | Die Daten gehören zu `katzalog-enterprise`. Sie sind unverändert; wieder die bisherige `compose.yaml` und das bisherige Image nehmen. |
| Startet nicht: „Die Datenbank fehlt oder ist leer“ | Unter `/data/db/` liegt keine Datenbank, die Dateien sind aber noch da. Datenbank zurücklegen oder ein Backup einspielen; nichts löschen. |
| Einrichtungs-Code wird abgelehnt | Er gilt nur bis zum Neustart; im Log gilt der letzte. |
| Alle Admin-Passwörter vergessen | Es gibt keinen Notzugang. Ein Backup einspielen, dessen Passwörter bekannt sind. |
