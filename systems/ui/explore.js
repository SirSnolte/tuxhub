// Looking around on an analyzed drive: the tree of all folders, the map of
// tiles, filters and search. What may be deleted is up to the service.

"use strict";

const MIB = 1024 ** 2;
const MIN_SIZES = [0, 100 * MIB, 1024 * MIB, 10 * 1024 * MIB];

const ex = {
  shown: false,
  cat: null,
  min: 0,
  text: "",
  // The folder the map shows, `null` for the first one with a choice.
  id: null,
  sort: "size",
  // Open folders of the tree, kept while the page is drawn again.
  open: new Set(),
};

// Folder numbers belong to one analysis.
function resetExplore() {
  ex.id = null;
  ex.open.clear();
}

const exCall = (method, params = {}) => cleanupCall(method, { scan_id: cl.result.analysis.id, ...params });
const dot = (cat) => el("i", { className: `dot space-${cat}`, title: t(`cleanup.part.${cat}`), ariaHidden: "true" });

// ---------------------------------------------------------------- Deleting

async function askPicked(n) {
  const item = await exCall("pick", { id: n.id });
  if (item.used_by) throw new Error(t("explore.inuse", { name: item.used_by, path: item.name }));
  const notes = [t("cleanup.ask.personal")];
  if (item.keys) notes.push(t("explore.keys"));
  // Hidden folders hold the settings and data of programs.
  if (/[\\/](\.|AppData[\\/])/.test(item.path)) notes.push(t("explore.settings"));
  askDelete([{ ...item, group: "picked" }], true, notes.join(" "));
}

// -------------------------------------------------------------------- Tree

// The folder a path is in, without the long way to it.
function parentPath(path) {
  const parts = path.split(/[\\/]/).slice(0, -1);
  return parts.length > 4 ? `… / ${parts.slice(-3).join(" / ")}` : parts.join(" / ") || "/";
}

// One line of the tree. `total` is what the bar compares with.
function treeRow(n, level, total, view) {
  const share = total ? (n.size / total) * 100 : 0;
  const bar = el("span", { className: "tree-bar", ariaHidden: "true" }, el("span", { className: `space-${n.cat}` }));
  bar.firstChild.style.width = `${share}%`;
  const name = el(
    "button",
    { type: "button", className: "tree-name", title: n.path, disabled: !n.open },
    el("wa-icon", { src: "icons/chevron-right.svg", ariaHidden: "true", className: n.open ? "" : "none" }),
    dot(n.cat),
    el("span", {}, n.name, view.paths && !level ? el("span", { className: "muted small", textContent: `  ${parentPath(n.path)}` }) : ""),
  );
  name.style.paddingInlineStart = `${level * 1.25}rem`;
  const action = n.protected
    ? el("span", { className: "tree-lock", title: t(`explore.why.${n.protected}`) }, el("wa-icon", { src: "icons/lock.svg", label: t(`explore.why.${n.protected}`) }))
    : rowButton("trash-2", t("explore.delete", { name: n.name }), () => askPicked(n).catch(showError));
  const row = el(
    "div",
    { className: `tree-row${n.protected === "system" ? " locked" : ""}`, dataset: { key: n.id } },
    name,
    bar,
    el("span", { className: "tree-share muted small", textContent: `${numberFormat(0).format(share)} %` }),
    el("span", { className: "tree-size", textContent: fmtBytes(n.size) }),
    rowButton("folder-open", t("explore.show", { name: n.name }), () => exCall("open", { node: n.id }).catch(showError)),
    action,
  );
  if (!n.open) return [row];
  const inside = el("div", { hidden: true });
  const toggle = async (open) => {
    name.setAttribute("aria-expanded", String(open));
    if (!open) {
      ex.open.delete(n.id);
      return reveal(inside, false);
    }
    ex.open.add(n.id);
    if (!inside.firstChild) await fillTree(inside, n.id, level + 1, total, view);
    if (ex.open.has(n.id)) reveal(inside, true);
  };
  name.setAttribute("aria-expanded", "false");
  name.addEventListener("click", () => toggle(name.getAttribute("aria-expanded") !== "true").catch(showError));
  if (ex.open.has(n.id)) toggle(true).catch(showError);
  return [row, inside];
}

function treeRows(list, rest, level, total, view) {
  const sorted = ex.sort === "name" ? [...list].sort((a, b) => a.name.localeCompare(b.name, locale)) : list;
  const rows = sorted.flatMap((n) => treeRow(n, level, total, view));
  if (rest >= MIB && !view.min) {
    const other = el("span", { className: "tree-name muted", textContent: t("explore.rest") });
    other.style.paddingInlineStart = `${level * 1.25 + 2.5}rem`;
    rows.push(el("div", { className: "tree-row" }, other, el("span", { className: "tree-size muted", textContent: fmtBytes(rest) })));
  }
  return rows;
}

async function fillTree(box, id, level, total, view) {
  const r = await exCall("tree", { id, cat: view.cat, min: view.min, flat: id === null });
  box.replaceChildren(...treeRows(r.children, r.rest, level, total ?? r.size, view));
  return r;
}

// The names of the columns sort the tree.
function treeHead(redraw) {
  const button = (key) => {
    const b = el("button", { type: "button", textContent: t(`cleanup.sort.${key}`) });
    b.setAttribute("aria-pressed", String(ex.sort === key));
    b.addEventListener("click", () => {
      ex.sort = key;
      redraw();
    });
    return b;
  };
  return el("div", { className: "tree-head" }, button("name"), button("size"));
}

// The tree of one category, for its page.
function categoryTree(cat) {
  const list = el("div", { className: "list tree" });
  const head = el("div", {});
  const view = { cat, min: 0, paths: true };
  const draw = () => {
    head.replaceChildren(treeHead(draw));
    fillTree(list, null, 0, null, view)
      .then((r) => {
        if (!r.children.length) list.replaceChildren(el("p", { className: "muted tree-none", textContent: t("cleanup.empty") }));
      })
      .catch(showError);
  };
  draw();
  return [head, list];
}

// --------------------------------------------------------------------- Map

// Fills a rectangle with tiles that are as square as possible ("squarified"
// treemap). `tiles` are sorted by size; returns [tile, x, y, width, height].
function squarify(tiles, width, height) {
  const out = [];
  let [x, y, w, h] = [0, 0, width, height];
  let left = tiles.reduce((n, i) => n + i.size, 0);
  let next = 0;
  while (next < tiles.length && w > 0.5 && h > 0.5) {
    const side = Math.min(w, h);
    const scale = (w * h) / left;
    const max = tiles[next].size;
    let end = next;
    let sum = 0;
    let best = Infinity;
    while (end < tiles.length) {
      const s = sum + tiles[end].size;
      const thick = (s * scale) / side;
      const long = (max * scale) / thick;
      const short = (tiles[end].size * scale) / thick;
      const worst = Math.max(long / thick, thick / short);
      if (worst > best) break;
      best = worst;
      sum = s;
      end += 1;
    }
    const thick = (sum * scale) / side;
    let at = 0;
    for (const i of tiles.slice(next, end)) {
      const length = (i.size * scale) / thick;
      out.push(w >= h ? [i, x, y + at, thick, length] : [i, x + at, y, length, thick]);
      at += length;
    }
    if (w >= h) [x, w] = [x + thick, w - thick];
    else [y, h] = [y + thick, h - thick];
    left -= sum;
    next = end;
  }
  return out;
}

function drawMap(box, tiles, open) {
  box.replaceChildren(
    ...squarify(tiles, box.clientWidth, box.clientHeight).map(([i, x, y, w, h]) => {
      const b = el("button", { type: "button", tabIndex: -1, className: `map-tile space-${i.cat}`, dataset: { key: i.id, grow: "both" }, title: `${i.path}\n${fmtBytes(i.size)}` });
      Object.assign(b.style, { left: `${x}px`, top: `${y}px`, width: `${w}px`, height: `${h}px` });
      // "extra" or "cache" alone says little.
      const folder = w > 130 ? i.path.split(/[\\/]/).slice(-2).join("/") : i.name;
      if (w > 56 && h > 24) b.append(el("span", { textContent: folder }));
      if (w > 56 && h > 44) b.append(el("span", { textContent: fmtBytes(i.size) }));
      b.addEventListener("click", () => open(i).catch(showError));
      return b;
    }),
  );
}

// ---------------------------------------------------------------- Explorer

const mapSize = new ResizeObserver(([e]) => e.target.redraw?.());

function explorer() {
  const details = el("wa-details", { id: "explore", open: ex.shown }, el("span", { slot: "summary", className: "row-text" }, el("strong", { textContent: t("explore.title") }), el("span", { className: "muted small", textContent: t("explore.about") })));
  const body = el("div", { className: "wa-stack" });
  details.append(body);
  details.addEventListener("wa-show", (e) => {
    if (e.target !== details || ex.shown) return;
    ex.shown = true;
    fillExplorer(body);
  });
  details.addEventListener("wa-hide", (e) => {
    if (e.target === details) ex.shown = false;
  });
  if (ex.shown) fillExplorer(body);
  return details;
}

function fillExplorer(body) {
  const a = cl.result.analysis;
  const chips = el("div", { className: "chips", role: "group", ariaLabel: t("explore.groups") });
  const way = el("nav", { className: "way", ariaLabel: t("explore.way") });
  const map = el("div", { className: "map", ariaHidden: "true" });
  const head = el("div", {});
  const list = el("div", { className: "list tree" });
  const search = el("wa-input", { type: "search", withClear: true, value: ex.text, placeholder: t("explore.search") }, el("wa-icon", { slot: "start", src: "icons/search.svg", ariaHidden: "true" }));
  search.setAttribute("aria-label", t("explore.search"));
  const min = el("wa-select", { value: String(ex.min) }, ...MIN_SIZES.map((s) => el("wa-option", { value: String(s), textContent: s ? t("explore.from", { size: fmtBytes(s) }) : t("explore.any") })));
  min.setAttribute("aria-label", t("explore.min"));

  const go = (id) => {
    ex.id = id;
    ex.text = search.value = "";
    draw().catch(showError);
  };
  // Opens the next folder on the way to a tile.
  const open = async (tile) => {
    const r = await exCall("tree", { id: tile.id });
    const next = r.way[r.way.findIndex((w) => w.id === map.folder) + 1];
    if (!next || next.id === map.folder) return;
    const inside = await exCall("tree", { id: next.id, cat: ex.cat, min: ex.min });
    if (inside.children.length) go(next.id);
  };
  let turn = 0;
  const draw = async () => {
    // Only the last of several quick changes counts.
    const mine = ++turn;
    const view = { cat: ex.cat, min: ex.min };
    const text = ex.text.trim();
    const [tree, tiles, found] = await Promise.all([exCall("tree", { id: ex.id, ...view }), exCall("map", { id: ex.id, ...view }), text ? exCall("find", { text, ...view }) : null]);
    if (mine !== turn) return;
    chips.replaceChildren(
      ...[null, ...categoryOrder(a)].map((c) => {
        const b = el("button", { type: "button", className: "chip" }, c ? dot(c) : "", t(c ? `cleanup.part.${c}` : "explore.all"));
        b.setAttribute("aria-pressed", String(ex.cat === c));
        b.addEventListener("click", () => {
          ex.cat = c;
          go(null);
        });
        return b;
      }),
    );
    const parts = tree.way.map((w, i) => (i === tree.way.length - 1 ? el("strong", { textContent: w.name }) : el("button", { type: "button", textContent: w.name, onclick: () => go(w.id) })));
    way.replaceChildren(tree.way.length ? el("button", { type: "button", textContent: a.mount, onclick: () => go(0) }) : el("strong", { textContent: a.mount }), ...parts, el("span", { className: "way-size", textContent: fmtBytes(tree.size) }));
    map.folder = tree.id;
    map.redraw = () => drawMap(map, tiles.tiles.filter((i) => i.size > 0), open);
    morph(map, map.redraw);
    head.replaceChildren(treeHead(() => draw().catch(showError)));
    const rows = found ? treeRows(found.children, 0, 0, tree.size, { ...view, paths: true }) : treeRows(tree.children, tree.rest, 0, tree.size, view);
    morph(list, () => list.replaceChildren(...(rows.length ? rows : [el("p", { className: "muted tree-none", textContent: t(found ? "explore.notfound" : "cleanup.empty") })])));
  };
  let timer = null;
  search.addEventListener("input", () => {
    ex.text = search.value ?? "";
    clearTimeout(timer);
    timer = setTimeout(() => draw().catch(showError), 250);
  });
  min.addEventListener("change", () => {
    ex.min = Number(min.value);
    draw().catch(showError);
  });
  const used = a.used;
  const note = a.listed > used * 1.02 ? el("p", { className: "muted small", textContent: t("explore.compressed", { listed: fmtBytes(a.listed), used: fmtBytes(used) }) }) : "";
  body.replaceChildren(chips, el("div", { className: "explore-tools" }, search, min), way, map, head, list, note);
  mapSize.disconnect();
  mapSize.observe(map);
  draw().catch(showError);
}
