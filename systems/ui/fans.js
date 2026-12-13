// Fans tab: every fan and pump with live values, the temperature sources,
// groups, curves, who controls each fan, its fine tuning and the safety
// limits. `#fans` is the overview, `#fans/fan/<id>` one fan,
// `#fans/curve/<id>` one curve (fan-curves.js). The root service controls;
// this page asks the service of the user once a second while visible.

"use strict";

const fan = { data: null, setup: null, timer: null, sub: null, shape: "" };

const SOURCE_ICONS = { cpu: "cpu", gpu: "monitor", water: "droplet", board: "circuit-board" };
const DEVICE_ORDER = ["board", "cooler", "gpu", "cpu", "drive", "memory", "other"];
const DANGER = new Set(["emergency", "sensor_failed", "stopped"]);
const TUNING = [
  ["min", 0, 100, "%"],
  ["max", 0, 100, "%"],
  ["start", 0, 100, "%"],
  ["stop_below", 0, 100, "%"],
  ["offset", -100, 100, "%"],
  ["up", 1, 100, "%/s"],
  ["down", 1, 100, "%/s"],
];
const TUNING_DEFAULT = { min: 20, max: 100, start: 30, stop_below: 0, offset: 0, up: 10, down: 5, allow_off: false, offset_above_start: false };

// Profiles Systems comes with; their names are translated as long as the
// user did not rename them.
const FAN_PROFILES = ["quiet", "balanced", "game", "full"];
const FAN_PROFILE_NAMES = { quiet: "Quiet", balanced: "Balanced", game: "Game", full: "Full speed" };

function fanProfileName(p) {
  if (FAN_PROFILES.includes(p.id) && (!p.name || p.name === FAN_PROFILE_NAMES[p.id])) return t(`fans.profile.${p.id}`);
  return p.name;
}

function fanConfig() {
  return fan.data?.config ?? { fans: {}, groups: [], curves: [], profiles: [], profile: "", safety: {} };
}

// The own setting; without one, what the header name says (like the fan
// service: "Pump" is a pump, "CPU" cools the processor).
function fanEntry(id) {
  const own = fanConfig().fans[id];
  if (own) return own;
  const header = (fan.data?.fans ?? []).find((f) => f.id === id)?.header?.toLowerCase() ?? "";
  return { kind: header.includes("pump") ? "pump" : "fan", cpu: header.includes("cpu"), off_confirmed: false, tuning: { ...TUNING_DEFAULT } };
}

function activeProfile() {
  const c = fanConfig();
  return c.profiles.find((p) => p.id === c.profile) ?? null;
}

function fanServiceRunning() {
  return fan.data?.service === "running";
}

// The own name, else the label of the driver; plain channel names like
// `pwm1` become "Graphics card fan 1".
function fanName(f) {
  const own = fanConfig().fans[f.id]?.name;
  if (own) return own;
  const m = /^(?:pwm|fan)(\d+)$/.exec(f.header);
  return m ? t(`fans.default.${f.device}`, { n: m[1] }) : f.header;
}

function isPump(f) {
  const e = fanConfig().fans[f.id];
  return e ? e.kind === "pump" : f.pump;
}

function fmtRpm(rpm) {
  return rpm == null ? "–" : t("fans.rpm", { n: numberFormat(0).format(rpm) });
}

function fmtTemp(c) {
  return c == null ? "–" : `${numberFormat(0).format(c)} °C`;
}

// The output the fan gets now: Systems' value when it sets it.
function fanOutput(f) {
  return f.taken && f.output != null ? f.output : f.percent;
}

// Who sets the fan, as a word.
function fanState(f) {
  if (f.reason && f.reason !== "bios" && f.taken) return f.reason;
  if (f.control === "none") return f.read_only ? "read_only" : "speed_only";
  return f.device === "gpu" ? "card" : "bios";
}

function fanGroup(f) {
  const g = fanEntry(f.id).group;
  return fanConfig().groups.find((x) => x.id === g) ?? null;
}

// Control key: the group if the fan is in one.
function controlKey(f) {
  const g = fanGroup(f);
  return g ? `group:${g.id}` : f.id;
}

// Own setting, else the one of the profile for every other fan.
function fanControl(f) {
  const p = activeProfile();
  return p?.controls?.[controlKey(f)] ?? p?.others ?? { mode: "bios" };
}

// ------------------------------------------------------------- Overview

function sourceTile(s) {
  return el(
    "div",
    { className: `tile${s.celsius >= 85 ? " hot" : ""}` },
    el("span", { className: "tile-head muted small" }, el("wa-icon", { src: `icons/${SOURCE_ICONS[s.role]}.svg`, ariaHidden: "true" }), el("span", { textContent: t(`fans.source.${s.role}`) })),
    el("strong", { className: "tile-value", textContent: fmtTemp(s.celsius), dataset: { source: s.role } }),
    el("span", { className: "muted small tile-detail", textContent: s.label }),
  );
}

function spinFor(icon, rpm) {
  icon.classList.toggle("spin", rpm > 0);
  // One turn takes longer the slower the fan; only a hint, not to scale.
  icon.style.setProperty("--spin", `${rpm > 0 ? Math.min(3, Math.max(0.2, 1200 / rpm)) : 0}s`);
}

function stateTag(f) {
  const state = fanState(f);
  if (state === "curve") {
    const c = fanCurve(fanControl(f).curve);
    return el("wa-tag", { size: "small", appearance: "outlined", textContent: c?.name ?? t("fans.state.curve") });
  }
  if (state === "fixed") return el("wa-tag", { size: "small", variant: "brand", textContent: t("fans.state.fixed.n", { n: fanControl(f).percent ?? f.output }) });
  return el("wa-tag", { size: "small", variant: DANGER.has(state) ? "danger" : "neutral", appearance: DANGER.has(state) ? "filled-outlined" : "outlined", textContent: t(`fans.state.${state}`) });
}

function fanTags(f) {
  const tags = [];
  if (isPump(f)) tags.push(el("wa-tag", { size: "small", variant: "warning", textContent: t("fans.pump.floor", { n: fanConfig().safety.pump_floor ?? 60 }) }));
  tags.push(stateTag(f));
  return tags;
}

function fanCard(f) {
  const icon = el("wa-icon", { src: "icons/fan.svg", ariaHidden: "true" });
  spinFor(icon, f.rpm ?? 0);
  const out = fanOutput(f);
  const bar = el("wa-progress-bar", { value: out ?? 0, ariaLabel: t("fans.output") });
  bar.hidden = out == null;
  return el(
    "a",
    { className: `fan${fan.data.state === "released" ? " released" : ""}`, href: `#fans/fan/${encodeURIComponent(f.id)}`, dataset: { fan: f.id, key: f.id } },
    el("span", { className: "tile-head" }, icon, el("strong", { className: "tile-name", textContent: fanName(f) })),
    el(
      "span",
      { className: "wa-split" },
      el("span", { className: "rpm", textContent: fmtRpm(f.rpm), dataset: { rpm: "" } }),
      el("span", { className: "muted small", textContent: out == null ? "" : `${out} %`, dataset: { pct: "" } }),
    ),
    bar,
    el("span", { className: "muted small tile-detail", textContent: `${f.header} · ${f.chip}` }),
    el("span", { className: "meta", dataset: { tags: "" } }, ...fanTags(f)),
  );
}

function groupHead(title, count, group) {
  const head = el("div", { className: "group-head" }, el("strong", { textContent: title }), el("span", { textContent: t("fans.count", { n: count }) }), el("span", { className: "line" }));
  if (group) {
    head.append(
      el("wa-button", { size: "small", appearance: "plain", textContent: t("fans.group.rename"), onclick: () => askGroup(group) }),
      el("wa-button", { size: "small", appearance: "plain", textContent: t("fans.group.delete"), onclick: () => deleteGroup(group) }),
    );
  }
  return head;
}

// Groups first (in their order), then the rest by device.
function fanSections() {
  const fans = fan.data?.fans ?? [];
  const out = [];
  for (const g of fanConfig().groups) {
    out.push({ title: g.name, group: g, list: fans.filter((f) => fanEntry(f.id).group === g.id) });
  }
  const loose = fans.filter((f) => !fanGroup(f));
  for (const d of DEVICE_ORDER) {
    const list = loose.filter((f) => f.device === d);
    if (list.length) out.push({ title: t(`fans.device.${d}`), group: null, list });
  }
  return out;
}

function callout(variant, icon, text, button) {
  return el("wa-callout", { variant, size: "small" }, el("wa-icon", { slot: "icon", src: `icons/${icon}.svg`, ariaHidden: "true" }), el("span", { textContent: `${text} ` }), button ?? "");
}

function fanNotes() {
  const d = fan.data;
  const fans = d?.fans ?? [];
  const notes = [];
  if (d.state === "emergency") notes.push(callout("danger", "triangle-alert", t("fans.note.emergency")));
  if (d.calibration) {
    const f = fans.find((x) => x.id === d.calibration.fan);
    notes.push(callout("brand", "activity", t("fans.note.measuring", { name: f ? fanName(f) : d.calibration.fan, n: d.calibration.queue.length }), el("wa-button", { size: "small", appearance: "outlined", textContent: t("fans.char.abort"), onclick: () => fanCommand("abort") })));
  }
  for (const w of d.warnings ?? []) {
    if (w.kind === "sensor_failed") notes.push(callout("danger", "thermometer", t("fans.note.sensor_failed", { name: sensorName(w.sensor) })));
    if (w.kind === "stopped") {
      const f = fans.find((x) => x.id === w.fan);
      notes.push(callout("danger", "fan", t("fans.note.stopped", { name: f ? fanName(f) : w.fan })));
    }
  }
  for (const m of (d.messages ?? []).slice(-3)) notes.push(callout("warning", "triangle-alert", m));

  if (d.service === "refused") notes.push(callout("warning", "lock", t("fans.note.refused")));
  if (d.state === "released") notes.push(callout("neutral", "lock", t("fans.note.released"), el("wa-button", { size: "small", appearance: "outlined", textContent: t("fans.take"), onclick: () => fanCommand("take") })));

  if (fans.some((f) => f.read_only && f.chip !== "amdgpu")) notes.push(callout("neutral", "lock", t("fans.note.read_only")));
  return notes;
}

function stateLine() {
  const d = fan.data;
  const fans = d?.fans ?? [];
  if (!fans.length) return t("fans.head.none");
  const able = fans.filter((f) => f.controllable).length;
  if (!fanServiceRunning()) return t("fans.head.read", { n: fans.length, able });
  if (d.state === "released") return t("fans.head.released");
  if (d.state === "emergency") return t("fans.head.emergency");
  if (d.state === "calibrating") return t("fans.head.measuring");
  const taken = fans.filter((f) => f.taken).length;
  const trouble = (d.warnings ?? []).length;
  if (!taken && !trouble) return t("fans.head.idle");
  return t(trouble ? "fans.head.trouble" : "fans.head.fine", { n: taken });
}

function headActions() {
  const parts = [];
  if (!fanServiceRunning()) return parts;
  const c = fanConfig();
  const profile = el("wa-select", { size: "small", value: c.profile, ariaLabel: t("fans.profile") }, ...c.profiles.map((p) => el("wa-option", { value: p.id, textContent: fanProfileName(p) })));
  profile.addEventListener("change", () => fanCommand("profile", { name: profile.value }));
  const release = el("wa-button", { size: "small", appearance: "outlined", textContent: t(fan.data.state === "released" ? "fans.take" : "fans.release") });
  release.addEventListener("click", () => fanCommand(fan.data.state === "released" ? "take" : "release"));
  const optimize = el("wa-button", { size: "small", variant: "brand", onclick: openOptimize }, el("wa-icon", { slot: "start", src: "icons/sparkles.svg", ariaHidden: "true" }), t(fopt.running ? "fans.opt.running" : "fans.opt.title"));
  optimize.disabled = !(fan.data?.fans ?? []).some((f) => f.controllable && !f.od);
  parts.push(profile, optimize, release);
  return parts;
}

function renderFanOverview() {
  const page = $("fans-page");
  const fans = fan.data?.fans ?? [];
  const sources = fan.data?.sources ?? [];
  const head = el(
    "div",
    { className: "wa-split fan-head" },
    el("div", { className: "wa-stack wa-gap-3xs" }, el("h1", { textContent: t("nav.fans") }), el("span", { className: "muted", textContent: stateLine(), id: "fans-state" })),
    el("div", { className: "wa-cluster wa-gap-xs" }, ...headActions()),
  );
  const parts = [head, ...fanNotes(), ...setupCards()];
  if (sources.length) parts.push(el("div", { className: "tiles" }, ...sources.map(sourceTile)));
  const listHead = el(
    "div",
    { className: "wa-split" },
    el("h2", { className: "section-title", textContent: t("fans.list") }),
    el("wa-button", { size: "small", appearance: "plain", onclick: () => askGroup(null) }, el("wa-icon", { slot: "start", src: "icons/plus.svg", ariaHidden: "true" }), t("fans.group.new")),
  );
  parts.push(listHead);
  if (fans.length) {
    const box = el("div", { className: "fan-groups" });
    for (const s of fanSections()) {
      box.append(groupHead(s.title, s.list.length, s.group));
      box.append(s.list.length ? el("div", { className: "fan-grid" }, ...s.list.map(fanCard)) : el("p", { className: "muted small", textContent: t("fans.group.empty") }));
    }
    parts.push(box);
  } else {
    parts.push(el("p", { className: "muted", textContent: t("fans.none") }));
  }
  if (fans.some((f) => f.controllable)) parts.push(...curveSection(), profileCard());
  parts.push(safetyCard());
  page.replaceChildren(...parts);
}

// Profiles: which one is active, new ones as a copy of the active one,
// rename and delete.
function profileCard() {
  const c = fanConfig();
  const rows = c.profiles.map((p) => {
    const active = p.id === c.profile;
    const count = Object.keys(p.controls ?? {}).length;
    const detail = p.others?.mode === "fixed" ? t("fans.profile.all", { n: p.others.percent }) : t("fans.profile.count", { n: count });
    const row = el(
      "div",
      { className: "profile-row", dataset: { key: p.id } },
      el("wa-radio", { checked: active, disabled: !fanServiceRunning(), onclick: () => !active && fanCommand("profile", { name: p.id }) }, el("strong", { textContent: fanProfileName(p) })),
      el("span", { className: "muted small", textContent: detail }),
      el("span", { className: "line" }),
      el("wa-button", { size: "small", appearance: "plain", textContent: t("fans.group.rename"), onclick: () => askProfile(p) }),
      el("wa-button", { size: "small", appearance: "plain", textContent: t("fans.group.delete"), disabled: active || c.profiles.length < 2, onclick: () => deleteProfile(p) }),
    );
    return row;
  });
  const head = el(
    "div",
    { className: "wa-split" },
    el("h2", { className: "section-title", textContent: t("fans.profiles") }),
    el(
      "wa-button",
      { size: "small", appearance: "plain", disabled: c.profiles.length >= 16, onclick: () => askProfile(null) },
      el("wa-icon", { slot: "start", src: "icons/plus.svg", ariaHidden: "true" }),
      t("fans.profile.new"),
    ),
  );
  return el("div", { className: "wa-stack wa-gap-xs" }, head, el("p", { className: "muted small", textContent: t("fans.profiles.help") }), el("div", { className: "profile-list" }, ...rows));
}

function profileId(name) {
  const base = name.toLowerCase().normalize("NFKD").replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "") || "profile";
  const used = new Set(fanConfig().profiles.map((p) => p.id));
  let id = base.slice(0, 40);
  for (let n = 2; used.has(id); n++) id = `${base.slice(0, 40)}-${n}`;
  return id;
}

// New profile (`profile` null, a copy of the active one) or rename.
function askProfile(profile) {
  const dialog = el("wa-dialog", { label: t(profile ? "fans.profile.rename" : "fans.profile.title") });
  const input = el("wa-input", { label: t("fans.name"), value: profile ? fanProfileName(profile) : "", maxlength: 64, required: true, hint: profile ? "" : t("fans.profile.copy", { name: fanProfileName(activeProfile() ?? { id: "", name: "" }) }) });
  const ok = el("wa-button", { slot: "footer", variant: "brand", textContent: t(profile ? "fans.save" : "fans.group.create") });
  const cancel = el("wa-button", { slot: "footer", appearance: "outlined", textContent: t("fans.cancel"), onclick: () => (dialog.open = false) });
  const submit = () => {
    const name = input.value.trim();
    if (!name) return input.focus();
    dialog.open = false;
    const config = structuredClone(fanConfig());
    if (profile) config.profiles.find((p) => p.id === profile.id).name = name;
    else {
      const from = config.profiles.find((p) => p.id === config.profile) ?? { controls: {} };
      config.profiles.push({ id: profileId(name), name, controls: structuredClone(from.controls ?? {}), ...(from.others ? { others: from.others } : {}) });
    }
    saveFanConfig(config);
  };
  ok.addEventListener("click", submit);
  input.addEventListener("keydown", (e) => e.key === "Enter" && submit());
  dialog.addEventListener("wa-after-hide", () => dialog.remove());
  dialog.append(input, cancel, ok);
  document.body.append(dialog);
  dialog.open = true;
  dialog.updateComplete.then(() => input.focus());
}

async function deleteProfile(profile) {
  if (!(await confirmFan(t("fans.profile.delete.title"), t("fans.profile.delete.text", { name: fanProfileName(profile) }), t("fans.group.delete")))) return;
  const config = structuredClone(fanConfig());
  config.profiles = config.profiles.filter((p) => p.id !== profile.id);
  saveFanConfig(config);
}

function safetyCard() {
  const rules = ["fans.rule.end", "fans.rule.sensor", "fans.rule.stopped", "fans.rule.pump", "fans.rule.write"];
  const s = fanConfig().safety;
  const limit = (key, min, max, unit) =>
    numberField(t(`fans.safety.${key}`), s[key], unit, min, max, (v) => {
      const config = structuredClone(fanConfig());
      config.safety[key] = v;
      saveFanConfig(config);
    }, { hint: t(`fans.safety.${key}.help`) });
  return el(
    "wa-details",
    { summary: t("fans.safety") },
    el(
      "div",
      { className: "wa-stack wa-gap-m" },
      el("p", { className: "muted small", textContent: t("fans.safety.help") }),
      el("div", { className: "form-grid" }, limit("cpu", 80, 100, "°C"), limit("gpu", 85, 105, "°C"), limit("water", 35, 55, "°C"), limit("pump_floor", 40, 100, "%")),
      el("ul", { className: "rules" }, ...rules.map((k) => el("li", {}, el("wa-icon", { src: "icons/circle-check.svg", ariaHidden: "true" }), el("span", { textContent: t(k) })))),
    ),
  );
}

// Live values go into the existing nodes, so nothing jumps.
function updateFanValues() {
  for (const s of fan.data?.sources ?? []) {
    const n = document.querySelector(`[data-source="${s.role}"]`);
    if (n) setValue(n, fmtTemp(s.celsius));
  }
  if ($("fans-state")) setValue($("fans-state"), stateLine());
  for (const f of fan.data?.fans ?? []) {
    const card = document.querySelector(`.fan[data-fan="${CSS.escape(f.id)}"]`);
    if (!card) continue;
    const out = fanOutput(f);
    setValue(card.querySelector("[data-rpm]"), fmtRpm(f.rpm));
    setValue(card.querySelector("[data-pct]"), out == null ? "" : `${out} %`);
    card.querySelector("wa-progress-bar").value = out ?? 0;
    spinFor(card.querySelector(".tile-head wa-icon"), f.rpm ?? 0);
    card.querySelector("[data-tags]").replaceChildren(...fanTags(f));
  }
  if (fan.sub?.kind === "fan") updateFanDetailValues();
  if (fan.sub?.kind === "curve") updateCurveLive();
}

// ---------------------------------------------------------------- Detail

function currentFan() {
  return fan.sub?.kind === "fan" ? (fan.data?.fans.find((f) => f.id === fan.sub.id) ?? null) : null;
}

function fact(label, value, key) {
  return el("div", {}, el("span", { className: "muted small", textContent: label }), el("strong", { textContent: value, dataset: key ? { fact: key } : {} }));
}

// Changes the control of the fan (or of its group) in the active profile.
function setControl(f, control) {
  const config = structuredClone(fanConfig());
  const p = config.profiles.find((x) => x.id === config.profile);
  if (control.mode === "bios") delete p.controls[controlKey(f)];
  else p.controls[controlKey(f)] = control;
  return saveFanConfig(config);
}

function controlCard(f) {
  const group = fanGroup(f);
  const ctl = fanControl(f);
  const card = el("wa-card", {}, el("strong", { slot: "header", textContent: t("fans.control") }));
  const body = el("div", { className: "wa-stack wa-gap-m" });
  card.append(body);
  if (!f.controllable || !fanServiceRunning()) {
    const state = fanState(f);
    body.append(
      el("div", { className: "facts" }, fact(t("fans.who"), t(`fans.state.${state}`)), fact(t("fans.mode"), f.enable == null ? "–" : t(`fans.enable.${Math.min(f.enable, 2)}`), "enable")),
      el("p", { className: "muted small", textContent: t(!f.controllable ? `fans.state.${state}.help` : "fans.note.setup") }),
    );
    return card;
  }
  if (group) body.append(el("p", { className: "muted small", textContent: t("fans.control.group", { name: group.name }) }));
  const mode = el(
    "wa-radio-group",
    { label: t("fans.who"), orientation: "horizontal", value: ctl.mode },
    el("wa-radio", { value: "curve", appearance: "button", textContent: t("fans.mode.curve") }),
    el("wa-radio", { value: "fixed", appearance: "button", textContent: t("fans.mode.fixed") }),
    el("wa-radio", { value: "bios", appearance: "button", textContent: t(f.device === "gpu" ? "fans.mode.card" : "fans.mode.bios") }),
  );
  // AMD cards regulate themselves along 5 points (spec §5).
  const curves = fanConfig().curves.filter((c) => (f.od ? (c.type === "graph" && c.points.length === 5) || c.type === "flat" : !(c.type === "follow" && c.fan === f.id)));
  if (f.od) body.append(el("p", { className: "muted small", textContent: t("fans.od.hint") }));
  const curve = el("wa-select", { label: t("fans.curve"), value: ctl.curve ?? curves[0]?.id ?? "" }, ...curves.map((c) => el("wa-option", { value: c.id, textContent: `${c.name} (${t(`fans.type.${c.type}`)})` })));
  const fixed = el("wa-slider", { label: t("fans.mode.fixed"), min: 0, max: 100, value: ctl.percent ?? fanOutput(f) ?? 50, withTooltip: true });
  fixed.valueFormatter = (v) => `${v} %`;
  const biosHint = el("p", { className: "muted small", textContent: t(f.device === "gpu" ? "fans.control.card" : "fans.control.bios") });
  const noCurve = el("p", { className: "muted small" }, t("fans.control.nocurve"), " ", el("wa-button", { size: "small", appearance: "outlined", textContent: t("fans.curve.new"), onclick: () => newCurve() }));
  const show = (m) => {
    curve.hidden = m !== "curve" || !curves.length;
    noCurve.hidden = m !== "curve" || curves.length > 0;
    fixed.hidden = m !== "fixed";
    biosHint.hidden = m !== "bios";
  };
  show(ctl.mode);
  mode.addEventListener("change", () => {
    show(mode.value);
    if (mode.value === "curve" && curves.length) setControl(f, { mode: "curve", curve: curve.value || curves[0].id });
    if (mode.value === "fixed") setControl(f, { mode: "fixed", percent: Math.round(fixed.value) });
    if (mode.value === "bios") setControl(f, { mode: "bios" });
  });
  curve.addEventListener("change", () => setControl(f, { mode: "curve", curve: curve.value }));
  fixed.addEventListener("change", () => setControl(f, { mode: "fixed", percent: Math.round(fixed.value) }));
  body.append(mode, curve, noCurve, fixed, biosHint);
  return card;
}

// Fine tuning of the fan, or of its group.
function tuningCard(f) {
  const group = fanGroup(f);
  const pump = isPump(f);
  const entry = fanEntry(f.id);
  const tuning = { ...TUNING_DEFAULT, ...(group ? group.tuning : entry.tuning) };
  const save = (change) => {
    const config = structuredClone(fanConfig());
    if (group) {
      const g = config.groups.find((x) => x.id === group.id);
      g.tuning = { ...tuning, ...change };
    } else {
      const e = { ...fanEntry(f.id), ...(config.fans[f.id] ?? {}) };
      e.tuning = { ...tuning, ...change };
      if (change.allow_off && entry.cpu) e.off_confirmed = true;
      config.fans[f.id] = e;
    }
    if ((change.min ?? tuning.min) > (change.max ?? tuning.max)) {
      showError(t("fans.tuning.minmax"));
      return renderFans(true);
    }
    return saveFanConfig(config);
  };
  const fields = TUNING.filter(([k]) => !(pump && k === "stop_below")).map(([key, min, max, unit]) =>
    numberField(t(`fans.tuning.${key}`), tuning[key], unit, min, max, (v) => save({ [key]: v }), { hint: t(`fans.tuning.${key}.help`) }),
  );
  const off = el("wa-switch", { checked: tuning.allow_off }, t("fans.tuning.allow_off"));
  off.addEventListener("change", async () => {
    if (off.checked && entry.cpu && !entry.off_confirmed && !group) {
      if (!(await confirmFan(t("fans.tuning.cpu_off.title"), t("fans.tuning.cpu_off.text", { name: fanName(f) }), t("fans.tuning.cpu_off.ok")))) {
        off.checked = false;
        return;
      }
    }
    save({ allow_off: off.checked });
  });
  const above = el("wa-switch", { checked: tuning.offset_above_start }, t("fans.tuning.offset_above_start"));
  above.addEventListener("change", () => save({ offset_above_start: above.checked }));
  const switches = pump ? [above] : [off, above];
  const note = group ? el("p", { className: "muted small", textContent: t("fans.tuning.group", { name: group.name }) }) : "";
  const pumpNote = pump ? el("p", { className: "muted small", textContent: t("fans.tuning.pump", { n: fanConfig().safety.pump_floor ?? 60 }) }) : "";
  return el(
    "wa-card",
    {},
    el("strong", { slot: "header", textContent: t("fans.tuning") }),
    el("div", { className: "wa-stack wa-gap-m" }, note, pumpNote, el("div", { className: "form-grid wide" }, ...fields, el("div", { className: "switch-cell" }, ...switches))),
  );
}

function confirmFan(label, text, ok) {
  return new Promise((resolve) => {
    const dialog = el("wa-dialog", { label });
    let answer = false;
    const yes = el("wa-button", { slot: "footer", variant: "danger", textContent: ok, onclick: () => ((answer = true), (dialog.open = false)) });
    const no = el("wa-button", { slot: "footer", appearance: "outlined", textContent: t("fans.cancel"), onclick: () => (dialog.open = false) });
    dialog.addEventListener("wa-after-hide", () => {
      dialog.remove();
      resolve(answer);
    });
    dialog.append(el("p", { textContent: text }), no, yes);
    document.body.append(dialog);
    dialog.open = true;
  });
}

function settingsCard(f) {
  const entry = fanEntry(f.id);
  const name = el("wa-input", { label: t("fans.name"), value: entry.name ?? "", placeholder: fanName({ ...f, id: "" }), maxlength: 64 });
  name.addEventListener("change", () => saveFanEntry(f.id, { name: name.value.trim() || undefined }));
  const kind = el("wa-select", { label: t("fans.kind"), value: isPump(f) ? "pump" : "fan" }, el("wa-option", { value: "fan", textContent: t("fans.kind.fan") }), el("wa-option", { value: "pump", textContent: t("fans.kind.pump") }));
  kind.addEventListener("change", () => saveFanEntry(f.id, { kind: kind.value }));
  const groups = el(
    "wa-select",
    { label: t("fans.group"), value: entry.group ?? "none" },
    el("wa-option", { value: "none", textContent: t("fans.group.none") }),
    ...fanConfig().groups.map((g) => el("wa-option", { value: g.id, textContent: g.name })),
  );
  groups.addEventListener("change", () => saveFanEntry(f.id, { group: groups.value === "none" ? undefined : groups.value }));
  const cpu = el("wa-switch", { checked: entry.cpu, hint: t("fans.cpu.help") }, t("fans.cpu"));
  cpu.addEventListener("change", () => saveFanEntry(f.id, { cpu: cpu.checked, off_confirmed: false }));
  return el(
    "wa-card",
    {},
    el("strong", { slot: "header", textContent: t("fans.settings") }),
    el("div", { className: "wa-stack wa-gap-m" }, name, el("div", { className: "form-grid" }, kind, groups), cpu),
  );
}

function renderFanDetail() {
  const box = $("fan-detail");
  const f = currentFan();
  const back = el("a", { href: "#fans", className: "back" }, el("wa-icon", { src: "icons/arrow-left.svg", ariaHidden: "true" }), el("span", { textContent: t("back") }));
  if (!f) {
    // Edge case 5: the driver went away while the page was open.
    box.replaceChildren(back, callout("warning", "triangle-alert", t("fans.gone")));
    return;
  }
  const group = fanGroup(f);
  const sub = [f.header, f.chip, group ? t("fans.in_group", { name: group.name }) : ""].filter(Boolean).join(" · ");
  const out = fanOutput(f);
  const head = el(
    "div",
    { className: "wa-split fan-head" },
    el("div", { className: "wa-stack wa-gap-3xs" }, el("h1", { textContent: fanName(f) }), el("span", { className: "muted", textContent: sub })),
    el("div", { className: "live-big" }, el("span", { textContent: fmtRpm(f.rpm), id: "fan-rpm" }), el("span", { className: "muted small", textContent: out == null ? "" : `${out} %`, id: "fan-pct" })),
  );
  const characteristic = characteristicCard(f);
  const parts = [back, head, el("div", { className: "two-col" }, characteristic, controlCard(f))];
  if (f.controllable && fanServiceRunning() && !f.od) parts.push(tuningCard(f));
  parts.push(settingsCard(f));
  box.replaceChildren(...parts);
}

// The measured characteristic: speed over output going down (solid) and
// up (dashed), start and stop point, and where the fan is now.
function drawCharacteristic(svg, f) {
  const c = f.characteristic;
  svg.replaceChildren();
  const W = { l: 34, r: 310, t: 10, b: 160 };
  const max = Math.max(c.max_rpm, 1);
  const x = (p) => W.l + (p / 100) * (W.r - W.l);
  const y = (rpm) => W.b - (rpm / max) * (W.b - W.t) * 0.95;
  const grid = svgEl("g", { class: "grid" });
  for (const p of [0, 25, 50, 75, 100]) {
    grid.append(svgEl("line", { x1: x(p), x2: x(p), y1: W.t, y2: W.b }));
    const label = svgEl("text", { class: "axis", x: x(p), y: W.b + 14, "text-anchor": "middle" });
    label.textContent = `${p}%`;
    grid.append(label);
  }
  const top = svgEl("text", { class: "axis", x: W.l - 4, y: y(max) + 3, "text-anchor": "end" });
  top.textContent = numberFormat(0).format(max);
  grid.append(top);
  svg.append(grid);
  const path = (pts) => [...pts].sort((a, b) => a[0] - b[0]).map(([p, r], i) => `${i ? "L" : "M"}${x(p).toFixed(1)},${y(r).toFixed(1)}`).join("");
  if (c.falling.length) svg.append(svgEl("path", { class: "line", d: path(c.falling) }));
  if (c.rising.length) svg.append(svgEl("path", { class: "hyst", d: path(c.rising) }));
  for (const [p, key] of [[c.start, "start"], [c.stop, "stop"]]) {
    if (p == null) continue;
    svg.append(svgEl("line", { class: "mark", x1: x(p), x2: x(p), y1: W.t, y2: W.b }));
    const label = svgEl("text", { class: "mark-label", x: x(p) + (key === "start" ? 3 : -3), y: W.t + (key === "start" ? 10 : 22), "text-anchor": key === "start" ? "start" : "end" });
    label.textContent = t(`fans.char.${key}.short`);
    svg.append(label);
  }
  // The output the chip really has (in a group it differs from the level).
  if (f.percent != null && f.rpm != null) svg.append(svgEl("circle", { class: "now-dot", cx: x(f.percent), cy: y(f.rpm), r: 4 }));
}

function characteristicCard(f) {
  const c = f.characteristic;
  const cal = fan.data?.calibration;
  const measuring = cal?.fan === f.id;
  const queued = cal?.queue?.includes(f.id);
  // AMD cards with Overdrive regulate themselves: nothing to measure.
  const canMeasure = fanServiceRunning() && f.controllable && !f.od && f.rpm != null && fan.data.state === "control";
  const measure = el("wa-button", { size: "small", appearance: "outlined", disabled: !canMeasure, onclick: () => fanCommand("calibrate", { fans: [f.id] }) }, el("wa-icon", { slot: "start", src: "icons/refresh-cw.svg", ariaHidden: "true" }), t(c ? "fans.char.again" : "fans.char.measure"));
  const find = el("wa-button", { size: "small", appearance: "plain", disabled: !(fanServiceRunning() && f.controllable) || f.od || Boolean(cal), onclick: () => fanCommand("identify", { fan: f.id }) }, t("fans.find"));
  find.title = t("fans.find.help");
  const header = el("div", { slot: "header", className: "wa-split" }, el("strong", { textContent: t("fans.characteristic") }), el("div", { className: "wa-cluster wa-gap-2xs" }, find, measuring ? "" : measure));
  const body = el("div", { className: "wa-stack wa-gap-s" });
  if (measuring || queued) {
    const bar = el("wa-progress-bar", { value: measuring ? cal.progress : 0, id: "cal-progress", ariaLabel: t("fans.char.measuring") });
    body.append(
      el("p", { className: "small", id: "cal-phase", textContent: measuring ? t(`fans.char.phase.${cal.phase}`, { p: cal.percent }) : t("fans.char.queued") }),
      bar,
      el("p", { className: "muted small", textContent: t("fans.char.measuring.help") }),
      el("div", {}, el("wa-button", { size: "small", appearance: "outlined", variant: "danger", textContent: t("fans.char.abort"), onclick: () => fanCommand("abort") })),
    );
  } else if (c) {
    const svg = svgEl("svg", { class: "chart", viewBox: "0 0 320 180", role: "img", "aria-label": t("fans.char.chart"), id: "char-svg" });
    drawCharacteristic(svg, f);
    const date = new Intl.DateTimeFormat(locale, { dateStyle: "short", timeStyle: "short" }).format(new Date(c.measured * 1000));
    body.append(
      svg,
      el(
        "div",
        { className: "facts" },
        fact(t("fans.char.start"), c.start == null ? "–" : `${c.start} %`),
        fact(t("fans.char.stop"), c.stop == null ? t("fans.char.never") : `${c.stop} %`),
        fact(t("fans.char.max"), fmtRpm(c.max_rpm)),
        fact(t("fans.char.when"), date),
      ),
    );
  } else {
    body.append(el("p", { className: "muted small", textContent: t(f.rpm == null ? "fans.char.no_tach" : "fans.characteristic.none") }));
  }
  if (f.calibration_failed && !measuring) body.append(callout("warning", "triangle-alert", t(`fans.char.failed.${f.calibration_failed}`)));
  if (!c) {
    const out = fanOutput(f);
    body.append(el("div", { className: "facts" }, fact(t("fans.rpm.now"), fmtRpm(f.rpm), "rpm"), fact(t("fans.output"), out == null ? "–" : `${out} %`, "pct"), fact(t("fans.pwm.raw"), f.pwm == null ? "–" : String(f.pwm), "pwm")));
  }
  return el("wa-card", {}, header, body);
}

function updateFanDetailValues() {
  const f = currentFan();
  if (!f || !$("fan-rpm")) return;
  const out = fanOutput(f);
  const cal = fan.data?.calibration;
  if (cal?.fan === f.id && $("cal-progress")) {
    $("cal-progress").value = cal.progress;
    setValue($("cal-phase"), t(`fans.char.phase.${cal.phase}`, { p: cal.percent }));
  }
  if (f.characteristic && $("char-svg")) drawCharacteristic($("char-svg"), f);
  setValue($("fan-rpm"), fmtRpm(f.rpm));
  setValue($("fan-pct"), out == null ? "" : `${out} %`);
  for (const [key, text] of [
    ["rpm", fmtRpm(f.rpm)],
    ["pct", out == null ? "–" : `${out} %`],
    ["pwm", f.pwm == null ? "–" : String(f.pwm)],
    ["enable", f.enable == null ? "–" : t(`fans.enable.${Math.min(f.enable, 2)}`)],
  ]) {
    const n = $("fan-detail").querySelector(`[data-fact="${key}"]`);
    if (n) setValue(n, text);
  }
}

// ------------------------------------------------------------- Changes

// Saves a whole configuration; true when the services took it.
async function saveFanConfig(next) {
  let ok = false;
  try {
    const config = await tuxhub.call("systems.fans.save", { config: next });
    fan.data.config = config;
    showError(null);
    ok = true;
  } catch (e) {
    showError(e);
  }
  renderFans(true);
  return ok;
}

function saveFanEntry(id, change) {
  const config = structuredClone(fanConfig());
  const entry = { ...fanEntry(id), ...change };
  for (const k of Object.keys(entry)) if (entry[k] === undefined) delete entry[k];
  config.fans[id] = entry;
  return saveFanConfig(config);
}

async function fanCommand(name, params = {}) {
  try {
    await tuxhub.call(`systems.fans.${name}`, params);
    showError(null);
  } catch (e) {
    showError(e);
  }
  await refreshFans(true);
}

// Helper, fan service and driver: one password dialog.
async function setupFans() {
  try {
    await tuxhub.call("systems.fans.setup.run");
    fan.setup = { ...(fan.setup ?? {}), busy: true };
    renderFans(true);
  } catch (e) {
    showError(e);
  }
}

// A missed confirmation is asked for again; MokManager then waits.
async function requestMok() {
  try {
    await tuxhub.call("systems.fans.setup.mok");
    fan.setup = { ...(fan.setup ?? {}), busy: true };
    renderFans(true);
  } catch (e) {
    showError(e);
  }
}

async function loadSetup() {
  try {
    fan.setup = await tuxhub.call("systems.fans.setup.status");
  } catch {
    fan.setup = null;
  }
}

// ------------------------------------------------------------------ Setup

function step(n, text) {
  return el("li", {}, el("span", { textContent: text }));
}

// What the PC still needs for fan control, with one button each.
function setupCards() {
  const s = fan.setup;
  if (!s) return [];
  const out = [];
  const state = s.setup?.state;
  const board = s.plan?.board;
  const button = (key, onclick, variant = "brand") => el("wa-button", { size: "small", variant, disabled: Boolean(s.busy), onclick }, t(key));
  const card = (icon, title, ...body) =>
    el("wa-card", { className: "setup-card" }, el("div", { className: "wa-stack wa-gap-s" }, el("div", { className: "wa-cluster wa-gap-xs" }, el("wa-icon", { src: `icons/${icon}.svg`, ariaHidden: "true" }), el("strong", { textContent: title })), ...body));
  const where = [s.detected?.vendor, s.detected?.board].filter(Boolean).join(" · ");

  if (state === "reboot" && s.mok === "missed") {
    out.push(
      card(
        "lock",
        t("fans.setup.missed.title"),
        el("p", { className: "small", textContent: t("fans.setup.missed.text") }),
        el("div", {}, button(s.busy ? "fans.setup.busy" : "fans.setup.missed.again", requestMok)),
      ),
    );
  } else if (state === "reboot" && s.mok === "enrolled") {
    out.push(card("lock", t("fans.setup.enrolled.title"), el("p", { className: "small", textContent: t("fans.setup.enrolled.text") })));
  } else if (state === "reboot") {
    out.push(
      card(
        "lock",
        t("fans.setup.reboot.title"),
        el("p", { className: "small", textContent: t("fans.setup.reboot.text") }),
        el(
          "ol",
          { className: "steps-list small" },
          step(1, t("fans.setup.reboot.1")),
          step(2, t("fans.setup.reboot.2")),
          step(3, t("fans.setup.reboot.3")),
          step(4, t("fans.setup.reboot.4")),
        ),
        s.mok_password ? el("div", { className: "mok-password" }, el("span", { className: "muted small", textContent: t("fans.setup.password") }), el("strong", { textContent: s.mok_password })) : "",
        el("p", { className: "muted small", textContent: t("fans.setup.reboot.nopicture") }),
        el("div", {}, button(s.busy ? "fans.setup.busy" : "fans.setup.missed.again", requestMok, "neutral")),
      ),
    );
  } else if (state === "missing" || state?.startsWith("failed")) {
    out.push(card("triangle-alert", t(state === "missing" ? "fans.setup.missing.title" : "fans.setup.failed.title"), el("p", { className: "small", textContent: t(state === "missing" ? "fans.setup.missing.text" : `fans.setup.failed.${state.split(":")[1] ?? "other"}`) }), el("div", {}, button("fans.setup.rebuild", setupFans))));
  } else if (s.plan?.need === "driver") {
    out.push(
      card(
        "circuit-board",
        t("fans.setup.driver.title"),
        el("p", { className: "small", textContent: t("fans.setup.driver.text", { board: where, chips: board.chips, driver: board.driver }) }),
        el(
          "ol",
          { className: "steps-list small" },
          step(1, t("fans.setup.driver.1")),
          step(2, t("fans.setup.driver.2")),
          step(3, t(s.detected?.secure_boot ? "fans.setup.driver.3.mok" : "fans.setup.driver.3")),
        ),
        el("div", {}, button(s.busy ? "fans.setup.busy" : "fans.setup", setupFans)),
      ),
    );
  } else if (s.plan?.need === "pawnio") {
    // Windows: LibreHardwareMonitor needs the PawnIO driver (spec §9).
    out.push(card("lock", t("fans.setup.pawnio.title"), el("p", { className: "small", textContent: t("fans.setup.pawnio.text") }), callout("warning", "triangle-alert", t("fans.setup.pawnio.anticheat")), el("div", {}, button(s.busy ? "fans.setup.busy" : "fans.setup", setupFans))));
  } else if (s.plan?.need === "immutable" || s.plan?.need === "unknown") {
    out.push(card("circuit-board", t(`fans.setup.${s.plan.need}.title`), el("p", { className: "small", textContent: t(`fans.setup.${s.plan.need}.text`, { board: where }) }), biosHelp()));
  } else if (fan.data?.service === "missing" && (fan.data?.fans ?? []).some((f) => f.controllable)) {
    out.push(card("lock", t("fans.setup.service.title"), el("p", { className: "small", textContent: t("fans.note.setup") }), el("div", {}, button(s.busy ? "fans.setup.busy" : "fans.setup", setupFans))));
  }

  const od = s.overdrive;
  if (od && (fan.data?.fans ?? []).some((f) => f.chip === "amdgpu" && f.control === "none")) {
    const body = od.pending
      ? [el("p", { className: "small", textContent: t("fans.od.pending") })]
      : [el("p", { className: "small", textContent: t("fans.od.text") }), el("div", { className: "wa-cluster wa-gap-xs" }, button("fans.od.on", askOverdrive, "neutral"))];
    out.push(card("monitor", t("fans.od.title"), ...body));
  } else if (od?.enabled) {
    // Shown at the end of the safety card instead (rarely needed).
  }
  return out;
}

async function askOverdrive() {
  if (!(await confirmFan(t("fans.od.title"), t("fans.od.confirm"), t("fans.od.on")))) return;
  try {
    await tuxhub.call("systems.fans.overdrive", { on: true });
  } catch (e) {
    showError(e);
  }
}

// Values to type into the BIOS when Systems cannot set the fans itself.
function biosHelp() {
  const curves = fanConfig().curves.filter((c) => ["graph", "linear", "trigger", "flat"].includes(c.type));
  const box = el("div", { className: "wa-stack wa-gap-xs" }, el("strong", { className: "small", textContent: t("fans.bios.title") }));
  if (!curves.length) {
    box.append(el("p", { className: "muted small", textContent: t("fans.bios.nocurve") }));
    return box;
  }
  const pick = el("wa-select", { size: "small", label: t("fans.curve"), value: curves[0].id }, ...curves.map((c) => el("wa-option", { value: c.id, textContent: c.name })));
  const table = el("table", { className: "result" });
  const fill = () => {
    const c = curves.find((x) => x.id === pick.value) ?? curves[0];
    // Most BIOS fan curves have four points.
    const temps = [30, 50, 70, 85];
    table.replaceChildren(
      el("tr", {}, el("th", { textContent: t("fans.bios.point") }), ...temps.map((_, i) => el("th", { textContent: String(i + 1) }))),
      el("tr", {}, el("td", { textContent: t("fans.bios.temp") }), ...temps.map((x) => el("td", { textContent: `${x} °C` }))),
      el("tr", {}, el("td", { textContent: t("fans.bios.speed") }), ...temps.map((x) => el("td", { textContent: `${Math.round(curveAt(c, x))} %` }))),
    );
  };
  pick.addEventListener("change", fill);
  fill();
  box.append(el("p", { className: "muted small", textContent: t("fans.bios.text") }), pick, table);
  return box;
}

function groupId(name) {
  const base = name.toLowerCase().normalize("NFKD").replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "") || "group";
  const used = new Set(fanConfig().groups.map((g) => g.id));
  let id = base.slice(0, 40);
  for (let n = 2; used.has(id); n++) id = `${base.slice(0, 40)}-${n}`;
  return id;
}

// New group (`group` null) or rename.
function askGroup(group) {
  const dialog = el("wa-dialog", { label: t(group ? "fans.group.rename" : "fans.group.title") });
  const input = el("wa-input", { label: t("fans.name"), value: group?.name ?? "", maxlength: 64, required: true });
  const ok = el("wa-button", { slot: "footer", variant: "brand", textContent: t(group ? "fans.save" : "fans.group.create") });
  const cancel = el("wa-button", { slot: "footer", appearance: "outlined", textContent: t("fans.cancel"), onclick: () => (dialog.open = false) });
  const submit = () => {
    const name = input.value.trim();
    if (!name) return input.focus();
    dialog.open = false;
    const config = structuredClone(fanConfig());
    if (group) config.groups.find((g) => g.id === group.id).name = name;
    else config.groups.push({ id: groupId(name), name });
    saveFanConfig(config);
  };
  ok.addEventListener("click", submit);
  input.addEventListener("keydown", (e) => e.key === "Enter" && submit());
  dialog.addEventListener("wa-after-hide", () => dialog.remove());
  dialog.append(input, cancel, ok);
  document.body.append(dialog);
  dialog.open = true;
  dialog.updateComplete.then(() => input.focus());
}

// The fans of a deleted group keep their own settings; its controls go.
function deleteGroup(group) {
  const config = structuredClone(fanConfig());
  config.groups = config.groups.filter((g) => g.id !== group.id);
  for (const e of Object.values(config.fans)) if (e.group === group.id) delete e.group;
  for (const p of config.profiles) delete p.controls[`group:${group.id}`];
  saveFanConfig(config);
}

// ---------------------------------------------------------------- Loading

// The structure (which fans, names, groups, curves, states) decides
// whether the page is built anew; values alone only update the numbers.
function fanShape() {
  const d = fan.data;
  return JSON.stringify([
    d?.fans.map((f) => [f.id, f.control, f.header, f.controllable]),
    d?.sources.map((s) => s.role),
    d?.config,
    d?.service,
    d?.state,
    fan.setup,
    d?.warnings,
    d?.messages,
    d?.calibration ? [d.calibration.fan, d.calibration.queue] : null,
    d?.fans.map((f) => [f.characteristic?.measured, f.calibration_failed]),
    locale,
  ]);
}

function renderFans(force = false) {
  if (!fan.data) return;
  const shape = fanShape();
  if (!force && shape === fan.shape) return updateFanValues();
  // Never rebuild under a field that is being edited.
  if (!force && document.activeElement?.closest?.("#fan-detail wa-input, #fans-page wa-input")) return updateFanValues();
  fan.shape = shape;
  $("fans-page").hidden = Boolean(fan.sub);
  $("fan-detail").hidden = !fan.sub;
  if (fan.sub?.kind === "fan") renderFanDetail();
  else if (fan.sub?.kind === "curve") renderCurveEditor(fan.sub.id);
  else renderFanOverview();
}

async function refreshFans(force = false) {
  try {
    fan.data = await tuxhub.call("systems.fans.get");
    renderFans(force);
  } catch (e) {
    showError(e);
  }
}

async function loadFans(sub) {
  const m = /^(fan|curve)\/(.+)$/.exec(sub ?? "");
  fan.sub = m ? { kind: m[1], id: decodeURIComponent(m[2]) } : null;
  fan.data = await tuxhub.call("systems.fans.get");
  await loadSetup();
  const o = await tuxhub.call("systems.fans.optimize.status").catch(() => null);
  if (o?.status && Object.keys(o.status).length) [fopt.status, fopt.running] = [o.status, o.running];
  renderFans(true);
  clearInterval(fan.timer);
  fan.timer = setInterval(() => {
    if (!document.hidden && currentPage() === "fans") refreshFans();
  }, 1000);
}

function stopFans() {
  clearInterval(fan.timer);
  fan.timer = null;
}

tuxhub.on("fans-changed", async (p) => {
  if (realError(p?.failed)) showError(p.failed);
  if (currentPage() !== "fans") return;
  await loadSetup();
  refreshFans(true);
});
tuxhub.on("helper-changed", async () => {
  if (currentPage() !== "fans") return;
  await loadSetup();
  refreshFans(true);
});
