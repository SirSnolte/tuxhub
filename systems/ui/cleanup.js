// Cleaning up a drive: what uses the space, suggestions, and lists to choose
// from. The analysis only reads; deleting always asks first.

"use strict";

// Parts of the bar, in order, with their color in style.css.
const SPACE_PARTS = ["vms", "games", "apps", "containers", "developer", "documents", "media", "caches", "system"];
const PART_ICONS = { vms: "monitor", games: "gamepad-2", apps: "layout-grid", containers: "boxes", developer: "hammer", documents: "files", media: "image", caches: "sparkles", system: "lock" };
const GROUP_ICONS = {
  builds: "hammer",
  containers: "boxes",
  caches: "app-window",
  shaders: "shapes",
  trash: "trash-2",
  runtimes: "package",
  system: "settings",
  apps: "gamepad-2",
  files: "files",
  duplicates: "copy-check",
};
const PERSONAL = ["apps", "files", "duplicates"];
const BROWSE = ["files", "duplicates"];

// The category of a page such as `#cleanup/sda1/cat-games`.
const pageCategory = () => (SPACE_PARTS.includes(cl.group?.slice(4)) && cl.group.startsWith("cat-") ? cl.group.slice(4) : null);

// Categories of an analysis by size; the system comes last.
function categoryOrder(a) {
  return SPACE_PARTS.filter((p) => a.categories[p] > 0).sort((x, y) => (x === "system") - (y === "system") || a.categories[y] - a.categories[x]);
}

const cl = {
  // Partition, as in "nvme0n1p3", and the open list.
  drive: null,
  group: null,
  result: null,
  items: [],
  total: 0,
  sort: "size",
  chosen: new Map(),
  // Drives that were analyzed without being asked to, once per visit.
  started: new Set(),
  // What the open dialog deletes.
  pending: null,
};

function cleanupPart(id = cl.drive) {
  for (const d of hw.overview?.items ?? []) {
    const p = (d.partitions ?? []).find((x) => x.subject === `part:${id}`);
    if (p) return p;
  }
  return null;
}

const cleanupMounted = () => Boolean(specValue(cleanupPart() ?? {}, "mount"));

function cleanupCall(method, params = {}) {
  return tuxhub.call(`systems.cleanup.${method}`, params);
}

const clIcon = (name) => el("wa-icon", { src: `icons/${name}.svg`, ariaHidden: "true" });
const clCard = (...children) => el("wa-card", {}, el("div", { className: "wa-stack" }, ...children));
const clBack = (href) => el("a", { href, className: "back" }, clIcon("arrow-left"), el("span", { textContent: t("back") }));

function clButton(text, onClick, props = {}) {
  const b = el("wa-button", { textContent: text, ...props });
  b.addEventListener("click", () => Promise.resolve(onClick()).catch(showError));
  return b;
}

const totalSize = (items) => items.reduce((n, i) => n + (i.size ?? 0), 0);

// "Systems" texts for entries with a fixed name, the own name otherwise.
function clName(item) {
  const key = `cleanup.name.${item.name}`;
  return STRINGS.en[key] ? t(key) : item.name;
}

function clBlocked(by) {
  return by === "system-update" ? t("cleanup.blocked.update") : t("cleanup.blocked", { name: by });
}

// ------------------------------------------------------------------ Loading

async function loadCleanup(sub) {
  const [drive, group] = (sub ?? "").split("/");
  if (!hw.overview) await loadOverview();
  if (drive !== cl.drive || group !== cl.group) {
    cl.chosen.clear();
    cl.items = [];
    cl.total = 0;
    cl.sort = "size";
  }
  if (drive !== cl.drive) cl.result = null;
  cl.drive = drive || null;
  cl.group = group || null;
  if (cl.drive) await refreshCleanup();
  else {
    renderCleanup();
    await loadOptimize();
  }
}

async function refreshCleanup() {
  const drive = cl.drive;
  const result = await cleanupCall("result", { drive });
  if (drive !== cl.drive) return;
  // A selection belongs to the analysis it was made in.
  if (result.analysis?.id !== cl.result?.analysis?.id) {
    cl.chosen.clear();
    cl.items = [];
    resetExplore();
    $("cleanup-dialog").open = false;
    $("uninstall-dialog").open = false;
  }
  cl.result = result;
  const stale = !result.analysis || result.analysis.expired;
  if (stale && !result.job && !result.error && !cl.started.has(drive) && cleanupMounted()) {
    cl.started.add(drive);
    await startScan();
    return;
  }
  if (cl.group && result.analysis && !result.job && !result.analysis.expired) await loadItems(0);
  renderCleanup();
}

async function startScan() {
  await cleanupCall("scan", { drive: cl.drive });
  cl.result = { ...cl.result, job: "scan", job_drive: cl.drive, progress: 0, error: null };
  renderCleanup();
}

async function loadItems(offset) {
  const [drive, group] = [cl.drive, cl.group];
  const r = await cleanupCall("items", { scan_id: cl.result.analysis.id, group, cat: pageCategory(), sort: cl.sort, offset });
  if (drive !== cl.drive || group !== cl.group) return;
  cl.items = offset ? [...cl.items, ...r.items] : r.items;
  cl.total = r.total;
  // Only what is still there can stay chosen.
  if (!offset) for (const id of [...cl.chosen.keys()]) if (!r.items.some((i) => i.id === id && !i.blocked)) cl.chosen.delete(id);
}

tuxhub.on("cleanup-changed", (c) => {
  if (currentPage() !== "cleanup" || !cl.drive) return;
  const bar = document.querySelector("#cleanup-progress");
  // Only the bar moves while a job runs.
  if (c.job && cl.result?.job === c.job && bar) {
    cl.result.progress = c.progress;
    bar.value = Math.round(c.progress * 100);
    return;
  }
  refreshCleanup().catch(showError);
});

// ----------------------------------------------------------------- Deleting

// Shows what goes and what that means. `items` all come from the analysis.
function askDelete(items, personal, text = t(personal ? "cleanup.ask.personal" : "cleanup.ask.safe")) {
  cl.pending = { scan_id: cl.result.analysis.id, ids: items.map((i) => i.id) };
  const size = fmtBytes(totalSize(items));
  const dialog = $("cleanup-dialog");
  const shown = items.slice(0, personal ? 5 : 12);
  const title = items.every((i) => i.group === "trash") ? "trash" : !personal ? (totalSize(items) ? "free" : "unknown") : items.length > 1 ? "delete" : items[0].dir ? "folder" : "one";
  dialog.label = t(`cleanup.ask.${title}`, { size, n: items.length });
  $("cleanup-ask-text").textContent = text;
  $("cleanup-ask-text").className = personal ? "error" : "muted";
  $("cleanup-ask-list").replaceChildren(
    ...shown.map((i) => el("li", {}, el("span", { textContent: i.group === "picked" ? i.path : clName(i), title: i.path ?? "" }), el("span", { className: "muted", textContent: fmtBytes(i.size) }))),
    items.length > shown.length ? el("li", { className: "muted", textContent: t("cleanup.ask.more", { n: items.length - shown.length }) }) : "",
  );
  const ok = $("cleanup-confirm");
  ok.variant = personal ? "danger" : "brand";
  ok.textContent = personal ? t("cleanup.delete") : totalSize(items) ? t("cleanup.free", { size }) : t("cleanup.freeup");
  dialog.open = true;
}

$("cleanup-confirm").addEventListener("click", async () => {
  $("cleanup-dialog").open = false;
  try {
    await cleanupCall("delete", cl.pending);
    cl.chosen.clear();
    await refreshCleanup();
  } catch (e) {
    showError(e);
  }
});

async function askSafe() {
  const r = await cleanupCall("items", { scan_id: cl.result.analysis.id, group: "safe" });
  const items = r.items.filter((i) => !i.blocked);
  if (items.length) askDelete(items, false);
}

async function uninstall(item) {
  const r = await cleanupCall("uninstall", { scan_id: cl.result.analysis.id, id: item.id });
  if (!r.opened) await refreshCleanup();
}

let uninstallItem = null;
$("uninstall-confirm").addEventListener("click", () => {
  $("uninstall-dialog").open = false;
  uninstall(uninstallItem).catch(showError);
});

// ---------------------------------------------------------------- Rendering

function renderCleanup() {
  const box = $("cleanup");
  if (!cl.drive) {
    const parts = (hw.overview?.items ?? []).filter((i) => i.kind === "drive" && i.connected).flatMap((d) => d.partitions);
    const bars = parts.filter(canCleanUp).map((p) => partitionRow(p, true));
    morph(box, () => box.replaceChildren(...optimizePage(bars)));
    return;
  }
  const part = cleanupPart();
  if (!part) {
    box.replaceChildren(clBack("#cleanup"), el("p", { className: "muted", textContent: t("hardware.unknown") }));
    return;
  }
  // Keeps the place in a long list.
  const scroll = document.querySelector(".content").scrollTop;
  morph(box, () => box.replaceChildren(...(pageCategory() ? categoryPage(pageCategory()) : cl.group ? groupPage() : drivePage(part)).filter(Boolean)));
  document.querySelector(".content").scrollTop = scroll;
}

// Progress of the running job, or an error with a way on.
function jobCard() {
  const r = cl.result;
  if (r?.job) {
    const cancel = ["scan", "duplicates", "delete"].includes(r.job);
    return clCard(
      el(
        "div",
        { className: "wa-split" },
        // The password dialog of the system's data is the current step.
        asking?.for === "cleanup" && r.job === "delete"
          ? el("span", { className: "prompt-line", role: "status" }, el("wa-icon", { src: "icons/lock.svg", ariaHidden: "true" }), el("strong", { textContent: promptText(asking) }))
          : el("strong", { textContent: t(`cleanup.job.${r.job}`), role: "status" }),
        cancel ? clButton(t("program.cancel"), () => cleanupCall("cancel"), { appearance: "outlined", size: "s" }) : "",
      ),
      el("wa-progress-bar", {
        id: "cleanup-progress",
        value: Math.round((r.progress ?? 0) * 100),
        indeterminate: r.job === "uninstall",
        ariaLabel: t(`cleanup.job.${r.job}`),
      }),
    );
  }
  if (r?.error || !r?.analysis || r.analysis.expired) {
    return clCard(
      el(
        "div",
        { className: "wa-split" },
        el("span", { textContent: r?.error ? r.error : t(r?.analysis ? "cleanup.expired" : "cleanup.none") }),
        clButton(t("cleanup.scan"), startScan, { variant: "brand" }),
      ),
    );
  }
  return null;
}

// What the last deletion did.
function lastResult() {
  const last = cl.result?.last;
  if (!last || cl.result.job) return null;
  const reason = (s) => (s.reason.startsWith("running:") ? clBlocked(s.reason.slice(8)) : t(STRINGS.en[`cleanup.skip.${s.reason}`] ? `cleanup.skip.${s.reason}` : "cleanup.skip.failed"));
  const rows = last.skipped.slice(0, 10).map((s) => el("li", { textContent: `${clName(s)}: ${reason(s)}${s.count > 1 ? ` (${s.count})` : ""}` }));
  const less = last.deleted && last.freed < last.expected * 0.8;
  return el(
    "wa-callout",
    { variant: last.deleted || last.freed ? "success" : "warning", className: "cleanup-last", role: "status" },
    el("wa-icon", { slot: "icon", src: `icons/${last.deleted || last.freed ? "circle-check" : "triangle-alert"}.svg`, ariaHidden: "true" }),
    el("strong", { textContent: last.deleted || last.freed ? t("cleanup.freed", { size: fmtBytes(last.freed) }) : t("cleanup.nothing") }),
    less ? el("p", { className: "small", textContent: t("cleanup.less") }) : "",
    rows.length ? el("ul", { className: "small" }, ...rows) : "",
  );
}

function spaceCard(part) {
  const a = cl.result?.analysis;
  const total = a?.total ?? specValue(part, "size") ?? 0;
  const free = a?.free ?? latest(part.subject, "free") ?? specValue(part, "free") ?? 0;
  const used = a?.used ?? Math.max(0, total - free);
  const shown = a ? categoryOrder(a) : [];
  const bar = el("div", { className: "space-bar", ariaHidden: "true" });
  for (const p of shown) {
    const piece = el("span", { className: `space-${p}`, dataset: { key: `bar ${p}`, grow: "width" }, title: t(`cleanup.part.${p}`) });
    piece.style.width = `${(a.categories[p] / total) * 100}%`;
    bar.append(piece);
  }
  if (!a) {
    const piece = el("span", { className: "space-system" });
    piece.style.width = `${(used / (total || 1)) * 100}%`;
    bar.append(piece);
  }
  const legend = shown.map((p) =>
    el("li", {}, el("i", { className: `space-${p}`, ariaHidden: "true" }), el("span", { textContent: t(`cleanup.part.${p}`) }), el("span", { className: "muted", textContent: fmtBytes(a.categories[p]) })),
  );
  return clCard(
    el(
      "div",
      { className: "wa-split space-head" },
      el("div", {}, el("h1", { textContent: part.name }), el("p", { className: "muted", textContent: t("cleanup.used", { used: fmtBytes(used), total: fmtBytes(total) }) })),
      el("strong", { className: "space-free", dataset: { key: "free", count: "" }, textContent: t("cleanup.freeSpace", { size: fmtBytes(free) }) }),
    ),
    bar,
    legend.length ? el("ul", { className: "space-legend" }, ...legend) : "",
  );
}

function heroCard(a) {
  const safe = a.groups.find((g) => g.id === "safe");
  const blocked = safe?.blocked ? t("cleanup.close", { names: safe.blocked_by.join(", "), size: fmtBytes(safe.blocked) }) : "";
  const ready = safe?.size > 0;
  const size = fmtBytes(safe?.size ?? 0);
  return el(
    "wa-card",
    { className: "hero" },
    el(
      "div",
      { className: "hero-row" },
      el("span", { className: "hero-icon" }, clIcon(ready ? "sparkles" : "circle-check")),
      el(
        "div",
        { className: "row-text" },
        el("h2", { textContent: ready ? t("cleanup.hero", { size }) : t("cleanup.tidy") }),
        el("p", { className: "muted", textContent: ready ? t("cleanup.hero.text") : t("cleanup.tidy.text") }),
        blocked ? el("p", { className: "muted small", textContent: blocked }) : "",
      ),
      ready && !a.read_only ? clButton(t("cleanup.free", { size }), askSafe, { variant: "brand", size: "l" }) : "",
    ),
  );
}

function groupRow(g, id = g.id) {
  const size = g ? g.size + g.blocked : 0;
  return el(
    "a",
    { href: `#cleanup/${cl.drive}/${id}`, className: "row" },
    clIcon(GROUP_ICONS[id]),
    el("span", { className: "row-text" }, el("strong", { textContent: t(`cleanup.group.${id}`) }), el("span", { className: "muted small", textContent: t(`cleanup.about.${id}`) })),
    size ? el("strong", { className: "row-size", textContent: fmtBytes(size) }) : "",
    clIcon("chevron-right"),
  );
}

// A part of the used space with a page of its own. The system is only shown.
function categoryRow(a, cat) {
  return el(
    "a",
    { href: `#cleanup/${cl.drive}/cat-${cat}`, className: `row${cat === "system" ? " locked" : ""}` },
    el("i", { className: `dot space-${cat}`, ariaHidden: "true" }),
    clIcon(PART_ICONS[cat]),
    el("span", { className: "row-text" }, el("strong", { textContent: t(`cleanup.part.${cat}`) }), el("span", { className: "muted small", textContent: t(`cleanup.part.${cat}.about`) })),
    el("strong", { className: "row-size", dataset: { key: `size ${cat}`, count: "" }, textContent: fmtBytes(a.categories[cat]) }),
    clIcon("chevron-right"),
  );
}

// What can be cleaned up in a category, and all its folders.
function categoryPage(cat) {
  const a = cl.result?.analysis;
  const out = [
    clBack(`#cleanup/${cl.drive}`),
    el("div", { className: "detail-head" }, clIcon(PART_ICONS[cat]), el("h1", { textContent: t(`cleanup.part.${cat}`) }), el("strong", { className: "space-free head-actions", textContent: a ? fmtBytes(a.categories[cat] ?? 0) : "" })),
    el("p", { className: "muted", textContent: t(`cleanup.part.${cat}.about`) }),
    lastResult(),
    jobCard(),
  ];
  if (!a || cl.result.job || a.expired) return out;
  if (cl.items.length) out.push(el("h2", { textContent: t("cleanup.direct") }), el("div", { className: "list" }, ...cl.items.map(itemRow)));
  out.push(el("h2", { textContent: t("cleanup.folders") }), ...categoryTree(cat), chosenBar());
  queueMicrotask(updateChosen);
  return out;
}

function drivePage(part) {
  const a = cl.result?.analysis;
  const out = [clBack("#cleanup"), spaceCard(part), lastResult(), jobCard()];
  if (!a || cl.result.job || a.expired) return out;
  if (a.read_only) out.push(el("wa-callout", { variant: "warning", textContent: t("cleanup.readonly") }));
  out.push(explorer(), heroCard(a));
  const review = a.groups.filter((g) => g.tier === "review").sort((x, y) => y.size + y.blocked - x.size - x.blocked);
  if (review.length) out.push(el("h2", { textContent: t("cleanup.suggestions") }), el("div", { className: "list" }, ...review.map((g) => groupRow(g))));
  out.push(
    el("h2", { textContent: t("cleanup.everything", { size: fmtBytes(a.used) }) }),
    el("div", { className: "list" }, ...categoryOrder(a).map((c) => categoryRow(a, c))),
    el("h2", { textContent: t("cleanup.browse") }),
    el("div", { className: "list" }, ...BROWSE.map((id) => groupRow(a.groups.find((g) => g.id === id), id))),
    el("div", {}, clButton(t("cleanup.again"), startScan, { appearance: "plain", size: "s" })),
  );
  return out;
}

function itemDetail(i) {
  const parts = [];
  if (i.hint && STRINGS.en[`cleanup.hint.${i.hint}`]) parts.push(t(`cleanup.hint.${i.hint}`));
  if (PERSONAL.includes(i.group) && i.used) parts.push(t("cleanup.lastused", { date: new Intl.DateTimeFormat(locale, { dateStyle: "medium" }).format(new Date(i.used)) }));
  return parts.join(" · ");
}

function itemRow(i) {
  const text = el(
    "span",
    { className: "row-text" },
    el("strong", { textContent: clName(i) }),
    el("span", { className: "muted small", textContent: i.blocked ? clBlocked(i.blocked) : itemDetail(i) }),
    i.path ? el("span", { className: "muted small item-path", textContent: i.path, title: i.path }) : "",
  );
  const open = i.path ? folderButton(() => cleanupCall("open", { scan_id: cl.result.analysis.id, id: i.id })) : "";
  const size = el("strong", { className: "row-size", textContent: i.size == null ? "" : fmtBytes(i.size) });
  if (i.group === "apps") {
    const open = i.hint === "installed";
    const b = clButton(t(open ? "cleanup.open" : "cleanup.uninstall"), () => {
      // Steam and Windows ask on their own.
      if (i.hint !== "flatpak") return uninstall(i);
      uninstallItem = i;
      $("uninstall-name").textContent = i.name;
      $("uninstall-dialog").open = true;
    }, { appearance: "outlined", size: "s", disabled: Boolean(i.blocked) });
    return el("div", { className: "item", dataset: { key: `item ${i.id}` } }, text, size, b);
  }
  const box = el("wa-checkbox", { className: "item-check", checked: cl.chosen.has(i.id), disabled: Boolean(i.blocked) || cl.result.analysis.read_only }, text);
  box.dataset.id = i.id;
  box.addEventListener("change", () => {
    if (box.checked) cl.chosen.set(i.id, i);
    else cl.chosen.delete(i.id);
    updateChosen();
  });
  return el("div", { className: "item", dataset: { key: `item ${i.id}` } }, box, size, open);
}

function updateChosen() {
  const bar = $("cleanup-chosen");
  if (!bar) return;
  const items = [...cl.chosen.values()];
  bar.hidden = !items.length;
  bar.querySelector("strong").textContent = t("cleanup.chosen", { n: items.length, size: fmtBytes(totalSize(items)) });
}

function chosenBar() {
  // Emptying the trash is final as well.
  const personal = PERSONAL.includes(cl.group) || cl.group === "trash";
  const final = () => personal || [...cl.chosen.values()].some((i) => i.group === "trash");
  return el(
    "div",
    { className: "chosen", id: "cleanup-chosen", hidden: true },
    el("strong", { role: "status" }),
    clButton(t(personal ? "cleanup.delete" : "cleanup.freeup"), () => askDelete([...cl.chosen.values()], final()), { variant: personal ? "danger" : "brand" }),
  );
}

// Duplicates in their sets; every set keeps one copy.
function duplicateSets() {
  const sets = new Map();
  for (const i of cl.items) sets.set(i.set, [...(sets.get(i.set) ?? []), i]);
  return [...sets.values()].map((items) =>
    el(
      "div",
      { className: "wa-stack wa-gap-2xs" },
      el("span", { className: "muted small", textContent: t("cleanup.copies", { n: items.length, size: fmtBytes(items[0].size) }) }),
      el("div", { className: "list" }, ...items.map(itemRow)),
    ),
  );
}

function selectCopies() {
  const seen = new Set();
  cl.chosen.clear();
  for (const i of cl.items) {
    if (seen.has(i.set)) cl.chosen.set(i.id, i);
    seen.add(i.set);
  }
  renderCleanup();
}

function groupPage() {
  const a = cl.result?.analysis;
  const g = cl.group;
  if (!GROUP_ICONS[g]) return [clBack(`#cleanup/${cl.drive}`), el("p", { className: "muted", textContent: t("hardware.unknown") })];
  const out = [
    clBack(`#cleanup/${cl.drive}`),
    el("div", { className: "detail-head" }, clIcon(GROUP_ICONS[g]), el("h1", { textContent: t(`cleanup.group.${g}`) })),
    el("p", { className: "muted", textContent: t(`cleanup.long.${g}`) }),
    lastResult(),
    jobCard(),
  ];
  if (!a || cl.result.job || a.expired) return out;
  if (g === "duplicates" && !a.compared) {
    const find = async () => {
      await cleanupCall("duplicates", { scan_id: a.id });
      await refreshCleanup();
    };
    out.push(el("div", {}, clButton(t("cleanup.find"), find, { variant: "brand" })));
    return out;
  }
  if (!cl.items.length) {
    out.push(clCard(el("div", { className: "hero-row" }, el("span", { className: "hero-icon" }, clIcon("circle-check")), el("p", { textContent: t("cleanup.empty") }))));
    return out;
  }
  if (g === "duplicates") {
    out.push(el("div", {}, clButton(t("cleanup.copies.select"), selectCopies, { appearance: "outlined", size: "s" })), ...duplicateSets());
  } else {
    if (cl.items.length > 1) {
      const options = ["size", ...(PERSONAL.includes(g) ? ["used"] : []), "name"].map((s) => [s, t(`cleanup.sort.${s}`)]);
      out.push(
        radioGroup(t("cleanup.sort"), options, cl.sort, (v) => {
          cl.sort = v;
          loadItems(0).then(renderCleanup).catch(showError);
        }),
      );
    }
    out.push(el("div", { className: "list" }, ...cl.items.map(itemRow)));
  }
  if (cl.items.length < cl.total) {
    out.push(el("div", {}, clButton(t("cleanup.more", { n: cl.total - cl.items.length }), () => loadItems(cl.items.length).then(renderCleanup), { appearance: "outlined" })));
  }
  if (g !== "apps") {
    out.push(chosenBar());
    queueMicrotask(updateChosen);
  }
  return out;
}
