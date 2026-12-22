// Overview and hardware pages: tiles with live values, the PC summary, the
// specs of each piece of hardware and its graph.

"use strict";

const ICONS = {
  cpu: "cpu",
  gpu: "monitor",
  ram: "memory-stick",
  module: "memory-stick",
  drive: "hard-drive",
  partition: "hard-drive",
  network: "network",
  sensors: "thermometer",
  battery: "battery",
  usb: "usb",
};

// Unit of each metric, for formatting.
const METRIC_UNITS = {
  usage: "%",
  level: "%",
  temp: "°C",
  freq: "MHz",
  vram: "bytes",
  used: "bytes",
  swap: "bytes",
  free: "bytes",
  read: "rate",
  write: "rate",
  rx: "rate",
  tx: "rate",
  latency: "ms",
  data: "bytes",
};

const RANGES = [60, 3600, 86400, 604800];

const hw = {
  overview: null,
  items: [],
  summary: null,
  // The open detail page: { id, item, metric, range, chart, timer }.
  detail: null,
};

function icon(kind) {
  return el("wa-icon", { src: `icons/${ICONS[kind] ?? "activity"}.svg`, ariaHidden: "true" });
}

// Shows a folder in the file manager.
function folderButton(onClick) {
  const b = el("wa-button", { appearance: "plain", size: "s", title: t("folder.open") }, el("wa-icon", { src: "icons/folder-open.svg", label: t("folder.open") }));
  b.addEventListener("click", () => onClick().catch(showError));
  return b;
}

function numberFormat(digits) {
  return new Intl.NumberFormat(locale, { maximumFractionDigits: digits });
}

function fmtBytes(n) {
  if (n == null) return "–";
  const units = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
  let i = 0;
  let v = Number(n);
  while (Math.abs(v) >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return `${numberFormat(i === 0 || v >= 100 ? 0 : 1).format(v)} ${units[i]}`;
}

function fmtUnit(value, unit) {
  if (value == null || Number.isNaN(value)) return "–";
  switch (unit) {
    case "bytes":
      return fmtBytes(value);
    case "rate":
      return `${fmtBytes(value)}/s`;
    case "%":
      return `${numberFormat(0).format(value)} %`;
    case "°C":
      return `${numberFormat(0).format(value)} °C`;
    default:
      return `${numberFormat(0).format(value)}${unit ? ` ${unit}` : ""}`;
  }
}

function fmtMetric(metric, value) {
  return fmtUnit(value, METRIC_UNITS[metric]);
}

function itemName(item) {
  return STRINGS.en[`name.${item.id}`] ? t(`name.${item.id}`) : item.name;
}

// A spec value as text, translated where it is a fixed word.
function fmtSpec(spec) {
  if (spec.na) return t(`na.${spec.na}`);
  const v = spec.value;
  if (v && typeof v === "object") return `${v.label}: ${fmtUnit(v.value, spec.unit)}`;
  if (typeof v === "boolean") return t(v ? "yes" : "no");
  if (spec.unit === "bytes") return fmtBytes(v);
  if (typeof v === "string" && STRINGS.en[`value.${v}`]) return t(`value.${v}`);
  if (spec.unit) return `${numberFormat(1).format(v)} ${spec.unit}`;
  return String(v);
}

function specLabel(key) {
  return STRINGS.en[`spec.${key}`] ? t(`spec.${key}`) : key;
}

// A two-column table of specs.
function specTable(specs) {
  const rows = specs.map((s) =>
    el(
      "div",
      { className: "spec-row" },
      el("dt", { textContent: specLabel(s.key) }),
      s.value?.fan
        ? el("dd", {}, el("a", { href: `#fans/fan/${encodeURIComponent(s.value.fan)}`, textContent: fmtSpec(s) }))
        : el("dd", { textContent: fmtSpec(s), className: s.na ? "muted" : "" }),
    ),
  );
  return el("dl", { className: "specs" }, ...rows);
}

function specValue(item, key) {
  return item.specs?.find((s) => s.key === key)?.value;
}

function latest(subject, metric) {
  return hw.overview?.values?.values?.[subject]?.[metric] ?? null;
}

// ---------------------------------------------------------------- Overview

function warningText(w) {
  if (w.kind === "low-space") return t("warning.low-space", { name: w.name, free: fmtBytes(w.free) });
  return t("warning.hot", { name: w.name, temp: fmtUnit(w.temp, "°C") });
}

function eventText(e) {
  if (e.kind === "warning" && e.data) return warningText(e.data);
  const base = STRINGS.en[`event.${e.kind}`] ? t(`event.${e.kind}`) : e.kind;
  if (e.subject?.startsWith("auto:")) return [e.data?.name, base, e.data?.error && (t(e.data.error)), e.data?.text, e.data?.file].filter(Boolean).join(" · ");
  if (e.subject?.startsWith("prog:")) return `${base}: ${e.data?.name ?? e.subject.slice(5)}`;
  const subject = e.subject?.replace(/^drive:/, "");
  return subject ? `${base}: ${subject}` : base;
}

function fmtTime(ts) {
  const d = new Date(ts);
  const today = new Date().toDateString() === d.toDateString();
  return new Intl.DateTimeFormat(locale, today ? { timeStyle: "short" } : { dateStyle: "short", timeStyle: "short" }).format(d);
}

function eventList(events) {
  if (!events?.length) return el("p", { className: "muted", textContent: t("overview.events.none") });
  return el(
    "ul",
    { className: "events" },
    ...events.map((e) =>
      el("li", { dataset: { key: `${e.ts} ${e.kind} ${e.subject ?? ""}` } }, el("span", { className: "muted small", textContent: fmtTime(e.ts) }), el("span", { textContent: eventText(e) })),
    ),
  );
}

// Text of a tile: the main value and a detail line.
function tileValues(item) {
  const s = item.subject;
  switch (item.kind) {
    case "cpu":
      return [fmtMetric("usage", latest(s, "usage")), item.na?.temp ? "" : fmtMetric("temp", latest(s, "temp"))];
    case "gpu": {
      const vramTotal = specValue(item, "vram");
      const vram = latest(s, "vram");
      const usage = item.na?.usage ? t(`na.${item.na.usage}`) : fmtMetric("usage", latest(s, "usage"));
      const parts = [];
      if (!item.na?.temp) parts.push(fmtMetric("temp", latest(s, "temp")));
      if (vram != null && vramTotal) parts.push(`${fmtBytes(vram)} / ${fmtBytes(vramTotal)}`);
      return [usage, parts.join(" · ")];
    }
    case "ram":
      return [fmtBytes(latest(s, "used")), `/ ${fmtBytes(specValue(item, "total"))}`];
    case "network":
      return [`↓ ${fmtMetric("rx", latest(s, "rx"))}`, `↑ ${fmtMetric("tx", latest(s, "tx"))}`];
    case "battery":
      return [fmtMetric("level", latest(s, "level")), ""];
    default:
      return ["", ""];
  }
}

// The last minute of a tile's main value, as a small graph.
const TILE_METRIC = { cpu: "usage", gpu: "usage", network: "rx", battery: "level" };
const TILE_POINTS = 60;
const tileHistory = new Map();

// The graph is drawn in pixels of its box and does not slide: WebKitGTK 2.54
// keeps memory of the frames of such an animation, every second, which grew a
// hidden tuxhub by gigabytes a day (see tests/systems-tile-graph.test.mjs).
function tileGraph() {
  const box = el("span", { className: "tile-graph", ariaHidden: "true" });
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.innerHTML = '<path class="area"/><path class="line"/>';
  box.append(svg);
  return box;
}

function drawTileGraph(box, item) {
  const svg = box.firstChild;
  const width = Math.round(box.clientWidth);
  const height = Math.round(box.clientHeight);
  // Percentages keep a floor, so an idle PC does not look busy.
  const floor = item.kind === "network" ? 1024 : 20;
  const shape = TileGraph.shape(tileHistory.get(item.subject) ?? [], { width, height, points: TILE_POINTS, floor });
  if (!shape) return;
  svg.setAttribute("viewBox", `0 0 ${width} ${height}`);
  svg.querySelector(".line").setAttribute("d", shape.line);
  svg.querySelector(".area").setAttribute("d", shape.area);
}

// Starts with the minute the service remembers.
async function loadTileGraphs() {
  for (const item of hw.overview.items) {
    const metric = TILE_METRIC[item.kind];
    if (!metric || !item.subject || tileHistory.has(item.subject)) continue;
    const to = Date.now();
    const r = await tuxhub.call("systems.history.query", { subject: item.subject, metric, from: to - 60000, to });
    const old = r.points.map((p) => p[1]).filter((v) => v != null);
    tileHistory.set(item.subject, [...old, ...(tileHistory.get(item.subject) ?? [])].slice(-TILE_POINTS));
  }
}

function tile(item) {
  const [main, detail] = tileValues(item);
  const kindLabel = t(`kind.${item.kind}`);
  return el(
    "a",
    { className: "tile", href: `#hardware/${item.id}`, dataset: { id: item.id } },
    el("span", { className: "tile-head muted small" }, icon(item.kind), el("span", { textContent: kindLabel })),
    el("span", { className: "tile-main" }, el("strong", { className: "tile-value", textContent: main }), tileGraph()),
    el("span", { className: "tile-name", textContent: itemName(item) }),
    el("span", { className: "muted small tile-detail", textContent: detail }),
  );
}

// The cleanup page of a partition (`part-sda1`).
function cleanupLink(id) {
  return `#cleanup/${id.replace(/^part-/, "")}`;
}

// The small partitions that start the PC have nothing to clean up.
function canCleanUp(part) {
  return /^(?!\/(boot|efi)(\/|$))/.test(specValue(part, "mount") ?? "/boot");
}

function cleanupButton(part) {
  return el("wa-button", { href: cleanupLink(part.id), appearance: "outlined", size: "s" }, el("wa-icon", { slot: "start", src: "icons/sparkles.svg", ariaHidden: "true" }), t("cleanup.open.page"));
}

// A drive bar with the way to its cleanup.
function partitionRow(part, connected) {
  const bar = partitionBar(part, connected);
  // The name leads to the drive, the button to its cleanup.
  const drive = (hw.overview?.items ?? []).find((i) => i.partitions?.some((p) => p.id === part.id));
  if (currentPage() !== "hardware" && drive) bar.href = `#hardware/${drive.id}`;
  return connected && canCleanUp(part) ? el("div", { className: "bar-row" }, bar, cleanupButton(part)) : bar;
}

// A bar of used and free space of a partition.
function partitionBar(part, connected) {
  const total = specValue(part, "size") ?? 0;
  const free = part.subject ? latest(part.subject, "free") ?? specValue(part, "free") : specValue(part, "free");
  const mount = specValue(part, "mount");
  const used = free != null ? Math.max(0, total - free) : null;
  const pct = used != null && total ? Math.round((used / total) * 100) : 0;
  const device = specValue(part, "device");
  const label = mount ?? device;
  // Without a name of its own, the last folder says more than the device.
  const name = part.name === device ? label.split(/[\\/]/).filter(Boolean).pop() ?? label : part.name;
  const detail = !connected
    ? t("hardware.disconnected")
    : free == null
      ? t("hardware.notmounted")
      : t("overview.free", { free: fmtBytes(free), total: fmtBytes(total) });
  return el(
    "a",
    { className: "bar", href: `#hardware/${part.id}` },
    el("span", { className: "wa-split" }, el("span", {}, el("strong", { textContent: name }), name === label ? "" : el("span", { className: "muted small", textContent: ` ${label}` })), el("span", { className: "muted small", textContent: detail })),
    el("wa-progress-bar", { value: pct, className: pct >= 95 ? "full" : "", ariaLabel: `${label}: ${pct} %` }),
  );
}

// The program that uses the most memory, while memory runs out.
function memoryHog(o) {
  const ram = o.items.find((i) => i.kind === "ram");
  const total = ram && specValue(ram, "total");
  if (!total || (latest(ram.subject, "used") ?? 0) < 0.9 * total) return null;
  return runningApps("ram")[0] ?? null;
}

function renderOverview() {
  const o = hw.overview;
  const section = document.querySelector('[data-section="overview"]');
  if (!o) return;
  $("first-run").hidden = !o.first_run;
  const notes = (o.warnings ?? []).map((w) => [w.kind === "low-space" && !w.name.includes("/boot") ? cleanupLink(w.item) : `#hardware/${w.item}`, warningText(w)]);
  const hungry = memoryHog(o);
  if (hungry) notes.push([`#programs/${hungry.id}`, t("warning.memory", { name: hungry.name, size: fmtBytes(hungry.values.ram) })]);
  const note = (variant, symbol, content) => el("wa-callout", { variant, dataset: { key: content.hash ?? variant } }, el("wa-icon", { slot: "icon", src: `icons/${symbol}.svg`, ariaHidden: "true" }), content);
  redraw($("warnings"), JSON.stringify([notes, locale]), () => $("warnings").replaceChildren(
    ...(notes.length ? notes.map(([href, textContent]) => note("warning", "triangle-alert", el("a", { href, textContent }))) : [note("success", "circle-check", t("overview.fine"))]),
  ));
  const tiles = o.items.filter((i) => ["cpu", "gpu", "network", "battery"].includes(i.kind));
  redraw($("tiles"), JSON.stringify([tiles.map((i) => [i.id, i.name]), locale]), () => $("tiles").replaceChildren(...tiles.map(tile)));
  updateTiles();
  const bars = [];
  for (const d of o.items.filter((i) => i.kind === "drive")) {
    for (const p of d.partitions) if (d.connected && canCleanUp(p)) bars.push(partitionRow(p, true));
  }
  const drives = $("drives");
  redraw(drives, JSON.stringify([bars.map((b) => b.textContent), locale]), () => {
    // The bars start at their old length.
    const old = [...drives.querySelectorAll("wa-progress-bar")].map((b) => b.value);
    drives.replaceChildren(...bars);
    if (still() || old.length !== bars.length) return;
    drives.querySelectorAll("wa-progress-bar").forEach((b, i) => {
      const value = b.value;
      b.value = old[i];
      requestAnimationFrame(() => (b.value = value));
    });
  });
  renderMemory(o);
  const events = o.events.slice(0, 6);
  redraw($("events"), JSON.stringify([events, locale]), () => $("events").replaceChildren(eventList(events)));
  renderTop();
  const pinned = allPrograms().filter((p) => o.pinned?.includes(p.id));
  $("pinned-card").hidden = !pinned.length;
  fillList($("pinned"), pinned);
  $("rules-card").hidden = !o.rules?.length;
  $("rules").replaceChildren(...(o.rules ?? []).map((r) => el("a", { href: `#automations/${r.id}` }, el("strong", { textContent: r.name }))));
  section.dataset.loaded = "";
}

// What fills the memory, program by program. A program keeps its color while
// it is shown.
const MEMORY_COLORS = ["games", "apps", "developer", "documents", "media"];
const memoryColors = new Map();

function renderMemory(o) {
  const ram = o.items.find((i) => i.kind === "ram");
  const total = ram && specValue(ram, "total");
  const used = ram && latest(ram.subject, "used");
  if (!total || used == null) return $("memory").replaceChildren();
  const top = runningApps("ram").slice(0, MEMORY_COLORS.length);
  for (const id of memoryColors.keys()) if (!top.some((p) => p.id === id)) memoryColors.delete(id);
  for (const p of top) {
    if (!memoryColors.has(p.id)) memoryColors.set(p.id, MEMORY_COLORS.find((c) => ![...memoryColors.values()].includes(c)));
  }
  // Processes share memory, so together they can seem to use more than is
  // in use.
  const sum = top.reduce((n, p) => n + p.values.ram, 0);
  const scale = Math.min(1, used / (sum || 1));
  const piece = (color, size) => {
    const span = el("span", { className: `space-${color}`, dataset: { key: `bar ${color}`, grow: "width" } });
    span.style.width = `${(size / total) * 100}%`;
    return span;
  };
  const rest = Math.max(0, used - sum);
  const key = (color, name, size, href) =>
    el("li", { dataset: { key: name } }, el("i", { className: `space-${color}`, ariaHidden: "true" }), href ? el("a", { href, textContent: name }) : el("span", { textContent: name }), el("span", { className: "muted", dataset: { key: `size ${name}`, count: "" }, textContent: fmtBytes(size) }));
  const box = $("memory");
  const focus = box.contains(document.activeElement) ? document.activeElement.hash : null;
  morph(box, () => box.replaceChildren(
    el("div", { className: "wa-split" }, el("strong", { textContent: t("kind.ram") }), el("span", { className: "muted small", dataset: { key: "free", count: "" }, textContent: t("overview.free", { free: fmtBytes(total - used), total: fmtBytes(total) }) })),
    el("div", { className: "space-bar still", ariaHidden: "true" }, ...top.map((p) => piece(memoryColors.get(p.id), p.values.ram * scale)), piece("system", rest)),
    el("ul", { className: "space-legend" }, ...top.map((p) => key(memoryColors.get(p.id), p.name, p.values.ram, `#programs/${p.id}`)), rest ? key("system", t("overview.memory.rest"), rest) : ""),
  ));
  if (focus) [...box.querySelectorAll("a")].find((a) => a.hash === focus)?.focus();
}

// Updates the values in place, without rebuilding the page.
function updateTiles() {
  for (const node of document.querySelectorAll("#tiles .tile")) {
    const item = hw.overview.items.find((i) => i.id === node.dataset.id);
    if (!item) continue;
    const [main, detail] = tileValues(item);
    setValue(node.querySelector(".tile-value"), main);
    drawTileGraph(node.querySelector(".tile-graph"), item);
    setValue(node.querySelector(".tile-detail"), detail);
  }
}

// ---------------------------------------------------------------- Hardware

function findItem(items, id) {
  for (const i of items) {
    if (i.id === id) return i;
    const c = findItem(i.children ?? [], id);
    if (c) return c;
  }
  return null;
}

// The live value of a device in the list.
function rowValue(item) {
  if (!hw.overview?.values) return "";
  if (item.kind === "ram") return tileValues(item).join(" ");
  return item.kind === "cpu" || item.kind === "gpu" ? tileValues(item).filter(Boolean).join(", ").split(" · ")[0] : tileValues(item)[0];
}

function hardwareRow(item) {
  let detail = "";
  if (item.kind === "drive") detail = fmtBytes(specValue(item, "size"));
  else if (item.kind === "ram") detail = [fmtBytes(specValue(item, "total")), specValue(item, "type"), specValue(item, "speed") ? `${specValue(item, "speed")} MT/s` : ""].filter(Boolean).join(", ");
  else if (item.kind === "network") detail = specValue(item, "addresses") ?? "";
  else if (item.kind === "usb") detail = specValue(item, "vendor") ?? "";
  else if (item.kind === "gpu") detail = specValue(item, "vendor") ?? "";
  else if (item.kind === "cpu") detail = t("hardware.cores", { cores: specValue(item, "cores") ?? "?", threads: specValue(item, "threads") ?? "?" });
  return el(
    "a",
    { href: `#hardware/${item.id}`, className: "row", dataset: { id: item.id, key: item.id } },
    icon(item.kind),
    el(
      "span",
      { className: "row-text" },
      el("strong", { textContent: itemName(item) }),
      el("span", { className: "muted small", textContent: [item.kind === "usb" || itemName(item) === t(`kind.${item.kind}`) ? "" : t(`kind.${item.kind}`), detail].filter(Boolean).join(", ") }),
    ),
    el("span", { className: "row-value", textContent: rowValue(item) }),
    item.connected ? "" : el("wa-badge", { variant: "neutral", textContent: t("hardware.disconnected") }),
  );
}

function renderHardwareList() {
  const s = hw.summary;
  if (!s) return;
  const table = el(
    "dl",
    { className: "specs" },
    ...s.system.map((x) =>
      el("div", { className: "spec-row" }, el("dt", { textContent: specLabel(x.key) }), el("dd", { textContent: fmtSpec(x) })),
    ),
  );
  $("hw-summary").replaceChildren(table);
  // Hubs only pass on what is plugged into them.
  const isHub = (i) => specValue(i, "driver") === "hub";
  const usb = s.items.filter((i) => i.kind === "usb").sort((a, b) => isHub(a) - isHub(b) || a.name.localeCompare(b.name));
  $("hw-items").replaceChildren(...s.items.filter((i) => i.kind !== "usb").map(hardwareRow));
  $("usb-title").textContent = t("hardware.usb", { n: usb.length });
  morph($("usb-items"), () => $("usb-items").replaceChildren(...usb.map(hardwareRow)));
  $("usb-none").hidden = usb.length > 0;
}

function copySummary() {
  return copyText(hw.summary?.text ?? "", $("copy-label"), "hardware.copy");
}

function renderDetail() {
  const d = hw.detail;
  const box = $("hw-detail");
  if (!d) return;
  closeGraph();
  const item = d.item;
  if (!item) {
    box.replaceChildren(backLink(), el("p", { className: "muted", textContent: t("hardware.unknown") }));
    return;
  }
  const head = el(
    "div",
    { className: "detail-head" },
    icon(item.kind),
    el("h1", { textContent: itemName(item) }),
    item.connected ? "" : el("wa-badge", { variant: "neutral", textContent: t("hardware.disconnected") }),
    item.kind === "partition" && item.connected && canCleanUp(item) ? el("span", { className: "head-actions" }, cleanupButton(item)) : "",
  );
  const parts = [backLink(), head];

  if (item.metrics?.length) parts.push(graphCard(d));
  parts.push(el("wa-card", {}, el("div", { className: "wa-stack" }, el("h2", { textContent: t(item.kind === "sensors" ? "hardware.sensors" : "hardware.specs") }), specTable(item.specs))));

  const children = item.children ?? [];
  if (item.kind === "drive" && children.length) {
    parts.push(el("wa-card", {}, el("div", { className: "wa-stack" }, el("h2", { textContent: t("hardware.partitions") }), ...children.map((c) => partitionRow(c, item.connected)))));
  }
  if (item.kind === "ram" && children.length) {
    parts.push(
      el(
        "wa-card",
        {},
        el(
          "div",
          { className: "wa-stack" },
          el("h2", { textContent: t("hardware.modules") }),
          ...children.map((m) => el("div", { className: "wa-stack wa-gap-2xs" }, el("strong", { textContent: m.name }), specTable(m.specs))),
        ),
      ),
    );
  }
  // Latency to the hosts of ping properties of this adapter.
  const hosts = (auto.list ?? []).filter((a) => a.enabled && a.subject === `hw:${item.id}`).flatMap((a) => a.while?.keep ?? []).filter((k) => k.type === "ping");
  for (const k of hosts) {
    const view = { item: { subject: `ping:${k.host}`, metrics: ["latency"] }, range: 3600 };
    const c = graphCard(view);
    c.querySelector("h2").textContent = `${t("metric.latency")}: ${k.host}`;
    parts.push(c);
    queueMicrotask(() => loadGraph(view, true));
  }
  parts.push(propertiesCard({ kind: item.kind, ref: item.id, page: `hw:${item.id}`, name: itemName(item), values: item.subject, na: item.na }));
  if (d.events?.length) {
    parts.push(el("wa-card", {}, el("div", { className: "wa-stack" }, el("h2", { textContent: t("hardware.events") }), eventList(d.events))));
  }
  box.replaceChildren(...parts.filter(Boolean));

  if (item.metrics?.length) loadGraph(d);
}

function backLink() {
  return el("a", { href: "#hardware", className: "back" }, el("wa-icon", { src: "icons/arrow-left.svg", ariaHidden: "true" }), el("span", { textContent: t("back") }));
}

// The view whose chart takes the live values.
let activeGraph = null;

function radioGroup(label, options, value, onChange) {
  const group = el(
    "wa-radio-group",
    { label, orientation: "horizontal", value: String(value) },
    ...options.map(([v, text]) => el("wa-radio", { value: String(v), appearance: "button", textContent: text })),
  );
  group.addEventListener("change", (e) => onChange(e.target.value));
  return group;
}

// A card with the graph of `view.item` (subject, metrics, na), with
// pickers for value and period. `view` keeps metric, range and chart.
function graphCard(view) {
  const item = view.item;
  view.metric ??= item.metrics[0];
  view.range ??= 60;
  const metricPicker =
    item.metrics.length > 1
      ? (item.metrics.length > 4 ? select : radioGroup)(t("metric.label"), item.metrics.map((m) => [m, t(`metric.${m}`)]), view.metric, (v) => {
          view.metric = v;
          loadGraph(view, activeGraph !== view);
        })
      : "";
  const rangePicker = radioGroup(t("range.label"), RANGES.map((r) => [r, t(`range.${r}`)]), view.range, (v) => {
    view.range = Number(v);
    loadGraph(view, activeGraph !== view);
  });
  view.graph = el("div", { className: "graph" });
  view.note = el("p", { className: "muted small" });
  return el(
    "wa-card",
    {},
    el(
      "div",
      { className: "wa-stack" },
      el("h2", { textContent: t("hardware.graph") }),
      el("div", { className: "wa-cluster pickers" }, metricPicker, rangePicker),
      view.graph,
      view.note,
    ),
  );
}

// `extra`: a second graph of the page, without live values.
async function loadGraph(view, extra = false) {
  if (!view?.item?.subject || !view.graph) return;
  const metric = view.metric;
  view.chart?.destroy();
  view.chart = null;
  if (!extra) activeGraph = view;
  view.graph.replaceChildren();
  const reason = view.item.na?.[metric];
  if (reason) {
    view.note.textContent = t(`na.${reason}`);
    return;
  }
  view.chart = createChart(view.graph, (v) => (METRIC_UNITS[metric] === "%" ? fmtLoad(v) : fmtMetric(metric, v)), view.range);
  const to = Date.now();
  try {
    const r = await tuxhub.call("systems.history.query", { subject: view.item.subject, metric, from: to - view.range * 1000, to });
    if ((!extra && activeGraph !== view) || view.metric !== metric) return;
    view.chart.setPoints(r.points);
    view.note.textContent = r.points.length ? "" : t(view.emptyNote ?? "hardware.nodata");
  } catch (e) {
    showError(e);
  }
}

function closeGraph() {
  activeGraph?.chart?.destroy();
  activeGraph = null;
}

// ------------------------------------------------------------ Live values

function onSamples(s) {
  if (hw.overview) {
    const values = hw.overview.values?.values ?? {};
    Object.assign(values, s.values);
    hw.overview.values = { ts: s.ts, values };
    for (const item of hw.overview.items) {
      const v = s.values?.[item.subject]?.[TILE_METRIC[item.kind]];
      const list = tileHistory.get(item.subject);
      if (v == null || !list) continue;
      list.push(v);
      if (list.length > TILE_POINTS) list.shift();
    }
    if (currentPage() === "overview") updateTiles();
    for (const row of document.querySelectorAll("#hw-items .row")) {
      const item = hw.summary?.items.find((i) => i.id === row.dataset.id);
      if (item) setValue(row.querySelector(".row-value"), rowValue(item));
    }
  }
  const g = activeGraph;
  if (g?.chart && g.range === 60 && !g.item.na?.[g.metric]) {
    const v = s.values?.[g.item.subject]?.[g.metric];
    if (v !== undefined) {
      g.chart.append(s.ts, v, 60);
      g.note.textContent = "";
    }
  }
  if (typeof onProgramSamples === "function") onProgramSamples(s);
}

// Asks for the live values the visible page shows.
async function subscribeFor(page, sub) {
  let subjects = null;
  // Out of sight, the service may measure rarely.
  if (document.hidden) page = null;
  if (page === "overview" || page === "programs" || (page === "hardware" && !sub)) subjects = ["*"];
  if (page === "hardware" && sub && hw.detail?.item?.subject) subjects = [hw.detail.item.subject];
  try {
    if (subjects) await tuxhub.call("systems.subscribe", { subjects });
    else await tuxhub.call("systems.unsubscribe");
  } catch {
    // The service is restarting; `load` subscribes again.
  }
}

document.addEventListener("visibilitychange", () => {
  if (document.hidden) subscribeFor(null);
  else loadPage();
});

async function loadOverview() {
  hw.overview = await tuxhub.call("systems.overview");
  await Promise.all([loadActive(), loadTileGraphs()]);
  renderOverview();
}

async function loadHardware(sub) {
  if (!sub) {
    closeGraph();
    hw.detail = null;
    hw.summary = await tuxhub.call("systems.specs");
    renderHardwareList();
    return;
  }
  let item = null;
  let events = [];
  try {
    const r = await tuxhub.call("systems.hardware.get", { id: sub });
    item = r.item;
    events = r.events;
  } catch {
    item = null;
  }
  const keep = hw.detail?.id === sub ? hw.detail : null;
  hw.detail = { id: sub, item, events, metric: keep?.metric ?? null, range: keep?.range ?? 60, chart: null };
  renderDetail();
}
