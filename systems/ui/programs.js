// Programs pages: what runs now and what is watched, "Add program", dropped files and the page of a
// program with graph, runs and details.

"use strict";

const PROGRAM_METRICS = ["cpu", "ram", "gpu", "read", "write", "rx", "tx", "net", "data"];
const RULE_KINDS = ["flatpak", "exe", "exe_name", "name", "desktop", "steam"];

const prog = {
  // Programs Systems keeps (added, from tuxhub, with rules) and everything
  // that runs now.
  list: null,
  active: null,
  activeAt: 0,
  sort: "cpu",
  // The open program page: { id, data, item, metric, range, chart, … }.
  detail: null,
  // Recent processor load per program, for the small graphs in the list.
  spark: new Map(),
  icons: new Map(),
};

Object.assign(METRIC_UNITS, { cpu: "%", ram: "bytes", gpu: "%", net: "rate" });

// The icon of a program, loaded once from the service.
function programIcon(icon) {
  const img = el("img", { className: "app-icon", alt: "", width: 32, height: 32 });
  const fallback = () => img.replaceWith(el("wa-icon", { className: "app-icon", src: "icons/app-window.svg", ariaHidden: "true" }));
  if (!icon) {
    queueMicrotask(fallback);
    return img;
  }
  const known = prog.icons.get(icon);
  if (known !== undefined) {
    if (known) img.src = known;
    else queueMicrotask(fallback);
    return img;
  }
  tuxhub
    .call("systems.icon", { icon })
    .then((r) => {
      prog.icons.set(icon, r.url ?? null);
      if (r.url) img.src = r.url;
      else fallback();
    })
    .catch(fallback);
  return img;
}

function stateBadge(state) {
  const variant = { running: "success", stopped: "neutral", "not-found": "warning" }[state] ?? "neutral";
  return el("wa-badge", { variant, textContent: t(`program.state.${state}`) });
}

// A small line of the recent processor load.
function sparkline(id) {
  const values = prog.spark.get(id) ?? [];
  const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  svg.setAttribute("viewBox", "0 0 60 20");
  svg.setAttribute("class", "spark");
  svg.setAttribute("aria-hidden", "true");
  if (values.length > 1) {
    const max = Math.max(5, ...values);
    const points = values.map((v, i) => `${(i / (values.length - 1)) * 60},${20 - (v / max) * 18 - 1}`).join(" ");
    const line = document.createElementNS("http://www.w3.org/2000/svg", "polyline");
    line.setAttribute("points", points);
    svg.append(line);
  }
  return svg;
}

// Running programs and the others of the list, each once.
function allPrograms() {
  const active = prog.active ?? [];
  return [...active, ...(prog.list ?? []).filter((p) => !active.some((a) => a.id === p.id))];
}

const sortValue = { cpu: (v) => v.cpu, ram: (v) => v.ram, gpu: (v) => v.gpu ?? 0, net: (v) => (v.rx ?? 0) + (v.tx ?? 0) };

// Watched services count as programs: someone wants to see them.
function runningApps(by = prog.sort) {
  return (prog.active ?? []).filter((p) => p.app || p.watched).sort((a, b) => sortValue[by](b.values) - sortValue[by](a.values) || a.name.localeCompare(b.name));
}

function programValues(p) {
  if (p.state !== "running") return t(`program.state.${p.state}`);
  const { cpu, ram, gpu, rx = 0, tx = 0 } = p.values;
  return [`${fmtMetric("cpu", cpu)} ${t("metric.cpu.short")}`, fmtBytes(ram), gpu >= 1 ? `${fmtMetric("gpu", gpu)} GPU` : "", rx + tx > 0 ? fmtFlow({ rx, tx }) : ""].filter(Boolean).join(" · ");
}

function rowButton(symbol, label, onClick) {
  const b = el("wa-button", { appearance: "plain", title: label }, el("wa-icon", { src: `icons/${symbol}.svg`, label }));
  b.addEventListener("click", onClick);
  return b;
}

function showProgram(p) {
  tuxhub.call("systems.programs.show", { id: p.id }).then(() => showError(null)).catch(showError);
}

const canStop = (p) => p.state === "running" && !p.foreign && (p.app || !p.live);

function programRow(p) {
  const link = el(
    "a",
    { href: `#programs/${p.id}`, className: "row auto-link" },
    programIcon(p.icon),
    el("span", { className: "row-text" }, el("strong", { textContent: p.name }), el("span", { className: "muted small values", textContent: programValues(p) })),
    p.app ? sparkline(p.id) : "",
  );
  return el(
    "div",
    { className: "auto-row", dataset: { id: p.id, kind: `${p.state} ${p.watched} ${p.name}` } },
    link,
    p.watched && p.state === "running" ? el("wa-badge", { className: "watched", variant: "brand", appearance: "filled", textContent: t("program.watched") }) : "",
    rowButton("folder-open", t("folder.show", { name: p.name }), () => showProgram(p)),
    canStop(p) ? rowButton("x", t("program.stop.name", { name: p.name }), () => askStop(p)) : "",
  );
}

// Shows programs in a list. Known rows only get new values, and nothing
// changes its place under the pointer.
function fillList(box, programs) {
  const rows = new Map([...box.children].map((n) => [n.dataset.id, n]));
  const busy = box.matches(":hover, :focus-within");
  if (busy) {
    const place = new Map([...rows.keys()].map((id, i) => [id, i]));
    programs = [...programs].sort((a, b) => (place.get(a.id) ?? rows.size) - (place.get(b.id) ?? rows.size));
  }
  const next = programs.map((p) => {
    const row = rows.get(p.id);
    if (row?.dataset.kind !== `${p.state} ${p.watched} ${p.name}`) return programRow(p);
    row.querySelector(".values").textContent = programValues(p);
    row.querySelector(".spark")?.replaceWith(sparkline(p.id));
    return row;
  });
  if (next.length !== box.children.length || next.some((n, i) => n !== box.children[i])) box.replaceChildren(...next);
}

function renderPrograms() {
  if (!prog.active || !prog.list) return;
  const apps = runningApps();
  const background = prog.active.filter((p) => !p.app && !p.watched).sort((a, b) => a.name.localeCompare(b.name));
  const waiting = prog.list.filter((p) => p.watched && !prog.active.some((a) => a.id === p.id));
  $("running-title").textContent = t("programs.running", { n: apps.length });
  $("background-title").textContent = t("programs.background", { n: background.length });
  if (!$("sort-by").firstChild && status.os) {
    const by = ["cpu", "ram", "gpu", ...(status.os === "windows" ? [] : ["net"])];
    $("sort-by").append(radioGroup(t("overview.top.by"), by.map((m) => [m, t(`sort.${m}`)]), prog.sort, (v) => ((prog.sort = v), renderPrograms())));
  }
  fillList($("running-list"), apps);
  if ($("background").open) fillList($("background-list"), background);
  fillList($("watched-list"), waiting);
  $("watched-empty").hidden = waiting.length > 0;
  $("watched-empty").textContent = t(prog.list.some((p) => p.watched) ? "programs.watched.running" : "programs.watched.none");
}

$("background").addEventListener("wa-show", () => queueMicrotask(renderPrograms));

// The busiest programs on the overview.
function renderTop() {
  fillList($("top"), runningApps("cpu").slice(0, 3));
}

async function loadActive() {
  prog.activeAt = Date.now();
  const [active, list] = await Promise.all([tuxhub.call("systems.programs.active"), tuxhub.call("systems.programs.list")]);
  prog.active = active.programs;
  prog.list = list.programs;
}

// ------------------------------------------------------------------- Close

let stopping = null;

function askStop(p) {
  stopping = p;
  $("stop-text").textContent = t("program.stop.text", { name: p.name });
  $("stop-dialog").open = true;
}

$("stop-confirm").addEventListener("click", async () => {
  $("stop-dialog").open = false;
  try {
    await tuxhub.call("systems.programs.stop", { id: stopping.id });
    showError(null);
    // Nothing is left to show of a program that is not watched.
    if (stopping.live && prog.detail) location.hash = "#programs";
  } catch (e) {
    showError(e);
  }
});

// -------------------------------------------------------------- Add dialog

let searchTimer = null;

async function loadCandidates() {
  const query = $("add-search").value?.trim() ?? "";
  $("add-results").replaceChildren(el("p", { className: "muted", textContent: t("program.add.loading") }));
  try {
    const r = await tuxhub.call("systems.programs.candidates", { query });
    const items = r.candidates.slice(0, 80).map((c) => {
      const button = el(
        "button",
        { className: "row candidate", type: "button" },
        c.source === "app" ? programIcon(c.icon) : el("wa-icon", { className: "app-icon", src: `icons/${c.source === "service" ? "settings" : "app-window"}.svg`, ariaHidden: "true" }),
        el("span", { className: "row-text" }, el("strong", { textContent: c.name }), el("span", { className: "muted small", textContent: c.detail })),
        el("wa-tag", { size: "small", textContent: t(`program.source.${c.source}`) }),
      );
      button.addEventListener("click", () => addCandidate(c));
      return button;
    });
    $("add-results").replaceChildren(...(items.length ? items : [el("p", { className: "muted", textContent: t("search.none", { q: query }) })]));
  } catch (e) {
    $("add-results").replaceChildren(el("p", { className: "error", textContent: e.message }));
  }
}

async function addCandidate(c) {
  const key = status.os === "windows" ? "windows" : "linux";
  try {
    const r = await tuxhub.call("systems.programs.add", { name: c.name, [key]: c.detection, icon: c.icon ?? null, command: c.command ?? [] });
    $("add-dialog").open = false;
    location.hash = `#programs/${r.program.id}`;
  } catch (e) {
    showError(e);
  }
}

function openAddDialog() {
  $("add-search").value = "";
  $("add-dialog").open = true;
  loadCandidates();
}

$("add-search").addEventListener("input", () => {
  clearTimeout(searchTimer);
  searchTimer = setTimeout(loadCandidates, 250);
});
for (const b of document.querySelectorAll("[data-add-program]")) b.addEventListener("click", openAddDialog);

// ----------------------------------------------------------- Dropped files

async function addFiles(paths) {
  const errors = [];
  let last = null;
  for (const path of paths.slice(0, 20)) {
    try {
      last = await tuxhub.call("systems.programs.add_file", { path });
    } catch (e) {
      errors.push(`${path.split(/[\\/]/).pop()}: ${t(e.message) === e.message ? e.message : t(e.message)}`);
    }
  }
  showError(errors.length ? errors.join(" · ") : null);
  if (last && paths.length === 1) location.hash = `#programs/${last.program.id}`;
}

tuxhub.on("files-dropped", ({ paths }) => {
  if (Array.isArray(paths) && paths.length && currentPage() === "programs") addFiles(paths);
});

// ------------------------------------------------------------ Program page

function fmtDuration(ms) {
  const min = Math.round(ms / 60000);
  if (min < 60) return `${min} min`;
  const h = Math.floor(min / 60);
  return `${h} h ${min % 60} min`;
}

function ruleText(rule) {
  if (!rule) return t("program.rule.none");
  const [kind, value] = Object.entries(rule)[0];
  const text = typeof value === "object" ? [value.name, value.args].filter(Boolean).join(" · ") : value;
  return `${t(`program.rule.${kind}`)}: ${text}`;
}

function ruleEditor(p) {
  const key = status.os === "windows" ? "windows" : "linux";
  const rule = p[key] ?? { exe_name: "" };
  const [kind, value] = Object.entries(rule)[0];
  const select = el("wa-select", { label: t("program.rule.kind"), value: kind }, ...RULE_KINDS.map((k) => el("wa-option", { value: k, textContent: t(`program.rule.${k}`) })));
  const input = el("wa-input", { label: t("program.rule.value"), value: typeof value === "object" ? value.name : value });
  const save = el("wa-button", { textContent: t("program.rule.save") });
  save.addEventListener("click", async () => {
    const v = input.value.trim();
    const next = select.value === "name" ? { name: { name: v } } : { [select.value]: v };
    try {
      await tuxhub.call("systems.programs.update", { id: p.id, [key]: next });
      showError(null);
      loadProgram(p.id);
    } catch (e) {
      showError(e);
    }
  });
  return el("div", { className: "wa-cluster rule-editor" }, select, input, save);
}

// Where a program keeps its files.
function foldersCard(p, folders) {
  const rows = folders.map((f) =>
    el(
      "div",
      { className: "item" },
      el("span", { className: "row-text" }, el("strong", { textContent: t(`folder.${f.kind}`) }), el("span", { className: "muted small folder-path", textContent: f.path })),
      folderButton(() => tuxhub.call("systems.programs.open_folder", { id: p.id, path: f.path })),
    ),
  );
  return el(
    "wa-card",
    { id: "program-folders" },
    el("div", { className: "wa-stack" }, el("h2", { textContent: t("folder.title") }), rows.length ? el("div", { className: "list" }, ...rows) : el("p", { className: "muted", textContent: t("folder.none") })),
  );
}

// "Always watch" and the most wanted rules. A rule keeps its program watched.
function rulesCard(p, subject) {
  const ruled = (auto.list ?? []).some((a) => JSON.stringify(a).includes(`"${p.id}"`) || a.subject === subject.page);
  const watch = el("wa-switch", { className: "setting", checked: Boolean(p.watched), disabled: ruled || subject.fixed }, t("program.watch"), el("span", { slot: "hint", textContent: t(subject.fixed ? "program.watch.fixed" : ruled ? "program.watch.ruled" : "program.watch.help") }));
  watch.addEventListener("change", async () => {
    try {
      const r = await tuxhub.call("systems.programs.watch", { id: p.id, on: watch.checked });
      location.hash = r.program ? `#programs/${r.program.id}` : "#programs";
    } catch (e) {
      watch.checked = !watch.checked;
      showError(e);
    }
  });
  return propertiesCard(subject, [watch, ...quickRules(subject)]);
}

// What a program sends and receives, now and today, and where to.
function networkCard(p, today, running) {
  const connButton = el("wa-button", { size: "s", appearance: "outlined", textContent: t("program.connections"), disabled: !running });
  const connBox = el("div", {});
  connButton.addEventListener("click", async () => {
    const r = await tuxhub.call("systems.programs.connections", { id: p.id }).catch(showError);
    if (!r) return;
    connBox.replaceChildren(
      r.connections.length
        ? el("dl", { className: "specs" }, ...r.connections.map((c) => el("div", { className: "spec-row" }, el("dt", { textContent: `${c.protocol.toUpperCase()} · ${c.state}` }), el("dd", { textContent: `${c.remote} (PID ${c.pid})` }))))
        : el("p", { className: "muted", textContent: t("program.connections.none") }),
    );
  });
  const parts = [el("div", { className: "wa-split" }, el("h2", { textContent: t("metric.net") }), connButton)];
  if (status.os === "windows") {
    parts.push(el("p", { className: "muted", textContent: t("program.net.windows") }));
  } else {
    const box = (metric, arrow) =>
      el(
        "div",
        { className: "net-value" },
        el("span", { className: "muted small", textContent: `${arrow} ${t(`metric.${metric}`)}` }),
        el("strong", { className: "tile-value", dataset: { flow: metric }, textContent: fmtMetric(metric, p.values[metric] ?? 0) }),
        today ? el("span", { className: "muted small", textContent: t("program.net.today", { size: fmtBytes(today[metric]) }) }) : "",
      );
    parts.push(el("div", { className: "net-values" }, box("rx", "↓"), box("tx", "↑")), el("p", { className: "muted small", textContent: t("program.net.tcp") }));
  }
  parts.push(connBox);
  return el("wa-card", { id: "program-net" }, el("div", { className: "wa-stack" }, ...parts));
}

function renderProgram() {
  const d = prog.detail;
  const box = $("program-detail");
  closeGraph();
  if (!d) return;
  if (!d.data) {
    box.replaceChildren(programBack(), el("p", { className: "muted", textContent: t("program.unknown") }));
    return;
  }
  const p = d.data.program;
  const running = p.state === "running";
  const start = el("wa-button", { variant: "brand", disabled: !p.command?.length || running }, el("wa-icon", { slot: "start", src: "icons/play.svg", ariaHidden: "true" }), t("program.start"));
  start.addEventListener("click", () => tuxhub.call("systems.programs.start", { id: p.id }).catch(showError));
  const stop = el("wa-button", { appearance: "outlined", disabled: p.live ? !canStop(p) : !running || p.foreign }, el("wa-icon", { slot: "start", src: "icons/square.svg", ariaHidden: "true" }), t("program.stop"));
  stop.addEventListener("click", () => askStop(p));
  const folder = el("wa-button", { appearance: "outlined", disabled: !d.data.location }, el("wa-icon", { slot: "start", src: "icons/folder-open.svg", ariaHidden: "true" }), t("folder.open"));
  folder.addEventListener("click", () => showProgram(p));
  const head = el(
    "div",
    { className: "detail-head program-head" },
    programIcon(p.icon),
    el("div", { className: "wa-stack wa-gap-3xs" }, el("h1", { textContent: p.name }), el("div", { className: "wa-cluster wa-gap-xs" }, stateBadge(p.state), el("span", { className: "muted small location", textContent: d.data.location ?? "" }))),
    el("div", { className: "wa-cluster head-actions" }, folder, p.live ? "" : start, stop),
  );
  const counted = (auto.list ?? []).some((a) => a.enabled && !a.error && a.while?.keep.some((k) => k.type === "network" && k.program === p.id));
  const noCount = status.os === "windows" ? "windows" : "property";
  d.item = {
    subject: p.subject,
    metrics: PROGRAM_METRICS,
    // Only counted with the helper and a network property.
    na: { ...(counted ? {} : { net: noCount, data: noCount }), ...(status.os === "windows" ? { rx: "windows", tx: "windows" } : {}) },
  };
  d.emptyNote = p.live ? "program.live.graph" : running ? "hardware.nodata" : "program.notrunning";
  const parts = [programBack(), head];
  if (p.state === "not-found") parts.push(el("wa-callout", { variant: "warning", textContent: t("program.notfound") }));
  if (p.foreign) parts.push(el("wa-callout", { variant: "neutral", textContent: t("program.foreign") }));
  parts.push(graphCard(d));
  const subject = { kind: "program", ref: p.id, page: `prog:${p.id}`, name: p.name, values: p.subject, fixed: Boolean(p.live && !p.can_watch) };
  parts.push(rulesCard(p, subject));
  parts.push(networkCard(p, d.data.today, running));
  parts.push(foldersCard(p, d.data.folders));

  const maxDay = Math.max(1, ...d.data.per_day.map((x) => x[1]));
  const days = el(
    "div",
    { className: "days" },
    ...d.data.per_day.map(([day, ms]) =>
      el(
        "div",
        { className: "day", title: fmtDuration(ms) },
        el("span", { className: "day-bar", style: `height: ${Math.round((ms / maxDay) * 100)}%` }),
        el("span", { className: "muted small", textContent: new Intl.DateTimeFormat(locale, { weekday: "short" }).format(new Date(day)) }),
      ),
    ),
  );
  const runs = d.data.runs.length
    ? el(
        "ul",
        { className: "events" },
        ...d.data.runs.slice(0, 10).map((r) =>
          el(
            "li",
            {},
            el("span", { className: "muted small", textContent: fmtTime(r.start) }),
            el("span", { textContent: r.end == null ? t("program.run.running") : `${fmtDuration(r.end - r.start)}${r.how === "service-stopped" ? ` (${t("program.run.unknownend")})` : ""}` }),
          ),
        ),
      )
    : el("p", { className: "muted", textContent: t("program.run.none") });
  if (!p.live) parts.push(el("wa-card", {}, el("div", { className: "wa-stack" }, el("h2", { textContent: t("program.history") }), days, runs)));

  // Processes grouped by name: many browsers run dozens of them.
  const groups = new Map();
  for (const x of d.data.processes) {
    const g = groups.get(x.name) ?? { pids: [], cpu: 0, ram: 0, foreign: false };
    g.pids.push(x.pid);
    g.cpu += x.cpu;
    g.ram += x.ram;
    g.foreign ||= !x.own;
    groups.set(x.name, g);
  }
  if ((auto.list ?? []).some((a) => a.enabled && a.while?.keep.some((k) => k.type === "capture_output" && k.program === p.id))) {
    const out = el("pre", { className: "output" });
    tuxhub.call("systems.programs.output", { id: p.id }).then((r) => (out.textContent = r.output || t("program.output.none"))).catch(showError);
    parts.push(el("wa-card", {}, el("div", { className: "wa-stack" }, el("h2", { textContent: t("program.output") }), out)));
  }
  const processes = [...groups].map(([name, g]) => ({
    key: g.pids.length > 1 ? `${name} × ${g.pids.length}` : `${name} (PID ${g.pids[0]})`,
    value: `${fmtMetric("cpu", g.cpu)} · ${fmtBytes(g.ram)}${g.foreign ? ` · ${t("program.foreign.short")}` : ""}`,
  }));
  const details = [
    { key: t("program.rule"), value: ruleText(p[status.os === "windows" ? "windows" : "linux"]) },
    ...(d.data.resolved && JSON.stringify(d.data.resolved) !== JSON.stringify(p.linux ?? p.windows) ? [{ key: t("program.resolved"), value: ruleText(d.data.resolved) }] : []),
    ...(p.command?.length ? [{ key: t("program.command"), value: p.command.join(" ") }] : []),
    ...(p.hub_key ? [{ key: "tuxhub", value: p.hub_key }] : []),
    ...processes,
  ];
  const table = el("dl", { className: "specs" }, ...details.map((x) => el("div", { className: "spec-row" }, el("dt", { textContent: x.key }), el("dd", { textContent: x.value }))));
  const remove = el("wa-button", { size: "s", variant: "danger", appearance: "outlined" }, el("wa-icon", { slot: "start", src: "icons/trash-2.svg", ariaHidden: "true" }), t("program.remove"));
  remove.addEventListener("click", () => {
    $("remove-name").textContent = p.name;
    $("remove-dialog").open = true;
  });
  parts.push(
    el(
      "wa-card",
      {},
      el(
        "div",
        { className: "wa-stack" },
        el("h2", { textContent: t("program.details") }),
        table,
        ...(p.live ? [] : [el("h3", { textContent: t("program.detection") }), el("p", { className: "muted small", textContent: t("program.detection.help") }), ruleEditor(p), el("div", { className: "wa-cluster" }, remove)]),
      ),
    ),
  );
  if (d.data.events?.length) parts.push(el("wa-card", {}, el("div", { className: "wa-stack" }, el("h2", { textContent: t("hardware.events") }), eventList(d.data.events))));
  box.replaceChildren(...parts.filter(Boolean));
  loadGraph(d);
}

function programBack() {
  return el("a", { href: "#programs", className: "back" }, el("wa-icon", { src: "icons/arrow-left.svg", ariaHidden: "true" }), el("span", { textContent: t("back") }));
}

$("remove-confirm").addEventListener("click", async () => {
  const id = prog.detail?.id;
  $("remove-dialog").open = false;
  if (!id) return;
  try {
    await tuxhub.call("systems.programs.remove", { id });
    location.hash = "#programs";
  } catch (e) {
    showError(e);
  }
});

async function loadProgram(id) {
  let data = null;
  try {
    data = await tuxhub.call("systems.programs.get", { id, offset_min: -new Date().getTimezoneOffset() });
  } catch {
    data = null;
  }
  const keep = prog.detail?.id === id ? prog.detail : null;
  prog.detail = { id, data, metric: keep?.metric ?? null, range: keep?.range ?? 60, chart: null };
  renderProgram();
}

async function loadPrograms(sub) {
  await loadActive();
  renderPrograms();
  if (sub) await loadProgram(sub);
  else {
    if (prog.detail) closeGraph();
    prog.detail = null;
  }
}

// Live values: the small graphs, and every two seconds what runs.
function onProgramSamples(s) {
  for (const node of document.querySelectorAll("#program-net [data-flow]")) {
    const v = s.values?.[prog.detail?.item?.subject]?.[node.dataset.flow];
    node.textContent = fmtMetric(node.dataset.flow, v ?? 0);
  }
  for (const p of prog.active ?? []) {
    const list = prog.spark.get(p.id) ?? [];
    list.push(s.values?.[p.subject]?.cpu ?? 0);
    if (list.length > 60) list.shift();
    prog.spark.set(p.id, list);
  }
  const [page, sub] = route();
  if (sub || !["overview", "programs"].includes(page) || Date.now() - prog.activeAt < 1900) return;
  const known = new Set((prog.active ?? []).map((p) => p.id));
  loadActive()
    .then(() => {
      for (const id of known) if (!prog.active.some((p) => p.id === id)) prog.spark.delete(id);
      if (page === "overview") renderOverview();
      else renderPrograms();
    })
    .catch(() => {});
}

tuxhub.on("programs-changed", () => {
  if (currentPage() === "programs") loadPrograms(route()[1]).catch(showError);
});
