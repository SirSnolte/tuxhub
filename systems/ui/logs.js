// The logs of the system: the list under "Optimize" and the page of one log, to read, filter and copy.

"use strict";

const LOG_LINES = [200, 1000, 5000];
const logs = { list: null, id: null, text: "", lines: 1000, filter: "" };

// Copies a text and shows that on the button for a moment.
async function copyText(text, label, idle) {
  let ok = false;
  try {
    await navigator.clipboard.writeText(text);
    ok = true;
  } catch {
    // Pages without the clipboard API: copy through a selected text field.
    const area = el("textarea", { value: text });
    document.body.append(area);
    area.select();
    ok = document.execCommand("copy");
    area.remove();
  }
  label.textContent = t(ok ? "hardware.copied" : idle);
  setTimeout(() => (label.textContent = t(idle)), 2000);
}

const logName = (l) => (l.unit ? l.unit : l.path ? l.path.split("/").slice(3).join("/") : t(`log.${l.id}`));
const logAbout = (l) => (l.unit ? t("log.unit") : l.path ? [l.path, fmtBytes(l.size)].join(", ") : t(`log.${l.id}.about`));

function logRow(l) {
  const text = el("span", { className: "row-text" }, el("strong", { textContent: logName(l) }), el("span", { className: "muted small", textContent: l.readable ? logAbout(l) : t("log.admin") }));
  const symbol = (name) => el("wa-icon", { src: `icons/${name}.svg`, ariaHidden: "true" });
  if (!l.readable) return el("div", { className: "row item locked" }, symbol("lock"), text);
  return el("a", { href: `#logs/${encodeURIComponent(l.id)}`, className: "row" }, symbol("file-text"), text, symbol("chevron-right"));
}

const logBack = () => el("a", { href: "#logs", className: "back" }, el("wa-icon", { src: "icons/arrow-left.svg", ariaHidden: "true" }), el("span", { textContent: t("back") }));

async function loadLogs() {
  logs.list = (await tuxhub.call("systems.logs.list")).logs;
  renderLogs();
}

function renderLogs() {
  if (!logs.list) return;
  const part = (f) => logs.list.filter(f).map(logRow);
  $("log-main").replaceChildren(...part((l) => !l.path));
  const files = part((l) => l.path);
  $("log-files").hidden = !files.length;
  $("log-files-title").textContent = t("log.files", { n: files.length });
  $("log-files-list").replaceChildren(...files);
}

async function loadLog(id) {
  if (!logs.list) await loadLogs();
  if (logs.id !== id) Object.assign(logs, { id, filter: "" });
  logs.text = (await tuxhub.call("systems.logs.read", { id, lines: logs.lines })).text;
  if (logs.id === id) renderLog();
}

function renderLog() {
  // The log of one service is not in the list.
  const unit = logs.id?.match(/^unit:\w+:(.+)$/)?.[1];
  const l = unit ? { id: logs.id, unit } : logs.list?.find((x) => x.id === logs.id);
  if (!l) return $("log-detail").replaceChildren(logBack(), el("p", { className: "muted", textContent: t("hardware.unknown") }));
  const out = el("pre", { className: "log", tabIndex: 0 });
  const count = el("span", { className: "muted small", role: "status" });
  const shown = () => {
    const f = logs.filter.trim().toLowerCase();
    const lines = logs.text ? logs.text.split("\n") : [];
    return f ? lines.filter((x) => x.toLowerCase().includes(f)) : lines;
  };
  const draw = () => {
    const lines = shown();
    out.replaceChildren(...lines.map((x) => el("span", { className: /\b(error|failed|failure|fatal|critical|segfault|panic)\b/i.test(x) ? "bad" : "", textContent: `${x}\n` })));
    if (!lines.length) out.textContent = t("log.empty");
    count.textContent = t("log.count", { n: lines.length });
    // The newest lines are at the end; Windows shows them first.
    out.scrollTop = status.os === "windows" ? 0 : out.scrollHeight;
  };
  const search = el("wa-input", { type: "search", withClear: true, value: logs.filter, placeholder: t("log.filter") }, el("wa-icon", { slot: "start", src: "icons/search.svg", ariaHidden: "true" }));
  search.setAttribute("aria-label", t("log.filter"));
  search.addEventListener("input", () => {
    logs.filter = search.value ?? "";
    draw();
  });
  const lines = el("wa-select", { value: String(logs.lines) }, ...LOG_LINES.map((n) => el("wa-option", { value: String(n), textContent: t("log.lines", { n }) })));
  lines.setAttribute("aria-label", t("log.amount"));
  lines.addEventListener("change", () => {
    logs.lines = Number(lines.value);
    loadLog(logs.id).catch(showError);
  });
  const label = el("span", { textContent: t("log.copy") });
  const copy = el("wa-button", { variant: "brand" }, el("wa-icon", { slot: "start", src: "icons/copy.svg", ariaHidden: "true" }), label);
  copy.addEventListener("click", () => copyText(shown().join("\n"), label, "log.copy"));
  const again = el("wa-button", { appearance: "outlined", textContent: t("log.reload") });
  again.addEventListener("click", () => loadLog(logs.id).catch(showError));
  $("log-detail").replaceChildren(
    logBack(),
    el("div", { className: "detail-head program-head" }, el("div", {}, el("h1", { textContent: logName(l) }), el("p", { className: "muted small location", textContent: logAbout(l) })), el("div", { className: "wa-cluster head-actions" }, again, copy)),
    el("div", { className: "explore-tools" }, search, lines),
    out,
    el("div", { className: "wa-split" }, count, el("span", { className: "muted small", textContent: t("log.private") })),
  );
  draw();
}
