// What runs now on the programs page: which installed program it belongs to,
// order and texts (src/lib/running-model.ts). Run with `npm test`.
import { test } from "node:test";
import assert from "node:assert/strict";
import { backgroundPrograms, keepPlaces, loadOf, loadText, openPrograms, runningOf, waitingPrograms } from "../src/lib/running-model.ts";

const program = (id, extra = {}) => ({ id, name: id, icon: null, state: "running", app: true, values: { cpu: 0, ram: 0, gpu: null }, ...extra });
const entry = (key, ...apps) => ({ key, members: apps.map((app) => ({ view: app && { app: { command: [], ...app } } })) });
const ids = (list) => list.map((p) => p.id);

test("a running program belongs to the entry of its start menu file", () => {
  const entries = [
    entry("kate", { desktop_id: "org.kde.kate.desktop", source: { kind: "rpm", package: "kate" } }),
    entry("office", { desktop_id: "writer.desktop", source: { kind: "rpm", package: "o" } }, { desktop_id: "calc.desktop", source: { kind: "rpm", package: "o" } }),
    entry("discord", { desktop_id: "discord-renamed.desktop", source: { kind: "flatpak", flatpak_id: "com.discordapp.Discord" } }),
    entry("tool", undefined),
  ];
  const found = runningOf(entries, [
    program("live:app:kate", { menu: "org.kde.kate" }),
    program("calc", { menu: "calc" }),
    program("live:flatpak:d", { menu: "com.discordapp.Discord" }),
    program("live:process:x", { menu: null }),
  ]);
  assert.deepEqual([...found].map(([k, p]) => [k, p.id]), [["kate", "live:app:kate"], ["office", "calc"], ["discord", "live:flatpak:d"]]);
});

test("without a menu entry only a Steam id or the whole command counts", () => {
  const entries = [
    entry("game", { desktop_id: "Portal 2.desktop", source: { kind: "game", store: "steam", game: "620" } }),
    entry("script", { desktop_id: "a.desktop", source: { kind: "unknown", program: "/usr/bin/python3" }, command: ["/usr/bin/python3", "a.py"] }),
    entry("empty", { desktop_id: "b.desktop", source: { kind: "unknown", program: "" } }),
  ];
  const keys = (...active) => [...runningOf(entries, active).keys()];
  assert.deepEqual(keys(program("live:steam:620")), ["game"]);
  assert.deepEqual(keys(program("live:steam:62")), []);
  assert.deepEqual(keys(program("p", { command: ["/usr/bin/python3", "b.py"] })), []);
  assert.deepEqual(keys(program("p", { command: ["/usr/bin/python3", "a.py"] })), ["script"]);
  assert.deepEqual(keys(program("p", { command: [] })), []);
});

test("open, background and waiting programs are apart, the busiest first", () => {
  const active = [
    program("idle", { values: { cpu: 0, ram: 9 } }),
    program("busy", { values: { cpu: 50, ram: 1 } }),
    program("service", { app: false }),
    program("watched-service", { app: false, watched: true, values: { cpu: 3, ram: 2 } }),
  ];
  assert.deepEqual(ids(openPrograms(active, "cpu")), ["busy", "watched-service", "idle"]);
  assert.deepEqual(ids(openPrograms(active, "ram")), ["idle", "watched-service", "busy"]);
  assert.deepEqual(ids(backgroundPrograms(active)), ["service"]);
  const list = [program("busy", { watched: true }), program("off", { watched: true, state: "stopped" }), program("unwatched")];
  assert.deepEqual(ids(waitingPrograms(active, list)), ["off"]);
});

test("rows keep their places, new ones come last", () => {
  assert.deepEqual(ids(keepPlaces([program("c"), program("b"), program("a")], ["a", "b"])), ["a", "b", "c"]);
});

test("loads as text", () => {
  const p = program("p", { values: { cpu: 3.14, ram: 1536 * 1024, gpu: null, rx: 1024, tx: 1024 } });
  assert.equal(loadText(p, "cpu", "de"), "3,1 %");
  assert.equal(loadText(program("q", { values: { cpu: 42.4 } }), "cpu", "en"), "42 %");
  assert.equal(loadText(p, "ram", "en"), "1.5 MiB");
  assert.equal(loadText(p, "gpu", "en"), "–");
  assert.equal(loadText(p, "net", "en"), "2 KiB/s");
  assert.equal(loadText(program("q", { values: {} }), "net", "en"), "–");
  assert.equal(loadOf(program("q", { values: {} }), "ram"), 0);
});
