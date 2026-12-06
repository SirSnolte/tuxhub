// Automations: the list, the editor and the ready-made properties on the
// pages of programs and hardware.

"use strict";

const auto = {
  list: null,
  // The open editor: { draft, isNew, dirty }.
  edit: null,
  // A property chosen on another page, opened as a new automation.
  draft: null,
};

const GIB = 1024 ** 3;

// Fields of each part; the form is built from them. A new entry starts
// with the values of `make`.
const PARTS = {
  triggers: {
    program: { make: () => ({ program: firstProgram(), event: "started" }), fields: ["program", "event"] },
    schedule: { make: () => ({ time: "08:00", days: [] }), fields: ["time", "days"] },
    threshold: { make: () => ({ subject: "cpu", metric: "usage", above: 90, for_s: 30 }), fields: ["limit", "for_s"] },
    login: { make: () => ({}), fields: [] },
    manual: { make: () => ({}), fields: [] },
  },
  conditions: {
    program_running: { make: () => ({ program: firstProgram() }), fields: ["program"] },
    time: { make: () => ({ from: "22:00", to: "06:00" }), fields: ["from", "to"] },
    weekday: { make: () => ({ days: [1, 2, 3, 4, 5] }), fields: ["days"] },
    value: { make: () => ({ subject: "cpu", metric: "usage", above: 90 }), fields: ["limit"] },
    any: { make: () => ({ of: [] }), fields: ["of"] },
    not: { make: () => ({ of: [] }), fields: ["of"] },
  },
  actions: {
    run_file: { make: () => ({ file: "", timeout_s: 300 }), fields: ["file", "timeout_s"] },
    notify: { make: () => ({ title: "Systems", text: "" }), fields: ["title", "text"] },
    start_program: { make: () => ({ program: firstProgram() }), fields: ["program"] },
    stop_program: { make: () => ({ program: firstProgram() }), fields: ["program"] },
    wait: { make: () => ({ seconds: 5 }), fields: ["seconds"] },
    log: { make: () => ({ text: "" }), fields: ["text"] },
  },
};

function firstProgram() {
  return prog.list?.[0]?.id ?? "";
}

function programName(id) {
  return prog.list?.find((p) => p.id === id)?.name ?? id;
}

// ------------------------------------------------------------- Properties

// Ready-made automations. `for` is the kind of page that offers them.
const PROPERTIES = [
  { id: "notify-start", for: ["program"], make: (s) => when(started(s), [{ type: "notify", title: s.name, text: t("property.notify-start.message") }]) },
  { id: "notify-exit", for: ["program"], make: (s) => when(exited(s), [{ type: "notify", title: s.name, text: t("property.notify-exit.message") }]) },
  { id: "run-after-start", for: ["program"], make: (s) => when(started(s), [{ type: "run_file", file: "", timeout_s: 300 }]) },
  { id: "run-on-exit", for: ["program"], make: (s) => when(exited(s), [{ type: "run_file", file: "", timeout_s: 300 }]) },
  { id: "companion", for: ["program"], make: (s) => when(started(s), [{ type: "start_program", program: otherProgram(s) }]) },
  { id: "close-others", for: ["program"], make: (s) => when(started(s), [{ type: "stop_program", program: otherProgram(s) }]) },
  { id: "usage-alert", for: ["program", "cpu", "gpu"], make: (s) => valueAlert(s, s.kind === "program" ? "cpu" : "usage", { above: s.kind === "program" ? 50 : 95 }, 60) },
  { id: "memory-alert", for: ["program", "ram"], make: (s) => valueAlert(s, s.kind === "program" ? "ram" : "used", { above: 8 * GIB }, 30) },
  { id: "temperature-alert", for: ["cpu", "gpu"], make: (s) => valueAlert(s, "temp", { above: 90 }, 10) },
  { id: "space-alert", for: ["partition"], make: (s) => valueAlert(s, "free", { below: 10 * GIB }, 0) },
];

const when = (triggers, actions) => ({ triggers, conditions: [], actions });
const started = (s) => [{ type: "program", program: s.ref, event: "started" }];
const exited = (s) => [{ type: "program", program: s.ref, event: "exited" }];
const otherProgram = (s) => prog.list?.find((p) => p.id !== s.ref)?.id ?? "";
const valueAlert = (s, metric, limit, for_s) =>
  when([{ type: "threshold", subject: s.values, metric, ...limit, for_s }], [{ type: "notify", title: s.name, text: t(`metric.${metric}`) }]);

// The card "Properties" of a page. `s`: { kind, ref, page, name, values, na }.
function propertiesCard(s) {
  const offered = PROPERTIES.filter((p) => p.for.includes(s.kind) && !(p.id === "temperature-alert" && s.na?.temp));
  const mine = (auto.list ?? []).filter((a) => a.subject === s.page);
  if (!offered.length && !mine.length) return "";
  const gallery = el("div", { className: "list", hidden: true });
  for (const p of offered) {
    const row = el("a", { href: "#automations/new" }, el("strong", { textContent: t(`property.${p.id}`) }), el("span", { className: "muted small", textContent: t(`property.${p.id}.help`) }));
    row.addEventListener("click", () => {
      auto.draft = { id: "", name: `${s.name}: ${t(`property.${p.id}`)}`, enabled: true, property: p.id, subject: s.page, mode: "single", when: p.make(s) };
    });
    gallery.append(row);
  }
  const add = el("wa-button", { size: "s", appearance: "outlined" }, el("wa-icon", { slot: "start", src: "icons/plus.svg", ariaHidden: "true" }), t("property.add"));
  add.addEventListener("click", () => (gallery.hidden = !gallery.hidden));
  return el(
    "wa-card",
    {},
    el(
      "div",
      { className: "wa-stack" },
      el("div", { className: "wa-split" }, el("h2", { textContent: t("hardware.properties") }), offered.length ? add : ""),
      gallery,
      mine.length ? el("div", { className: "list" }, ...mine.map(automationRow)) : el("p", { className: "muted", textContent: t("property.none") }),
    ),
  );
}

// ------------------------------------------------------------------- List

function automationRow(a) {
  const toggle = el("wa-switch", { checked: a.enabled, disabled: a.state === "invalid", title: t("automation.enabled") });
  toggle.setAttribute("aria-label", `${a.name}: ${t("automation.enabled")}`);
  toggle.addEventListener("change", () => saveAutomation({ ...plain(a), enabled: toggle.checked }));
  const problem = !["ok", "disabled"].includes(a.state);
  const last = a.last ? `${eventText(a.last)} · ${fmtTime(a.last.ts)}` : t("automation.never");
  const text = el("span", { className: "row-text" }, el("strong", { textContent: a.name ?? a.id }), el("span", { className: "muted small", textContent: a.reason ?? last }));
  const link = a.state === "invalid" ? el("span", { className: "row auto-link" }, text) : el("a", { className: "row auto-link", href: `#automations/${a.id}` }, text);
  const remove = el("wa-button", { size: "s", appearance: "plain", title: t("automation.delete") }, el("wa-icon", { src: "icons/trash-2.svg", label: t("automation.delete") }));
  remove.addEventListener("click", () => deleteAutomation(a.id));
  return el(
    "div",
    { className: "auto-row" },
    link,
    a.running ? el("wa-badge", { variant: "success", textContent: t("automation.running") }) : "",
    problem ? el("wa-badge", { variant: "warning", textContent: t(`automation.state.${a.state}`) }) : "",
    a.state === "invalid" ? remove : toggle,
  );
}

// The automation as it is stored, without what the list adds.
function plain({ state, running, last, reason, ...a }) {
  return a;
}

function renderAutomationList() {
  if (!auto.list) return;
  $("automations-empty").hidden = auto.list.length > 0;
  $("automations-list").replaceChildren(...auto.list.map(automationRow));
}

async function saveAutomation(a) {
  try {
    const r = await tuxhub.call("systems.automations.save", { automation: a });
    showError(null);
    return r;
  } catch (e) {
    showError(e);
    await loadAutomationList();
    return null;
  }
}

async function deleteAutomation(id) {
  await tuxhub.call("systems.automations.delete", { id }).catch(showError);
  location.hash = "#automations";
}

// ----------------------------------------------------------------- Editor

function select(label, options, value, onChange, multiple = false) {
  const node = el("wa-select", { label, multiple }, ...options.map(([v, text]) => el("wa-option", { value: String(v), textContent: text })));
  node.value = multiple ? value.map(String) : String(value);
  node.addEventListener("change", () => onChange(node.value));
  return node;
}

function input(label, type, value, onChange, props = {}) {
  const node = el("wa-input", { label, type, value: String(value), withoutSpinButtons: true, ...props });
  node.addEventListener("input", () => onChange(type === "number" ? Number(node.value) : node.value));
  return node;
}

// Every value an automation can compare: [subject, metric, label].
function measurable() {
  const out = [];
  for (const i of hw.overview?.items ?? []) {
    const metrics = { cpu: ["usage", "temp"], gpu: ["usage", "temp", "vram"], ram: ["used"], network: ["rx", "tx"], battery: ["level"] }[i.kind] ?? [];
    for (const m of metrics) if (!i.na?.[m]) out.push([i.subject, m, `${itemName(i)}: ${t(`metric.${m}`)}`]);
    for (const p of i.partitions ?? []) {
      const mount = specValue(p, "mount");
      if (mount) out.push([p.subject, "free", `${mount}: ${t("metric.free")}`]);
    }
  }
  for (const p of prog.list ?? []) for (const m of ["cpu", "ram", "gpu"]) out.push([p.subject, m, `${p.name}: ${t(`metric.${m}`)}`]);
  return out;
}

function limitFields(x, changed) {
  const options = measurable();
  if (!options.some(([s, m]) => s === x.subject && m === x.metric)) options.push([x.subject, x.metric, `${x.subject}: ${x.metric}`]);
  const unit = METRIC_UNITS[x.metric];
  const factor = unit === "bytes" ? GIB : unit === "rate" ? 1024 ** 2 : 1;
  const shown = { bytes: "GiB", rate: "MiB/s" }[unit] ?? unit ?? "";
  const side = x.below != null ? "below" : "above";
  const amount = input(t("field.amount"), "number", Math.round(((x[side] ?? 0) / factor) * 100) / 100, (v) => ((x[side] = v * factor), changed()));
  amount.append(el("span", { slot: "end", className: "muted", textContent: shown }));
  return [
    select(t("field.value"), options.map(([s, m, label]) => [`${s}|${m}`.replaceAll(" ", "_"), label]), `${x.subject}|${x.metric}`.replaceAll(" ", "_"), (v) => {
      const hit = options.find(([s, m]) => `${s}|${m}`.replaceAll(" ", "_") === v);
      if (!hit) return;
      [x.subject, x.metric] = hit;
      changed(true);
    }),
    select(t("field.side"), [["above", t("field.above")], ["below", t("field.below")]], side, (v) => {
      const old = x[side];
      delete x.above;
      delete x.below;
      x[v] = old;
      changed(true);
    }),
    amount,
  ];
}

// The file of an action: dropped onto the page or chosen with the button.
function fileField(x, changed) {
  const picker = el("input", { type: "file", hidden: true });
  const choose = el("wa-button", { size: "s", appearance: "outlined", textContent: t(x.file ? "file.replace" : "file.choose") });
  choose.addEventListener("click", () => picker.click());
  picker.addEventListener("change", async () => {
    const file = picker.files[0];
    if (!file) return;
    if (file.size > 700 * 1024) return showError(new Error(t("file.drop-large")));
    const url = await new Promise((done) => {
      const r = new FileReader();
      r.onload = () => done(r.result);
      r.readAsDataURL(file);
    });
    try {
      const r = await tuxhub.call("systems.files.add_data", { automation_id: draftId(), name: file.name, data: url.split(",")[1] ?? "" });
      x.file = r.files[0].name;
      showError(null);
      changed(true);
    } catch (e) {
      showError(new Error(t(e.message)));
    }
  });
  const test = el("wa-button", { size: "s", appearance: "outlined", textContent: t("file.test"), disabled: !x.file });
  test.addEventListener("click", async () => {
    await tuxhub.call("systems.files.test", { automation_id: draftId(), file: x.file }).catch(showError);
  });
  return el("div", { className: "file-drop" }, el("wa-icon", { src: "icons/upload.svg", ariaHidden: "true" }), el(x.file ? "strong" : "span", { textContent: x.file || t("file.drop") }), choose, test, picker);
}

function fields(x, names, changed) {
  const programs = (prog.list ?? []).map((p) => [p.id, p.name]);
  const set = (key) => (v) => ((x[key] = v), changed());
  const days = [1, 2, 3, 4, 5, 6, 0].map((d) => [d, new Intl.DateTimeFormat(locale, { weekday: "long", timeZone: "UTC" }).format(new Date(Date.UTC(2023, 0, 1 + d)))]);
  return names.flatMap((name) => {
    switch (name) {
      case "program":
        if (x.program && !programs.some(([id]) => id === x.program)) programs.push([x.program, x.program]);
        return [select(t("field.program"), programs, x.program, set("program"))];
      case "event":
        return [select(t("field.event"), [["started", t("event.program-started")], ["exited", t("event.program-exited")]], x.event, set("event"))];
      case "days":
        return [select(t("field.days"), days, x.days, (v) => ((x.days = v.map(Number)), changed()), true)];
      case "time":
      case "from":
      case "to":
        return [input(t(`field.${name}`), "time", x[name], (v) => ((x[name] = v.slice(0, 5)), changed()))];
      case "limit":
        return limitFields(x, changed);
      case "file":
        return [fileField(x, changed)];
      case "for_s":
      case "timeout_s":
      case "seconds":
        return [input(t(`field.${name}`), "number", x[name], set(name), { min: 0 })];
      case "of":
        return [partList("conditions", x.of, changed)];
      default:
        return [input(t(`field.${name}`), "text", x[name] ?? "", set(name))];
    }
  });
}

// A list of triggers, conditions or actions with their forms.
function partList(part, list, changed) {
  const rows = list.map((x, i) => {
    const remove = el("wa-button", { size: "s", appearance: "plain" }, el("wa-icon", { src: "icons/trash-2.svg", label: t("field.remove") }));
    remove.addEventListener("click", () => {
      list.splice(i, 1);
      changed(true);
    });
    return el("div", { className: "part" }, el("div", { className: "wa-split" }, el("strong", { textContent: t(`${part}.${x.type}`) }), remove), el("div", { className: "part-fields" }, ...fields(x, PARTS[part][x.type]?.fields ?? [], changed)));
  });
  const add = select(t(`${part}.add`), Object.keys(PARTS[part]).map((k) => [k, t(`${part}.${k}`)]), "", (type) => {
    if (!type) return;
    list.push({ type, ...PARTS[part][type].make() });
    changed(true);
  });
  return el("div", { className: "wa-stack wa-gap-s part-list" }, ...rows, add);
}

// The id of the open draft; a new one gets its id before its first file.
function draftId() {
  const d = auto.edit.draft;
  if (!d.id) {
    const base = d.name.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 40) || "automation";
    d.id = `${base}-${Date.now().toString(36)}`;
  }
  return d.id;
}

function renderEditor() {
  const e = auto.edit;
  const box = $("automation-detail");
  const back = el("a", { href: "#automations", className: "back" }, el("wa-icon", { src: "icons/arrow-left.svg", ariaHidden: "true" }), el("span", { textContent: t("back") }));
  if (!e) return box.replaceChildren(back, el("p", { className: "muted", textContent: t("automation.unknown") }));
  const d = e.draft;
  const save = el("wa-button", { variant: "brand", textContent: t("automation.save"), disabled: !e.dirty });
  const changed = (rebuild) => {
    e.dirty = true;
    save.disabled = false;
    if (rebuild) renderEditor();
  };
  save.addEventListener("click", async () => {
    draftId();
    const r = await saveAutomation(d);
    if (!r) return;
    Object.assign(e, { dirty: false, isNew: false });
    auto.draft = null;
    renderEditor();
    location.hash = `#automations/${d.id}`;
  });
  const run = el("wa-button", { appearance: "outlined", disabled: e.isNew || e.dirty }, el("wa-icon", { slot: "start", src: "icons/play.svg", ariaHidden: "true" }), t("automation.run"));
  run.addEventListener("click", () => tuxhub.call("systems.automations.run", { id: d.id }).catch(showError));
  const remove = el("wa-button", { variant: "danger", appearance: "outlined", textContent: t("automation.delete") });
  remove.addEventListener("click", () => deleteAutomation(d.id));
  const card = (title, help, ...content) => el("wa-card", {}, el("div", { className: "wa-stack" }, el("div", {}, el("h2", { textContent: t(title) }), el("p", { className: "muted small", textContent: t(help) })), ...content));
  box.replaceChildren(
    back,
    el("h1", { textContent: t(e.isNew ? "automation.new" : "automation.edit") }),
    card(
      "automation.general",
      "automation.general.help",
      input(t("automation.name"), "text", d.name, (v) => ((d.name = v), changed())),
      select(t("automation.mode"), ["single", "restart", "queued", "parallel"].map((m) => [m, t(`mode.${m}`)]), d.mode ?? "single", (v) => ((d.mode = v), changed())),
    ),
    card("automation.when", "automation.when.help", partList("triggers", d.when.triggers, changed)),
    card("automation.if", "automation.if.help", partList("conditions", (d.when.conditions ??= []), changed)),
    card("automation.then", "automation.then.help", partList("actions", d.when.actions, changed)),
    el("div", { className: "wa-cluster editor-actions" }, save, run, e.isNew ? "" : remove),
    el("div", { id: "automation-log" }),
  );
  renderAutomationLog();
}

// The last runs with the output of scripts.
async function renderAutomationLog() {
  const id = auto.edit?.draft.id;
  if (!id) return;
  const r = await tuxhub.call("systems.events.query", { subject: `auto:${id}`, limit: 20 }).catch(() => null);
  if (!r?.events.length || !$("automation-log")) return;
  const rows = r.events.map((e) =>
    el("li", {}, el("span", { className: "muted small", textContent: fmtTime(e.ts) }), el("span", {}, el("span", { textContent: eventText(e) }), e.data?.output ? el("pre", { className: "output", textContent: e.data.output }) : "")),
  );
  $("automation-log").replaceChildren(el("wa-card", {}, el("div", { className: "wa-stack" }, el("h2", { textContent: t("hardware.events") }), el("ul", { className: "events" }, ...rows))));
}

// --------------------------------------------------------------- Loading

async function loadAutomationList() {
  auto.list = (await tuxhub.call("systems.automations.list")).automations;
  renderAutomationList();
}

async function loadAutomations(sub) {
  await loadAutomationList();
  if (!sub) {
    auto.edit = null;
    return;
  }
  // Unsaved changes survive updates from the service.
  if (auto.edit && (auto.edit.draft.id === sub || (sub === "new" && auto.edit.isNew && !auto.draft))) return renderAutomationLog();
  if (!prog.list) await loadPrograms(null);
  if (!hw.overview) await loadOverview();
  if (sub === "new") {
    const draft = auto.draft ?? { id: "", name: t("automation.new"), enabled: true, mode: "single", when: { triggers: [], conditions: [], actions: [] } };
    auto.draft = null;
    auto.edit = { draft, isNew: true, dirty: true };
  } else {
    const a = auto.list.find((x) => x.id === sub && x.state !== "invalid");
    auto.edit = a ? { draft: structuredClone(plain(a)), isNew: false, dirty: false } : null;
  }
  renderEditor();
}

tuxhub.on("automations-changed", async () => {
  await loadAutomationList().catch(() => {});
  if (currentPage() === "automations" && auto.edit) renderAutomationLog();
});

// Dropped files: into the first action without a file, or a new one.
tuxhub.on("files-dropped", async ({ paths }) => {
  const e = auto.edit;
  if (currentPage() !== "automations" || !e || !paths?.length) return;
  try {
    const r = await tuxhub.call("systems.files.add", { automation_id: draftId(), paths });
    const actions = e.draft.when.actions;
    for (const f of r.files) {
      const open = actions.find((a) => a.type === "run_file" && !a.file);
      if (open) open.file = f.name;
      else actions.push({ type: "run_file", file: f.name, timeout_s: 300 });
    }
    if (r.programs.length) await loadPrograms(null);
    for (const program of r.programs) actions.push({ type: "start_program", program });
    e.dirty = true;
    showError(null);
    renderEditor();
  } catch (err) {
    showError(new Error(t(err.message)));
  }
});
