// Interface of Systems. It runs inside tuxhub and in the tool's own window;
// both provide window.tuxhub. All state lives in the background service,
// which notifies every open interface about changes.

"use strict";

const STRINGS = {
  en: {
    "nav.label": "Areas",
    "nav.overview": "Overview",
    "nav.programs": "Programs",
    "nav.hardware": "Hardware",
    "nav.automations": "Automations",
    "nav.settings": "Settings",
    "search.label": "Search",
    "search.placeholder": "Search …",
    "search.title": "Search",
    "search.none": "Nothing found for “{q}”.",
    offline: "Connecting to the Systems service …",
    soon: "Available in a later step of Systems 0.1.0.",
    "overview.empty.title": "Your PC at a glance",
    "overview.empty.text":
      "Systems watches your programs and hardware and runs your automations, also when this window is closed. Live values, drives and warnings appear here.",
    "overview.empty.add": "Add a program",
    "overview.empty.hardware": "Show hardware",
    "programs.empty.title": "No programs yet",
    "programs.empty.text":
      "Apps from the tuxhub sidebar appear here by themselves. You can add any installed app, process or service, or drop a launcher or program file here.",
    "programs.add": "Add program",
    "hardware.empty.title": "PC summary",
    "hardware.empty.text":
      "Mainboard, processor, graphics cards, memory, drives with free space and network adapters, with live graphs.",
    "automations.empty.title": "No automations yet",
    "automations.empty.text":
      "Automations act when something happens, or keep a state while a condition holds. Properties of programs and hardware appear here as ready-made automations.",
    "settings.interval": "Sample interval",
    "settings.interval.help": "How often programs and hardware are measured.",
    "settings.history": "Keep history",
    "settings.history.help": "Older values and events are removed.",
    "settings.days": "days",
    "settings.login": "Start at login",
    "settings.login.help": "Automations and history need the service in the background.",
    "settings.saved": "Saved",
    footer: "Systems {version}",
  },
  de: {
    "nav.label": "Bereiche",
    "nav.overview": "Übersicht",
    "nav.programs": "Programme",
    "nav.hardware": "Hardware",
    "nav.automations": "Automationen",
    "nav.settings": "Einstellungen",
    "search.label": "Suche",
    "search.placeholder": "Suchen …",
    "search.title": "Suche",
    "search.none": "Nichts gefunden für „{q}“.",
    offline: "Verbindung zum Systems-Dienst wird hergestellt …",
    soon: "Kommt in einem späteren Schritt von Systems 0.1.0.",
    "overview.empty.title": "Dein PC auf einen Blick",
    "overview.empty.text":
      "Systems überwacht deine Programme und Hardware und führt deine Automationen aus, auch wenn dieses Fenster zu ist. Live-Werte, Laufwerke und Warnungen erscheinen hier.",
    "overview.empty.add": "Programm hinzufügen",
    "overview.empty.hardware": "Hardware anzeigen",
    "programs.empty.title": "Noch keine Programme",
    "programs.empty.text":
      "Apps aus der tuxhub-Seitenleiste erscheinen hier von selbst. Du kannst jede installierte App, jeden Prozess und jeden Dienst hinzufügen oder einen Starter oder eine Programmdatei hierher ziehen.",
    "programs.add": "Programm hinzufügen",
    "hardware.empty.title": "PC-Übersicht",
    "hardware.empty.text":
      "Mainboard, Prozessor, Grafikkarten, Arbeitsspeicher, Laufwerke mit freiem Platz und Netzwerkadapter, mit Live-Graphen.",
    "automations.empty.title": "Noch keine Automationen",
    "automations.empty.text":
      "Automationen handeln, wenn etwas passiert, oder halten einen Zustand, solange eine Bedingung gilt. Eigenschaften von Programmen und Hardware erscheinen hier als fertige Automationen.",
    "settings.interval": "Messintervall",
    "settings.interval.help": "Wie oft Programme und Hardware gemessen werden.",
    "settings.history": "Verlauf aufbewahren",
    "settings.history.help": "Ältere Werte und Ereignisse werden entfernt.",
    "settings.days": "Tage",
    "settings.login": "Bei der Anmeldung starten",
    "settings.login.help": "Automationen und Verlauf brauchen den Dienst im Hintergrund.",
    "settings.saved": "Gespeichert",
    footer: "Systems {version}",
  },
};

const PAGES = ["overview", "programs", "hardware", "automations", "settings"];
const SETTINGS = ["sample_interval_ms", "history_days", "start_at_login"];

let locale = navigator.language?.toLowerCase().startsWith("de") ? "de" : "en";
let status = { state: "offline" };
let settings = null;

const $ = (id) => document.getElementById(id);

function t(key, vars = {}) {
  let s = STRINGS[locale][key] ?? STRINGS.en[key] ?? key;
  for (const [k, v] of Object.entries(vars)) s = s.replaceAll(`{${k}}`, String(v));
  return s;
}

function el(tag, props = {}, ...children) {
  const node = document.createElement(tag);
  Object.assign(node, props);
  node.append(...children);
  return node;
}

function translate() {
  document.documentElement.lang = locale;
  for (const n of document.querySelectorAll("[data-i18n]")) n.textContent = t(n.dataset.i18n);
  for (const n of document.querySelectorAll("[data-i18n-placeholder]")) n.placeholder = t(n.dataset.i18nPlaceholder);
  for (const n of document.querySelectorAll("[data-i18n-aria-label]"))
    n.setAttribute("aria-label", t(n.dataset.i18nAriaLabel));
  // Tooltips for the sidebar, where narrow windows show only icons.
  for (const a of document.querySelectorAll(".sidebar a")) a.title = t(`nav.${a.dataset.page}`);
}

// ---------------------------------------------------------------- Routing

function currentPage() {
  const page = location.hash.slice(1);
  return PAGES.includes(page) ? page : "overview";
}

function showPage() {
  const query = $("search").value?.trim() ?? "";
  const page = query ? "results" : currentPage();
  for (const s of document.querySelectorAll("main > section")) s.hidden = s.dataset.section !== page;
  for (const a of document.querySelectorAll(".sidebar a")) {
    if (a.dataset.page === currentPage() && !query) a.setAttribute("aria-current", "page");
    else a.removeAttribute("aria-current");
  }
  if (query) renderResults(query);
}

window.addEventListener("hashchange", () => {
  $("search").value = "";
  showPage();
});

// ----------------------------------------------------------------- Search

// Everything the search finds: the areas and the settings.
function searchIndex() {
  const areas = PAGES.map((p) => ({ title: t(`nav.${p}`), detail: "", page: p }));
  const fields = [
    ["settings.interval", "settings.interval.help"],
    ["settings.history", "settings.history.help"],
    ["settings.login", "settings.login.help"],
  ].map(([title, help]) => ({ title: t(title), detail: t(help), page: "settings" }));
  return [...areas, ...fields];
}

function renderResults(query) {
  const q = query.toLowerCase();
  const hits = searchIndex().filter((e) => `${e.title} ${e.detail}`.toLowerCase().includes(q));
  $("results").replaceChildren(
    ...hits.map((h) =>
      el(
        "a",
        { href: `#${h.page}` },
        el("strong", { textContent: h.title }),
        el("span", { className: "muted small", textContent: h.detail || t(`nav.${h.page}`) }),
      ),
    ),
  );
  $("results-empty").textContent = hits.length ? "" : t("search.none", { q: query });
}

$("search").addEventListener("input", showPage);

// --------------------------------------------------------------- Settings

function renderSettings() {
  if (!settings) return;
  for (const key of SETTINGS) {
    const field = $(key);
    if (key === "start_at_login") field.checked = settings[key];
    // Never overwrite a field while it is being edited.
    else if (document.activeElement !== field) field.value = String(settings[key]);
  }
}

async function saveSetting(key, value) {
  const field = $(key);
  try {
    settings = await tuxhub.call("config.set", { [key]: value });
    field.removeAttribute("data-user-invalid");
    field.setCustomValidity?.("");
    showError(null);
  } catch (e) {
    showError(e);
  }
  renderSettings();
}

for (const key of ["sample_interval_ms", "history_days"]) {
  // Checked when the field is left, not on every key press.
  $(key).addEventListener("change", (e) => {
    const value = Number(e.target.value);
    if (Number.isInteger(value)) saveSetting(key, value);
    else renderSettings();
  });
}
$("start_at_login").addEventListener("change", (e) => saveSetting("start_at_login", e.target.checked));

// ----------------------------------------------------------------- Status

function showError(e) {
  $("error").textContent = e ? String(e.message ?? e) : "";
}

function render() {
  translate();
  $("offline").classList.toggle("hidden", status.state !== "offline");
  $("footer").textContent = status.version ? t("footer", { version: status.version }) : "";
  renderSettings();
  showPage();
}

tuxhub.on("status", (s) => {
  if (s) status = s;
  render();
});
tuxhub.on("config", (c) => {
  settings = c;
  renderSettings();
});
tuxhub.on("changed", () => load());

function applyTheme(dark) {
  document.documentElement.classList.toggle("wa-dark", dark);
  document.documentElement.classList.toggle("wa-light", !dark);
}

// The live connection of tuxhub ended (service quit or restarted after an
// update): show the state and connect again, which starts the service.
tuxhub.on("closed", () => {
  status = { state: "offline" };
  render();
  setTimeout(load, 1000);
});
tuxhub.on("theme", ({ dark }) => applyTheme(dark));
tuxhub.on("locale", ({ locale: l }) => {
  locale = l === "de" ? "de" : "en";
  render();
});

async function load() {
  try {
    const [c, s] = await Promise.all([tuxhub.call("config.get"), tuxhub.call("status")]);
    settings = c;
    status = s;
    showError(null);
  } catch (e) {
    showError(e);
  }
  render();
}

if (tuxhub.standalone) document.documentElement.dataset.standalone = "";
applyTheme(matchMedia("(prefers-color-scheme: dark)").matches);
render();
load();
