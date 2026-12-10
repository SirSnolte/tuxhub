// "Optimize automatically" (spec §8.6): a dialog in four steps. Goal and
// limits, what the test does, the measurement with its progress, and the
// result before/after with "Apply" (a new profile; the old one stays).

"use strict";

const fopt = { dialog: null, step: 1, status: null, goal: "balanced", cpu: 85, gpu: 90, water: 40, mic: true, calibrate: true };

const OPT_PHASES = ["quiet", "calibrate", "before", "idle", "cpu", "gpu", "both", "check"];

function optPhaseIndex(s) {
  const p = s?.phase;
  if (!p) return -1;
  if (p.phase === "scenario") return OPT_PHASES.indexOf(p.name);
  if (p.phase === "done") return OPT_PHASES.length;
  return OPT_PHASES.indexOf(p.phase);
}

function optStep(n) {
  fopt.step = n;
  renderOptimize();
}

function optNumber(key, label, min, max) {
  return numberField(label, fopt[key], "°C", min, max, (v) => (fopt[key] = v));
}

function optPane1() {
  const goal = el(
    "wa-radio-group",
    { label: t("fans.opt.goal"), value: fopt.goal },
    ...["quiet", "balanced", "cool"].map((g) => el("wa-radio", { value: g, textContent: t(`fans.opt.goal.${g}`) })),
  );
  goal.addEventListener("change", () => (fopt.goal = goal.value));
  const water = (fan.data?.sources ?? []).some((s) => s.role === "water");
  return [goal, el("div", { className: "form-grid" }, optNumber("cpu", t("fans.opt.cpu"), 50, 95), optNumber("gpu", t("fans.opt.gpu"), 50, 100), water ? optNumber("water", t("fans.opt.water"), 30, 50) : "")];
}

function optPane2() {
  const mic = el("wa-switch", { checked: fopt.mic, hint: t("fans.opt.mic.help") }, t("fans.opt.mic"));
  mic.addEventListener("change", () => (fopt.mic = mic.checked));
  const cal = el("wa-checkbox", { checked: fopt.calibrate }, t("fans.opt.calibrate"));
  cal.addEventListener("change", () => (fopt.calibrate = cal.checked));
  return [callout("warning", "triangle-alert", t("fans.opt.warning")), mic, cal];
}

function optPane3() {
  const s = fopt.status;
  const now = optPhaseIndex(s);
  const temp = (role) => fmtTemp((fan.data?.sources ?? []).find((x) => x.role === role)?.celsius);
  const items = OPT_PHASES.map((p, i) => el("li", { className: i < now ? "done" : i === now ? "now" : "", textContent: t(`fans.opt.phase.${p}`) }));
  return [
    el(
      "div",
      { className: "run-now" },
      fact(t("fans.opt.now"), now >= 0 && now < OPT_PHASES.length ? t(`fans.opt.phase.${OPT_PHASES[now]}`) : "–", "opt-step"),
      fact(t("fans.source.cpu"), temp("cpu"), "opt-cpu"),
      fact(t("fans.source.gpu"), temp("gpu"), "opt-gpu"),
    ),
    el("wa-progress-bar", { value: s?.progress ?? 0, id: "opt-bar" }),
    el("ol", { className: "run-list" }, ...items),
    el("p", { className: "muted small", textContent: t("fans.opt.abort.help") }),
  ];
}

function foptRow(label, before, after, better) {
  return el("tr", {}, el("td", { textContent: label }), el("td", { textContent: before }), el("td", { className: better ? "better" : "", textContent: after }));
}

function optPane4() {
  const o = fopt.status?.outcome;
  if (!o) return [callout("neutral", "triangle-alert", t(`fans.opt.aborted.${fopt.status?.phase?.why ?? "user"}`))];
  const b = o.before.temps;
  const a = o.after.temps;
  const db = (x) => (x == null || o.quiet == null ? "–" : `+${Math.round(x - o.quiet)} dB`);
  const rows = [
    foptRow(t("fans.opt.row.cpu"), fmtTemp(b.cpu_peak), fmtTemp(a.cpu_peak), a.cpu_peak < b.cpu_peak),
    foptRow(t("fans.opt.row.gpu"), fmtTemp(b.gpu_peak), fmtTemp(a.gpu_peak), a.gpu_peak < b.gpu_peak),
  ];
  if (o.quiet != null) rows.push(foptRow(t("fans.opt.row.noise"), db(o.before.noise), db(o.after.noise), o.after.noise < o.before.noise));
  const curves = o.config.curves.filter((c) => c.id.startsWith("optimized-"));
  return [
    callout("success", "circle-check", t("fans.opt.found")),
    el("table", { className: "result" }, el("tr", {}, el("th", {}), el("th", { textContent: t("fans.opt.before") }), el("th", { textContent: t("fans.opt.after") })), ...rows),
    el("div", { className: "curve-grid" }, ...curves.map((c) => el("div", { className: "curve" }, el("strong", { textContent: c.name }), (() => {
      const svg = svgEl("svg", { viewBox: "0 0 200 46", preserveAspectRatio: "none", "aria-hidden": "true" });
      svg.append(svgEl("path", { class: "line", d: miniPath(c) }));
      return svg;
    })(), el("span", { className: "muted small", textContent: c.points.map(([tt, p]) => `${tt}° ${p}%`).join(" · ") })))),
    el("p", { className: "muted small", textContent: t("fans.opt.apply.help") }),
  ];
}

function renderOptimize() {
  const d = fopt.dialog;
  if (!d) return;
  const steps = el("div", { className: "steps" }, ...[1, 2, 3, 4].map((n) => el("span", { className: n <= fopt.step ? "on" : "", textContent: t(`fans.opt.step.${n}`) })));
  const pane = el("div", { className: "wa-stack wa-gap-m" }, ...[optPane1, optPane2, optPane3, optPane4][fopt.step - 1]());
  const back = el("wa-button", { slot: "footer", appearance: "plain", textContent: t("fans.opt.back"), onclick: () => optStep(fopt.step - 1) });
  const footer = [];
  if (fopt.step === 1) footer.push(el("wa-button", { slot: "footer", variant: "brand", textContent: t("fans.opt.next"), onclick: () => optStep(2) }));
  if (fopt.step === 2) footer.push(back, el("wa-button", { slot: "footer", variant: "brand", textContent: t("fans.opt.start"), onclick: startOptimize }));
  if (fopt.step === 3) footer.push(el("wa-button", { slot: "footer", variant: "danger", appearance: "outlined", textContent: t("fans.opt.abort"), onclick: () => tuxhub.call("systems.fans.optimize.abort").catch(showError) }));
  if (fopt.step === 4) {
    footer.push(el("wa-button", { slot: "footer", appearance: "outlined", textContent: t(fopt.status?.outcome ? "fans.opt.discard" : "fans.opt.close"), onclick: () => (d.open = false) }));
    if (fopt.status?.outcome) footer.push(el("wa-button", { slot: "footer", variant: "brand", textContent: t("fans.opt.apply"), onclick: applyOptimize }));
  }
  d.replaceChildren(steps, pane, ...footer);
}

function openOptimize() {
  if (!fopt.dialog) {
    fopt.dialog = el("wa-dialog", { className: "optimize", label: t("fans.opt.title") });
    // Closing during the measurement only hides the dialog; it goes on.
    document.body.append(fopt.dialog);
  }
  fopt.dialog.label = t("fans.opt.title");
  fopt.step = fopt.status && fopt.status.progress < 100 && !fopt.status.outcome && optPhaseIndex(fopt.status) >= 0 && fopt.running ? 3 : 1;
  renderOptimize();
  fopt.dialog.open = true;
}

async function startOptimize() {
  try {
    await tuxhub.call("systems.fans.optimize.start", { goal: fopt.goal, cpu_max: fopt.cpu, gpu_max: fopt.gpu, water_max: fopt.water, mic: fopt.mic, calibrate: fopt.calibrate });
    fopt.running = true;
    fopt.status = null;
    optStep(3);
  } catch (e) {
    showError(e);
  }
}

async function applyOptimize() {
  try {
    const config = await tuxhub.call("systems.fans.optimize.apply");
    fan.data.config = config;
    fopt.dialog.open = false;
    renderFans(true);
  } catch (e) {
    showError(e);
  }
}

tuxhub.on("fans-optimize", (status) => {
  fopt.status = status;
  const done = ["done", "aborted"].includes(status?.phase?.phase);
  fopt.running = !done;
  if (!fopt.dialog) return;
  if (done && fopt.step === 3) return optStep(4);
  if (fopt.step === 3) {
    const bar = $("opt-bar");
    if (bar) bar.value = status.progress;
    renderOptimize();
  }
});
