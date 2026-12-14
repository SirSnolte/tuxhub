// Curves of the fans tab: what a curve gives at a temperature (for the
// drawings only; the root service computes the real values), the cards of
// the overview and the editor at `#fans/curve/<id>`.

"use strict";

const CURVE_TYPES = ["graph", "linear", "flat", "trigger", "mix", "follow"];
const MIX_FNS = ["max", "min", "avg", "sum"];
const SVGNS = "http://www.w3.org/2000/svg";

function svgEl(tag, attrs = {}) {
  const n = document.createElementNS(SVGNS, tag);
  for (const [k, v] of Object.entries(attrs)) n.setAttribute(k, v);
  return n;
}

function fanCurve(id) {
  return fanConfig().curves.find((c) => c.id === id) ?? null;
}

function sourceIds(source) {
  if (!source) return [];
  return typeof source === "string" ? [source] : source.max;
}

function sensorById(id) {
  return fan.data?.sensors.find((s) => s.id === id) ?? null;
}

function sensorName(id) {
  const s = sensorById(id);
  if (!s) return id.split(":").pop();
  const role = (fan.data?.sources ?? []).find((x) => x.sensor === id);
  return role ? t(`fans.source.${role.role}`) : `${s.label} (${s.chip})`;
}

function sourceName(source) {
  const ids = sourceIds(source);
  return ids.length > 1 ? t("fans.curve.highest", { list: ids.map(sensorName).join(", ") }) : sensorName(ids[0] ?? "");
}

function sourceTemp(source) {
  const values = sourceIds(source).map((id) => sensorById(id)?.celsius).filter((v) => v != null);
  return values.length ? Math.max(...values) : null;
}

function interpolate(points, temp) {
  if (temp <= points[0][0]) return points[0][1];
  const last = points[points.length - 1];
  if (temp >= last[0]) return last[1];
  for (let i = 1; i < points.length; i++) {
    const [t0, p0] = points[i - 1];
    const [t1, p1] = points[i];
    if (temp <= t1) return p0 + ((temp - t0) / (t1 - t0)) * (p1 - p0);
  }
  return last[1];
}

// Output of a curve at `temp` (no hysteresis): for drawings.
function curveAt(c, temp, depth = 0) {
  if (!c || depth > 8) return 0;
  switch (c.type) {
    case "graph":
      return interpolate(c.points, temp);
    case "linear":
      return interpolate([c.from, c.to], temp);
    case "flat":
      return c.percent;
    case "trigger":
      return temp >= c.on ? c.load : c.idle;
    case "mix": {
      const v = c.curves.map((id) => curveAt(fanCurve(id), temp, depth + 1));
      if (c.fn === "min") return Math.min(...v);
      if (c.fn === "avg") return v.reduce((a, b) => a + b, 0) / v.length;
      if (c.fn === "sum") return Math.min(100, v.reduce((a, b) => a + b, 0));
      return Math.max(...v);
    }
    default:
      return 50;
  }
}

function curveSummary(c) {
  switch (c.type) {
    case "graph":
      return t("fans.curve.sum.graph", { src: sourceName(c.source), n: c.points.length, h: c.hysteresis ?? 2 });
    case "linear":
      return t("fans.curve.sum.linear", { src: sourceName(c.source), t0: c.from[0], t1: c.to[0], p0: c.from[1], p1: c.to[1] });
    case "flat":
      return t("fans.curve.sum.flat", { p: c.percent });
    case "trigger":
      return t("fans.curve.sum.trigger", { src: sourceName(c.source), on: c.on, load: c.load, off: c.off, idle: c.idle });
    case "mix":
      return t("fans.curve.sum.mix", { fn: t(`fans.mix.${c.fn}`), list: c.curves.map((id) => fanCurve(id)?.name ?? id).join(", ") });
    case "follow": {
      const f = fan.data?.fans.find((x) => x.id === c.fan);
      return t("fans.curve.sum.follow", { fan: f ? fanName(f) : c.fan, offset: `${c.offset >= 0 ? "+" : ""}${c.offset ?? 0}` });
    }
  }
  return "";
}

// Fans and groups that use a curve in the active profile.
function curveUsers(id) {
  const controls = activeProfile()?.controls ?? {};
  const users = [];
  for (const [key, ctl] of Object.entries(controls)) {
    if (ctl.mode !== "curve" || ctl.curve !== id) continue;
    if (key.startsWith("group:")) users.push(fanConfig().groups.find((g) => `group:${g.id}` === key)?.name ?? key);
    else {
      const f = fan.data?.fans.find((x) => x.id === key);
      users.push(f ? fanName(f) : key);
    }
  }
  return users;
}

// Used anywhere (any profile, inside a mix)?
function curveInUse(id) {
  const cfg = fanConfig();
  return cfg.profiles.some((p) => Object.values(p.controls ?? {}).some((c) => c.mode === "curve" && c.curve === id)) || cfg.curves.some((c) => c.type === "mix" && c.curves.includes(id));
}

function miniPath(c) {
  const pts = [];
  for (let temp = 20; temp <= 100; temp += 2) pts.push([((temp - 20) / 80) * 200, 44 - (curveAt(c, temp) / 100) * 40]);
  return pts.map((q, i) => `${i ? "L" : "M"}${q[0].toFixed(1)},${q[1].toFixed(1)}`).join("");
}

function curveCard(c) {
  const svg = svgEl("svg", { viewBox: "0 0 200 46", preserveAspectRatio: "none", "aria-hidden": "true" });
  svg.append(svgEl("path", c.type === "follow" ? { class: "line", d: "M0,30 C60,30 80,14 200,14", "stroke-dasharray": "4 3" } : { class: "line", d: miniPath(c) }));
  const users = curveUsers(c.id);
  return el(
    "a",
    { className: "curve", href: `#fans/curve/${encodeURIComponent(c.id)}`, dataset: { key: c.id } },
    el("span", { className: "wa-split" }, el("strong", { textContent: c.name }), el("wa-badge", { variant: "neutral", appearance: "outlined", textContent: t(`fans.type.${c.type}`) })),
    svg,
    el("span", { className: "muted small", textContent: curveSummary(c) }),
    el("span", { className: "muted small", textContent: users.length ? `→ ${users.join(", ")}` : t("fans.curve.unused") }),
  );
}

function curveSection() {
  const curves = fanConfig().curves;
  const head = el(
    "div",
    { className: "wa-split" },
    el("h2", { className: "section-title", textContent: t("fans.curves") }),
    el(
      "wa-button",
      { size: "small", appearance: "plain", onclick: () => newCurve() },
      el("wa-icon", { slot: "start", src: "icons/plus.svg", ariaHidden: "true" }),
      t("fans.curve.new"),
    ),
  );
  const body = curves.length ? el("div", { className: "curve-grid" }, ...curves.map(curveCard)) : el("p", { className: "muted small", textContent: t("fans.curves.none") });
  return [head, body];
}

function curveId(name) {
  const base = name.toLowerCase().normalize("NFKD").replace(/[^a-z0-9]+/g, "-").replace(/^-|-$/g, "") || "curve";
  const used = new Set(fanConfig().curves.map((c) => c.id));
  let id = base.slice(0, 40);
  for (let n = 2; used.has(id); n++) id = `${base.slice(0, 40)}-${n}`;
  return id;
}

// A new graph curve on the processor (or the first sensor).
async function newCurve() {
  const src = (fan.data?.sources ?? []).find((s) => s.role === "cpu")?.sensor ?? fan.data?.sensors[0]?.id;
  const name = t("fans.curve.default", { n: fanConfig().curves.length + 1 });
  const c = src
    ? { id: curveId(name), name, type: "graph", source: src, points: [[30, 25], [50, 35], [70, 60], [85, 100]], hysteresis: 2, response: 0, smoothing: 2, hysteresis_down_only: true }
    : { id: curveId(name), name, type: "flat", percent: 50 };
  const config = structuredClone(fanConfig());
  config.curves.push(c);
  if (await saveFanConfig(config)) location.hash = `#fans/curve/${encodeURIComponent(c.id)}`;
}

// Defaults when the type of a curve changes; name and sensor stay.
function retype(c, type) {
  const src = c.source ?? (fan.data?.sources ?? []).find((s) => s.role === "cpu")?.sensor ?? fan.data?.sensors[0]?.id;
  const base = { id: c.id, name: c.name, type };
  const other = fanConfig().curves.filter((x) => x.id !== c.id).map((x) => x.id);
  switch (type) {
    case "graph":
      return { ...base, source: src, points: c.type === "linear" ? [c.from, c.to] : [[30, 25], [50, 35], [70, 60], [85, 100]], hysteresis: 2, response: 0, smoothing: 2, hysteresis_down_only: true };
    case "linear":
      return { ...base, source: src, from: c.points?.[0] ?? [30, 25], to: c.points?.at(-1) ?? [80, 100], hysteresis: 2, response: 0, smoothing: 2 };
    case "flat":
      return { ...base, percent: Math.round(curveAt(c, sourceTemp(c.source) ?? 50)) || 50 };
    case "trigger":
      return { ...base, source: src, idle: 30, load: 70, on: 65, off: 55, response: 0 };
    case "mix":
      return { ...base, fn: "max", curves: other.slice(0, 2) };
    case "follow":
      return { ...base, fan: fan.data?.fans.find((f) => f.controllable)?.id ?? "", offset: 0 };
  }
  return c;
}

// ------------------------------------------------------------ Editor

const G = { l: 34, r: 350, t: 10, b: 210 };

function domain(c) {
  const temps = c.type === "graph" ? c.points.map((p) => p[0]) : c.type === "linear" ? [c.from[0], c.to[0]] : c.type === "trigger" ? [c.on, c.off] : [];
  const lo = Math.floor(Math.min(20, ...temps) / 10) * 10;
  const hi = Math.ceil(Math.max(100, ...temps) / 10) * 10;
  return [lo, hi];
}

function axes(c) {
  const [lo, hi] = domain(c);
  const x = (temp) => G.l + ((temp - lo) / (hi - lo)) * (G.r - G.l);
  const y = (p) => G.b - (p / 100) * (G.b - G.t);
  const temp = (px) => lo + ((px - G.l) / (G.r - G.l)) * (hi - lo);
  const pct = (py) => ((G.b - py) / (G.b - G.t)) * 100;
  return { lo, hi, x, y, temp, pct };
}

function drawCurve(svg, c, edit) {
  const a = axes(c);
  svg.replaceChildren();
  const grid = svgEl("g", { class: "grid" });
  for (let p = 0; p <= 100; p += 25) {
    grid.append(svgEl("line", { x1: G.l, x2: G.r, y1: a.y(p), y2: a.y(p) }));
    const label = svgEl("text", { class: "axis", x: G.l - 6, y: a.y(p) + 3, "text-anchor": "end" });
    label.textContent = `${p}%`;
    grid.append(label);
  }
  for (let temp = a.lo; temp <= a.hi; temp += 20) {
    const label = svgEl("text", { class: "axis", x: a.x(temp), y: G.b + 16, "text-anchor": "middle" });
    label.textContent = `${temp}°`;
    grid.append(label);
  }
  svg.append(grid);
  const path = [];
  for (let temp = a.lo; temp <= a.hi; temp += 0.5) path.push(`${path.length ? "L" : "M"}${a.x(temp).toFixed(1)},${a.y(curveAt(c, temp)).toFixed(1)}`);
  svg.append(svgEl("path", { class: "area", d: `${path.join("")}L${G.r},${G.b}L${G.l},${G.b}Z` }), svgEl("path", { class: "line", d: path.join("") }));
  // Hysteresis: the curve shifted by its degrees, dashed.
  const h = c.type === "graph" || c.type === "linear" ? (c.hysteresis ?? 2) : 0;
  if (h > 0) {
    const hp = [];
    for (let temp = a.lo; temp <= a.hi; temp += 0.5) hp.push(`${hp.length ? "L" : "M"}${a.x(temp).toFixed(1)},${a.y(curveAt(c, temp - h)).toFixed(1)}`);
    svg.append(svgEl("path", { class: "hyst", d: hp.join("") }));
  }
  if (c.type === "trigger") {
    for (const [temp, key] of [[c.on, "on"], [c.off, "off"]]) {
      svg.append(svgEl("line", { class: "mark", x1: a.x(temp), x2: a.x(temp), y1: G.t, y2: G.b }));
      // "Load from" right of its line, "idle below" left of its own.
      const label = key === "on" ? svgEl("text", { class: "mark-label", x: a.x(temp) + 3, y: G.t + 10 }) : svgEl("text", { class: "mark-label", x: a.x(temp) - 3, y: G.t + 24, "text-anchor": "end" });
      label.textContent = t(`fans.trigger.${key}`);
      svg.append(label);
    }
  }
  // Now: temperature of the source and the value of the curve there.
  const now = sourceTemp(c.source);
  if (now != null && c.source) {
    svg.append(svgEl("line", { class: "now", x1: a.x(now), x2: a.x(now), y1: G.t, y2: G.b }), svgEl("circle", { class: "now-dot", cx: a.x(now), cy: a.y(curveAt(c, now)), r: 4 }));
  }
  if (edit) for (const [i, p] of edit.points().entries()) svg.append(pointHandle(a, p, i, edit));
}

function pointHandle(a, [temp, pct], i, edit) {
  const n = svgEl("circle", { class: "pt", cx: a.x(temp), cy: a.y(pct), r: 6, tabindex: 0, role: "slider", "aria-valuenow": pct, "aria-valuemin": 0, "aria-valuemax": 100 });
  n.setAttribute("aria-label", t("fans.point", { n: i + 1, temp, pct }));
  n.dataset.i = i;
  return n;
}

// A graph used by an AMD card keeps exactly 5 points.
function usedByCard(id) {
  return (fan.data?.fans ?? []).some((f) => f.od && fanControl(f).mode === "curve" && fanControl(f).curve === id);
}

// Graph and linear curves are edited by their points.
function pointEditor(c, onChange) {
  const graph = c.type === "graph";
  const card = usedByCard(c.id);
  return {
    points: () => (graph ? c.points : [c.from, c.to]),
    set(points) {
      if (graph) c.points = points;
      else [c.from, c.to] = points;
      onChange();
    },
    canAdd: graph && !card && c.points.length < 16,
    canRemove: graph && !card && c.points.length > 2,
  };
}

function svgPoint(svg, e) {
  const r = svg.getBoundingClientRect();
  return [((e.clientX - r.left) / r.width) * 360, ((e.clientY - r.top) / r.height) * 240];
}

const clampTo = (v, lo, hi) => Math.min(hi, Math.max(lo, v));

// Moves point `i` and keeps the temperatures rising.
function movePoint(points, i, temp, pct) {
  const next = points.map((p) => [...p]);
  const lo = i > 0 ? next[i - 1][0] + 1 : 0;
  const hi = i < next.length - 1 ? next[i + 1][0] - 1 : 125;
  next[i] = [clampTo(Math.round(temp), lo, hi), clampTo(Math.round(pct), 0, 100)];
  return next;
}

function bindEditor(svg, c, edit, save) {
  let drag = null;
  const redraw = () => drawCurve(svg, c, edit);
  svg.addEventListener("pointerdown", (e) => {
    const pt = e.target.closest(".pt");
    if (!pt) return;
    drag = Number(pt.dataset.i);
    svg.setPointerCapture(e.pointerId);
    pt.classList.add("drag");
  });
  svg.addEventListener("pointermove", (e) => {
    if (drag == null) return;
    const a = axes(c);
    const [x, y] = svgPoint(svg, e);
    edit.set(movePoint(edit.points(), drag, a.temp(x), a.pct(y)));
    redraw();
    svg.querySelector(`.pt[data-i="${drag}"]`)?.classList.add("drag");
  });
  const end = () => {
    if (drag == null) return;
    drag = null;
    save();
  };
  svg.addEventListener("pointerup", end);
  svg.addEventListener("pointercancel", end);
  svg.addEventListener("dblclick", (e) => {
    const pt = e.target.closest(".pt");
    const points = edit.points().map((p) => [...p]);
    if (pt && edit.canRemove) {
      points.splice(Number(pt.dataset.i), 1);
    } else if (!pt && edit.canAdd) {
      const a = axes(c);
      const [x] = svgPoint(svg, e);
      const temp = Math.round(a.temp(x));
      if (points.some((p) => p[0] === temp)) return;
      points.push([temp, Math.round(curveAt(c, temp))]);
      points.sort((p, q) => p[0] - q[0]);
    } else return;
    edit.set(points);
    redraw();
    save();
  });
  // Keyboard: arrows move the focused point (Shift: by 5), Delete removes it.
  svg.addEventListener("keydown", (e) => {
    const pt = e.target.closest(".pt");
    if (!pt) return;
    const i = Number(pt.dataset.i);
    const step = e.shiftKey ? 5 : 1;
    const [temp, pct] = edit.points()[i];
    const moves = { ArrowLeft: [-step, 0], ArrowRight: [step, 0], ArrowUp: [0, step], ArrowDown: [0, -step] };
    if (moves[e.key]) {
      e.preventDefault();
      edit.set(movePoint(edit.points(), i, temp + moves[e.key][0], pct + moves[e.key][1]));
    } else if ((e.key === "Delete" || e.key === "Backspace") && edit.canRemove) {
      e.preventDefault();
      const points = edit.points().filter((_, k) => k !== i);
      edit.set(points);
    } else return;
    redraw();
    svg.querySelector(`.pt[data-i="${Math.min(i, edit.points().length - 1)}"]`)?.focus();
    save();
  });
}

function numberField(label, value, unit, min, max, onChange, attrs = {}) {
  const input = el("wa-input", { type: "number", label, value: String(value ?? ""), min, max, step: attrs.step ?? 1, hint: attrs.hint ?? "" }, el("span", { slot: "end", textContent: unit }));
  input.addEventListener("change", () => {
    const v = Number(input.value);
    if (input.value === "" || !Number.isFinite(v) || v < min || v > max) {
      showError(t("fans.range", { label, min, max, unit }));
      input.value = String(value ?? "");
      return;
    }
    onChange(v);
  });
  return input;
}

function sourceSelect(c, onChange) {
  const sel = el("wa-select", { label: t("fans.curve.source"), multiple: true, hint: t("fans.curve.source.help") });
  for (const s of fan.data?.sensors ?? []) {
    const extra = s.celsius == null ? "" : ` · ${fmtTemp(s.celsius)}`;
    sel.append(el("wa-option", { value: s.id, textContent: `${sensorName(s.id)}${extra}` }));
  }
  sel.value = sourceIds(c.source);
  sel.addEventListener("change", () => {
    const ids = [...(sel.value ?? [])].slice(0, 8);
    if (!ids.length) {
      sel.value = sourceIds(c.source);
      return;
    }
    c.source = ids.length === 1 ? ids[0] : { max: ids };
    onChange();
  });
  return sel;
}

function curveForm(c, save) {
  const changed = () => save();
  const set = (key) => (v) => {
    c[key] = v;
    changed();
  };
  const timing = () => [
    numberField(t("fans.curve.hysteresis"), c.hysteresis ?? 2, "°C", 0, 20, set("hysteresis"), { step: 0.5, hint: t("fans.curve.hysteresis.help") }),
    numberField(t("fans.curve.response"), c.response ?? 0, "s", 0, 60, set("response"), { hint: t("fans.curve.response.help") }),
    numberField(t("fans.curve.smoothing"), c.smoothing ?? 0, "s", 0, 60, set("smoothing"), { hint: t("fans.curve.smoothing.help") }),
  ];
  const parts = [];
  switch (c.type) {
    case "graph": {
      if (usedByCard(c.id)) {
        // The card regulates itself: hysteresis and response do not apply.
        parts.push(el("p", { className: "muted small", textContent: t("fans.od.curve") }), sourceSelect(c, changed));
        break;
      }
      const down = el("wa-switch", { checked: c.hysteresis_down_only ?? true }, t("fans.curve.down_only"));
      down.addEventListener("change", () => set("hysteresis_down_only")(down.checked));
      parts.push(sourceSelect(c, changed), el("div", { className: "form-grid" }, ...timing()), down);
      break;
    }
    case "linear":
      parts.push(
        sourceSelect(c, changed),
        el(
          "div",
          { className: "form-grid" },
          numberField(t("fans.linear.t0"), c.from[0], "°C", 0, 125, (v) => ((c.from = [v, c.from[1]]), changed())),
          numberField(t("fans.linear.p0"), c.from[1], "%", 0, 100, (v) => ((c.from = [c.from[0], v]), changed())),
          numberField(t("fans.linear.t1"), c.to[0], "°C", 0, 125, (v) => ((c.to = [v, c.to[1]]), changed())),
          numberField(t("fans.linear.p1"), c.to[1], "%", 0, 100, (v) => ((c.to = [c.to[0], v]), changed())),
        ),
        el("div", { className: "form-grid" }, ...timing()),
      );
      break;
    case "flat": {
      const slider = el("wa-slider", { label: t("fans.flat.value"), min: 0, max: 100, value: c.percent, withTooltip: true });
      slider.valueFormatter = (v) => `${v} %`;
      slider.addEventListener("input", () => setValue($("flat-value"), `${slider.value} %`));
      slider.addEventListener("change", () => set("percent")(Math.round(slider.value)));
      parts.push(slider);
      break;
    }
    case "trigger":
      parts.push(
        sourceSelect(c, changed),
        el(
          "div",
          { className: "form-grid" },
          numberField(t("fans.trigger.idle"), c.idle, "%", 0, 100, set("idle")),
          numberField(t("fans.trigger.load"), c.load, "%", 0, 100, set("load")),
          numberField(t("fans.trigger.on"), c.on, "°C", 0, 125, set("on")),
          numberField(t("fans.trigger.off"), c.off, "°C", 0, 125, set("off")),
          numberField(t("fans.curve.response"), c.response ?? 0, "s", 0, 60, set("response")),
        ),
      );
      break;
    case "mix": {
      const fn = el("wa-select", { label: t("fans.mix.fn"), value: c.fn }, ...MIX_FNS.map((f) => el("wa-option", { value: f, textContent: t(`fans.mix.${f}`) })));
      fn.addEventListener("change", () => set("fn")(fn.value));
      const list = el("wa-select", { label: t("fans.mix.curves"), multiple: true, hint: t("fans.mix.curves.help") });
      for (const x of fanConfig().curves.filter((x) => x.id !== c.id)) list.append(el("wa-option", { value: x.id, textContent: x.name }));
      list.value = c.curves;
      list.addEventListener("change", () => {
        const ids = [...(list.value ?? [])];
        if (ids.length < 2 || ids.length > 8) {
          showError(t("fans.mix.count"));
          list.value = c.curves;
          return;
        }
        set("curves")(ids);
      });
      parts.push(fn, list);
      break;
    }
    case "follow": {
      const target = el("wa-select", { label: t("fans.follow.fan"), value: c.fan });
      for (const f of (fan.data?.fans ?? []).filter((f) => f.controllable)) target.append(el("wa-option", { value: f.id, textContent: fanName(f) }));
      target.addEventListener("change", () => set("fan")(target.value));
      parts.push(target, numberField(t("fans.follow.offset"), c.offset ?? 0, "%", -100, 100, set("offset")));
      break;
    }
  }
  return parts;
}

function renderCurveEditor(id) {
  const box = $("fan-detail");
  const back = el("a", { href: "#fans", className: "back" }, el("wa-icon", { src: "icons/arrow-left.svg", ariaHidden: "true" }), el("span", { textContent: t("back") }));
  const stored = fanCurve(id);
  if (!stored) {
    box.replaceChildren(back, el("p", { className: "muted", textContent: t("fans.curve.gone") }));
    return;
  }
  const c = structuredClone(stored);
  const save = async () => {
    const config = structuredClone(fanConfig());
    config.curves = config.curves.map((x) => (x.id === c.id ? c : x));
    await saveFanConfig(config);
  };

  const name = el("wa-input", { value: c.name, maxlength: 64, className: "title-input", ariaLabel: t("fans.curve.name") });
  name.addEventListener("change", () => {
    if (!name.value.trim()) return (name.value = c.name);
    c.name = name.value.trim();
    save();
  });
  const users = curveUsers(c.id);
  const remove = el("wa-button", { size: "small", appearance: "outlined", variant: "danger", textContent: t("fans.curve.delete"), disabled: curveInUse(c.id) });
  remove.title = curveInUse(c.id) ? t("fans.curve.delete.used") : "";
  remove.addEventListener("click", async () => {
    const config = structuredClone(fanConfig());
    config.curves = config.curves.filter((x) => x.id !== c.id);
    if (await saveFanConfig(config)) location.hash = "#fans";
  });
  const head = el(
    "div",
    { className: "wa-split fan-head" },
    el("div", { className: "wa-stack wa-gap-3xs" }, name, el("span", { className: "muted", textContent: users.length ? t("fans.curve.used", { list: users.join(", ") }) : t("fans.curve.unused") })),
    remove,
  );

  const type = el("wa-radio-group", { label: t("fans.curve.type"), orientation: "horizontal", value: c.type }, ...CURVE_TYPES.map((x) => el("wa-radio", { value: x, appearance: "button", textContent: t(`fans.type.${x}`) })));
  type.addEventListener("change", async () => {
    if (type.value === c.type) return;
    if (type.value === "mix" && fanConfig().curves.length < 3) {
      showError(t("fans.mix.count"));
      type.value = c.type;
      return;
    }
    const next = retype(c, type.value);
    for (const k of Object.keys(c)) delete c[k];
    Object.assign(c, next);
    await save();
  });

  const graphCard = el("wa-card", { className: "graph-card" });
  const now = sourceTemp(c.source);
  graphCard.append(
    el(
      "div",
      { slot: "header", className: "wa-split" },
      el("strong", { textContent: t("fans.curve.graph") }),
      el("span", { className: "muted small", id: "now-marker", textContent: now != null && c.source ? t("fans.curve.now", { temp: Math.round(now), pct: Math.round(curveAt(c, now)) }) : "" }),
    ),
  );
  if (c.type === "flat") {
    graphCard.append(el("div", { className: "flat-box" }, el("span", { className: "flat-value", id: "flat-value", textContent: `${c.percent} %` })));
  } else if (c.type === "follow") {
    graphCard.append(el("p", { className: "muted", textContent: curveSummary(c) }));
  } else {
    const svg = svgEl("svg", { class: `chart${c.type === "graph" || c.type === "linear" ? " editor" : ""}`, viewBox: "0 0 360 240", role: "img", "aria-label": t("fans.curve.graph") });
    const edit = c.type === "graph" || c.type === "linear" ? pointEditor(c, () => {}) : null;
    drawCurve(svg, c, edit);
    if (edit) bindEditor(svg, c, edit, save);
    graphCard.append(svg);
    if (c.type === "graph") graphCard.append(el("p", { className: "muted small", textContent: t("fans.curve.tip") }));
  }
  const form = el("wa-card", {}, el("strong", { slot: "header", textContent: t("fans.curve.input") }), el("div", { className: "wa-stack wa-gap-m" }, ...curveForm(c, save)));
  box.replaceChildren(back, head, type, el("p", { className: "muted small", textContent: t(`fans.type.${c.type}.help`) }), el("div", { className: "two-col curve-cols" }, graphCard, form));
}

// Live: the marker of the curve on the open editor page.
function updateCurveLive() {
  const c = fanCurve(fan.sub?.id);
  const marker = $("now-marker");
  if (!c || !marker || !c.source) return;
  const now = sourceTemp(c.source);
  if (now != null) setValue(marker, t("fans.curve.now", { temp: Math.round(now), pct: Math.round(curveAt(c, now)) }));
  const svg = $("fan-detail").querySelector("svg.chart");
  const a = axes(c);
  const line = svg?.querySelector(".now");
  const dot = svg?.querySelector(".now-dot");
  if (line && dot && now != null) {
    line.setAttribute("x1", a.x(now));
    line.setAttribute("x2", a.x(now));
    dot.setAttribute("cx", a.x(now));
    dot.setAttribute("cy", a.y(curveAt(c, now)));
  }
}
