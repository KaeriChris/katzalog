// Kitty, die Helferin in der Kopfzeile: gibt beim Anklicken Tipps, Erklärungen und
// Wege zur Seite und meldet sich ab und zu selbst. Alle Texte stehen fest hier.
(function () {
  "use strict";

  var root = document.querySelector("[data-kitty]");
  if (!root) return;
  var button = root.querySelector("button");
  var bubble = root.querySelector(".kitty-bubble");
  var toggle = document.getElementById("kitty-toggle");
  var csrf = root.getAttribute("data-csrf");
  var known = root.getAttribute("data-seen").split(" ");
  // Abstand zwischen zwei Tipps, mit denen sie sich von selbst meldet.
  var PAUSE = 15 * 60 * 1000;
  // So lange steht die Sprechblase offen. Ein Klick auf Kitty holt sie zurück.
  var OPEN = 20 * 1000;
  // Welcher Tipp als Nächstes dran ist und wann der letzte kam, je Konto und Browser.
  var KEY = "kb-kitty-" + root.getAttribute("data-user");

  var DEEP = ["Zur Tiefensuche", "/suche/tief"];
  var UPLOAD = ["Zum Hochladen", "/ablage"];

  // Je Seite: Erklärung (Frage und ein oder mehrere Schritte), ein Ziel und Tipps.
  // `says`: Hier meldet sie sich ab und zu von selbst mit einem Tipp.
  var AREAS = {
    hochladen: {
      says: true,
      ask: "Wie funktioniert das Hochladen?",
      explain: [
        "Zieh Dateien ins Feld, wähle sie aus oder füge einen Screenshot mit Strg+V ein. Jede Datei lädt sofort hoch.",
        "Regeln suchen die Dokumentart und damit den Ordner. Wählst du selbst einen Ordner, bleibt die Datei genau dort.",
        "Was sich nicht zuordnen lässt, wartet unter „Später sortieren“ auf dich."
      ],
      go: ["Bring mich zu den Ordnern", "/bereiche"],
      tips: [
        "Screenshot gemacht? Strg+V auf dieser Seite genügt, schon ist er abgelegt.",
        "Du kannst viele Dateien auf einmal ins Feld ziehen. Dokumentart und Tags gelten dann für alle.",
        "Mit „Inhaltssuche aktivieren“ findest du später auch Wörter mitten im Text. Ohne den Haken zählen Titel, Tags und Angaben.",
        "„Ohne Auslesen“ heißt: Beim Ablegen liest niemand mit, auch keine Regel. Nur eine Tiefensuche, die jemand selbst startet, liest solche Dateien mit."
      ]
    },
    ablage: {
      says: true,
      ask: "Wie ist die Ablage aufgebaut?",
      explain: [
        "Es gibt die gemeinsame Ablage für alle und deinen privaten Bereich, den nur du siehst.",
        "Ordner für Dokumentart und Jahr entstehen von selbst beim Einordnen. Darunter kannst du eigene Ordner anlegen."
      ],
      go: ["Bring mich zum Hochladen", "/ablage"],
      tips: [
        "Unter „Später sortieren“ kannst du mehrere Dateien anhaken und in einem Rutsch einordnen.",
        "Die Galerie zeigt alle Bilder auf einen Blick, egal in welchem Ordner sie liegen.",
        "Tags sind praktisch, wenn etwas in zwei Schubladen passt: Die Suche listet sie alle auf.",
        "Soll eine Datei ohne Dokumentart bleiben? „Passt so“ nimmt sie aus der Liste „Später sortieren“."
      ]
    },
    notizen: {
      ask: "Wie funktionieren Notizen?",
      explain: [
        "Notizen schreibst du mit der Leiste oben im Editor oder direkt in Markdown. Daneben siehst du die Vorschau.",
        "Jedes Speichern legt eine Version an. Im Verlauf siehst du, wer was geändert hat, und holst alte Fassungen zurück."
      ],
      go: ["Neue Notiz anfangen", "/notiz/neu"],
      tips: [
        "Tippe zwei eckige Klammern [[ und den Anfang eines Titels, schon verlinkst du eine andere Notiz.",
        "Ein Bild aus der Zwischenablage landet mit Strg+V direkt in der Notiz.",
        "Strg+S speichert im Editor, Strg+F sucht im Text."
      ]
    },
    suche: {
      says: true,
      ask: "Wie finde ich etwas?",
      explain: [
        "Gib ein paar Wörter ein, die Reihenfolge ist egal. Alle müssen vorkommen, zum Beispiel eins im Titel und eins in den Tags.",
        "Im Text einer Datei sucht die normale Suche nur, wenn ihre Inhaltssuche an ist. Für alles andere gibt es die Tiefensuche."
      ],
      go: ["Bring mich zur Tiefensuche", "/suche/tief"],
      tips: [
        "Text in Anführungszeichen findet genau diesen Wortlaut.",
        "Ein Datum darfst du schreiben, wie du magst: 7.3.2025 oder März 2025.",
        { text: "Steckt der Text in einem Foto, einem Scan oder einer Word-Datei? Die Tiefensuche kann ihn lesen.", go: DEEP },
        "Suchst du oft dasselbe? Speichere die Suche als Ansicht, dann reicht ein Klick."
      ]
    },
    tief: {
      ask: "Wie funktioniert die Tiefensuche?",
      explain: [
        "Die Tiefensuche öffnet jede Datei und liest sie in dem Moment, in dem du suchst. So findet sie auch Text in Word, Excel, Fotos und Scans, auf Deutsch und Englisch.",
        "Wichtig: Sie liest auch Dateien mit „Ohne Auslesen“. Du findest trotzdem nur, was du auch sonst öffnen darfst.",
        "Gespeichert wird davon nichts. Jede Datei bekommt ein eigenes, abgeschottetes Programm ohne Netz, das sich danach beendet.",
        "Das braucht Geduld: einige Sekunden je gescannter Seite, höchstens 3 Minuten je Datei. Treffer erscheinen nach und nach. Verlässt du die Seite, endet die Suche und alles ist weg."
      ],
      go: ["Bring mich zur normalen Suche", "/suche"],
      tips: [
        "Probiere zuerst die normale Suche, sie ist viel schneller. Die Tiefensuche lohnt sich, wenn der Text in einem Bild, einem Scan oder einer Word- oder Excel-Datei steckt.",
        "Treffer öffnen sich in einem neuen Tab. So läuft die Suche hier weiter.",
        "Wähle unter dem Suchfeld, wo gesucht wird. Weniger Dateien heißt: schneller fertig.",
        "Auch Dateien mit „Ohne Auslesen“ werden hier gelesen. Solche Treffer sind gekennzeichnet, gespeichert wird nichts.",
        "In Excel findest du ein Datum oder einen Betrag so, wie du es schreibst: 7.3.2025 oder 1.234,50. Auch ausgeblendete Tabellenblätter und Kommentare zählen mit.",
        "Kann die Tiefensuche eine Datei nicht lesen, steht sie am Ende in einer Liste, samt Grund."
      ]
    },
    board: {
      says: true,
      ask: "Wie funktionieren die Boards?",
      explain: [
        "Auf dem Team-Board arbeiten alle zusammen, mit den Listen „Kurzfristig“ und „Langfristig“. Karten ziehst du mit der Maus dorthin, wo sie hingehören.",
        "Auf jeder Karte ist Platz für Termin, Zuständige, Checkliste, Kommentare und verknüpfte Dateien. Für eigene Themen gibt es „Weitere Boards“."
      ],
      go: ["Bring mich zu meinen Aufgaben", "/aufgaben"],
      tips: [
        "Karten lassen sich mit Notizen und Dateien verknüpfen. Dann liegt alles an einem Ort.",
        "Eine Erinnerung auf der Karte meldet sich über die Glocke oben, auf Wunsch auch jede Woche.",
        "Fertige Karten vom Team-Board wandern mit „Ins Archiv“ aus dem Blick. Zurückholen geht jederzeit.",
        "Ändert jemand anderes etwas am Board, siehst du es sofort. Neu laden musst du nicht."
      ]
    },
    aufgaben: {
      ask: "Was sehe ich hier?",
      explain: [
        "Hier sammeln sich Karten aus allen Boards: deine eigenen, freie zum Übernehmen und die, die du anderen gegeben hast. Das Dringendste steht oben."
      ],
      go: ["Bring mich zum Team-Board", "/team-board"],
      tips: [
        "Mit „Übernehmen“ wirst du für eine freie Karte zuständig.",
        "Die „Übersicht“ zeigt, wer gerade wie viel zu tun hat.",
        "Auf einer Karte kannst du dir eine Erinnerung stellen, auch eine, die sich wiederholt."
      ]
    },
    verleih: {
      says: true,
      ask: "Wie funktioniert der Verleih?",
      explain: [
        "Lege zuerst ein Gerät mit Nummer und Art an. Ein grüner Punkt heißt verfügbar, ein roter verliehen.",
        "Beim Verleihen trägst du ein, wer das Gerät bekommt und wie lange ungefähr. Die Person braucht kein Konto.",
        "Kommt es zurück, klicke auf „Rückgabe“. Der Eintrag verschwindet dann, einen Verlauf gibt es nicht."
      ],
      go: ["Bring mich zum Team-Board", "/team-board"],
      tips: [
        "Der Kommentar am Gerät ist ein guter Platz für „Ladekabel fehlt“ und Ähnliches.",
        "Löschen lässt sich ein Gerät nur, wenn es gerade nicht verliehen ist.",
        "Die Liste ist für alle da: Jede Person mit Konto kann verleihen und zurücknehmen."
      ]
    },
    verwaltung: {
      ask: "Was mache ich hier?",
      explain: [
        "In der Verwaltung legst du Benutzer an, pflegst Dokumentarten und erstellst Backups. In die privaten Bereiche anderer siehst du auch hier nicht."
      ],
      go: ["Bring mich zum Backup", "/admin/backup"],
      tips: [
        "Lade Backups herunter und bewahre sie woanders auf. Auf demselben Gerät helfen sie im Ernstfall wenig.",
        "Eigene Felder je Dokumentart, etwa ein Betrag, lassen sich später durchsuchen."
      ]
    },
    sonst: {
      ask: "Was kann ich hier alles machen?",
      explain: [
        "In der Ablage liegen Dateien und Notizen, die Suche findet sie wieder, und unter Kanban stehen Aufgaben und Verleih."
      ],
      go: ["Bring mich zu meinen Aufgaben", "/aufgaben"],
      tips: [
        "Hell oder dunkel? „Darstellung“ im Kontomenü schaltet um.",
        "Möchtest du lieber ohne mich arbeiten? „Kitty“ im Kontomenü schaltet mich aus und wieder an."
      ]
    }
  };

  // Nur beim ersten Mal.
  var FIRST = {
    hochladen: { text: "Abgelegt! Ein Klick auf den Namen öffnet die Datei. Dort ergänzt du Tags, Datum und alles andere." },
    notiz: { text: "Es sieht so aus, als ob du eine Notiz schreibst. Die Leiste über dem Text hilft beim Formatieren, und mit [[ verlinkst du andere Notizen." },
    karte: { text: "Willkommen auf einer Karte! Hier ist Platz für Termin, Zuständige, Checkliste und Kommentare. Dateien und Notizen lassen sich auch verknüpfen." },
    verleih: { text: "Willkommen im Verleih! Lege unten ein Gerät an, dann kannst du es verleihen. Grün heißt verfügbar, rot verliehen." },
    tiefensuche: { text: "Neu hier? Die Tiefensuche liest jede Datei erst beim Suchen, auch Fotos und Scans. Sie liest auch Dateien mit „Ohne Auslesen“, speichert aber nichts davon.", explain: true }
  };

  // Wenn etwas nicht klappt.
  var TROUBLE = {
    nichts: { text: "Nichts gefunden? Die Tiefensuche schaut auch in Word, Excel, Bilder und Scans. Sie liest dabei auch Dateien mit „Ohne Auslesen“, speichert aber nichts davon.", go: DEEP },
    "hochladen-fehler": { text: "Da hat etwas nicht geklappt. Den Grund siehst du in der Liste neben der Datei. War nur die Verbindung weg, versuche es einfach noch einmal." },
    "tief-abbruch": { text: "Die Tiefensuche ist abgebrochen, es können also Treffer fehlen. Lade die Seite neu und starte sie noch einmal." },
    "tief-ungelesen": { text: "Ein paar Dateien konnte ich nicht ganz durchsuchen. Die Liste unter den Treffern zeigt, welche und warum. Schau dort am besten selbst hinein." },
    voll: { text: "Dein privater Bereich ist fast voll. Lösche, was du nicht mehr brauchst, oder verschiebe Dateien in die gemeinsame Ablage.", go: ["Zeig mir den Speicher", "/konto"] }
  };

  function area(path) {
    var is = function (p) { return path === p || path.indexOf(p + "/") === 0; };
    if (path === "/ablage") return "hochladen";
    if (is("/suche/tief")) return "tief";
    if (is("/suche")) return "suche";
    if (is("/notizen") || is("/notiz")) return "notizen";
    if (is("/ablage") || is("/bereiche") || is("/ordner") || is("/eintrag") || is("/regeln")) return "ablage";
    if (is("/team-board") || is("/boards") || is("/board") || is("/karte")) return "board";
    if (is("/verleih")) return "verleih";
    if (is("/aufgaben") || is("/erinnerungen")) return "aufgaben";
    if (is("/admin")) return "verwaltung";
    return "sonst";
  }

  var path = window.location.pathname;
  var here = area(path), page = AREAS[here];

  function first() {
    if (path === "/notiz/neu") return "notiz";
    if (/^\/karte\/\d+$/.test(path)) return "karte";
    if (path === "/verleih") return "verleih";
    if (path === "/suche/tief") return "tiefensuche";
    return null;
  }

  function off() { return root.hasAttribute("data-off"); }

  function send(to, fields) {
    fields.csrf = csrf;
    // `keepalive`: auch wenn gleich die nächste Seite kommt.
    return fetch(to, { method: "POST", body: new URLSearchParams(fields), redirect: "error", keepalive: true })
      .then(function (res) { if (!res.ok) throw new Error(); });
  }

  // `null`, wenn der Browser nichts speichert.
  function memory() {
    try {
      var raw = window.localStorage.getItem(KEY);
      var m = raw ? JSON.parse(raw) : {};
      return m && typeof m === "object" ? m : {};
    } catch (e) { return null; }
  }

  function remember(m) {
    try { window.localStorage.setItem(KEY, JSON.stringify(m)); return true; } catch (e) { return false; }
  }

  // ---- Sprechblase ----

  var spoken = {};
  // Was ein Klick auf Kitty wieder zeigt, bis es jemand wegklickt.
  var current = null;
  // Meldung, die wartet, bis die offene Blase zu ist.
  var waiting = null;
  // Liest jemand gerade eine Antwort aus dem Menü?
  var busy = false;
  var timer = 0;

  // Zu, aber noch nicht weg.
  function hide() {
    var inside = bubble.contains(document.activeElement);
    window.clearTimeout(timer);
    bubble.hidden = true;
    busy = false;
    button.setAttribute("aria-expanded", "false");
    root.classList.remove("is-talking");
    if (inside) button.focus();
    if (waiting) {
      var what = waiting;
      waiting = null;
      say(what);
    }
  }

  // Weg: Der nächste Klick auf Kitty öffnet das Menü.
  function dismiss() {
    current = null;
    hide();
  }

  function option(label, act) {
    var b = document.createElement("button");
    b.type = "button";
    b.className = "btn-quiet";
    b.textContent = label;
    b.addEventListener("click", act);
    return b;
  }

  function link(go) {
    var a = document.createElement("a");
    a.className = "btn-quiet";
    a.href = go[1];
    a.textContent = go[0];
    return a;
  }

  // `asked`: Jemand hat Kitty oder etwas in der Blase angeklickt, der Fokus bleibt
  // also bei ihr.
  function show(text, options, asked) {
    current = function () { show(text, options, true); };
    var x = document.createElement("button");
    x.type = "button";
    x.className = "kitty-close";
    x.setAttribute("aria-label", "Meldung wegklicken");
    x.textContent = "×";
    x.addEventListener("click", dismiss);
    var p = document.createElement("p");
    p.textContent = text;
    p.tabIndex = -1;
    bubble.replaceChildren.apply(bubble, [p].concat(options, x));
    bubble.hidden = false;
    button.setAttribute("aria-expanded", "true");
    // Jede Antwort bewegt sie wieder kurz.
    root.classList.remove("is-talking");
    void root.offsetWidth;
    root.classList.add("is-talking");
    if (asked) p.focus();
    busy = asked;
    window.clearTimeout(timer);
    timer = window.setTimeout(hide, OPEN);
  }

  function menu() {
    show("Wie kann ich helfen?", [
      option("Gib mir einen Tipp", function () { tip(true); }),
      option(page.ask, function () { explain(0); }),
      link(page.go)
    ], true);
    bubble.firstChild.className = "is-question";
    current = null;
  }

  function other() { return option("Etwas anderes fragen", menu); }

  function explain(at) {
    var more = at + 1 < page.explain.length;
    show(page.explain[at], (more
      ? [option("Weiter (" + (at + 1) + " von " + page.explain.length + ")", function () { explain(at + 1); })]
      : []).concat(other()), true);
  }

  // Der nächste Tipp zur Seite, reihum.
  function tip(asked) {
    var m = memory();
    var at = (m ? m[here] : spoken[here]) || 0;
    if (!(at >= 0 && at < page.tips.length)) at = 0;
    var next = (at + 1) % page.tips.length;
    spoken[here] = next;
    if (m) {
      m[here] = next;
      m.last = Date.now();
    }
    // Ohne Gedächtnis käme von selbst auf jeder Seite einer.
    if (!(m && remember(m)) && !asked) return;
    var t = page.tips[at], text = t.text || t;
    show(text, (t.go ? [link(t.go)] : []).concat(asked ? [option("Noch ein Tipp", function () { tip(true); })] : [], other()), asked);
  }

  function say(what) {
    if (!bubble.hidden && busy) {
      waiting = what;
      return;
    }
    show(what.text, [].concat(
      what.go && what.go[1] !== path ? [link(what.go)] : [],
      what.explain ? [option("Genauer erklären", function () { explain(0); })] : [],
      other()
    ), false);
  }

  // Einmaliger Hinweis; `false`, wenn er schon zu sehen war.
  function once(topic) {
    if (known.indexOf(topic) >= 0) return false;
    known.push(topic);
    say(FIRST[topic]);
    send("/kitty/gesehen", { topic: topic }).catch(function () { /* dann eben noch einmal */ });
    return true;
  }

  function rested() {
    var m = memory();
    if (!m) return false;
    var passed = Date.now() - (Number(m.last) || 0);
    return passed < 0 || passed >= PAUSE;
  }

  // Beim Öffnen einer Seite höchstens eine Meldung, das Wichtigste zuerst.
  function greet() {
    if (off() || !bubble.hidden) return;
    var topic = first();
    if (document.querySelector("[data-kitty-nothing]")) say(TROUBLE.nichts);
    else if (root.hasAttribute("data-full")) say(TROUBLE.voll);
    else if (topic && once(topic)) return;
    else if (page.says && rested()) tip(false);
  }

  document.addEventListener("kitty", function (e) {
    if (off()) return;
    if (TROUBLE[e.detail]) say(TROUBLE[e.detail]);
    else if (FIRST[e.detail]) once(e.detail);
  });

  button.addEventListener("click", function () {
    if (!bubble.hidden) hide();
    else if (current) current();
    else menu();
  });
  document.addEventListener("click", function (e) {
    // Der Klick kann den angeklickten Knopf selbst ersetzt haben.
    if (!bubble.hidden && e.composedPath().indexOf(root) < 0) hide();
  });
  document.addEventListener("keydown", function (e) {
    if (e.key === "Escape" && !bubble.hidden) dismiss();
  });

  function draw() {
    root.hidden = off();
    if (off()) {
      waiting = null;
      dismiss();
    }
    toggle.textContent = off() ? "Kitty: aus" : "Kitty: an";
  }

  toggle.hidden = false;
  toggle.addEventListener("click", function () {
    var on = off();
    toggle.disabled = true;
    send("/kitty/schalter", { on: on ? "ja" : "nein" })
      .then(function () {
        root.toggleAttribute("data-off", !on);
        draw();
      })
      .catch(function () { toggle.textContent = "Kitty: hat nicht geklappt"; })
      .then(function () { toggle.disabled = false; });
  });

  draw();
  greet();
})();
