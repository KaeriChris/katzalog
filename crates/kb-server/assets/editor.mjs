// Katzalog – Editor für Notizen.
//
// Setzt CodeMirror über das Textfeld des Formulars. Das Feld bleibt und bekommt
// jede Änderung: Gespeichert wird weiter über das normale Formular, mit derselben
// Prüfung auf dem Server. Ohne JavaScript oder in alten Browsern bleibt das Feld
// allein stehen.
//
// Der Editor lebt in einem Shadow DOM: CodeMirror bringt seine Gestaltung zur
// Laufzeit mit, und nur dort geht das ohne Inline-Stile, die die CSP verbietet.
import {
  Compartment, Decoration, EditorSelection, EditorState, EditorView, HighlightStyle, StateEffect, StateField,
  WidgetType, autocompletion, defaultKeymap, deleteMarkupBackward, drawSelection, highlightSelectionMatches, history,
  historyKeymap, insertNewlineContinueMarkup, keymap, markdownLanguage, redo, search, searchKeymap, startCompletion,
  syntaxHighlighting, syntaxTree, tags, undo,
} from "./codemirror.min.mjs";

const PICTURES = ["image/png", "image/jpeg", "image/webp"];
const PREVIEW_KEY = "kb-vorschau";
const PREVIEW_DELAY = 300;

// ------------------------------------------------------------ Gestaltung

const look = EditorView.theme({
  "&": { height: "100%", color: "var(--fg)", backgroundColor: "transparent" },
  "&.cm-focused": { outline: "none" },
  ".cm-scroller": { fontFamily: "var(--font)", fontSize: "1rem", lineHeight: "1.6" },
  ".cm-content": { padding: "var(--s3) 0", caretColor: "var(--fg)" },
  ".cm-line": { padding: "0 var(--s4)" },
  ".cm-cursor, .cm-dropCursor": { borderLeftColor: "var(--fg)", borderLeftWidth: "2px" },
  "&.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground, .cm-selectionBackground": {
    backgroundColor: "color-mix(in srgb, var(--accent) 28%, transparent)",
  },
  ".cm-selectionMatch": { backgroundColor: "var(--accent-soft)" },
  ".cm-searchMatch": { backgroundColor: "var(--accent-soft)", outline: "1px solid var(--accent)" },
  ".cm-searchMatch-selected": { backgroundColor: "color-mix(in srgb, var(--accent) 40%, transparent)" },
  ".cm-panels": { backgroundColor: "var(--bg-soft)", color: "var(--fg)", zIndex: "1" },
  ".cm-panels.cm-panels-top": { borderBottom: "1px solid var(--line)" },
  ".cm-panel.cm-search": { padding: "var(--s2) 2rem var(--s2) var(--s3)", fontFamily: "var(--font)" },
  ".cm-panel.cm-search label": { fontSize: "var(--t-small)" },
  ".cm-panel.cm-search [name=close]": { color: "var(--fg)", fontSize: "1.3rem", padding: "0 .4rem" },
  ".cm-textfield": {
    font: "inherit", fontSize: "var(--t-small)", color: "var(--fg)", backgroundColor: "var(--surface)",
    border: "1px solid var(--line-strong)", borderRadius: "var(--radius-xs)", padding: ".25rem .5rem",
  },
  ".cm-button": {
    font: "inherit", fontSize: "var(--t-small)", color: "var(--fg)", backgroundImage: "none",
    backgroundColor: "var(--surface)", border: "1px solid var(--line-strong)", borderRadius: "var(--radius-xs)", padding: ".25rem .6rem",
  },
  ".kb-picture": { padding: "var(--s1) var(--s4) var(--s2)" },
  ".kb-picture img": {
    display: "block", maxWidth: "100%", maxHeight: "14rem",
    border: "1px solid var(--line)", borderRadius: "var(--radius-s)",
  },
  ".kb-upload": {
    backgroundColor: "var(--accent-soft)", borderRadius: "var(--radius-xs)", padding: ".1rem .4rem", fontSize: "var(--t-small)",
  },
  ".kb-note": {
    color: "var(--accent)", backgroundColor: "var(--accent-soft)", borderRadius: "var(--radius-xs)", padding: ".05rem .35rem",
  },
  ".kb-note.is-missing": { color: "var(--fg-muted)", backgroundColor: "var(--bg-soft)" },
  ".cm-tooltip.cm-tooltip-autocomplete": {
    color: "var(--fg)", backgroundColor: "var(--surface)", border: "1px solid var(--line-strong)",
    borderRadius: "var(--radius-s)", overflow: "hidden",
  },
  ".cm-tooltip.cm-tooltip-autocomplete > ul": { fontFamily: "var(--font)", fontSize: "var(--t-small)", maxHeight: "18rem" },
  ".cm-tooltip.cm-tooltip-autocomplete > ul > li": { padding: ".4rem .7rem", lineHeight: "1.4" },
  ".cm-tooltip.cm-tooltip-autocomplete > ul > li[aria-selected]": {
    color: "var(--fg)", backgroundColor: "var(--accent-soft)",
  },
  ".cm-completionDetail": { fontStyle: "normal", color: "var(--fg-muted)", marginLeft: ".7em" },
});

const colors = HighlightStyle.define([
  { tag: tags.heading1, fontWeight: "700", fontSize: "1.5em" },
  { tag: tags.heading2, fontWeight: "700", fontSize: "1.3em" },
  { tag: tags.heading3, fontWeight: "700", fontSize: "1.12em" },
  { tag: tags.heading, fontWeight: "700" },
  { tag: tags.strong, fontWeight: "700" },
  { tag: tags.emphasis, fontStyle: "italic" },
  { tag: tags.strikethrough, textDecoration: "line-through" },
  { tag: tags.monospace, fontFamily: "var(--mono)", fontSize: ".92em" },
  { tag: tags.link, color: "var(--accent)" },
  { tag: tags.quote, color: "var(--fg-muted)" },
  { tag: [tags.processingInstruction, tags.url, tags.contentSeparator, tags.labelName], color: "var(--fg-muted)" },
]);

const german = EditorState.phrases.of({
  "Find": "Suchen", "Replace": "Ersetzen", "next": "weiter", "previous": "zurück", "all": "alle",
  "match case": "Groß/klein", "regexp": "Regex", "by word": "ganze Wörter", "replace": "ersetzen",
  "replace all": "alle ersetzen", "close": "schließen", "current match": "aktueller Treffer",
  "on line": "in Zeile", "replaced match on line $": "Treffer in Zeile $ ersetzt",
  "replaced $ matches": "$ Treffer ersetzt", "Go to line": "Gehe zu Zeile", "go": "los",
  "Completions": "Notizen",
});

// ------------------------------------------------------------ Formatieren

const ITEM = /^(\s*)([-*+] \[[ xX]\] |[-*+] |\d+[.)] )?/;
const START = /^\s*(?:> ?)*(?:[-*+] \[[ xX]\] |[-*+] |\d+[.)] |#{1,6} )?/;

/** Setzt Zeichen wie `**` um die Auswahl oder das Wort am Cursor, oder nimmt sie
 * wieder weg. Je Zeile einzeln und hinter Listenpunkt oder Überschrift, denn über
 * Zeilen hinweg ist es kein Markdown. */
function wrap(mark) {
  const sign = mark[0], size = mark.length;
  // Sterne neben dem Text: einer ist kursiv, zwei sind fett, drei beides.
  const has = (n) => (sign === "*" ? n < 4 && !!(n & size) : n >= size);

  /** Teile der Auswahl, ohne Leerzeichen und ohne schon ausgewählte Zeichen am Rand. */
  function parts(state, range) {
    const out = [];
    for (let pos = range.from; pos <= range.to;) {
      const line = state.doc.lineAt(pos);
      let from = Math.max(range.from, line.from + START.exec(line.text)[0].length);
      let to = Math.min(range.to, line.to);
      pos = line.to + 1;
      if (from >= to) continue;
      const text = state.sliceDoc(from, to);
      if (!text.trim()) continue;
      from += text.length - text.trimStart().length;
      to -= text.length - text.trimEnd().length;
      const [, open, inner, close] = new RegExp(`^(\\${sign}*)(.*?)(\\${sign}*)$`).exec(state.sliceDoc(from, to));
      if (open && open === close && inner && !inner.includes(sign)) {
        from += open.length;
        to -= close.length;
      }
      out.push({ from, to });
    }
    return out;
  }

  return (view) => {
    const { state } = view;
    const around = ({ from, to }) => {
      const line = state.doc.lineAt(from);
      let left = 0, right = 0;
      while (from - left > line.from && state.sliceDoc(from - left - 1, from - left) === sign) left++;
      while (to + right < line.to && state.sliceDoc(to + right, to + right + 1) === sign) right++;
      return Math.min(left, right);
    };
    view.dispatch(state.changeByRange((range) => {
      const found = range.empty ? [state.wordAt(range.head) || { from: range.head, to: range.head }] : parts(state, range);
      if (!found.length) return { range };
      const off = found.every((p) => has(around(p)));
      const changes = found.filter((p) => off || !has(around(p))).flatMap(({ from, to }) => (off
        ? [{ from: from - size, to: from }, { from: to, to: to + size }]
        : [{ from, insert: mark }, { from: to, insert: mark }]));
      const set = state.changes(changes);
      if (range.empty) {
        // Auch am Wortende bleibt der Cursor innerhalb der Zeichen.
        return { changes: set, range: EditorSelection.cursor(range.head + (off ? -size : size)) };
      }
      return { changes: set, range: EditorSelection.range(set.mapPos(found[0].from, 1), set.mapPos(found.at(-1).to, -1)) };
    }), { userEvent: "input", scrollIntoView: true });
    return true;
  };
}

/** Alle Zeilen, die die Auswahl berührt. */
function lines(state) {
  const out = new Map();
  for (const { from, to } of state.selection.ranges) {
    for (let pos = from; ;) {
      const line = state.doc.lineAt(pos);
      out.set(line.number, line);
      if (line.to >= to) break;
      pos = line.to + 1;
    }
  }
  return [...out.values()];
}

const IS = { list: /^[-*+] (?!\[[ xX]\] )/, numbers: /^\d/, tasks: /\[/ };

/** Macht aus Zeilen eine Liste (Art aus `IS`), wechselt die Art oder nimmt sie weg. */
function list(kind) {
  return (view) => {
    const { state } = view;
    const all = lines(state);
    const chosen = all.length > 1 ? all.filter((l) => l.text.trim()) : all;
    const parts = chosen.map((line) => {
      const [, indent, old = ""] = ITEM.exec(line.text);
      return { from: line.from + indent.length, old, is: IS[kind].test(old) };
    });
    const off = parts.every((p) => p.is);
    const changes = parts.map(({ from, old }, i) => ({
      from,
      to: from + old.length,
      insert: off ? "" : { list: "- ", numbers: `${i + 1}. `, tasks: "- [ ] " }[kind],
    }));
    return apply(view, changes);
  };
}

/** Ändert Zeilenanfänge; ein Cursor am Anfang der Zeile rückt hinter das Zeichen. */
function apply(view, changes) {
  const set = view.state.changes(changes);
  view.dispatch({
    changes: set,
    selection: EditorSelection.create(
      view.state.selection.ranges.map((r) => EditorSelection.range(set.mapPos(r.anchor, 1), set.mapPos(r.head, 1))),
      view.state.selection.mainIndex,
    ),
    userEvent: "input",
    scrollIntoView: true,
  });
  return true;
}

/** Überschrift: groß, kleiner, keine. `#` allein trägt schon der Titel der Notiz. */
function heading(view) {
  const [first] = lines(view.state);
  const level = /^(#{1,6}) /.exec(first.text)?.[1].length ?? 0;
  const next = level === 0 ? "## " : level < 3 ? "### " : "";
  return apply(view, lines(view.state).map((line) => ({
    from: line.from,
    to: line.from + (/^#{1,6} /.exec(line.text)?.[0].length ?? 0),
    insert: next,
  })));
}

function quote(view) {
  const all = lines(view.state);
  const off = all.every((l) => l.text.startsWith(">"));
  return apply(view, all.map((l) => (off
    ? { from: l.from, to: l.from + (l.text.startsWith("> ") ? 2 : 1) }
    : { from: l.from, insert: "> " })));
}

/** Fügt einen eigenen Absatz ein; `mark` sagt, welcher Teil danach markiert ist. */
function block(view, text, mark) {
  const { state } = view;
  const { from, to } = state.selection.main;
  const before = state.sliceDoc(Math.max(0, from - 2), from);
  const after = state.sliceDoc(to, to + 2);
  const head = from === 0 || before === "\n\n" ? "" : before.endsWith("\n") ? "\n" : "\n\n";
  const tail = after.startsWith("\n") || to === state.doc.length ? "\n" : "\n\n";
  const start = from + head.length;
  view.dispatch({
    changes: { from, to, insert: head + text + tail },
    selection: { anchor: start + mark[0], head: start + mark[1] },
    userEvent: "input",
    scrollIntoView: true,
  });
  return true;
}

function code(view) {
  const { from, to } = view.state.selection.main;
  const text = view.state.sliceDoc(from, to);
  if (!text.includes("\n")) return wrap("`")(view);
  // Der Zaun muss länger sein als jeder im Text.
  const fence = "`".repeat(Math.max(2, ...(text.match(/`+/g) || []).map((m) => m.length)) + 1);
  return block(view, `${fence}\n${text.replace(/\n$/, "")}\n${fence}`, [fence.length + 1, fence.length + 1]);
}

function table(view) {
  return block(view, "| Spalte 1 | Spalte 2 |\n| --- | --- |\n|  |  |", [2, 10]);
}

const WEB = /^https?:\/\/\S+$/;

function link(view) {
  const { from, to } = view.state.selection.main;
  const text = view.state.sliceDoc(from, to);
  const insert = WEB.test(text) ? `[](${text})` : `[${text}](https://)`;
  // Danach steht der Cursor dort, wo noch etwas fehlt.
  const at = WEB.test(text) || !text ? from + 1 : from + insert.length - 1;
  view.dispatch({ changes: { from, to, insert }, selection: { anchor: at }, userEvent: "input", scrollIntoView: true });
  return true;
}

/** Rückt Listenpunkte unter den Punkt davor (`deeper`) oder eine Stufe heraus.
 * Tab gilt nur in Listen, sonst führt er wie überall zum nächsten Feld. */
function shift(deeper) {
  return (view) => {
    const { doc } = view.state;
    const all = lines(view.state);
    const item = (text) => {
      const [, indent, mark] = ITEM.exec(text);
      // Bei Aufgaben gehört das Kästchen schon zum Text.
      return mark && { indent: indent.length, mark, inner: indent.length + mark.replace(/\[.\] $/, "").length };
    };
    const items = all.map((l) => item(l.text));
    if (!items.every(Boolean)) return false;
    const now = items[0].indent;

    // Punkte darüber, bis die Liste endet: der gleichrangige davor und der übergeordnete.
    const above = [];
    for (let n = all[0].number - 1; n > 0; n--) {
      const { text } = doc.line(n);
      const found = item(text);
      if (found) above.push(found);
      else if (text.trim() && !/^\s/.test(text)) break;
    }
    const parent = above.find((p) => (deeper ? p.indent <= now : p.indent < now));
    // Unter dem ersten Punkt einer Liste wäre es kein Listenpunkt mehr, sondern Code.
    const to = deeper ? (parent ? Math.max(now, parent.inner) : now) : (parent ? parent.indent : 0);
    if (to === now) return true;

    // Nummern gehen dort weiter, wo der Punkt jetzt steht, sonst beginnen sie bei 1.
    const end = above.findIndex((p) => p.indent < to);
    const before = end < 0 ? above : above.slice(0, end);
    let number = Number(/^\d+/.exec(before.find((p) => p.indent === to)?.mark ?? "")?.[0] ?? 0);
    return apply(view, items.map(({ indent, mark }, i) => {
      const target = Math.max(0, indent + to - now);
      const counted = target === to && /^\d/.test(mark);
      return {
        from: all[i].from,
        to: all[i].from + indent + mark.length,
        insert: " ".repeat(target) + (counted ? mark.replace(/^\d+/, ++number) : mark),
      };
    }));
  };
}

// ------------------------------------------------------------ Bilder

const addUpload = StateEffect.define({ map: (v, change) => ({ ...v, pos: change.mapPos(v.pos, 1) }) });
const dropUpload = StateEffect.define();

class UploadWidget extends WidgetType {
  constructor(id) { super(); this.id = id; }
  eq(other) { return other.id === this.id; }
  toDOM() {
    const el = document.createElement("span");
    el.className = "kb-upload";
    el.textContent = "Bild wird hochgeladen …";
    return el;
  }
}

/** Merkt sich, wo ein Bild hinkommt, auch wenn inzwischen weitergeschrieben wird. */
const uploads = StateField.define({
  create: () => Decoration.none,
  update(set, tr) {
    set = set.map(tr.changes);
    for (const e of tr.effects) {
      if (e.is(addUpload)) {
        const widget = Decoration.widget({ widget: new UploadWidget(e.value.id), side: 1, id: e.value.id });
        set = set.update({ add: [widget.range(e.value.pos)] });
      } else if (e.is(dropUpload)) {
        set = set.update({ filter: (from, to, d) => d.spec.id !== e.value });
      }
    }
    return set;
  },
  provide: (f) => EditorView.decorations.from(f),
});

function placeOf(state, id) {
  let pos = null;
  state.field(uploads).between(0, state.doc.length, (from, to, d) => {
    if (d.spec.id === id) pos = from;
  });
  return pos;
}

/** Bilder, deren Vorschau beim Hochladen noch nicht fertig war. */
const unfinished = new Set();
const tries = new WeakMap();

/** Lädt ein solches Bild später noch einmal, etwa fünf Minuten lang. */
function tryAgain(img) {
  const src = img.getAttribute("src");
  const n = tries.get(img) || 0;
  if (!unfinished.has(src.split("/")[2]) || n >= 60) return false;
  tries.set(img, n + 1);
  setTimeout(() => { if (img.isConnected) img.src = src; }, 5000);
  return true;
}

class PictureWidget extends WidgetType {
  constructor(id) { super(); this.id = id; }
  eq(other) { return other.id === this.id; }
  get estimatedHeight() { return 160; }
  toDOM(view) {
    const box = document.createElement("div");
    box.className = "kb-picture";
    const img = box.appendChild(document.createElement("img"));
    img.alt = "";
    img.addEventListener("load", () => view.requestMeasure());
    img.addEventListener("error", () => {
      if (tryAgain(img)) return;
      box.replaceChildren();
      view.requestMeasure();
    });
    img.src = `/eintrag/${this.id}/vorschau/gross`;
    return box;
  }
}

/** Zeigt eingebettete Bilder direkt unter ihrer Zeile. Nur ohne Vorschau, sonst doppelt. */
const pictures = StateField.define({
  create: (state) => findPictures(state.doc),
  update: (set, tr) => (tr.docChanged ? findPictures(tr.newDoc) : set),
  provide: (f) => EditorView.decorations.from(f),
});

function findPictures(doc) {
  const found = [];
  // Dieselbe Form wie auf dem Server (markdown.rs).
  for (const m of doc.toString().matchAll(/!\[(?:[^\]\\\n]|\\.)*\]\(\/eintrag\/([1-9]\d{0,17})\)/g)) {
    const at = doc.lineAt(m.index).to;
    found.push(Decoration.widget({ widget: new PictureWidget(m[1]), side: 2, block: true }).range(at));
  }
  return Decoration.set(found);
}

/** Beschreibung eines Bildes aus dem Dateinamen, ohne Endung. */
function altText(name) {
  return name.replace(/\.[^.]*$/, "").replace(/[\\[\]`<]/g, "\\$&");
}

// ------------------------------------------------------------ Links auf Notizen

// Im Text steht nur die Nummer, `[](/notiz/5)`. Den Titel liefert der Server, und
// nur, wenn man die Notiz lesen darf. So stimmt er auch nach dem Umbenennen, und
// eine geteilte Notiz verrät keine Titel aus Bereichen, die andere nicht sehen.
const NOTE = /(?<![!\\])\[\]\(\/notiz\/([1-9]\d{0,17})\)/g;
const NOTE_PATH = /^\/notiz\/([1-9]\d{0,17})$/;
const newTitles = StateEffect.define();

/** Bekannte Titel je Nummer; `null` heißt: nicht vorhanden oder nicht lesbar. */
const titles = new Map();

class NoteWidget extends WidgetType {
  constructor(title) { super(); this.title = title; }
  eq(other) { return other.title === this.title; }
  toDOM() {
    const el = document.createElement("span");
    el.className = this.title === null ? "kb-note is-missing" : "kb-note";
    el.textContent = this.title === null ? "Notiz nicht verfügbar" : this.title ?? "Notiz …";
    return el;
  }
}

/** Zeigt Links auf Notizen mit ihrem Titel. Der Cursor springt darüber, Löschen
 * nimmt den ganzen Link. */
const noteLinks = StateField.define({
  create: (state) => findNotes(state.doc),
  update: (set, tr) => (tr.docChanged || tr.effects.some((e) => e.is(newTitles)) ? findNotes(tr.newDoc) : set),
  provide: (f) => [
    EditorView.decorations.from(f),
    EditorView.atomicRanges.of((view) => view.state.field(f)),
  ],
});

function findNotes(doc) {
  return Decoration.set([...doc.toString().matchAll(NOTE)].map((m) =>
    Decoration.replace({ widget: new NoteWidget(titles.get(m[1])), note: m[1] }).range(m.index, m.index + m[0].length)));
}

/** Steht die Stelle in Code? Dort bleibt alles, wie es getippt ist. */
function inCode(state, pos) {
  for (let node = syntaxTree(state).resolveInner(pos, -1); node; node = node.parent) {
    if (/Code/.test(node.name)) return true;
  }
  return false;
}

/** Auswahl ohne Leerzeichen am Rand: Die bleiben neben dem Link stehen. */
function trimmed(state, { from, to }) {
  const text = state.sliceDoc(from, to);
  if (!text.trim()) return { from, to, text: "" };
  return { from: from + text.length - text.trimStart().length, to: to - text.length + text.trimEnd().length, text: text.trim() };
}

/** Nummer aus der Adresse einer Notiz dieser App, sonst nichts. */
function noteAddress(text) {
  if (!WEB.test(text)) return null;
  try {
    const url = new URL(text);
    return url.origin === window.location.origin ? NOTE_PATH.exec(url.pathname)?.[1] : null;
  } catch {
    return null;
  }
}

// ------------------------------------------------------------ Seite

function button(label, title, run, extra) {
  const b = document.createElement("button");
  b.type = "button";
  b.textContent = label;
  b.title = title;
  if (extra) b.className = extra;
  b.addEventListener("click", run);
  return b;
}

/** Setzt neues HTML ein, lässt gleiche Absätze am Anfang und Ende aber stehen:
 * Bilder flackern nicht und werden nicht neu geladen. Liefert den letzten neuen
 * Absatz, beim ersten Füllen nichts. */
function patch(box, html) {
  const fresh = [...new DOMParser().parseFromString(html, "text/html").body.childNodes];
  const old = [...box.childNodes];
  let start = 0, end = 0;
  while (start < old.length && start < fresh.length && old[start].isEqualNode(fresh[start])) start++;
  while (end < old.length - start && end < fresh.length - start &&
    old[old.length - 1 - end].isEqualNode(fresh[fresh.length - 1 - end])) end++;
  const next = old[old.length - end] || null;
  old.slice(start, old.length - end).forEach((n) => n.remove());
  const added = fresh.slice(start, fresh.length - end);
  added.forEach((n) => box.insertBefore(document.adoptNode(n), next));
  return old.length ? added.filter((n) => n.nodeType === Node.ELEMENT_NODE).pop() : undefined;
}

function setUp(form) {
  const field = form.querySelector("textarea[name=body]");
  const csrf = form.querySelector("input[name=csrf]").value;
  const spaces = form.querySelector("select[name=space]");
  const save = form.querySelector("button[value=speichern]");
  const max = Number(field.getAttribute("maxlength"));
  const wide = window.matchMedia("(min-width: 1000px)");

  // ---- Aufbau
  const root = document.createElement("div");
  root.className = "editor";
  const bar = root.appendChild(document.createElement("div"));
  bar.className = "editor-bar";
  bar.setAttribute("role", "toolbar");
  bar.setAttribute("aria-label", "Formatierung");
  const panes = root.appendChild(document.createElement("div"));
  panes.className = "editor-panes";
  const host = panes.appendChild(document.createElement("div"));
  host.className = "editor-text";
  const side = panes.appendChild(document.createElement("section"));
  side.className = "editor-preview";
  side.setAttribute("aria-label", "Vorschau");
  side.tabIndex = 0;
  const shown = side.appendChild(document.createElement("div"));
  shown.className = "note-body";
  shown.setAttribute("hx-disable", "");
  const status = root.appendChild(document.createElement("p"));
  status.className = "editor-status hint";
  status.setAttribute("role", "status");
  const picker = root.appendChild(document.createElement("input"));
  picker.type = "file";
  picker.accept = PICTURES.join(",");
  picker.multiple = true;
  picker.hidden = true;

  const HELP = "[[ verlinkt eine andere Notiz. Bilder mit Strg+V einfügen oder hierher ziehen. Strg+S speichert.";
  function say(text, bad) {
    status.textContent = text || HELP;
    status.classList.toggle("is-error", !!bad);
  }

  // ---- Editor
  const inline = new Compartment();
  const view = new EditorView({
    root: host.attachShadow({ mode: "open" }),
    parent: host.shadowRoot,
    state: EditorState.create({
      doc: field.value,
      extensions: [
        german, look, history(), drawSelection(), EditorView.lineWrapping,
        search({ top: true }), highlightSelectionMatches(),
        markdownLanguage, syntaxHighlighting(colors),
        uploads, noteLinks, inline.of([]),
        autocompletion({ override: [offerNotes], icons: false, activateOnTypingDelay: 150 }),
        EditorView.contentAttributes.of({
          "aria-label": "Text der Notiz", "spellcheck": "true", "autocorrect": "on", "autocapitalize": "sentences",
        }),
        keymap.of([
          { key: "Mod-s", run: () => { form.requestSubmit(save); return true; }, preventDefault: true },
          { key: "Mod-b", run: wrap("**"), preventDefault: true },
          { key: "Mod-i", run: wrap("*"), preventDefault: true },
          { key: "Mod-k", run: link, preventDefault: true },
          { key: "Enter", run: insertNewlineContinueMarkup },
          { key: "Backspace", run: deleteMarkupBackward },
          { key: "Tab", run: shift(true), shift: shift(false) },
          ...searchKeymap, ...historyKeymap, ...defaultKeymap,
        ]),
        // Wie `maxlength` am Textfeld: Kürzen geht immer.
        EditorState.changeFilter.of((tr) => {
          if (tr.newDoc.length <= max || tr.newDoc.length <= tr.startState.doc.length) return true;
          say("So viel passt nicht in eine Notiz (höchstens " + max.toLocaleString("de") + " Zeichen).", true);
          return false;
        }),
        EditorView.updateListener.of((u) => {
          if (!u.docChanged) return;
          if (wording && u.state.sliceDoc(wording.from, wording.from + 2) !== "[[") wording = null;
          askTitles();
          field.value = u.state.doc.toString();
          if (!busy) say("");
          later();
        }),
        EditorView.domEventHandlers({ paste, drop, dragover }),
      ],
    }),
  });

  // ---- Andere Notizen verlinken
  // `form.action` wäre hier der Knopf mit diesem Namen.
  const self = NOTE_PATH.exec(form.getAttribute("action").replace(/\/bearbeiten$/, ""))?.[1];
  // Markierter Text, für den gerade eine Notiz gesucht wird. Er bleibt der Text des Links.
  let wording = null, asking = null;

  /** Fragt den Server; je Notiz kommt eine Zeile mit durch Tabs getrennten Feldern. */
  async function ask(path, data) {
    const res = await fetch(path, { method: "POST", body: new URLSearchParams({ csrf, ...data }), redirect: "error" });
    if (!res.ok) throw new Error();
    return (await res.text()).split("\n").filter(Boolean).map((row) => row.split("\t"));
  }

  /** Holt fehlende Titel, etwa nach dem Öffnen oder Einfügen. */
  function askTitles() {
    if (asking) return;
    const ids = new Set();
    for (let at = view.state.field(noteLinks).iter(); at.value && ids.size < 500; at.next()) {
      const id = at.value.spec.note;
      if (!titles.has(id)) ids.add(id);
    }
    if (!ids.size) return;
    asking = ask("/notiz/titel", { ids: [...ids].join(",") })
      .then((rows) => {
        for (const id of ids) titles.set(id, null);
        for (const [id, title] of rows) titles.set(id, title);
        view.dispatch({ effects: newTitles.of(null) });
        asking = null;
        askTitles();
      })
      // Nur die Anzeige fehlt; die nächste Änderung versucht es wieder.
      .catch(() => { asking = null; });
  }

  /** Bietet hinter `[[` Notizen an. */
  async function offerNotes(context) {
    const typed = context.matchBefore(/\[\[[^[\]\n]*$/);
    if (!typed || inCode(context.state, typed.from)) return null;
    let rows;
    try {
      rows = await ask("/notiz/links", { q: typed.text.slice(2) });
    } catch {
      if (!context.aborted) say("Die Suche nach Notizen geht gerade nicht.", true);
      return null;
    }
    if (context.aborted) return null;
    const options = rows.filter(([id]) => id !== self)
      .map(([id, title, space]) => ({ label: title, detail: space, apply: (v, c, from, to) => pick(id, title, from, to) }));
    if (!options.length) say("Keine passende Notiz gefunden.");
    else if (!busy) say("");
    return { from: typed.from, options, filter: false };
  }

  function pick(id, title, from, to) {
    titles.set(id, title);
    // Schon getippte Klammern am Ende gehören dazu.
    const end = view.state.sliceDoc(to, to + 2) === "]]" ? to + 2 : to;
    const text = wording?.from === from ? wording.text : "";
    wording = null;
    linkNote(id, text, from, end, "input.complete");
  }

  function linkNote(id, text, from, to, userEvent) {
    const insert = `[${text}](/notiz/${id})`;
    view.dispatch({ changes: { from, to, insert }, selection: { anchor: from + insert.length }, userEvent, scrollIntoView: true });
  }

  /** Knopf: sucht nach dem markierten Text oder zeigt die zuletzt geänderten Notizen. */
  function noteLink() {
    const { from, to, text } = trimmed(view.state, view.state.selection.main);
    const usable = !!text && !/[[\]\n]/.test(text);
    const at = usable ? from : to;
    const insert = "[[" + (usable ? text : "");
    view.focus();
    view.dispatch({ changes: { from: at, to, insert }, selection: { anchor: at + insert.length }, userEvent: "input" });
    wording = usable ? { from, text } : null;
    startCompletion(view);
  }

  // ---- Vorschau vom Server, damit sie genau so aussieht wie die Notiz
  let timer = null, running = null, on = false;

  function later() {
    clearTimeout(timer);
    if (on) timer = setTimeout(refresh, PREVIEW_DELAY);
  }

  function refresh() {
    if (running) running.abort();
    const mine = running = new AbortController();
    fetch("/notiz/vorschau", {
      method: "POST", body: new URLSearchParams({ csrf, body: field.value }), redirect: "error", signal: mine.signal,
    })
      .then((res) => {
        if (!res.ok) throw new Error();
        return res.text();
      })
      .then((html) => {
        if (mine.signal.aborted) return;
        const changed = patch(shown, html);
        side.classList.remove("is-stale");
        if (room() > 0) follow();
        else if (changed) reveal(changed);
      })
      .catch(() => {
        // Der Text ist nicht betroffen, nur die Vorschau ist nicht aktuell.
        if (!mine.signal.aborted) side.classList.add("is-stale");
      });
  }

  function room() {
    return view.scrollDOM.scrollHeight - view.scrollDOM.clientHeight;
  }

  // Die Vorschau rollt mit, im selben Verhältnis wie der Text.
  function follow() {
    if (on && room() > 0) side.scrollTop = view.scrollDOM.scrollTop / room() * (side.scrollHeight - side.clientHeight);
  }

  // Passt der Text ganz ins Feld, die Vorschau mit ihren Bildern aber nicht,
  // rollt sie zur geänderten Stelle. Nur in ihrem Rahmen, nicht die ganze Seite.
  function reveal(node) {
    const box = side.getBoundingClientRect(), at = node.getBoundingClientRect();
    if (at.bottom > box.bottom) side.scrollTop += at.bottom - box.bottom;
    else if (at.top < box.top) side.scrollTop -= box.top - at.top;
  }
  view.scrollDOM.addEventListener("scroll", follow, { passive: true });

  // Ladefehler steigen nicht auf, deshalb in der Fangphase.
  shown.addEventListener("error", (e) => { if (e.target.tagName === "IMG") tryAgain(e.target); }, true);

  // Ein Link in der Vorschau darf den Editor nicht verlassen.
  side.addEventListener("click", (e) => {
    const a = e.target.closest("a[href]");
    if (!a) return;
    e.preventDefault();
    window.open(a.href, "_blank", "noopener");
  });

  const toggle = button("Vorschau", "Vorschau ein- oder ausblenden", () => {
    try { window.localStorage.setItem(PREVIEW_KEY, on ? "aus" : "an"); } catch { /* privat-Modus */ }
    preview(!on);
  }, "editor-toggle");

  function preview(value) {
    on = value;
    root.classList.toggle("with-preview", on);
    side.hidden = !on;
    toggle.setAttribute("aria-pressed", String(on));
    view.dispatch({ effects: inline.reconfigure(on ? [] : pictures) });
    if (on) refresh();
    else clearTimeout(timer);
  }

  // ---- Bilder hochladen, eins nach dem anderen, damit die Reihenfolge stimmt
  let queue = Promise.resolve(), busy = 0, count = 0, sent = 0, used = null, notes = [];

  function target() {
    return spaces ? spaces.value : form.dataset.space;
  }

  function add(files, pos, pasted) {
    const good = files.filter((f) => PICTURES.includes(f.type));
    if (!good.length) {
      say("Hier gehen nur Bilder (PNG, JPG, WebP). Andere Dateien bitte in der Ablage hochladen.", true);
      return;
    }
    const space = target();
    let shots = 0;
    for (const file of good) {
      const id = ++count;
      const name = pasted && window.Katzalog.unnamed(file.name)
        ? window.Katzalog.shotName(file.type, ++shots) : file.name;
      busy++;
      view.dispatch({ effects: addUpload.of({ id, pos: Math.min(pos, view.state.doc.length) }) });
      queue = queue.then(() => upload(file, name, space, id));
    }
    say(busy > 1 ? busy + " Bilder werden hochgeladen …" : "Bild wird hochgeladen …");
  }

  async function upload(file, name, space, id) {
    let entry = null, state = null, trouble = "";
    try {
      // Der Server liest der Reihe nach: erst Token und Ziel, dann die Datei.
      const data = new FormData();
      data.append("csrf", csrf);
      data.append("target", "s:" + space);
      data.append("file", file, name);
      const res = await fetch("/ablage/hochladen", {
        method: "POST", body: data, redirect: "error", headers: { "X-KB-Upload": "1", "X-KB-Picture": "1" },
      });
      entry = res.ok ? res.headers.get("x-kb-entry") : null;
      state = res.headers.get("x-kb-picture");
      if (!entry) trouble = res.status === 401 ? "Du bist abgemeldet." : await res.text();
    } catch {
      trouble = "Der Server ist nicht erreichbar, oder du bist abgemeldet.";
    }
    const pos = placeOf(view.state, id);
    const picture = state !== "geht-nicht";
    if (!entry) notes.push(`„${name}“ wurde nicht eingefügt. ${trouble}`);
    else if (pos === null) notes.push(`Die Stelle für „${name}“ gibt es nicht mehr. Das Bild liegt in der Ablage.`);
    else if (!insert(pos, name, entry, picture)) notes.push(`Die Notiz ist voll. „${name}“ liegt in der Ablage.`);
    else {
      sent++;
      used = space;
      if (!picture) notes.push(`„${name}“ lässt sich nicht als Bild zeigen. In der Notiz steht ein Link.`);
      if (state === "dauert") {
        unfinished.add(entry);
        notes.push(`„${name}“ erscheint, sobald die Vorschau fertig ist.`);
      }
    }
    view.dispatch({ effects: dropUpload.of(id) });
    if (--busy) return;
    // Erst am Ende melden, sonst überschreibt das nächste Bild den Fehler davor.
    const done = sent === 1 ? "Bild eingefügt, es liegt auch in der Ablage."
      : sent ? sent + " Bilder eingefügt, sie liegen auch in der Ablage." : "";
    say([...notes, notes.length && sent === 1 ? "" : done].filter(Boolean).join(" "), notes.length > 0);
    sent = 0;
    notes = [];
  }

  /** Setzt den Verweis in den Text; `false`, wenn er nicht mehr hineinpasst. */
  function insert(pos, name, entry, picture) {
    // Jedes Bild bekommt seine Zeile, solange danach nichts steht.
    const rest = view.state.doc.lineAt(pos).to === pos ? "\n" : "";
    const text = `${picture ? "!" : ""}[${altText(name)}](/eintrag/${entry})${rest}`;
    const { main } = view.state.selection;
    const changes = view.state.changes({ from: pos, insert: text });
    if (changes.newLength > max) return false;
    view.dispatch({
      changes,
      selection: main.empty && main.head === pos ? { anchor: pos + text.length } : undefined,
      userEvent: "input.paste",
    });
    return true;
  }

  function paste(e) {
    const data = e.clipboardData;
    if (!data) return false;
    const files = [...data.files];
    const text = data.getData("text/plain");
    // Word und Excel legen neben den Text ein Bild davon: Dann zählt der Text.
    if (files.length && !text) {
      add(files, view.state.selection.main.to, true);
      return true;
    }
    // Eine Adresse auf markiertem Text macht daraus einen Link.
    const { main } = view.state.selection;
    const picked = view.state.sliceDoc(main.from, main.to);
    // Die Adresse einer Notiz wird auch ohne Markierung einer, außer als Ziel in `[Text](…)`.
    const note = noteAddress(text.trim());
    if (note && !/[\n[\]]/.test(picked) && !inCode(view.state, main.from) &&
      !/[(<]/.test(view.state.sliceDoc(Math.max(0, main.from - 1), main.from))) {
      const { from, to, text: label } = trimmed(view.state, main);
      linkNote(note, WEB.test(label) ? "" : label, from, to, "input.paste");
      return true;
    }
    if (WEB.test(text.trim()) && picked.trim() && !/[\n[\]]/.test(picked) && !WEB.test(picked)) {
      view.dispatch(view.state.replaceSelection(`[${picked}](${text.trim()})`), { userEvent: "input.paste" });
      return true;
    }
    return false;
  }

  function hasFiles(e) {
    return !!e.dataTransfer && [...e.dataTransfer.types].includes("Files");
  }

  function dragover(e) {
    if (!hasFiles(e)) return false;
    e.preventDefault();
    e.dataTransfer.dropEffect = "copy";
    return true;
  }

  function drop(e) {
    if (!hasFiles(e)) return false;
    e.preventDefault();
    const pos = view.posAtCoords({ x: e.clientX, y: e.clientY }) ?? view.state.selection.main.to;
    add([...e.dataTransfer.files], pos, false);
    return true;
  }

  // Knapp daneben fallen gelassen, würde der Browser die Datei öffnen und die Seite verlassen.
  for (const type of ["dragover", "drop"]) {
    window.addEventListener(type, (e) => { if (hasFiles(e)) e.preventDefault(); });
  }

  picker.addEventListener("change", () => {
    add([...picker.files], view.state.selection.main.to, false);
    picker.value = "";
    view.focus();
  });

  if (spaces) spaces.addEventListener("change", () => {
    if (used === null && !busy) return;
    say("Schon eingefügte Bilder bleiben im bisherigen Bereich. Wer ihn nicht lesen darf, sieht sie in der Notiz nicht.", true);
  });

  // ---- Werkzeugleiste
  const tool = (label, title, command, extra) => bar.append(
    button(label, title, () => { command(view); view.focus(); }, extra));
  tool("Fett", "Fett (Strg+B)", wrap("**"), "is-bold");
  tool("Kursiv", "Kursiv (Strg+I)", wrap("*"), "is-italic");
  tool("Überschrift", "Überschrift; noch einmal: kleiner, dann keine", heading);
  tool("Liste", "Aufzählung", list("list"));
  tool("1. 2. 3.", "Nummerierte Liste", list("numbers"));
  tool("☐ Aufgabe", "Liste zum Abhaken", list("tasks"));
  tool("Link", "Link (Strg+K); eine Adresse auf markierten Text einfügen geht auch", link);
  tool("Notiz", "Andere Notiz verlinken; [[ tippen geht auch", noteLink);
  tool("Bild", "Bilder auswählen; Strg+V und Hineinziehen gehen auch", () => picker.click());
  tool("Tabelle", "Tabelle", table);
  tool("Zitat", "Zitat", quote);
  tool("Code", "Code", code);
  tool("↶", "Rückgängig (Strg+Z)", undo);
  tool("↷", "Wiederholen (Strg+Umschalt+Z)", redo);
  bar.lastChild.setAttribute("aria-label", "Wiederholen");
  bar.lastChild.previousSibling.setAttribute("aria-label", "Rückgängig");
  bar.append(toggle);

  // ---- Formular
  let leaving = false;
  form.addEventListener("submit", (e) => {
    if (busy) {
      e.preventDefault();
      say("Ein Bild wird noch hochgeladen. Bitte gleich noch einmal speichern.", true);
      return;
    }
    leaving = true;
  });
  // Zurück aus dem Verlauf: Die Seite lebt weiter und warnt wieder.
  window.addEventListener("pageshow", () => { leaving = false; });
  window.addEventListener("beforeunload", (e) => {
    const title = form.querySelector("input[name=title]");
    const changed = busy || "unsaved" in form.dataset ||
      field.value !== field.defaultValue || title.value !== title.defaultValue;
    if (changed && !leaving) e.preventDefault();
  });

  // Erst jetzt tauschen: Schlägt vorher etwas fehl, bleibt das Textfeld.
  const label = field.closest("label");
  label.before(root);
  label.hidden = true;
  form.querySelector("button[value=vorschau]").hidden = true;
  form.querySelector("[data-markdown-hint]").hidden = true;
  say("");
  askTitles();
  let wish = null;
  try { wish = window.localStorage.getItem(PREVIEW_KEY); } catch { /* privat-Modus */ }
  preview(wish ? wish === "an" : wide.matches);
}

const form = document.querySelector("form[data-note-editor]");
if (form && "adoptedStyleSheets" in document) setUp(form);
