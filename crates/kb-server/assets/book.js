// Kapitel eines Buchs am Griff ziehen (SortableJS). Nur Bedienkomfort: Rechte und
// Ziel prüft der Server, und ohne dieses Skript geht dasselbe mit den Formularen.
(function () {
  "use strict";
  var list = document.querySelector("[data-book]");
  if (!list || !window.Sortable || list.children.length < 2) return;
  var alertBox = document.querySelector("[data-book-alert]");

  function failed(text) {
    // Was hier zu sehen ist, stimmt nicht mehr sicher: nichts weiter ziehen.
    alertBox.textContent = "Nicht verschoben. " + text;
    alertBox.hidden = false;
  }

  function store(item) {
    var next = item.nextElementSibling;
    var data = new URLSearchParams({
      csrf: list.getAttribute("data-csrf"),
      before: next ? next.getAttribute("data-chapter") : ""
    });
    var url = "/buch/" + list.getAttribute("data-book") + "/kapitel/" + item.getAttribute("data-chapter");
    fetch(url, { method: "POST", body: data, headers: { "X-KB-Board": "1" }, redirect: "error", keepalive: true })
      .then(function (res) {
        // Neu laden bringt Nummern und Formulare auf den neuen Stand.
        if (res.status === 204) return location.reload();
        // Nur kurzer Text vom Server; eine ganze Seite gehört nicht in die Meldung.
        var plain = (res.headers.get("Content-Type") || "").indexOf("text/plain") === 0;
        return (plain ? res.text() : Promise.resolve("")).then(function (text) {
          failed(text.slice(0, 300) || "Bitte die Seite neu laden.");
        });
      }, function () {
        failed("Keine Verbindung oder abgemeldet. Bitte die Seite neu laden.");
      });
  }

  list.querySelectorAll("[data-grip]").forEach(function (g) { g.hidden = false; });
  var still = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  var sortable = new window.Sortable(list, {
    animation: still ? 0 : 150, handle: "[data-grip]", draggable: "[data-chapter]", ghostClass: "is-ghost",
    onEnd: function (e) {
      if (e.oldDraggableIndex === e.newDraggableIndex) return;
      // Ein Zug nach dem anderen: Danach lädt die Seite neu.
      sortable.option("disabled", true);
      store(e.item);
    }
  });
})();
