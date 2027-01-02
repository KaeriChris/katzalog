# Änderungen

Eine Überschrift je Version. Der Abschnitt wird beim Release zur Beschreibung auf GitHub.

## 1.2.0

Die Installation ist jetzt ein einziger Befehl, und die Tiefensuche liest auch Word, Excel und TIFF. **Wer von `1.1.0` oder älter kommt, legt vor dem Start die `compose.override.yaml` für den bisherigen Schlüssel an**, Schritt für Schritt in der [Anleitung](https://github.com/KaeriChris/katzalog/blob/v1.2.0/docs/installation.md#von-110-oder-älter). Vorher ein Backup erstellen und herunterladen.

- **Einfache Installation:** `compose.yaml` holen, `docker compose up -d`, fertig. Keine `.env` und keine Schlüsseldatei mehr nötig, die Version steht schon drin.
- **Hauptschlüssel:** Die App legt ihn beim ersten Start selbst an, in einem eigenen Volume getrennt von den Daten. Gibt es schon Daten, aber keinen Schlüssel, startet sie nicht und legt keinen neuen an. Der Assistent zeigt, wie man eine Kopie sichert. Eine eigene Schlüsseldatei geht weiter.
- **Ohne `https://` eintippen:** `<Adresse>:8080` reicht, die App leitet auf HTTPS um. Bisher brach die Verbindung ab.
- **Port auf allen Adressen:** `KB_BIND_ADDRESS` ist nicht mehr Pflicht. Ohne Angabe ist der Port auf allen Adressen des Servers offen, fremde Netze trennt die App wie bisher selbst.
- **Installations-Skript:** `install.sh` startet alles und zeigt Adresse, Einrichtungs-Code und Fingerabdruck. Es ist freiwillig.
- **Selbst bauen:** geht jetzt mit `compose.build.yaml` zusätzlich zu `compose.yaml`.
- **Kittys Fell:** Unter „Konto“ stehen acht Felle zur Auswahl, von orange getigert bis Siam. Die Wahl gilt für das eigene Konto auf allen Geräten. Wer nichts ändert, behält Schwarz-Weiß.
- **Kitty im dunklen Design:** Die beiden dunklen Felle haben dort einen helleren Umriss und heben sich besser ab.
- **Tiefensuche in Word und Excel:** Sie liest jetzt `.docx` und `.xlsx`, auch die alten Formate `.doc` und `.xls` ab Office 97. Auch Text in den ersten drei eingefügten Bildern findet sie. Kommentare, Kopf- und Fußzeilen und ausgeblendete Tabellenblätter liest sie nicht, damit die Suche schnell bleibt. Bei Excel nennt der Treffer das Tabellenblatt, und ein Datum oder Betrag lässt sich so suchen, wie man ihn schreibt. Wie bisher liest ein abgeschotteter Prozess jede Datei nur während der Suche, gespeichert wird nichts.
- **Tiefensuche in TIFF:** Alle Seiten werden gelesen, der Treffer nennt die Seite. Seiten mit Farbpalette oder alter Fax-Kompression (Gruppe 3) gehen nicht und stehen in der Liste am Ende.
- **Anhänge:** Bei Outlook-Nachrichten mit „Ohne Auslesen“ liest die Tiefensuche auch Word, Excel und TIFF im Anhang.

## 1.1.0

Neu sind die Tiefensuche, die auch Bilder und eingescannte PDFs liest, und die Helferin Kitty. **Beim Update die neue `compose.yaml` holen**, sie verhindert das Auslagern in den Swap. Vorher ein Backup erstellen und herunterladen, alle Schritte stehen in der [Anleitung](https://github.com/KaeriChris/katzalog/blob/v1.1.0/docs/installation.md#update).

- **Kitty:** In der Kopfzeile sitzt eine Pixelkatze als Helferin. Ein Klick auf sie bietet einen Tipp, eine Erklärung und einen Weg passend zur Seite. Von selbst meldet sie sich selten: einmal beim ersten Hochladen, bei der ersten Notiz, Karte und Tiefensuche und im Verleih, wenn etwas nicht klappt, und höchstens alle 15 Minuten mit einem Tipp. „Kitty: an/aus“ im Kontomenü gilt für das Konto auf allen Geräten.
- **Tiefensuche:** Neuer Reiter unter „Suche“. Sie liest jede Datei erst beim Suchen und findet auch Text in Bildern und eingescannten PDFs, auf Deutsch und Englisch. Treffer erscheinen nach und nach, ein Klick zeigt die Textstellen, ein anderer öffnet den Eintrag in einem neuen Tab. Gesucht wird in der Gemeinsamen Ablage, im privaten Bereich oder in allem.
- **Gespeichert wird dabei nichts:** Jede Datei liest ein eigener, abgeschotteter Prozess, der danach endet. Wer die Seite verlässt, beendet die Suche. **Auch Dateien mit „Ohne Auslesen“ werden gelesen**, die Seite weist vor dem Start darauf hin. Je Datei dauert das Lesen höchstens 3 Minuten.
- **Keine Spuren auf dem Host:** Stürzt ein Programm ab, legt der Host kein Abbild seines Speichers mehr an. Der Container lagert nichts mehr in den Swap des Hosts aus. Dafür braucht es die neue `compose.yaml`.
- **Anhänge von Mails:** Bei Outlook-Nachrichten mit „Ohne Auslesen“ liest die Tiefensuche auch die Anhänge, ohne sie abzulegen. Kann sie einen Anhang nicht lesen, sagt sie das. Die übrigen durchsucht sie trotzdem.
- **PDF-Formulare und Trennungen:** Die Tiefensuche findet auch ausgefüllte Formularfelder, Kommentare in PDFs und Wörter, die am Zeilenende getrennt sind.
- **Verbindung weg:** Antwortet ein Browser gar nicht mehr, endet die Verbindung samt laufender Tiefensuche nach etwa 90 Sekunden statt nach rund einer Viertelstunde.
- **Noch nicht dabei:** Word, Excel, TIFF und weitere Formate. Solche Dateien nennt die Tiefensuche am Ende in einer Liste.
- **Größeres Image:** Die Texterkennung Tesseract mit Deutsch und Englisch kommt aus Debian dazu.
- **Abgelehnte Aufgaben:** Wer vor `1.0.0` eine Karte abgelehnt hatte, war nach dem Update auf `1.0.0` wieder zuständig. Das nimmt dieses Update zurück. Hatten alle abgelehnt, ist die Karte wieder frei, und fällige gemeinsame Erinnerungen bekommt, wer sie angelegt hat.
- **Datenbank einer anderen Fassung:** Liegt eine Datenbank oder ein Backup von `katzalog-enterprise` vor, sagt die App das jetzt klar und ändert nichts. Bisher brach der Start mitten in der Umstellung ab.
- **Tiefensuche und Umbenennen:** Benennt jemand eine Datei um, während die Tiefensuche läuft, erscheint sie nur noch, wenn sie danach noch zum Suchwort passt.
- **Datenträger fast voll:** Ob noch Platz ist, prüft die App bei Notizen, Karten und Kommentaren jetzt direkt vor dem Speichern und hält ihn bis dahin frei. Bisher konnten mehrere wartende Änderungen die Reserve von 256 MB angreifen. Notizen und Karten nimmt sie deshalb schon unter 272 MB nicht mehr an.
- **Update-Anleitung:** Sie sagt jetzt, was sich beim Update von `0.5.0-beta` oder älter bei den Zugriffen ändert und was vorher zu prüfen ist.

## 1.0.0

Die schlanke Fassung für kleine Teams: Ablage, Suche und Kanban, ohne Gruppen, Vorgesetzte und Bücher. Vor dem Update ein Backup erstellen und herunterladen.

- **Ohne Gruppen und Vorgesetzte:** Es gibt nur noch Admins und Benutzer. Karten weist man einzelnen Personen zu, das Zuweisen ganzer Gruppen und die Rolle „Vorgesetzt“ entfallen. Vorhandene Zuweisungen bleiben. Schon angelegte Gruppen bleiben unbenutzt in der Datenbank.
- **Aufgaben ohne Annehmen und Ablehnen:** Wer eine Karte zugewiesen bekommt, ist sofort zuständig. Die Übersicht, wer welche Aufgaben hat, sehen jetzt alle.
- **Eine gemeinsame Ablage:** Es gibt nur noch die gemeinsame Ablage für alle und den privaten Bereich. Weitere geteilte Bereiche, Einladungen und einzelne Rollen entfallen. Alle Konten dürfen in der gemeinsamen Ablage ablegen, ändern und suchen. **Mit dem Update** bekommen alle Konten Zugriff auf die gemeinsame Ablage, auch wer dort entfernt oder auf „Lesen“ gesetzt war. Weitere geteilte Bereiche bleiben für ihre bisherigen Mitglieder offen, lassen sich danach aber nicht mehr verwalten oder löschen. Wer welche hat, löst sie am besten vor dem Update auf.
- **Übersichtliches Menü:** Oben stehen nur noch Ablage, Suche und Kanban, alles Weitere als Reiter darunter. Ordner, Notizen, Galerie, Hochladen und „Später sortieren“ sind in der Ablage, Aufgaben, Boards und Verleih im Kanban.
- **Gemeinsame Ablage als ZIP:** Admins laden unter „Verwaltung › Backup“ alle Dateien der gemeinsamen Ablage mit ihren Ordnern herunter, lesbar ohne Katzalog. Notizen und Boards sind nicht dabei.
- **Privater Bereich als ZIP:** Im eigenen privaten Bereich gibt es „Alles als ZIP herunterladen“, mit Ordnern und Notizen.
- **Ohne Bücher:** Notizen lassen sich nicht mehr zu Büchern ordnen, die Notizen selbst bleiben.
- **Team-Board:** Ein Board für alle mit den Listen „Kurzfristig“ und „Langfristig“. Alle Konten bearbeiten es, Name und Listen stehen fest. „Ins Archiv“ auf der Karte räumt sie weg, im Archiv holt „Zurückholen“ sie wieder.
- **Verleih:** Neuer Reiter unter „Kanban“ mit den Geräten, grün für verfügbar und rot für verliehen, und darüber, wer was seit wann und wie lange hat. Alle Konten pflegen dieselbe Liste, legen Geräte an und schreiben je Gerät einen Kommentar mit bis zu 300 Zeichen. Die „Rückgabe“ fragt einmal nach, löscht den Eintrag und macht das Gerät wieder verfügbar. Ändern zwei Leute gleichzeitig denselben Kommentar, geht keiner der Texte verloren.
- **Passwörter:** Neue Passwörter brauchen mindestens 10 Zeichen, davon ein Sonderzeichen, und dürfen keine Leerzeichen enthalten. Bisher waren es 15 Zeichen. Schon gesetzte gelten weiter. Die Tresor-Passphrase braucht weiter 20 Zeichen.
- **Privater Bereich:** Höchstens 200 eigene Ordner. Wo es schon mehr gibt, bleiben sie.
- **Abgebrochene Uploads:** Bricht ein Upload ab, verschwindet die halbe Datei sofort vom Datenträger. Bisher blieb sie je nach Verbindung bis zum nächsten Neustart liegen und belegte Platz.
- **Abbruch im letzten Moment:** Ist eine Datei schon ganz übertragen, wird sie zu Ende abgelegt, auch wenn der Browser genau dann abbricht. In seltenen Fällen entstand dabei ein Eintrag, dessen Datei fehlte.
- **Konto sperren und Geräte abmelden:** Das beendet jetzt auch Uploads und Downloads, die schon laufen, auch das Hochladen von Profilbild und Logo. Dasselbe gilt für Downloads, wenn jemand den Zugriff verliert oder die Datei gelöscht wird.
- **Anmeldung:** Abgebrochene Anmeldungen zählen weiter als laufend, bis der Server mit der Passwortprüfung fertig ist. So kann niemand mehr Prüfungen gleichzeitig anstoßen als vorgesehen.
- **Browser-Bibliotheken:** pdf.js, SortableJS und CodeMirror werden vor jedem Release und jede Woche auf bekannte Schwachstellen geprüft. Am Release hängt dazu eine eigene Stückliste.
- **Viele Anfragen gleichzeitig:** Kommen mehr Anfragen, als der Server schafft, lehnt er weitere sofort mit „Gerade ist zu viel los“ ab. Bisher stauten sie sich und konnten den Server lahmlegen. Eine einzelne Adresse belegt höchstens ein Viertel der Plätze, und was niemand mehr abwartet, wird nicht mehr abgearbeitet.
- **Datenträger fast voll:** Unter 384 MB freiem Platz warten Vorschaubilder, Texte für die Suche und Anhänge aus Mails, bis wieder Platz ist. So bleiben die 256 MB für Datenbank und Anmeldung wirklich frei, auch bei vielen Uploads gleichzeitig und während eines Backups. Die Einstellungen zeigen, wie viel frei ist.
- **Notizen bei vollem Speicher:** Beim Speichern und Zurücksetzen zählt nur noch, was wirklich dazukommt. Hat eine Notiz schon 200 Fassungen, fällt die älteste weg und macht Platz für die neue. Unverändertes Speichern wird nicht mehr abgelehnt.
- **Freie Ordner:** Je Bereich gehen höchstens 1300. Was schon da ist, bleibt. Die Seite einer Datei bietet direkt die ersten 200 Ordner an und öffnet sich deshalb auch bei sehr vielen Ordnern schnell.

## 0.5.0-beta

Aufgaben über alle Boards, Erinnerungen, Gruppen und eine Übersicht für Vorgesetzte. Vor dem Update ein Backup erstellen und herunterladen.

- **Meine Aufgaben:** Die neue Startseite sammelt offene Karten aus allen Boards: neu zugewiesene, eigene, freie und die, die man anderen gegeben hat. Die Ablage steht im Menü gleich daneben.
- **Annehmen oder ablehnen:** Wer eine Karte zugewiesen bekommt, nimmt sie an oder lehnt sie ab. Lehnen alle ab, gilt die Karte wieder als frei. **Nach dem Update** gelten alle bisherigen Zuweisungen als angenommen.
- **Erinnerungen:** Karten können erinnern, einmal oder regelmäßig, nur einen selbst oder alle Zuständigen. Eine Glocke in der Kopfzeile zeigt, was fällig ist, auf Wunsch auch der Browser. Mails verschickt die App nicht. Die Zeitzone steht unter „Verwaltung › Einstellungen“, Standard ist `Europe/Berlin`.
- **Gruppen:** Admins fassen Konten zu Gruppen zusammen, Karten lassen sich dann der ganzen Gruppe zuweisen. Rechte gibt eine Gruppe nicht.
- **Vorgesetzte:** Mit dieser Rolle und als Admin sieht man in der Team-Übersicht, wer welche Aufgaben hat, und kann freie verteilen. Sie zeigt nur geteilte Bereiche, in denen man selbst Mitglied ist, nie private.
- **Backup erstellen:** Lässt sich ein altes Backup nicht löschen, gilt das neue, fertige nicht mehr als fehlgeschlagen. Das Log meldet, was liegen blieb.
- **Backup einspielen:** Ist der Ordner für Dateien oder Datenbank extra eingebunden, lehnt die App das Einspielen vorher mit einer klaren Meldung ab. Bisher blieb sie auf halbem Weg stehen.
- **Schlanker:** Seiten laden eine Bibliothek weniger, die nicht mehr gebraucht wurde. Bibliotheken und Rust sind auf neuem Stand, die Anleitung ist kürzer.
- **Schneller bei vielen Einträgen:** Ablage, Galerie und Suche öffnen sich bei Zehntausenden Einträgen zwei- bis viermal so schnell. Die App hält dafür bis zu 64 MB der Datenbank im Arbeitsspeicher.

Noch nicht dabei: Anmeldung über einen zentralen Dienst (SSO), zeitgesteuerte Backups, Text in Bildern durchsuchen.

## 0.4.0-beta

Rundere, verspieltere Oberfläche mit Pixel-Details und eigene Felder je Dokumentart. Vor dem Update ein Backup erstellen und herunterladen.

- **Rundere Oberfläche:** Karten, Felder und Knöpfe sind runder, Knöpfe geben beim Drücken nach. Ein warmes Orange kommt als zweite Farbe dazu, etwa für Zähler und Fundstellen. Auf dem Handy steht das Menü in einer Zeile. Abläufe und Seiten bleiben, wie sie waren.
- **Pixel-Details:** Kleine Zeichen zeigen auf einen Blick, ob ein Treffer ein PDF, ein Bild, eine Mail, eine Notiz oder eine Karte ist. Leere Listen, Fehlerseite und Anmeldung haben eine Katze bekommen, der Fortschritt beim Hochladen füllt sich in Kästchen, und der Katzenkopf ist das neue Standard-Logo. Ein eigenes Logo bleibt.
- **Abschaltbar:** „Pixel-Details: an/aus“ im Kontomenü ersetzt „Suchkatze“. Wer die Suchkatze ausgeschaltet hatte, sieht auch die neuen Bilder nicht. Mit reduzierter Bewegung im System steht alles still.
- **Eigene Felder je Dokumentart:** Eine Dokumentart kann jetzt eine Eingabemaske haben, zum Beispiel Betrag, Firma und Rechnungsnummer bei Rechnungen. Admins legen die Felder unter „Verwaltung › Ablage“ fest: Text, Betrag, Zahl, Datum oder Auswahl aus einer Liste. Beim Hochladen und am Eintrag erscheinen sie, sobald die Dokumentart gewählt ist. Ausfüllen ist nie Pflicht. **Nach dem Update** haben „Rechnung“ und „Vertrag“ schon einige Felder, die sich ändern und löschen lassen.
- **Nach Feldern suchen und filtern:** Die normale Suche findet die Werte. Der neue Filter „Eigenes Feld“ grenzt ein, etwa auf Rechnungen ab 100 €, und lässt sich als Ansicht speichern.

Noch nicht dabei: zeitgesteuerte Backups, Text in Bildern durchsuchen.

## 0.3.0-beta

Gemeinsame Ablage für alle, Links zwischen Notizen und Bücher. Vor dem Update ein Backup erstellen und herunterladen.

- **Gemeinsame Ablage:** Es gibt jetzt immer einen Bereich für alle. Er ist beim Hochladen, für Notizen und Boards voreingestellt. Alle Konten kommen von selbst dazu und dürfen schreiben, Admins verwalten; einzelne Konten lassen sich auf „Lesen“ setzen oder entfernen. **Nach dem Update** ist sie leer: Vorhandene Dateien, Notizen und Bereiche bleiben, wo sie sind, und werden für niemanden neu sichtbar.
- **Speicher neu aufgeteilt:** 5 GB (bisher 10) gelten jetzt nur noch für den privaten Bereich. Was in geteilten Bereichen liegt, zählt nicht mehr beim einzelnen Konto, dafür haben alle geteilten Bereiche zusammen eine Grenze von 100 GB (`KB_QUOTA_SHARED_GB`). Beides lässt sich in der Verwaltung unter „Einstellungen“ ändern. Eine dort oder in `.env` schon gesetzte Zahl für den Speicher je Konto bleibt und gilt nun für den privaten Bereich. Wer darüber liegt, verliert nichts.
- **Links zwischen Notizen:** Im Editor öffnet `[[` eine Liste, die beim Tippen Notizen sucht; Enter setzt den Link. Es gehen auch der Knopf „Notiz“ und das Einfügen einer kopierten Notiz-Adresse. Der Link zeigt immer den aktuellen Titel, auch nach dem Umbenennen.
- **Wo eine Notiz verlinkt ist:** Unter „Verwendet in“ stehen jetzt neben den Karten auch die Notizen, die auf sie verlinken. Von Hand geschriebene Links aus älteren Notizen zählen mit.
- **Rechte bleiben gewahrt:** Wer eine verlinkte Notiz nicht lesen darf, sieht statt des Titels „Notiz nicht verfügbar“, genau wie bei einer gelöschten. Rückverweise zeigen nur Notizen, die man lesen darf.
- **Bücher:** Notizen lassen sich als Kapitel in eine feste Reihenfolge stellen, zum Beispiel für ein Handbuch. Kapitel zieht man am Griff an ihren Platz oder verschiebt sie über „Ändern“. Vorhandene Notizen lassen sich gesammelt hinzufügen, beim Lesen geht es zum vorigen und nächsten Kapitel. Bücher stehen im Arbeitsbereich und gelten für alle, die den Bereich lesen dürfen. Wird ein Buch gelöscht, bleiben seine Notizen.

Noch nicht dabei: zeitgesteuerte Backups, Eingabemasken je Dokumentart.

## 0.2.0-beta

Besserer Editor für Notizen, Bilder direkt im Text und eine Liste für alles, was noch unsortiert ist. Vor dem Update ein Backup erstellen und herunterladen.

- **Neuer Editor:** Notizen haben jetzt eine Werkzeugleiste für Überschriften, Listen, Aufgaben, Links, Tabellen und mehr. Der Text ist schon beim Schreiben gestaltet, daneben steht die Vorschau. Listen gehen mit Enter weiter, Strg+S speichert, Strg+F sucht im Text. Beim Verlassen mit ungespeichertem Text fragt die Seite nach. Gespeichert bleibt Markdown, vorhandene Notizen ändern sich nicht.
- **Bilder in Notizen:** Screenshots mit Strg+V einfügen, Bilder hineinziehen oder auswählen. Sie erscheinen in der Notiz und liegen zugleich als eigene Einträge in der Ablage, im Bereich der Notiz. Der Eintrag zeigt, in welchen Notizen das Bild steht. Wird eine Notiz gelöscht, bleiben ihre Bilder in der Ablage.
- **Später sortieren:** Unter „Ablage“ stehen jetzt alle Dateien, denen die Dokumentart oder der Ort fehlt, die Zahl steht im Menü. Mehrere lassen sich anhaken und auf einmal mit Dokumentart und Tags versehen. Was absichtlich so bleibt, blendet „Passt so“ aus. Dateien in selbst angelegten Ordnern und Bilder in Notizen zählen nicht mit. Nach dem Update steht dort auch, was früher ohne Dokumentart abgelegt wurde. Die Liste ersetzt „Noch nicht eingeordnet“.
- **Versionsnummern:** Ab jetzt steigt mit neuen Funktionen die mittlere Zahl (`0.3.0-beta`), mit reinen Fehlerbehebungen die letzte (`0.2.1-beta`), bis zur `1.0.0`.

Noch nicht dabei: zeitgesteuerte Backups, Links zwischen Notizen mit Rückverweisen.

## 0.1.0-beta.4

Neuer Name, neue Suche. Update und Umstieg auf den neuen Namen: `docs/installation.md`. Vor dem Update ein Backup erstellen und herunterladen.

- **Neuer Name: Katzalog.** Die App hieß bisher Knowledgebase. Daten, Konten, Schlüssel und Backups bleiben, Einstellungen (`KB_…`) und Befehle auch. **Beim Update in `.env` die ganze Zeile `KB_IMAGE` ersetzen**, denn das Image liegt jetzt unter `ghcr.io/kaerichris/katzalog`. Unter dem alten Namen erscheinen keine Versionen mehr, auch nicht unter dem Tag `beta`. Einzelheiten: `docs/installation.md`, „Von Knowledgebase zu Katzalog“.
- **Karten verknüpfen:** Eine Karte lässt sich mit Notizen und Dateien verknüpfen, gesucht wird direkt von der Karte aus. Notizen und Dateien zeigen unter „Verwendet in“, welche Karten sie nutzen, das Board zeigt die Zahl der Verknüpfungen. Eine Verknüpfung gibt keine Rechte: Zu sehen ist sie nur für Personen, die beide Seiten öffnen dürfen.
- **Ähnliche Inhalte (experimentell):** Unter den Treffern zeigt die Suche bis zu fünf Einträge, die vom selben handeln, auch wenn keines der Suchwörter darin steht. Dazu gibt es an Dateien, Notizen und Karten „Ähnliche Einträge“. Ein kleines Sprachmodell rechnet das im Container aus, nichts verlässt den Server. Verglichen wird nur, was ohnehin gespeichert ist; bei „Ohne Auslesen“ zählen allein die Angaben. Nach dem Update liest die App vorhandene Einträge im Hintergrund ein, bei vielen dauert das Stunden. Das Image wird dadurch etwa 135 MB größer. Admins können die Funktion unter „Einstellungen“ ausschalten.
- **Suchkatze:** Solange gesucht wird, wühlt eine Katze in den Akten. Im Kontomenü lässt sie sich abstellen, mit reduzierter Bewegung sitzt sie still.
- **Suche ohne Spuren:** Suchwörter und Filter stehen nicht mehr in der Adresse und damit nicht mehr im Browserverlauf oder im Protokoll eines Proxys. Aus einem Eintrag geht es zurück zur Suche und weiter zu den Suchen davor, höchstens drei Schritte. Die App merkt sich das nur kurz im Arbeitsspeicher. Gespeicherte Ansichten bleiben erhalten. Lesezeichen auf eine Suche öffnen nur noch die leere Suchseite; dafür gibt es die Ansichten.
- **„Ohne Auslesen“** heißt jetzt, was bisher „top secret“ hieß. Direkt am Haken steht, was er bewirkt. Am Verhalten ändert sich nichts.

Noch nicht dabei: zeitgesteuerte Backups.

## 0.1.0-beta.3

Vor allem Schutz vor Datenverlust und vor dem Aussperren. Vor dem Update ein Backup erstellen und herunterladen.

- **Verwaltung fragt nach dem Passwort:** Liegt die letzte Eingabe mehr als 15 Minuten zurück, muss man es vor dem Öffnen der Verwaltung noch einmal eingeben.
- **Dateien bleiben beim Rückweg erhalten:** Kennt die Datenbank eine Datei nicht, löscht die App sie nicht mehr sofort beim Start, sondern frühestens nach 30 Tagen. Wer auf eine Version bis `0.1.0-beta.2` zurückgeht, braucht die ergänzten Befehle in `docs/installation.md` („Zurück auf die alte Version“).
- **Nummern werden nicht wiederverwendet:** Ein altes, noch offenes Formular trifft nie mehr einen Eintrag, der inzwischen neu angelegt wurde.
- **Anmelden und Entsperren:** Fehlversuche von einer Adresse sperren andere nicht mehr aus. Browser, in denen man sich schon einmal angemeldet hat, haben eine eigene Bremse, bis das Passwort wechselt. Wechselnde IPv6-Adressen umgehen die Bremse nicht mehr.
- **Entsperren nach einem Update** läuft zu Ende, auch wenn die Umstellung der Datenbank länger dauert.
- **Verbindungen:** Wer eine Antwort anfordert und nicht abnimmt, verliert die Verbindung nach 90 Sekunden, sofern darauf nichts anderes läuft.
- **Notizen und Karten** lassen sich nur noch über ihre eigenen Seiten löschen und nicht mehr mit einer selbst gebauten Anfrage verschieben. Offene Boards bleiben so immer aktuell.
- **Hilfsprozess:** Liefert er zu viel, endet er sofort statt erst nach dem Zeitlimit.

Noch nicht dabei: zeitgesteuerte Backups, Karten mit Notizen und Dateien verknüpfen.

## 0.1.0-beta.2

Boards sind da. Update von `0.1.0-beta.1`, Backup, Einspielen und Rückweg sind am Container durchgespielt. Vor dem Update ein Backup erstellen und herunterladen.

- **Boards:** neu im Arbeitsbereich, mit Listen und Karten zum Ziehen (Maus und Touch) oder per Formular. Karten haben Beschreibung, Termin, Zuständige, Checkliste und Tags, lassen sich als erledigt markieren und stehen in der Suche. Rechte kommen wie überall vom Bereich.
- **Kommentare:** an jeder Karte, in Markdown. Ändern kann sie nur, wer sie geschrieben hat, löschen auch, wer den Bereich verwaltet.
- **Live:** Offene Boards zeigen Änderungen anderer sofort. Karten und Notizen melden Änderungen und zeigen, wer sie gerade bearbeitet.
- **Kontingent:** Admins ändern Speicher und Zahl der Einträge je Konto in der Verwaltung unter „Einstellungen“, ohne Neustart. `KB_QUOTA_GB` und `KB_QUOTA_ENTRIES` sind jetzt die Vorgabe, solange dort nichts eingetragen ist.
- **Signatur:** Das Image ist jetzt signiert. Wer will, kann damit prüfen, dass es aus diesem Repository stammt (`docs/betrieb.md`, „Versionen und Releases“).

Noch nicht dabei: zeitgesteuerte Backups, Karten mit Notizen und Dateien verknüpfen.

## 0.1.0-beta.1

Erste Version für echte Daten, weiter nur im internen Netz. Einspielen eines Backups, Update und Rückweg sind am Container durchgespielt. Vor dem Update von der Alpha ein Backup erstellen und herunterladen.

- **Anleitung:** neu mit Installation, Betrieb hinter einem Reverse Proxy, Update, Rückweg auf die alte Version und Umzug auf einen neuen Server (`docs/installation.md`), dazu eine Übersicht aller Schlüssel und Verfahren (`docs/kryptografie.md`).
- **Schutz der Dateien:** Fehlt die Datenbank oder ist sie leer, startet die App nicht mehr mit einer neuen. Vorher hätte sie beim Aufräumen alle abgelegten Dateien gelöscht.
- **Einspielen:** klare Meldung, wenn die Backup-Datei fehlt oder nicht lesbar ist.
- **Protokoll:** Unbekannte Namen aus der Anmeldung stehen nicht mehr im Log, es könnte ein vertipptes Passwort sein. Abgelehnte Anfragen hinter einem Reverse Proxy stehen mit der Adresse des Geräts im Log, nicht nur mit der des Proxys.
- **Umlaute:** Textdateien aus Windows (Windows-1252, UTF-16) und ältere Outlook-Nachrichten werden richtig gelesen. Schon gelesene Texte liest die App nach dem Update von selbst neu.
- **Mail-Anhänge:** Reicht das Kontingent nicht, steht das an der Nachricht, und die App holt die Anhänge später nach, ohne Neustart.
- **Verbindungen:** Ein einzelner Rechner kann nicht mehr alle Plätze belegen; ungenutzte Verbindungen enden nach 2 Minuten.
- **Zertifikat:** Das selbst signierte Zertifikat erneuert sich auch ohne Neustart.
- **Speicher:** `compose.yaml` erlaubt jetzt 2 GB statt 1 GB. Wird es trotzdem knapp, endet der Hilfsprozess und nicht die App. Eine eigene `compose.yaml` bitte anpassen.
- **Oberfläche:** Nach einem Update lädt der Browser immer die passende Gestaltung.
- **Kontingent:** Speichern bleibt auch mit sehr vielen Notiz-Versionen schnell.

Noch nicht dabei: zeitgesteuerte Backups, Boards.

## 0.1.0-alpha.1

Erste Vorabversion zum Ausprobieren, nur im internen Netz und nur mit Kopien: Die Originale bleiben, wo sie sind.

- **Ablage:** Dateien und Screenshots hochladen, automatisch einsortieren und taggen, eigene Regeln je Bereich, Ansicht für Bilder, PDF, Text, JSON und Outlook-Mails.
- **Suche:** über Titel, Angaben, Tags und Notizen, auf Wunsch auch im Inhalt von Dateien.
- **Suchfilter:** nach Art, Dokumentart, Bereich, Person, Tag und Datum; Suchen lassen sich als eigene Ansichten speichern.
- **Notizen:** Markdown mit Vorschau. Jedes Speichern legt eine Version an, mit Unterschied und Zurücksetzen; einzelne alte Versionen lassen sich endgültig löschen. Zwei Personen überschreiben sich nicht mehr still.
- **Benutzer und Bereiche:** private und geteilte Bereiche mit den Rollen Lesen, Schreiben und Verwalten. Nach einem vom Admin gesetzten Passwort wählt die Person zuerst ein eigenes.
- **Oberfläche:** hell und dunkel, auch für schmale Bildschirme.
- **Kontingent:** Jedes Konto darf höchstens 10 GB und 20 000 Einträge ablegen, einstellbar mit `KB_QUOTA_GB` und `KB_QUOTA_ENTRIES`. Ist der Datenträger fast voll, nimmt die App nichts Neues mehr an.
- **Backup:** Datenbank und Dateien zusammen in der Verwaltung sichern, prüfen und herunterladen; einspielen per Befehl auf dem Server (`docs/betrieb.md`).
- **Sicherheit:** Datenbank und Dateien verschlüsselt, HTTPS von Anfang an, keine Verbindung nach außen.

Noch nicht dabei: zeitgesteuerte Backups, Boards.
