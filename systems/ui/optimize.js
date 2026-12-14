// "Optimize": one button for everything harmless, and one for each point.
// The service looks and acts; this page shows its points and asks first.

"use strict";

const OPT_SECTIONS = ["problem", "current", "old", "fast"];
const OPT_ICONS = {
  release: "sparkles", "release-updates": "sparkles", caches: "sparkles", containers: "boxes", system: "refresh-cw", drivers: "cpu", flatpak: "layout-grid", firmware: "cpu", packages: "package", coredumps: "file-text",
  journal: "file-text", snaps: "package", orphans: "package", storage: "hard-drive", memory: "memory-stick", autostart: "play", power: "gauge", trim: "hard-drive", boot: "activity",
};
const opt = { data: null, off: new Set(), asked: false, pending: null };

async function loadOptimize() {
  if (!hw.overview) await loadOverview();
  opt.data = await tuxhub.call("systems.optimize.result");
  // The clock of the service, for the time left.
  opt.offset = Date.now() - (opt.data.now ?? Date.now());
  // The first visit looks by itself.
  if (!opt.data.checked && !opt.data.job && !opt.asked) {
    opt.asked = true;
    return optimizeCheck();
  }
  if (currentPage() === "cleanup" && !cl.drive) renderCleanup();
}

const optimizeCheck = () => tuxhub.call("systems.optimize.check").then(loadOptimize);
const optChosen = () => opt.data.points.filter((p) => p.auto && p.run && p.state === "todo" && !opt.off.has(p.id));
const optTitle = (p) => (p.kind === "crash" ? t("opt.crash", { name: p.name.split("/").pop() }) : p.section === "problem" && p.name ? t(`opt.${p.kind}`, { name: p.name.replace(/^app-|(@autostart)?\.service$/g, "").replaceAll("\\x2d", "-") }) : t(`opt.${p.kind}`));

function optText(p) {
  const result = opt.data.results[p.id];
  if (result && result !== "done") return t(`opt.result.${result}`);
  const key = STRINGS.en[`opt.${p.kind}.${p.state}`] ? `opt.${p.kind}.${p.state}` : `opt.${p.kind}.todo`;
  const name = p.kind === "power" && STRINGS.en[`opt.profile.${p.name}`] ? t(`opt.profile.${p.name}`) : p.name;
  return t(key, { n: p.count ?? 0, size: fmtBytes(p.size ?? 0), name: name ?? "", names: p.kind === "memory" ? runningApps("ram").slice(0, 2).map((x) => x.name).join(", ") : "" });
}

// --------------------------------------------------------------- Progress

// The share of the whole run that is done: finished steps plus the part of
// the current one.
function optShare(d) {
  const steps = d.steps ?? [];
  if (!steps.length) return null;
  const done = steps.filter((id) => id !== d.step && d.results[id]).length;
  return Math.min(1, (done + (d.activity?.share ?? 0)) / steps.length);
}

// "about 4 min left", from how long it took so far.
function optLeft(share, since) {
  const elapsed = Date.now() - opt.offset - since;
  if (share == null || share < 0.03 || elapsed < 5000) return t("opt.left.unknown");
  const left = Math.round((elapsed * (1 - share)) / share / 60000);
  if (left < 1) return t("opt.left.minute");
  if (left < 60) return t("opt.left.minutes", { n: left });
  return t("opt.left.hours", { h: Math.floor(left / 60), m: left % 60 });
}

// What the current step does, in words.
function optActivity(p) {
  const a = opt.data.activity;
  if (!a && asking?.for === "optimize") return promptText(asking);
  if (!a) return p.needs.includes("password") ? t("opt.act.password") : t("opt.busy");
  const key = a.n != null && STRINGS.en[`opt.act.${a.key}.n`] ? `opt.act.${a.key}.n` : `opt.act.${a.key}`;
  const text = t(STRINGS.en[key] ? key : "opt.act.work", { n: a.n, of: a.of, name: a.name ?? "" }).replace(/: $/, "");
  return a.share != null && a.n == null ? `${text.replace(/ …$/, "")} · ${Math.round(a.share * 100)} %` : text;
}

function optBar(share, label) {
  return el("wa-progress-bar", { className: "opt-bar", value: share == null ? 0 : Math.round(share * 100), indeterminate: share == null, ariaLabel: label });
}

// ------------------------------------------------------------------ Asking

// Shows what happens, then runs it.
function askOptimize(points) {
  opt.pending = points.map((p) => p.id);
  $("optimize-list").replaceChildren(
    ...points.map((p) => el("li", {}, el("span", { textContent: optTitle(p) }), el("span", { className: "muted", textContent: p.needs.map((n) => t(`opt.needs.${n}`)).join(", ") }))),
    ...(points.length === 1 && points[0].kind === "orphans" ? points[0].list.map((x) => el("li", { className: "muted small", textContent: x })) : []),
  );
  $("optimize-dialog").open = true;
}

$("optimize-start").addEventListener("click", () => {
  $("optimize-dialog").open = false;
  tuxhub.call("systems.optimize.run", { ids: opt.pending }).then(loadOptimize).catch(showError);
});
$("restart-confirm").addEventListener("click", () => {
  $("restart-dialog").open = false;
  tuxhub.call("systems.optimize.restart", { kind: opt.restart }).then(loadOptimize).catch(showError);
});

function askRestart(kind) {
  opt.restart = kind;
  $("restart-text").textContent = t(kind === "release" ? "opt.release.text" : "opt.restart.text");
  $("restart-dialog").open = true;
}

async function showAutostart() {
  const r = await tuxhub.call("systems.optimize.autostart");
  const rows = r.entries.map((e) => {
    const s = el("wa-switch", { className: "setting", checked: e.on }, e.name, el("span", { slot: "hint", textContent: e.file }));
    s.addEventListener("change", () => tuxhub.call("systems.optimize.autostart", { file: e.file, on: s.checked }).catch(showError));
    return s;
  });
  $("autostart-list").replaceChildren(...(rows.length ? rows : [el("p", { className: "muted", textContent: t("cleanup.empty") })]));
  $("autostart-dialog").open = true;
}

async function showPower() {
  const r = await tuxhub.call("systems.optimize.power");
  const name = (p) => (STRINGS.en[`opt.profile.${p}`] ? t(`opt.profile.${p}`) : p);
  $("power-list").replaceChildren(radioGroup(t("opt.power"), r.profiles.map((p) => [p, name(p)]), r.active, (profile) => tuxhub.call("systems.optimize.power", { profile }).then(() => {
    const p = opt.data.points.find((x) => x.kind === "power");
    if (p) p.name = profile;
    renderCleanup();
  }).catch(showError)));
  $("power-dialog").open = true;
}

// ------------------------------------------------------------------ Points

function optButton(text, onClick, props = {}) {
  return clButton(text, onClick, { appearance: "outlined", size: "s", disabled: Boolean(opt.data.job), ...props });
}

// What a point offers besides "Optimize everything".
function optActions(p) {
  const out = [];
  if (status.os === "windows" && p.kind !== "caches") return [optButton(t("cleanup.open"), () => tuxhub.call("systems.optimize.open", { kind: p.kind }))];
  if (p.section === "problem") {
    const scope = p.id.split(":")[1];
    if (p.kind.startsWith("fan-")) return [optButton(t("opt.fans"), () => (location.hash = p.kind === "fan-stopped" ? `#fans/fan/${encodeURIComponent(p.id.slice(4))}` : "#fans"), { variant: "brand", appearance: "accent" })];
    if (p.name && p.kind !== "crash") out.push(optButton(t("opt.log"), () => (location.hash = `#logs/${encodeURIComponent(`unit:${scope}:${p.name}`)}`), { appearance: "plain" }));
    if (p.run) out.push(optButton(t("opt.fix"), () => askOptimize([p]), { variant: "brand", appearance: "accent" }));
    return out;
  }
  if (p.kind === "autostart") out.push(optButton(t("opt.view"), showAutostart));
  if (p.kind === "power") out.push(optButton(t("opt.change"), showPower));
  if (p.kind === "memory") out.push(optButton(t("opt.memory.open"), () => {
    prog.sort = "ram";
    location.hash = "#programs";
  }));
  // Both end in a restart: for the updates, or for the new release.
  if (p.state === "waiting" && ["system", "release"].includes(p.kind)) out.push(optButton(t(p.kind === "system" ? "opt.restart" : "opt.release.start"), () => askRestart(p.kind)));
  if (p.state !== "todo") return out;
  if (p.kind === "containers") {
    const home = (hw.overview?.items ?? []).flatMap((i) => i.partitions ?? []).find((x) => ["/home", "/"].includes(specValue(x, "mount")));
    if (home) out.push(optButton(t("opt.view"), () => (location.hash = `${cleanupLink(home.id)}/containers`)));
  }
  if (p.kind === "firmware") out.push(optButton(t("opt.view"), () => tuxhub.call("systems.optimize.open", { kind: "firmware" })));
  if (p.run) out.push(optButton(t(p.kind === "autostart" ? "opt.fix" : p.kind === "release" ? "opt.release.load" : p.section === "current" ? "opt.update" : p.kind === "trim" ? "opt.switchon" : "opt.remove"), () => askOptimize([p])));
  return out;
}

function optRow(p) {
  const busy = opt.data.step === p.id;
  const ok = p.state === "ok";
  const symbol = ok ? "circle-check" : p.section === "problem" ? "triangle-alert" : OPT_ICONS[p.kind] ?? "settings";
  const pick = p.auto && p.run && p.state === "todo";
  const check = pick ? el("wa-checkbox", { checked: !opt.off.has(p.id), disabled: Boolean(opt.data.job) }) : "";
  if (pick) {
    check.setAttribute("aria-label", t("opt.include", { name: optTitle(p) }));
    check.addEventListener("change", () => {
      if (check.checked) opt.off.delete(p.id);
      else opt.off.add(p.id);
      renderCleanup();
    });
  }
  const failed = opt.data.results[p.id] && opt.data.results[p.id] !== "done";
  const running = opt.data.job === "run" && (opt.data.steps ?? []).includes(p.id);
  const waiting = running && !busy && !opt.data.results[p.id];
  const finished = running && !busy && opt.data.results[p.id] === "done";
  const status = busy ? optActivity(p) : waiting ? t("opt.waiting") : finished ? t("opt.step.done") : optText(p);
  return el(
    "div",
    { className: `opt-row${ok ? " fine" : ""}${p.section === "problem" ? " problem" : ""}`, dataset: { key: `opt ${p.id}` } },
    el("span", { className: "opt-check" }, check),
    busy ? el("wa-spinner") : clIcon(symbol),
    el(
      "span",
      { className: "row-text" },
      el("strong", { textContent: optTitle(p) }),
      el("span", { className: failed ? "error small" : "muted small", role: busy ? "status" : null, textContent: status }),
      busy && opt.data.job === "run" ? optBar(opt.data.activity?.share ?? null, optTitle(p)) : "",
    ),
    el("span", { className: "opt-actions" }, ...optActions(p)),
  );
}

function optHero() {
  const d = opt.data;
  const points = d.points;
  const good = points.filter((p) => p.state !== "todo").length;
  const todo = optChosen();
  const around = 2 * Math.PI * 33;
  const ring = el("div", { className: "ring", role: "img", ariaLabel: t("opt.score", { good, all: points.length }) });
  const share = points.length ? good / points.length : 0;
  ring.innerHTML = `<svg viewBox="0 0 76 76" aria-hidden="true"><circle cx="38" cy="38" r="33"/><circle class="arc" cx="38" cy="38" r="33" stroke-dasharray="${around}" stroke-dashoffset="${around * (1 - share)}"/></svg>`;
  ring.append(el("strong", { textContent: points.length ? `${good}/${points.length}` : "…" }));
  // Grows from where it was.
  const arc = ring.querySelector(".arc");
  if (!still() && opt.share !== undefined && opt.share !== share) arc.animate([{ strokeDashoffset: around * (1 - opt.share) }, {}], MOVE);
  opt.share = share;
  const step = points.find((p) => p.id === d.step);
  const title = d.job === "run" && step ? optTitle(step) : d.job === "run" ? t("opt.running") : d.job ? t("opt.checking") : todo.length ? t(todo.length === 1 ? "opt.todo.one" : "opt.todo", { n: todo.length }) : t("opt.none");
  const text = d.job === "run" && step ? optActivity(step) : d.job ? t("opt.checking.text") : t("opt.safe");
  // While it runs: one bar for everything, with the step and the time left.
  let progress = "";
  if (d.job === "run") {
    const share = optShare(d);
    const steps = d.steps ?? [];
    const n = Math.max(1, steps.indexOf(d.step) + 1);
    const pct = Math.round((share ?? 0) * 100);
    const line = steps.length > 1 ? t("opt.progress", { n, of: steps.length, pct }) : t("opt.progress.one", { pct });
    progress = el("div", { className: "opt-progress" }, optBar(share, title), el("div", { className: "wa-split small" }, el("span", { textContent: line }), el("span", { className: "muted", textContent: optLeft(share, d.started ?? Date.now()) })));
  } else if (d.job) {
    progress = el("div", { className: "opt-progress" }, optBar(null, title));
  }
  return el(
    "wa-card",
    { className: "hero" },
    el(
      "div",
      { className: "hero-row" },
      ring,
      el("div", { className: "row-text" }, el("h2", { textContent: title }), el("p", { className: "muted", role: "status", textContent: text })),
      d.job ? "" : el("wa-button", { variant: "brand", size: "l", disabled: !todo.length, textContent: todo.length > 1 ? t("opt.everything", { n: todo.length }) : todo.length ? t("opt.everything.one") : t("opt.everything.none"), onclick: () => askOptimize(optChosen()) }),
    ),
    progress,
  );
}

// The start of the page: points, then the drives.
function optimizePage(drives) {
  const out = [el("h1", { className: "wa-visually-hidden", textContent: t("nav.cleanup") })];
  if (opt.data) {
    out.push(optHero());
    for (const s of OPT_SECTIONS) {
      const list = opt.data.points.filter((p) => p.section === s).sort((a, b) => (a.state !== "todo") - (b.state !== "todo"));
      if (list.length) out.push(el("h2", { textContent: t(`opt.section.${s}`) }), el("div", { className: "list" }, ...list.map(optRow)));
    }
  }
  out.push(el("h2", { textContent: t("opt.drives") }), clCard(...drives));
  out.push(
    el("h2", { textContent: t("opt.section.help") }),
    el("div", { className: "list" }, el("a", { href: "#logs", className: "row" }, clIcon("file-text"), el("span", { className: "row-text" }, el("strong", { textContent: t("log.title") }), el("span", { className: "muted small", textContent: t("log.about") })), clIcon("chevron-right"))),
  );
  if (opt.data?.checked) out.push(el("div", {}, optButton(t("opt.again"), optimizeCheck, { appearance: "plain" })));
  return out;
}

tuxhub.on("optimize-changed", () => {
  if (currentPage() === "cleanup" && !cl.drive) loadOptimize().catch(showError);
});
