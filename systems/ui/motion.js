// Motion: what changes on a page moves there instead of jumping. Every
// animation is short, only decorates the finished page, and stays off when
// the system asks for reduced motion or nobody sees the page: also while the
// page gets no frames, as in a minimized window.

"use strict";

const MOVE = { duration: 260, easing: "cubic-bezier(0.2, 0, 0, 1)" };
const reducedMotion = matchMedia("(prefers-reduced-motion: reduce)");
const frames = Frames.watch({ request: (done) => requestAnimationFrame(done), now: () => performance.now(), limit: 500 });
const still = () => reducedMotion.matches || document.hidden || frames.stalled();

function fadeIn(node, y = 6) {
  if (!still()) node.animate([{ opacity: 0, transform: `translateY(${y}px)` }, {}], MOVE);
}

// ----------------------------------------------------------------- Numbers

const NUMBERS = /\d+(?:[.,]\d+)*/g;

function readNumber(text) {
  const decimal = locale === "de" ? "," : ".";
  const [whole, part = ""] = text.split(decimal);
  return { value: Number(`${whole.replace(/[.,]/g, "")}.${part || 0}`), digits: part.length };
}

// Writes a text whose numbers count from what is shown now. A change of the
// unit ("999 MiB" to "1 GiB") or of the words is written at once.
function setValue(node, text) {
  const from = node.target ?? node.textContent;
  if (from === text) return;
  node.target = text;
  cancelAnimationFrame(node.frame);
  const same = from && from.replace(NUMBERS, "#") === text.replace(NUMBERS, "#");
  if (!same || still() || !node.isConnected) {
    node.textContent = text;
    return;
  }
  const start = (node.textContent.match(NUMBERS) ?? []).map(readNumber);
  const end = (text.match(NUMBERS) ?? []).map(readNumber);
  const began = performance.now();
  const step = (now) => {
    const at = Math.min(1, Math.max(0, (now - began) / MOVE.duration));
    const eased = 1 - (1 - at) ** 3;
    let i = 0;
    node.textContent =
      at === 1
        ? text
        : text.replace(NUMBERS, (word) => {
            const [a, b] = [start[i], end[i]];
            i += 1;
            if (!a || a.value === b.value) return word;
            return new Intl.NumberFormat(locale, { minimumFractionDigits: b.digits, maximumFractionDigits: b.digits }).format(a.value + (b.value - a.value) * eased);
          });
    if (at < 1) node.frame = requestAnimationFrame(step);
  };
  node.frame = requestAnimationFrame(step);
}

// ------------------------------------------------------------------ Places

const moving = (box) => [...box.querySelectorAll("[data-key]")].slice(0, 400);

// Runs `change`, which draws `box` again, and moves everything with the same
// `data-key` from its old place to the new one. `data-grow` also animates
// the size, `data-count` the numbers. New parts fade in, others fade out.
function morph(box, change) {
  if (still() || !box.isConnected || !box.offsetParent) return change();
  const place = (n, base) => {
    const r = n.getBoundingClientRect();
    return { x: r.left - base.left, y: r.top - base.top, w: r.width, h: r.height };
  };
  const base = box.getBoundingClientRect();
  const before = new Map(moving(box).map((n) => [n.dataset.key, { node: n, text: n.textContent, ...place(n, base) }]));
  change();
  if (!before.size) return;
  const after = box.getBoundingClientRect();
  // All places first: reading after writing would lay out the page each time.
  const now = moving(box).map((n) => [n, place(n, after)]);
  for (const [n, p] of now) {
    const old = before.get(n.dataset.key);
    before.delete(n.dataset.key);
    if (!old) {
      n.animate([{ opacity: 0 }, {}], MOVE);
      continue;
    }
    if ("count" in n.dataset && old.node !== n && old.text !== n.textContent) {
      const text = n.textContent;
      n.textContent = old.text;
      setValue(n, text);
    }
    const [x, y] = [old.x - p.x, old.y - p.y];
    const grows = "grow" in n.dataset && (Math.abs(old.w - p.w) > 0.5 || Math.abs(old.h - p.h) > 0.5);
    if (!grows && Math.abs(x) < 1 && Math.abs(y) < 1) continue;
    // Parts of a bar push each other; only tiles have a place of their own.
    const move = n.dataset.grow === "width" ? {} : { transform: `translate(${x}px, ${y}px)` };
    const size = !grows ? {} : n.dataset.grow === "width" ? { width: `${old.w}px` } : { width: `${old.w}px`, height: `${old.h}px` };
    n.animate([{ ...move, ...size }, {}], MOVE);
  }
  // Rows that are gone fade out where they were.
  if (!("leave" in box.dataset)) return;
  for (const { node, x, y, w, h } of [...before.values()].slice(0, 20)) {
    if (node.isConnected || !h) continue;
    // Inside a copy of the list, so its styles still fit.
    const ghost = box.cloneNode(false);
    for (const name of ["id", "data-leave", "data-drawn", "role"]) ghost.removeAttribute(name);
    ghost.className += " ghost";
    Object.assign(ghost.style, { left: `${after.left + x}px`, top: `${after.top + y}px`, width: `${w}px` });
    ghost.inert = true;
    ghost.append(node.cloneNode(true));
    document.body.append(ghost);
    ghost.animate([{}, { opacity: 0 }], MOVE).finished.catch(() => {}).then(() => ghost.remove());
  }
}

// Draws `box` again only if `key` says that something changed.
function redraw(box, key, change) {
  if (box.dataset.drawn === key) return;
  box.dataset.drawn = key;
  morph(box, change);
}

// ------------------------------------------------------------ Open and close

// Shows or hides a part of a page by its height.
function reveal(node, open) {
  if (node.hidden === !open) return;
  node.hidden = !open;
  if (still()) return;
  node.hidden = false;
  const height = `${node.offsetHeight}px`;
  const closed = { height: "0px", opacity: 0, overflow: "clip" };
  const shown = { height, opacity: 1, overflow: "clip" };
  const a = node.animate(open ? [closed, shown] : [shown, closed], MOVE);
  node.opens = open;
  a.finished.catch(() => {}).then(() => {
    if (node.opens === open) node.hidden = !open;
  });
}
