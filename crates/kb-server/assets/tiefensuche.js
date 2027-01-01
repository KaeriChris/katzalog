// Tiefensuche: schickt das Formular und zeigt Treffer, sobald sie kommen. Die
// Suche hängt an dieser einen Anfrage. Wer die Seite verlässt, beendet sie, und
// hier bleibt nichts stehen.
(function () {
  "use strict";

  var form = document.getElementById("tief");
  var start = form.querySelector("[type=submit]");
  var stop = form.querySelector("[data-stop]");
  var box = document.querySelector("[data-deep]");
  var part = function (name) { return box.querySelector("[data-" + name + "]"); };
  var bar = part("bar"), progress = part("progress"), status = part("status");
  var hits = part("hits"), count = part("count"), clear = part("clear");
  var unread = part("unread"), unreadList = part("unread-list"), unreadCount = part("unread-count");
  // So viele nicht gelesene Dateien stehen einzeln da, der Rest nur als Zahl.
  var MAX_UNREAD = 200;
  var running = null, missed = 0, broken = false;

  // Sagt Kitty (kitty.js), was gerade passiert ist.
  function tellKitty(what) { document.dispatchEvent(new CustomEvent("kitty", { detail: what })); }

  function reset() {
    hits.replaceChildren();
    unreadList.replaceChildren();
    unread.hidden = true;
    unread.open = false;
    missed = 0;
    broken = false;
    count.textContent = "0";
    progress.textContent = status.textContent = "";
    bar.removeAttribute("value");
    bar.hidden = false;
    clear.hidden = true;
  }

  function busy(on) {
    start.disabled = on;
    stop.hidden = !on;
    bar.hidden = !on;
    if (!on) clear.hidden = false;
  }

  // Das HTML kommt fertig maskiert vom eigenen Server; Skripte darin liefen nie.
  function element(html) {
    return document.adoptNode(
      new DOMParser().parseFromString(html, "text/html").body.firstElementChild);
  }

  function summary() {
    var n = hits.children.length;
    return n === 0 ? "nichts gefunden" : n === 1 ? "1 Treffer" : n + " Treffer";
  }

  // `true`, wenn danach nichts mehr kommt.
  function take(line) {
    var at = line.indexOf("\t");
    if (at < 0) return false;
    var kind = line.slice(0, at), rest = line.slice(at + 1);
    if (kind === "warten") {
      status.textContent = "Andere Tiefensuchen laufen noch. Deine startet von selbst, sobald Platz ist.";
    } else if (kind === "stand") {
      var n = rest.split("\t").map(Number);
      status.textContent = "Suche läuft …";
      bar.max = Math.max(n[1], 1);
      bar.value = n[0] + (n[3] ? (n[2] - 1) / n[3] : 0);
      progress.textContent = n[0] < n[1]
        ? "Datei " + (n[0] + 1) + " von " + n[1] + (n[3] > 1 ? ", Seite " + n[2] + " von " + n[3] : "")
        : n[1] === 1 ? "1 Datei durchgesehen" : n[1] + " Dateien durchgesehen";
    } else if (kind === "treffer") {
      hits.append(element(rest));
      count.textContent = hits.children.length;
    } else if (kind === "ungelesen") {
      missed += 1;
      if (missed <= MAX_UNREAD) unreadList.append(element("<ul>" + rest + "</ul>").firstElementChild);
      unreadCount.textContent = missed;
      unread.hidden = false;
    } else if (kind === "ende") {
      status.textContent = "Fertig, " + summary() + ".";
      return true;
    } else if (kind === "fehler" || kind === "abbruch") {
      broken = kind === "abbruch";
      status.textContent = rest;
      return true;
    }
    return false;
  }

  function read(body) {
    var reader = body.getReader(), decoder = new TextDecoder(), rest = "", done = false;
    return (function next() {
      return reader.read().then(function (r) {
        if (r.done) return done;
        var lines = (rest + decoder.decode(r.value, { stream: true })).split("\n");
        rest = lines.pop();
        lines.forEach(function (l) { done = take(l) || done; });
        return next();
      });
    })();
  }

  form.addEventListener("submit", function (e) {
    e.preventDefault();
    if (running) return;
    var mine = running = new AbortController();
    reset();
    box.hidden = false;
    busy(true);
    status.textContent = "Suche startet …";
    fetch(form.getAttribute("action"), {
      method: "POST",
      body: new URLSearchParams(new FormData(form)),
      redirect: "error",
      signal: mine.signal
    }).then(function (res) {
      if (!res.ok) throw new Error();
      return read(res.body);
    }).then(function (done) {
      if (!done) throw new Error();
      if (running !== mine) return;
      if (broken) tellKitty("tief-abbruch");
      else if (missed) tellKitty("tief-ungelesen");
    }).catch(function () {
      if (running !== mine) return;
      if (!mine.signal.aborted) tellKitty("tief-abbruch");
      status.textContent = mine.signal.aborted
        ? "Angehalten, " + summary() + ". Nicht alles ist durchsucht."
        : "Die Verbindung ist abgebrochen, die Suche ist nicht vollständig. Lade die Seite neu und versuche es noch einmal.";
    }).then(function () {
      if (running !== mine) return;
      running = null;
      busy(false);
    });
  });

  stop.addEventListener("click", function () { if (running) running.abort(); });

  function discard() {
    var old = running;
    running = null;
    if (old) old.abort();
    reset();
    busy(false);
    box.hidden = true;
    form.reset();
  }
  clear.addEventListener("click", function () { discard(); form.elements.q.focus(); });
  // Der Browser hebt verlassene Seiten für „Zurück“ gern auf.
  window.addEventListener("pagehide", discard);

  start.disabled = false;
})();
