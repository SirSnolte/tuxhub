// The small graphs of the overview tiles (systems/ui/tile-graph.js).
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import vm from "node:vm";

const read = (file) => readFileSync(new URL(`../systems/ui/${file}`, import.meta.url), "utf8");
const graph = vm.runInNewContext(`${read("tile-graph.js")}\nTileGraph`, {});
const shapeOf = (...args) => JSON.parse(JSON.stringify(graph.shape(...args)));

// "M1,2L3,4" as [[1, 2], [3, 4]].
const pointsOf = (d) => d.replace(/^M/, "").split(/[LZ]/).filter(Boolean).map((p) => p.split(",").map(Number));

test("the line spans the graph in pixels, newest value at the right edge", () => {
  const s = shapeOf([0, 50, 100], { width: 120, height: 32, points: 60, floor: 20 });
  const pts = pointsOf(s.line);
  assert.equal(pts.length, 3);
  assert.equal(pts.at(-1)[0], 120);
  assert.equal(pts[1][0], Number((120 - 120 / 59).toFixed(2)));
  for (const [x, y] of pts) {
    assert.ok(x >= 0 && x <= 120, `x ${x}`);
    assert.ok(y >= 0 && y <= 32, `y ${y}`);
  }
  // The largest value is highest, zero sits at the bottom.
  assert.ok(pts[2][1] < pts[1][1] && pts[1][1] < pts[0][1]);
});

test("the area closes along the bottom edge", () => {
  const s = shapeOf([10, 20], { width: 100, height: 32, points: 60, floor: 20 });
  const pts = pointsOf(s.area);
  assert.deepEqual(pts.slice(-2), [[100, 32], [pts[0][0], 32]]);
  assert.ok(s.area.endsWith("Z"));
});

test("small values keep the floor, so an idle PC does not look busy", () => {
  const idle = pointsOf(shapeOf([1, 1], { width: 100, height: 32, points: 60, floor: 20 }).line);
  assert.ok(idle[1][1] > 28, `y ${idle[1][1]}`);
});

test("fewer than two values or no room draw nothing", () => {
  assert.equal(graph.shape([5], { width: 100, height: 32, points: 60, floor: 20 }), null);
  assert.equal(graph.shape([1, 2], { width: 0, height: 32, points: 60, floor: 20 }), null);
});

// WebKitGTK 2.54 leaks one GPU texture per frame when an SVG whose stroke uses
// `vector-effect: non-scaling-stroke` is repainted by an animation inside it:
// the hidden tuxhub window grew by about 10 MB a minute (2026-12-16). Moving
// the graph every second as a whole element, SVG or HTML around it, still
// kept about 1 MB a minute. The graph is drawn in pixels and does not move.
test("the tile graph avoids what leaks memory in WebKitGTK", () => {
  assert.doesNotMatch(read("style.css"), /non-scaling-stroke/);
  const hardware = read("hardware.js");
  assert.doesNotMatch(hardware, /preserveAspectRatio/);
  const draw = hardware.slice(hardware.indexOf("function drawTileGraph"), hardware.indexOf("// Starts with the minute"));
  assert.ok(draw.length > 0);
  assert.doesNotMatch(draw, /animate\(/);
});
