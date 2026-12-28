// Glocke in der Kopfzeile: hält die Zahl der fälligen Erinnerungen aktuell und
// zeigt auf Wunsch einen Hinweis des Browsers, solange ein Tab offen ist. Der
// Hinweis nennt nie Titel, denn er kann auch auf dem Sperrbildschirm stehen.
(function () {
  "use strict";
  var KEY = "kb-notify", SEEN = "kb-notify-seen";
  var EVERY = 60000;
  var bell = document.querySelector("[data-bell]");
  if (!bell) return;
  var badge = bell.querySelector(".count"), number = bell.querySelector("[data-bell-count]");

  function wanted() {
    try { return window.localStorage.getItem(KEY) === "on"; } catch (e) { return false; }
  }

  function allowed() { return "Notification" in window && window.Notification.permission === "granted"; }

  function notify(n) {
    if (!wanted() || !allowed()) return;
    // Manche Handy-Browser kennen die Schnittstelle, lehnen sie auf Seiten aber ab.
    try {
      // Gleiches `tag`: Der neue Hinweis ersetzt den alten, meldet sich aber wieder.
      var note = new Notification("Katzalog", {
        body: n === 1 ? "Eine Erinnerung ist fällig." : n + " Erinnerungen sind fällig.",
        tag: "kb-erinnerung",
        renotify: true
      });
      note.addEventListener("click", function () {
        window.focus();
        window.location.assign(bell.href);
      });
    } catch (e) { /* dann eben nur die Glocke */ }
  }

  // Die zuletzt gesehene Zahl gilt für alle Tabs und bleibt beim Seitenwechsel:
  // Jede neue Erinnerung meldet sich einmal, egal welche Seite sie zuerst sieht.
  function seen(n) {
    var before = n;
    try {
      var old = window.localStorage.getItem(SEEN);
      if (old !== null) before = parseInt(old, 10) || 0;
      window.localStorage.setItem(SEEN, String(n));
    } catch (e) { /* ohne Speicher gibt es auch keine Hinweise */ }
    if (n > before) notify(n);
  }

  function show(text) {
    // „99+“ zählt als 99.
    var n = parseInt(text, 10) || 0;
    number.textContent = text;
    badge.hidden = n === 0;
    seen(n);
  }

  function ask() {
    // Verdeckte Tabs fragen nur, wenn sie auch etwas melden sollen.
    if (document.hidden && !(wanted() && allowed())) return;
    fetch("/erinnerungen/zahl", { headers: { "X-KB-Live": "1" }, redirect: "error" })
      .then(function (res) { return res.ok ? res.text() : null; })
      .then(function (text) { if (text !== null && /^\d+\+?$/.test(text)) show(text); })
      .catch(function () { /* abgemeldet oder offline: nächstes Mal */ });
  }

  seen(parseInt(number.textContent, 10) || 0);
  setInterval(ask, EVERY);
  document.addEventListener("visibilitychange", function () { if (!document.hidden) ask(); });

  // Schalter auf der Seite „Erinnerungen“.
  var box = document.querySelector("[data-notify]");
  if (!box || !("Notification" in window)) return;
  var button = box.querySelector("button"), text = box.querySelector("span");

  function draw() {
    var on = wanted() && allowed();
    var denied = window.Notification.permission === "denied";
    button.hidden = denied;
    button.textContent = on ? "Browser-Hinweise ausschalten" : "Browser-Hinweise einschalten";
    text.textContent = denied
      ? "Browser-Hinweise sind für diese Adresse im Browser gesperrt."
      : "Kommen nur, solange Katzalog in einem Tab offen ist, und nennen keine Titel.";
    box.hidden = false;
  }

  function store(on) {
    try { window.localStorage.setItem(KEY, on ? "on" : "off"); } catch (e) { /* privat-Modus */ }
    draw();
  }

  button.addEventListener("click", function () {
    if (wanted() && allowed()) store(false);
    else window.Notification.requestPermission().then(function (p) { store(p === "granted"); });
  });
  draw();
})();
