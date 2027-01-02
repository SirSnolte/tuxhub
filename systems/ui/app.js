// Interface of Systems. It runs inside tuxhub, which provides window.tuxhub:
// on the System page, and with `?part=settings` in the settings of tuxhub. All state lives in the background service,
// which notifies every open interface about changes. Texts are in
// strings.js, shared helpers in core.js, the pages in hardware.js,
// cleanup.js, programs.js, fans.js and automations.js; this file routes
// and starts.

"use strict";

const PART = SystemsPart.partOf(location.search);
const PAGES = SystemsPart.pagesOf(PART);
const SETTINGS = ["sample_interval_ms", "history_days", "start_at_login"];

function translate() {
  document.documentElement.lang = locale;
  for (const n of document.querySelectorAll("[data-i18n]")) n.textContent = t(n.dataset.i18n);
  for (const n of document.querySelectorAll("[data-i18n-placeholder]")) n.placeholder = t(n.dataset.i18nPlaceholder);
  for (const n of document.querySelectorAll("[data-i18n-label]")) n.label = t(n.dataset.i18nLabel);
  for (const n of document.querySelectorAll("[data-i18n-aria-label]"))
    n.setAttribute("aria-label", t(n.dataset.i18nAriaLabel));
}

// ---------------------------------------------------------------- Routing

// The page and the part after it: `#hardware/cpu` is ["hardware", "cpu"].
function route() {
  return SystemsPart.routeOf(location.hash, PART);
}

function currentPage() {
  return route()[0];
}

let shownPage = null;

// tuxhub shows the list of programs itself, below this frame: every installed
// program with its actions. Here only the tabs and messages are left, and
// tuxhub is told how much room they need.
let hosted = false;

function tellPage() {
  const end = document.querySelector(".content > main").getBoundingClientRect().bottom;
  tuxhub.page(hosted ? { page: "programs", height: Math.ceil(end), sort: prog.sort } : { page: shownPage.split("/")[0] });
  prog.sort = null;
}
const heights = new ResizeObserver(() => hosted && tellPage());
for (const n of document.querySelectorAll(".topbar, .content > main")) heights.observe(n);

tuxhub.on("open-page", ({ hash }) => (location.hash = `#${hash}`));

// The logs belong to "Optimize", which has no tab of its own for them.
function shownTab() {
  const page = currentPage();
  return page === "logs" ? "cleanup" : page;
}

function showPage() {
  const query = $("search").value?.trim() ?? "";
  const [page, sub] = route();
  const visible = query ? "results" : page;
  for (const s of document.querySelectorAll("main > section")) s.hidden = s.dataset.section !== visible;
  $("hw-list").hidden = page === "hardware" && Boolean(sub);
  $("hw-detail").hidden = !(page === "hardware" && sub);
  $("log-list").hidden = page === "logs" && Boolean(sub);
  $("log-detail").hidden = !(page === "logs" && sub);
  $("program-detail").hidden = !(page === "programs" && sub);
  $("automations-page").hidden = page === "automations" && Boolean(sub);
  $("automation-detail").hidden = !(page === "automations" && sub);
  $("tabs").active = shownTab();
  // A new page fades in; drawing the same one again does not.
  const shown = `${visible}/${query ? "" : sub ?? ""}`;
  if (shownPage !== shown && shownPage !== null) fadeIn(document.querySelector(`main > [data-section="${visible}"]`));
  shownPage = shown;
  hosted = visible === "programs" && !sub;
  document.documentElement.toggleAttribute("data-hosted", hosted);
  tellPage();
  if (query) renderResults(query);
  renderPrompt();
}

// Loads what the visible page shows and asks for its live values.
async function loadPage() {
  const [page, sub] = route();
  try {
    if (!auto.list) await loadAutomationList();
    if (page === "overview") await loadOverview();
    if (page === "hardware") await loadHardware(sub);
    if (page === "programs") await loadPrograms(sub);
    if (page === "cleanup") await loadCleanup(sub);
    if (page === "fans") await loadFans(sub);
    else stopFans();
    if (page === "automations") await loadAutomations(sub);
    if (page === "settings") await renderHelper();
    if (page === "logs") await (sub ? loadLog(decodeURIComponent(sub)) : loadLogs());
    if (page !== "hardware" && page !== "programs") closeGraph();
    // An open editor is not saved yet. The window of Systems has no `hold`.
    if (page === "automations" && sub) tuxhub.hold?.(true);
    await subscribeFor(page, sub);
  } catch (e) {
    showError(e);
  }
}

function openSearch(open) {
  reveal($("search"), open);
  $("search-open").setAttribute("aria-expanded", String(open));
  if (open) $("search").updateComplete.then(() => $("search").focus());
}

$("search-open").addEventListener("click", () => {
  const open = $("search-open").getAttribute("aria-expanded") !== "true";
  openSearch(open);
  if (open || !$("search").value) return;
  $("search").value = "";
  showPage();
});
window.addEventListener("keydown", (e) => {
  if (e.key === "f" && (e.ctrlKey || e.metaKey)) {
    e.preventDefault();
    openSearch(true);
  } else if (e.key === "Escape" && e.target === $("search")) {
    $("search-open").click();
    $("search-open").focus();
  }
});

// Also leads from a detail page back to the start of its area.
function openTab(e) {
  const tab = e.target.closest("wa-tab");
  if (tab) location.hash = `#${tab.panel}`;
}
$("tabs").addEventListener("click", openTab);
$("tabs").addEventListener("keydown", (e) => ["Enter", " "].includes(e.key) && openTab(e));
// While loading, the tabs still report the first one after the page changed:
// they follow the page, never the other way round.
$("tabs").addEventListener("wa-tab-show", (e) => {
  if (e.detail.name !== shownTab()) $("tabs").active = shownTab();
});

window.addEventListener("hashchange", () => {
  $("search").value = "";
  openSearch(false);
  showPage();
  document.querySelector(".content").scrollTop = 0;
  loadPage();
});

// ----------------------------------------------------------------- Search

// Everything the search finds: the areas, the hardware and the settings.
function searchIndex() {
  const areas = PAGES.map((p) => ({ title: t(`nav.${p}`), detail: "", href: `#${p}` }));
  const programs = allPrograms().map((p) => ({ title: p.name, detail: t("nav.programs"), href: `#programs/${p.id}` }));
  const hardware = (hw.overview?.items ?? []).map((i) => ({
    title: itemName(i),
    detail: t(`kind.${i.kind}`),
    href: `#hardware/${i.id}`,
  }));
  const fields = [
    ["settings.interval", "settings.interval.help"],
    ["settings.history", "settings.history.help"],
    ["settings.login", "settings.login.help"],
  ].map(([title, help]) => ({ title: t(title), detail: t(help), href: "#settings" }));
  const automations = (auto.list ?? []).map((a) => ({ title: a.name ?? a.id, detail: t("nav.automations"), href: `#automations/${a.id}` }));
  return [...areas, ...automations, ...programs, ...hardware, ...fields];
}

function renderResults(query) {
  const q = query.toLowerCase();
  const hits = SystemsPart.searchable(searchIndex(), PART).filter((e) => `${e.title} ${e.detail}`.toLowerCase().includes(q));
  $("results").replaceChildren(
    ...hits.map((h) =>
      el(
        "a",
        { href: h.href },
        el("strong", { textContent: h.title }),
        el("span", { className: "muted small", textContent: h.detail || h.title }),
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
  try {
    settings = await tuxhub.call("config.set", { [key]: value });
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
$("copy-summary").addEventListener("click", copySummary);

// ----------------------------------------------------------------- Status

function showError(e) {
  $("error").textContent = e ? String(e.message ?? e) : "";
}

// ------------------------------------------------------------ Passwords

// The pages where a password dialog belongs to a task on the page; on any
// other page the note stands on top.
const PROMPT_PAGES = { setup: ["fans", "settings"], remove: ["fans", "settings"], mok: ["fans"], overdrive: ["fans"], cleanup: ["cleanup"], optimize: ["cleanup"] };

function renderPrompt() {
  const page = currentPage();
  const home = asking ? (PROMPT_PAGES[asking.for] ?? []) : [];
  const note = (show) => (show ? promptCallout(asking) : "");
  $("prompt").replaceChildren(note(asking && !home.includes(page)));
  $("fans-prompt").replaceChildren(note(home.includes("fans") && page === "fans"));
  $("helper-prompt").replaceChildren(note(home.includes("settings") && page === "settings"));
}

tuxhub.on("password-prompt", (p) => {
  asking = p?.for ? p : null;
  renderPrompt();
  // Cleaning up and Optimize show it as the current line of their progress.
  if (currentPage() === "cleanup" && cl.result) renderCleanup();
});

function render() {
  translate();
  $("offline").classList.toggle("hidden", status.state !== "offline");
  $("footer").textContent = status.version ? t("footer", { version: status.version }) : "";
  renderSettings();
  renderOverview();
  renderHardwareList();
  renderLogs();
  if (logs.id && route()[0] === "logs" && route()[1]) renderLog();
  if (hw.detail) renderDetail();
  if (cl.result && currentPage() === "cleanup") renderCleanup();
  renderAutomationList();
  if (auto.edit && currentPage() === "automations") renderEditor();
  if (prog.detail && currentPage() === "programs") renderProgram();
  if (currentPage() === "fans") renderFans(true);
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
tuxhub.on("samples", onSamples);
tuxhub.on("event", () => {
  if (currentPage() === "overview") loadOverview().catch(showError);
});
tuxhub.on("hardware-changed", () => loadPage());

function applyTheme(dark) {
  document.documentElement.classList.toggle("wa-dark", dark);
  document.documentElement.classList.toggle("wa-light", !dark);
  // Charts take their colors from the theme.
  if (activeGraph?.chart) loadGraph(activeGraph);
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
    const [c, s, p] = await Promise.all([tuxhub.call("config.get"), tuxhub.call("status"), tuxhub.call("systems.prompt")]);
    settings = c;
    status = s;
    asking = p?.for ? p : null;
    showError(null);
  } catch (e) {
    showError(e);
  }
  render();
  await loadPage();
  // The search also finds hardware and programs.
  if (PART === "settings") return;
  if (!hw.overview) loadOverview().catch(() => {});
  if (!prog.list) loadPrograms(null).catch(() => {});
}

// The settings part has neither tabs nor search; the main part has no
// settings tab, tuxhub shows them in its own settings.
document.documentElement.dataset.part = PART;
if (PART === "settings") {
  for (const id of ["tabs", "search-open"]) $(id).hidden = true;
} else {
  document.querySelector('wa-tab[panel="settings"]').remove();
}
applyTheme(matchMedia("(prefers-color-scheme: dark)").matches);
render();
load();
