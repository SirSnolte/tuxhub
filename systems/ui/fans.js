// Fans tab: every fan and pump with live values, the temperature sources
// and the groups. `#fans` is the overview, `#fans/fan/<id>` one fan.
// The service reads hwmon itself; this page asks for the values once a
// second while it is visible.

"use strict";

const fan = { data: null, timer: null, sub: null, shape: "" };

const SOURCE_ICONS = { cpu: "cpu", gpu: "monitor", water: "droplet", board: "circuit-board" };
const DEVICE_ORDER = ["board", "cooler", "gpu", "cpu", "drive", "memory", "other"];

function fanConfig() {
  return fan.data?.config ?? { fans: {}, groups: [] };
}

function fanEntry(id) {
  return fanConfig().fans[id] ?? { kind: "fan", cpu: false };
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

// Who sets the fan today. Systems itself controls nothing yet.
function fanState(f) {
  if (f.control === "none") return f.read_only ? "read_only" : "speed_only";
  return f.device === "gpu" ? "card" : "bios";
}

function fanGroup(f) {
  const g = fanEntry(f.id).group;
  return fanConfig().groups.find((x) => x.id === g) ?? null;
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

function fanTags(f) {
  const tags = [];
  if (isPump(f)) tags.push(el("wa-tag", { size: "small", variant: "warning", textContent: t("fans.kind.pump") }));
  const state = fanState(f);
  tags.push(el("wa-tag", { size: "small", variant: "neutral", appearance: "outlined", textContent: t(`fans.state.${state}`) }));
  return tags;
}

function fanCard(f) {
  const icon = el("wa-icon", { src: "icons/fan.svg", ariaHidden: "true" });
  spinFor(icon, f.rpm ?? 0);
  const bar = el("wa-progress-bar", { value: f.percent ?? 0, ariaLabel: t("fans.output") });
  bar.hidden = f.percent == null;
  return el(
    "a",
    { className: "fan", href: `#fans/fan/${encodeURIComponent(f.id)}`, dataset: { fan: f.id, key: f.id } },
    el("span", { className: "tile-head" }, icon, el("strong", { className: "tile-name", textContent: fanName(f) })),
    el(
      "span",
      { className: "wa-split" },
      el("span", { className: "rpm", textContent: fmtRpm(f.rpm), dataset: { rpm: "" } }),
      el("span", { className: "muted small", textContent: f.percent == null ? "" : `${f.percent} %`, dataset: { pct: "" } }),
    ),
    bar,
    el("span", { className: "muted small tile-detail", textContent: `${f.header} · ${f.chip}` }),
    el("span", { className: "meta" }, ...fanTags(f)),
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

// Why nothing can be set, in the words of the user.
function fanNotes() {
  const fans = fan.data?.fans ?? [];
  const notes = [];
  if (!fans.some((f) => f.device === "board" || f.device === "cooler")) notes.push(["warning", "triangle-alert", "fans.note.board"]);
  if (fans.some((f) => f.chip === "amdgpu" && f.control === "none")) notes.push(["neutral", "monitor", "fans.note.amdgpu"]);
  if (fans.some((f) => f.read_only && f.chip !== "amdgpu")) notes.push(["neutral", "lock", "fans.note.read_only"]);
  return notes;
}

function stateLine() {
  const fans = fan.data?.fans ?? [];
  if (!fans.length) return t("fans.head.none");
  const able = fans.filter((f) => f.control !== "none").length;
  return t("fans.head.read", { n: fans.length, able });
}

function renderFanOverview() {
  const page = $("fans-page");
  const fans = fan.data?.fans ?? [];
  const sources = fan.data?.sources ?? [];
  const head = el(
    "div",
    { className: "wa-split fan-head" },
    el("div", { className: "wa-stack wa-gap-3xs" }, el("h1", { textContent: t("nav.fans") }), el("span", { className: "muted", textContent: stateLine(), id: "fans-state" })),
    el(
      "wa-button",
      { size: "small", appearance: "outlined", onclick: () => askGroup(null) },
      el("wa-icon", { slot: "start", src: "icons/plus.svg", ariaHidden: "true" }),
      t("fans.group.new"),
    ),
  );
  const notes = fanNotes().map(([variant, icon, key]) =>
    el("wa-callout", { variant, size: "small" }, el("wa-icon", { slot: "icon", src: `icons/${icon}.svg`, ariaHidden: "true" }), t(key)),
  );
  const parts = [head, ...notes];
  if (sources.length) parts.push(el("div", { className: "tiles" }, ...sources.map(sourceTile)));
  if (fans.length) {
    parts.push(el("h2", { className: "section-title", textContent: t("fans.list") }));
    const box = el("div", { className: "fan-groups" });
    for (const s of fanSections()) {
      box.append(groupHead(s.title, s.list.length, s.group));
      box.append(s.list.length ? el("div", { className: "fan-grid" }, ...s.list.map(fanCard)) : el("p", { className: "muted small", textContent: t("fans.group.empty") }));
    }
    parts.push(box);
  } else {
    parts.push(el("p", { className: "muted", textContent: t("fans.none") }));
  }
  parts.push(safetyCard());
  page.replaceChildren(...parts);
}

function safetyCard() {
  const rules = ["fans.rule.end", "fans.rule.sensor", "fans.rule.stopped", "fans.rule.pump"];
  return el(
    "wa-details",
    { summary: t("fans.safety") },
    el(
      "div",
      { className: "wa-stack wa-gap-s" },
      el("p", { className: "muted small", textContent: t("fans.safety.help") }),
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
  for (const f of fan.data?.fans ?? []) {
    const card = document.querySelector(`.fan[data-fan="${CSS.escape(f.id)}"]`);
    if (!card) continue;
    setValue(card.querySelector("[data-rpm]"), fmtRpm(f.rpm));
    setValue(card.querySelector("[data-pct]"), f.percent == null ? "" : `${f.percent} %`);
    card.querySelector("wa-progress-bar").value = f.percent ?? 0;
    spinFor(card.querySelector(".tile-head wa-icon"), f.rpm ?? 0);
  }
  if (fan.sub) updateFanDetailValues();
}

// ---------------------------------------------------------------- Detail

function currentFan() {
  return fan.data?.fans.find((f) => f.id === fan.sub) ?? null;
}

function fact(label, value, key) {
  return el("div", {}, el("span", { className: "muted small", textContent: label }), el("strong", { textContent: value, dataset: key ? { fact: key } : {} }));
}

function renderFanDetail() {
  const box = $("fan-detail");
  const f = currentFan();
  const back = el("a", { href: "#fans", className: "back" }, el("wa-icon", { src: "icons/arrow-left.svg", ariaHidden: "true" }), el("span", { textContent: t("back") }));
  if (!f) {
    // Edge case 5: the driver went away while the page was open.
    box.replaceChildren(back, el("wa-callout", { variant: "warning" }, el("wa-icon", { slot: "icon", src: "icons/triangle-alert.svg", ariaHidden: "true" }), t("fans.gone")));
    return;
  }
  const entry = fanEntry(f.id);
  const group = fanGroup(f);
  const sub = [f.header, f.chip, group ? t("fans.in_group", { name: group.name }) : ""].filter(Boolean).join(" · ");
  const head = el(
    "div",
    { className: "wa-split fan-head" },
    el("div", { className: "wa-stack wa-gap-3xs" }, el("h1", { textContent: fanName(f) }), el("span", { className: "muted", textContent: sub })),
    el("div", { className: "live-big" }, el("span", { textContent: fmtRpm(f.rpm), id: "fan-rpm" }), el("span", { className: "muted small", textContent: f.percent == null ? "" : `${f.percent} %`, id: "fan-pct" })),
  );

  const state = fanState(f);
  const control = el(
    "wa-card",
    {},
    el("strong", { slot: "header", textContent: t("fans.control") }),
    el(
      "div",
      { className: "wa-stack wa-gap-s" },
      el("div", { className: "facts" }, fact(t("fans.who"), t(`fans.state.${state}`)), fact(t("fans.mode"), f.enable == null ? "–" : t(`fans.enable.${Math.min(f.enable, 2)}`), "enable")),
      el("p", { className: "muted small", textContent: t(`fans.state.${state}.help`) }),
    ),
  );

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
  cpu.addEventListener("change", () => saveFanEntry(f.id, { cpu: cpu.checked }));
  const settingsCard = el(
    "wa-card",
    {},
    el("strong", { slot: "header", textContent: t("fans.settings") }),
    el("div", { className: "wa-stack wa-gap-m" }, name, el("div", { className: "form-grid" }, kind, groups), cpu),
  );

  const characteristic = el(
    "wa-card",
    {},
    el("strong", { slot: "header", textContent: t("fans.characteristic") }),
    el(
      "div",
      { className: "wa-stack wa-gap-s" },
      el("p", { className: "muted small", textContent: t("fans.characteristic.none") }),
      el("div", { className: "facts" }, fact(t("fans.rpm.now"), fmtRpm(f.rpm), "rpm"), fact(t("fans.output"), f.percent == null ? "–" : `${f.percent} %`, "pct"), fact(t("fans.pwm.raw"), f.pwm == null ? "–" : String(f.pwm), "pwm")),
    ),
  );

  box.replaceChildren(back, head, el("div", { className: "two-col" }, characteristic, control), settingsCard);
}

function updateFanDetailValues() {
  const f = currentFan();
  if (!f || !$("fan-rpm")) return;
  setValue($("fan-rpm"), fmtRpm(f.rpm));
  setValue($("fan-pct"), f.percent == null ? "" : `${f.percent} %`);
  for (const [key, text] of [
    ["rpm", fmtRpm(f.rpm)],
    ["pct", f.percent == null ? "–" : `${f.percent} %`],
    ["pwm", f.pwm == null ? "–" : String(f.pwm)],
    ["enable", f.enable == null ? "–" : t(`fans.enable.${Math.min(f.enable, 2)}`)],
  ]) {
    const n = $("fan-detail").querySelector(`[data-fact="${key}"]`);
    if (n) setValue(n, text);
  }
}

// ------------------------------------------------------------- Changes

async function saveFanConfig(next) {
  try {
    const config = await tuxhub.call("systems.fans.save", { config: next });
    fan.data.config = config;
    showError(null);
  } catch (e) {
    showError(e);
  }
  renderFans(true);
}

function saveFanEntry(id, change) {
  const config = structuredClone(fanConfig());
  const entry = { ...fanEntry(id), ...change };
  for (const k of Object.keys(entry)) if (entry[k] === undefined) delete entry[k];
  config.fans[id] = entry;
  return saveFanConfig(config);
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

// The fans of a deleted group keep their own settings.
function deleteGroup(group) {
  const config = structuredClone(fanConfig());
  config.groups = config.groups.filter((g) => g.id !== group.id);
  for (const e of Object.values(config.fans)) if (e.group === group.id) delete e.group;
  saveFanConfig(config);
}

// ---------------------------------------------------------------- Loading

// The structure (which fans, names, groups) decides whether the page is
// built anew; values alone only update the numbers.
function fanShape() {
  const d = fan.data;
  return JSON.stringify([d?.fans.map((f) => [f.id, f.control, f.header]), d?.sources.map((s) => s.role), d?.config, locale]);
}

function renderFans(force = false) {
  if (!fan.data) return;
  const shape = fanShape();
  if (!force && shape === fan.shape) return updateFanValues();
  fan.shape = shape;
  $("fans-page").hidden = Boolean(fan.sub);
  $("fan-detail").hidden = !fan.sub;
  if (fan.sub) renderFanDetail();
  else renderFanOverview();
}

async function refreshFans() {
  try {
    fan.data = await tuxhub.call("systems.fans.get");
    renderFans();
  } catch (e) {
    showError(e);
  }
}

async function loadFans(sub) {
  const m = /^fan\/(.+)$/.exec(sub ?? "");
  fan.sub = m ? decodeURIComponent(m[1]) : null;
  fan.data = await tuxhub.call("systems.fans.get");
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

tuxhub.on("fans-changed", () => {
  if (currentPage() === "fans") refreshFans();
});
