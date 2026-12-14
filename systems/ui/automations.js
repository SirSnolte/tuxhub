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
    network: { make: () => ({ connected: true }), fields: ["connected"] },
    connection: { make: () => ({ program: firstProgram() }), fields: ["program"] },
    idle: { make: () => ({ minutes: 10 }), fields: ["minutes"] },
    background: { make: () => ({ program: firstProgram(), minutes: 30, max_cpu: 1 }), fields: ["program", "minutes", "max_cpu"], focus: true },
    tool: { make: () => ({ tool: "push-to-mute", on: true }), fields: ["tool", "on"], linux: true },
    login: { make: () => ({}), fields: [] },
    manual: { make: () => ({}), fields: [] },
  },
  conditions: {
    program_running: { make: () => ({ program: firstProgram() }), fields: ["program"] },
    time: { make: () => ({ from: "22:00", to: "06:00" }), fields: ["from", "to"] },
    weekday: { make: () => ({ days: [1, 2, 3, 4, 5] }), fields: ["days"] },
    value: { make: () => ({ subject: "cpu", metric: "usage", above: 90 }), fields: ["limit"] },
    battery: { make: () => ({}), fields: [] },
    online: { make: () => ({}), fields: [] },
    any: { make: () => ({ of: [] }), fields: ["of"] },
    not: { make: () => ({ of: [] }), fields: ["of"] },
  },
  actions: {
    run_file: { make: () => ({ file: "", timeout_s: 300 }), fields: ["file", "timeout_s", "required"] },
    notify: { make: () => ({ title: "Systems", text: "" }), fields: ["title", "text"] },
    start_program: { make: () => ({ program: firstProgram() }), fields: ["program"] },
    stop_program: { make: () => ({ program: firstProgram() }), fields: ["program"] },
    wait: { make: () => ({ seconds: 5 }), fields: ["seconds"] },
    log: { make: () => ({ text: "" }), fields: ["text"] },
    fan_profile: { make: () => ({ name: "quiet" }), fields: ["fan_profile"], linux: true },
  },
  keep: {
    network: { make: () => ({ program: firstProgram(), mode: "block" }), fields: ["program", "net"] },
    block_start: { make: () => ({ program: firstProgram() }), fields: ["program"] },
    time_limit: { make: () => ({ program: firstProgram(), minutes: 120, per_run: false }), fields: ["program", "minutes", "per_run"] },
    ram_limit: { make: () => ({ program: firstProgram(), bytes: 4 * GIB }), fields: ["program", "bytes"] },
    cpu_limit: { make: () => ({ program: firstProgram(), percent: 50 }), fields: ["program", "percent"] },
    cpu_cores: { make: () => ({ program: firstProgram(), cores: [0] }), fields: ["program", "cores"] },
    priority: { make: () => ({ program: firstProgram(), level: "below_normal" }), fields: ["program", "level"] },
    single_instance: { make: () => ({ program: firstProgram() }), fields: ["program"] },
    keep_awake: { make: () => ({}), fields: [] },
    power_profile: { make: () => ({ profile: "performance" }), fields: ["profile"] },
    do_not_disturb: { make: () => ({}), fields: [], linux: true },
    tool: { make: () => ({ tool: "push-to-mute" }), fields: ["tool"], linux: true },
    capture_output: { make: () => ({ program: firstProgram() }), fields: ["program"] },
    pin: { make: () => ({ program: firstProgram() }), fields: ["program"] },
    ping: { make: () => ({ host: "" }), fields: ["host"] },
    fan_profile: { make: () => ({ name: "game" }), fields: ["fan_profile"], linux: true },
  },
};

// Parts this system offers.
function partTypes(part) {
  return Object.keys(PARTS[part]).filter((k) => (status.focus || !PARTS[part][k].focus) && (status.os !== "windows" || !(PARTS[part][k].linux)));
}

function firstProgram() {
  return prog.list?.[0]?.id ?? "";
}

function programName(id) {
  return allPrograms().find((p) => p.id === id)?.name ?? id;
}

// ------------------------------------------------------------- Properties

// Ready-made automations. `for` is the kind of page that offers them.
const PROPERTIES = [
  { id: "notify-start", for: ["program"], make: (s) => when(started(s), [{ type: "notify", title: s.name, text: t("property.notify-start.message") }]) },
  { id: "notify-exit", for: ["program"], make: (s) => when(exited(s), [{ type: "notify", title: s.name, text: t("property.notify-exit.message") }]) },
  { id: "run-after-start", for: ["program"], make: (s) => when(started(s), [{ type: "run_file", file: "", timeout_s: 300 }]) },
  { id: "run-on-exit", for: ["program"], make: (s) => when(exited(s), [{ type: "run_file", file: "", timeout_s: 300 }]) },
  { id: "run-before-start", for: ["program"], make: (s) => when([{ type: "program", program: s.ref, event: "before_start" }], [{ type: "run_file", file: "", timeout_s: 30 }]) },
  { id: "run-on-crash", for: ["program"], make: (s) => when([{ type: "program", program: s.ref, event: "crashed" }], [{ type: "run_file", file: "", timeout_s: 300 }]) },
  { id: "restart-crash", for: ["program"], make: (s) => when([{ type: "program", program: s.ref, event: "crashed" }], [{ type: "wait", seconds: 3 }, { type: "start_program", program: s.ref }]) },
  { id: "start-login", for: ["program"], make: (s) => when([{ type: "login" }], [{ type: "start_program", program: s.ref }]) },
  { id: "close-idle", for: ["program"], make: (s) => when([status.focus ? { type: "background", program: s.ref, minutes: 30, max_cpu: 1 } : { type: "threshold", subject: s.values, metric: "cpu", below: 0.5, for_s: 1800 }], [{ type: "stop_program", program: s.ref }]) },
  { id: "connection-alert", for: ["program"], make: (s) => when([{ type: "connection", program: s.ref }], [{ type: "notify", title: s.name, text: t("triggers.connection") }]) },
  { id: "block-internet", for: ["program"], make: (s) => hold([{ type: "network", program: s.ref, mode: "block" }]) },
  { id: "home-network", for: ["program"], make: (s) => hold([{ type: "network", program: s.ref, mode: "lan" }]) },
  { id: "data-usage", for: ["program"], linux: true, make: (s) => hold([{ type: "network", program: s.ref, mode: "count" }]) },
  { id: "time-limit", for: ["program"], make: (s) => hold([{ type: "time_limit", program: s.ref, minutes: 120, per_run: false }]) },
  { id: "allowed-hours", for: ["program"], make: (s) => hold([{ type: "block_start", program: s.ref }], [{ type: "not", of: [{ type: "time", from: "08:00", to: "22:00" }] }]) },
  { id: "block-start", for: ["program"], make: (s) => hold([{ type: "block_start", program: s.ref }]) },
  { id: "ram-limit", for: ["program"], make: (s) => hold([{ type: "ram_limit", program: s.ref, bytes: 4 * GIB }]) },
  { id: "cpu-limit", for: ["program"], make: (s) => hold([{ type: "cpu_limit", program: s.ref, percent: 50 }]) },
  { id: "cpu-cores", for: ["program"], make: (s) => hold([{ type: "cpu_cores", program: s.ref, cores: [0, 1] }]) },
  { id: "priority", for: ["program"], make: (s) => hold([{ type: "priority", program: s.ref, level: "below_normal" }]) },
  { id: "single-instance", for: ["program"], make: (s) => hold([{ type: "single_instance", program: s.ref }]) },
  { id: "keep-awake", for: ["program"], make: (s) => hold([{ type: "keep_awake" }], running(s)) },
  { id: "power-profile", for: ["program", "cpu", "battery"], make: (s) => hold([{ type: "power_profile", profile: "performance" }], s.kind === "program" ? running(s) : []) },
  { id: "fan-profile", for: ["program"], linux: true, make: (s) => hold([{ type: "fan_profile", name: "game" }], running(s)) },
  { id: "do-not-disturb", for: ["program"], linux: true, make: (s) => hold([{ type: "do_not_disturb" }], running(s)) },
  { id: "tool", for: ["program"], linux: true, make: (s) => hold([{ type: "tool", tool: "push-to-mute" }], running(s)) },
  { id: "capture-output", for: ["program"], make: (s) => hold([{ type: "capture_output", program: s.ref }]) },
  { id: "pin", for: ["program"], make: (s) => hold([{ type: "pin", program: s.ref }]) },
  { id: "ping", for: ["network"], make: () => hold([{ type: "ping", host: "" }]) },
  { id: "companion", for: ["program"], make: (s) => when(started(s), [{ type: "start_program", program: otherProgram(s) }]) },
  { id: "close-others", for: ["program"], make: (s) => when(started(s), [{ type: "stop_program", program: otherProgram(s) }]) },
  { id: "usage-alert", for: ["program", "cpu", "gpu"], make: (s) => valueAlert(s, s.kind === "program" ? "cpu" : "usage", { above: s.kind === "program" ? 50 : 95 }, 60) },
  { id: "memory-alert", for: ["program", "ram"], make: (s) => valueAlert(s, s.kind === "program" ? "ram" : "used", { above: 8 * GIB }, 30) },
  { id: "temperature-alert", for: ["cpu", "gpu"], make: (s) => valueAlert(s, "temp", { above: 90 }, 10) },
  { id: "space-alert", for: ["partition"], make: (s) => valueAlert(s, "free", { below: 10 * GIB }, 0) },
];

const when = (triggers, actions) => ({ triggers, conditions: [], actions });
const hold = (keep, conditions = []) => ({ hold: { conditions, keep } });
const running = (s) => [{ type: "program_running", program: s.ref }];
const started = (s) => [{ type: "program", program: s.ref, event: "started" }];
const exited = (s) => [{ type: "program", program: s.ref, event: "exited" }];
const otherProgram = (s) => prog.list?.find((p) => p.id !== s.ref)?.id ?? "";
const valueAlert = (s, metric, limit, for_s) =>
  when([{ type: "threshold", subject: s.values, metric, ...limit, for_s }], [{ type: "notify", title: s.name, text: t(`metric.${metric}`) }]);

// The rules most people want, as switches on the page of a program.
const QUICK = ["block-internet", "ram-limit", "time-limit", "run-before-start"];

function propertyDraft(p, s) {
  return { id: "", name: `${s.name}: ${t(`property.${p.id}`)}`, enabled: true, property: p.id, subject: s.page, mode: "single", ...rule(p.make(s)) };
}

// Switching one on uses the existing rule, or makes one; those with a value
// or a file open the editor first.
function quickRules(s) {
  return QUICK.map((id) => {
    const p = PROPERTIES.find((x) => x.id === id);
    const mine = (auto.list ?? []).filter((a) => a.subject === s.page && a.property === id && a.state !== "invalid");
    const problem = mine.find((a) => a.enabled && a.error)?.error;
    const hint = problem === "needs-helper" ? t("na.helper") : problem ?? t(`property.${id}.help`);
    const toggle = el("wa-switch", { className: "setting", checked: mine.some((a) => a.enabled), disabled: Boolean(s.fixed) && !mine.length }, t(`property.${id}`), el("span", { slot: "hint", className: problem ? "error" : "", textContent: hint }));
    toggle.addEventListener("change", async () => {
      if (mine.length) {
        for (const a of mine) await saveAutomation({ ...plain(a), enabled: toggle.checked });
        return;
      }
      auto.draft = propertyDraft(p, s);
      if (id !== "block-internet") {
        location.hash = "#automations/new";
        return;
      }
      const draft = auto.draft;
      auto.draft = null;
      draft.id = newAutomationId(draft.name);
      if (!(await saveAutomation(draft))) toggle.checked = false;
      else if (draft.subject !== s.page) location.hash = `#programs/${draft.subject.slice(5)}`;
    });
    const edit = mine.length ? el("wa-button", { href: `#automations/${mine[0].id}`, appearance: "plain", title: t("automation.edit") }, el("wa-icon", { src: "icons/settings.svg", label: `${t(`property.${id}`)}: ${t("automation.edit")}` })) : "";
    return el("div", { className: "quick-rule" }, toggle, edit);
  });
}

// The card "Properties" of a page. `s`: { kind, ref, page, name, values, na }.
// `top`: switches above the list, which then leaves out the quick rules.
function propertiesCard(s, top = null) {
  const offered = PROPERTIES.filter((p) => p.for.includes(s.kind) && !(status.os === "windows" && p.linux) && !(p.id === "temperature-alert" && s.na?.temp) && !s.fixed && !(top && QUICK.includes(p.id)));
  const mine = (auto.list ?? []).filter((a) => a.subject === s.page && !(top && QUICK.includes(a.property) && a.state !== "invalid"));
  if (!offered.length && !mine.length && !top) return "";
  const gallery = el("div", { className: "list", hidden: true });
  for (const p of offered) {
    const row = el("a", { href: "#automations/new" }, el("strong", { textContent: t(`property.${p.id}`) }), el("span", { className: "muted small", textContent: t(`property.${p.id}.help`) }));
    row.addEventListener("click", () => {
      auto.draft = propertyDraft(p, s);
    });
    gallery.append(row);
  }
  const add = el("wa-button", { size: "s", appearance: "outlined" }, el("wa-icon", { slot: "start", src: "icons/plus.svg", ariaHidden: "true" }), t(top ? "program.rules.more" : "property.add"));
  add.addEventListener("click", () => reveal(gallery, gallery.hidden));
  return el(
    "wa-card",
    {},
    el(
      "div",
      { className: "wa-stack" },
      el("div", { className: "wa-split" }, el("h2", { textContent: t(top ? "program.rules" : "hardware.properties") }), offered.length ? add : ""),
      gallery,
      top ? el("div", {}, ...top) : "",
      top && !mine.length ? "" : mine.length ? el("div", { className: "list" }, ...mine.map(automationRow)) : el("p", { className: "muted", textContent: t("property.none") }),
    ),
  );
}

// The rule of a template as it is stored.
function rule(r) {
  return r.hold ? { while: r.hold } : { when: r };
}

// ------------------------------------------------------------------- List

function automationRow(a) {
  const toggle = el("wa-switch", { checked: a.enabled, disabled: a.state === "invalid", title: t("automation.enabled") });
  toggle.setAttribute("aria-label", `${a.name}: ${t("automation.enabled")}`);
  toggle.addEventListener("change", () => saveAutomation({ ...plain(a), enabled: toggle.checked }));
  const problem = !["ok", "disabled"].includes(a.state);
  const error = a.error === "needs-helper" ? t("na.helper") : a.error;
  const last = error ? error : a.no_entry ? t("automation.noentry") : a.while ? t(a.active ? "automation.holds" : "automation.waits") : a.last ? `${eventText(a.last)} · ${fmtTime(a.last.ts)}` : t("automation.never");
  const text = el("span", { className: "row-text" }, el("strong", { textContent: a.name ?? a.id }), el("span", { className: "muted small", textContent: a.reason ?? last }));
  const link = a.state === "invalid" ? el("span", { className: "row auto-link" }, text) : el("a", { className: "row auto-link", href: `#automations/${a.id}` }, text);
  const remove = el("wa-button", { size: "s", appearance: "plain", title: t("automation.delete") }, el("wa-icon", { src: "icons/trash-2.svg", label: t("automation.delete") }));
  remove.addEventListener("click", () => deleteAutomation(a.id));
  return el(
    "div",
    { className: "auto-row", dataset: { key: a.id } },
    link,
    a.running ? el("wa-badge", { variant: "success", textContent: t("automation.running") }) : "",
    a.active ? el("wa-badge", { variant: "success", textContent: t("automation.active") }) : "",
    a.conflict ? el("wa-badge", { variant: "warning", title: t("automation.conflict.help"), textContent: t("automation.conflict") }) : "",
    error ? el("wa-badge", { variant: "danger", textContent: t("automation.error") }) : "",
    problem ? el("wa-badge", { variant: "warning", textContent: t(`automation.state.${a.state}`) }) : "",
    a.state === "invalid" ? remove : toggle,
  );
}

// The automation as it is stored, without what the list adds.
function plain({ state, running, last, reason, active, conflict, error, no_entry, ...a }) {
  return a;
}

function renderAutomationList() {
  if (!auto.list) return;
  $("automations-empty").hidden = auto.list.length > 0;
  document.querySelector(".lead").hidden = !auto.list.length;
  const rows = auto.list.map((a) => {
    const row = automationRow(a);
    if (a.state === "invalid" || auto.list.length < 2) return row;
    // Order decides conflicts: drag, or the arrow keys on the handle.
    const handle = el("wa-button", { size: "s", appearance: "plain", className: "handle", title: t("automation.move") }, el("wa-icon", { src: "icons/grip-vertical.svg", label: t("automation.move") }));
    handle.addEventListener("keydown", (e) => {
      const by = { ArrowUp: -1, ArrowDown: 1 }[e.key];
      if (!by) return;
      e.preventDefault();
      moveAutomation(a.id, auto.list.indexOf(a) + by);
    });
    handle.addEventListener("pointerdown", (e) => dragAutomation(e, row, a.id));
    row.prepend(handle);
    return row;
  });
  if (!auto.dragging) morph($("automations-list"), () => $("automations-list").replaceChildren(...rows));
}

async function moveAutomation(id, to) {
  const ids = auto.list.filter((a) => a.state !== "invalid").map((a) => a.id);
  const from = ids.indexOf(id);
  if (to < 0 || to >= ids.length || to === from) return renderAutomationList();
  ids.splice(to, 0, ...ids.splice(from, 1));
  await tuxhub.call("systems.automations.reorder", { ids }).catch(showError);
  await loadAutomationList();
  document.querySelectorAll("#automations-list .handle")[to]?.focus();
}

// Moves a row with the pointer. (Native drag and drop is taken by the
// window, which receives dropped files.)
function dragAutomation(down, row, id) {
  down.preventDefault();
  auto.dragging = true;
  row.classList.add("dragging");
  const list = row.parentElement;
  const move = (e) => {
    const over = [...list.children].find((r) => r !== row && e.clientY >= r.getBoundingClientRect().top && e.clientY <= r.getBoundingClientRect().bottom);
    if (!over) return;
    const after = [...list.children].indexOf(over) > [...list.children].indexOf(row);
    over[after ? "after" : "before"](row);
  };
  const up = () => {
    window.removeEventListener("pointermove", move);
    auto.dragging = false;
    row.classList.remove("dragging");
    moveAutomation(id, [...list.children].indexOf(row));
  };
  window.addEventListener("pointermove", move);
  window.addEventListener("pointerup", up, { once: true });
  window.addEventListener("pointercancel", up, { once: true });
}

// A rule for a running program that is not watched yet: watches it and puts
// its new id into the rule.
async function watchForRule(a) {
  const id = JSON.stringify(a).match(/live:[\w.:-]+/)?.[0];
  if (!id) return;
  const { program } = await tuxhub.call("systems.programs.watch", { id });
  const subject = `prog:${program.id}`;
  const next = JSON.parse(JSON.stringify(a), (key, v) => {
    if (v === `prog:${id}` || (key === "subject" && v === id)) return subject;
    return v === id ? program.id : v;
  });
  Object.assign(a, next);
  prog.list = (await tuxhub.call("systems.programs.list")).programs;
}

async function saveAutomation(a) {
  try {
    await watchForRule(a);
    const r = await tuxhub.call("systems.automations.save", { automation: a });
    showError(null);
    if (a.enabled && a.while?.keep.some((k) => k.type === "network")) offerHelper();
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
        if (x.program && !programs.some(([id]) => id === x.program)) programs.push([x.program, programName(x.program)]);
        return [select(t("field.program"), programs, x.program, set("program"))];
      case "event":
        return [select(t("field.event"), ["before_start", "started", "exited", "crashed"].map((e) => [e, t(`when.${e}`)]), x.event, set("event"))];
      case "connected":
        return [select(t("field.event"), [["true", t("when.online")], ["false", t("when.offline")]], x.connected, (v) => ((x.connected = v === "true"), changed()))];
      case "on":
        return [select(t("field.event"), [["true", t("when.on")], ["false", t("when.off")]], x.on, (v) => ((x.on = v === "true"), changed()))];
      case "max_cpu":
        return [input(t("field.max_cpu"), "number", x.max_cpu, set("max_cpu"), { min: 0, step: "any" })];
      case "net":
        return [select(t("field.net"), ["block", "lan", "count"].filter((m) => status.os !== "windows" || m !== "count").map((m) => [m, t(`net.${m}`)]), x.mode, set("mode"))];
      case "level":
        return [select(t("field.level"), ["low", "below_normal", "above_normal", "high"].map((l) => [l, t(`level.${l}`)]), x.level, set("level"))];
      case "profile":
        return [select(t("field.profile"), ["power-saver", "performance"].map((p) => [p, t(`profile.${p}`)]), x.profile, set("profile"))];
      case "fan_profile": {
        const list = (fan.data?.config.profiles ?? FAN_PROFILES.map((id) => ({ id }))).map((p) => [p.id, fanProfileName(p)]);
        if (x.name && !list.some(([id]) => id === x.name)) list.push([x.name, x.name]);
        return [select(t("field.fan_profile"), list, x.name, set("name"))];
      }
      case "required":
      case "per_run": {
        if (name === "required" && !auto.edit.draft.when?.triggers.some((y) => y.event === "before_start")) return [];
        const s = el("wa-switch", { checked: Boolean(x[name]), textContent: t(`field.${name}`) });
        s.addEventListener("change", () => ((x[name] = s.checked), changed()));
        return [s];
      }
      case "cores": {
        const count = hw.overview?.items.find((i) => i.kind === "cpu")?.specs.find((s) => s.key === "threads")?.value ?? 1;
        return [select(t("field.cores"), Array.from({ length: count }, (_, i) => [i, String(i)]), x.cores, (v) => ((x.cores = v.map(Number)), changed()), true)];
      }
      case "bytes": {
        // Edge case 14: say so when the program already uses more.
        const used = latest(`prog:${x.program}`, "ram");
        const amount = input(t("field.amount"), "number", Math.round((x.bytes / GIB) * 100) / 100, (v) => ((x.bytes = Math.round(v * GIB)), changed()));
        amount.append(el("span", { slot: "end", className: "muted", textContent: "GiB" }));
        return used > x.bytes ? [amount, el("wa-callout", { variant: "warning", className: "wide", textContent: t("keep.ram_limit.over", { used: fmtBytes(used) }) })] : [amount];
      }
      case "minutes":
      case "percent":
        return [input(t(`field.${name}`), "number", x[name], set(name), { min: 1 })];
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
  const add = select(t(`${part}.add`), partTypes(part).map((k) => [k, t(`${part}.${k}`)]), "", (type) => {
    if (!type) return;
    list.push({ type, ...PARTS[part][type].make() });
    changed(true);
  });
  return el("div", { className: "wa-stack wa-gap-s part-list" }, ...rows, add);
}

// The id of the open draft; a new one gets its id before its first file.
function newAutomationId(name) {
  const base = name.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "").slice(0, 40) || "automation";
  return `${base}-${Date.now().toString(36)}`;
}

function draftId() {
  const d = auto.edit.draft;
  d.id ||= newAutomationId(d.name);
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
  const kind = d.while ? "while" : "when";
  const kindPicker = radioGroup(t("automation.kind"), ["when", "while"].map((k) => [k, t(`automation.kind.${k}`)]), kind, (k) => {
    if (k === "while") Object.assign(d, { when: undefined, while: { conditions: [], keep: [] } });
    else Object.assign(d, { while: undefined, when: { triggers: [], conditions: [], actions: [] } });
    changed(true);
  });
  const parts = d.while
    ? [card("automation.while", "automation.while.help", partList("conditions", (d.while.conditions ??= []), changed)), card("automation.keep", "automation.keep.help", partList("keep", d.while.keep, changed))]
    : [
        card("automation.when", "automation.when.help", partList("triggers", d.when.triggers, changed)),
        card("automation.if", "automation.if.help", partList("conditions", (d.when.conditions ??= []), changed)),
        card("automation.then", "automation.then.help", partList("actions", d.when.actions, changed)),
      ];
  box.replaceChildren(
    back,
    el("h1", { textContent: t(e.isNew ? "automation.new" : "automation.edit") }),
    card(
      "automation.general",
      "automation.general.help",
      input(t("automation.name"), "text", d.name, (v) => ((d.name = v), changed())),
      e.isNew ? kindPicker : "",
      d.while ? "" : select(t("automation.mode"), ["single", "restart", "queued", "parallel"].map((m) => [m, t(`mode.${m}`)]), d.mode ?? "single", (v) => ((d.mode = v), changed())),
    ),
    ...parts,
    el("div", { className: "wa-cluster editor-actions" }, save, d.while ? "" : run, e.isNew ? "" : remove),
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

// ----------------------------------------------------------------- Helper

// Explains the helper when a rule needs it; never asks for rights before.
async function offerHelper() {
  const s = await tuxhub.call("systems.helper.status").catch(() => null);
  if (s && ["missing", "outdated"].includes(s.state)) $("helper-dialog").open = true;
}

$("helper-setup").addEventListener("click", () => {
  $("helper-dialog").open = false;
  tuxhub.call("systems.helper.setup").catch(showError);
});
tuxhub.on("helper-changed", (s) => {
  showError(realError(s.failed) ? new Error(t("helper.failed", { error: s.failed })) : null);
  renderHelper();
  loadAutomationList().catch(() => {});
});

// The helper on the settings page: state, set up, remove.
async function renderHelper() {
  const s = await tuxhub.call("systems.helper.status").catch(() => null);
  if (!s) return;
  $("helper-state").textContent = t(`helper.state.${s.state}`);
  const ready = s.state === "ready";
  const b = el("wa-button", { appearance: "outlined", textContent: t(ready ? "helper.remove" : "helper.setup") });
  b.addEventListener("click", () => (ready ? tuxhub.call("systems.helper.remove").catch(showError) : ($("helper-dialog").open = true)));
  $("helper-button").replaceChildren(b);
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
  // Names of the fan profiles for "fan profile".
  if (!fan.data) fan.data = await tuxhub.call("systems.fans.get").catch(() => null);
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
  if (currentPage() !== "automations" || !e?.draft.when || !paths?.length) return;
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
