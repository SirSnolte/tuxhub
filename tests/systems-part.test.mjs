// The parts of the Systems interface (systems/ui/part.js): tuxhub shows the
// settings on its own settings page and everything else on the System page.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import vm from "node:vm";

// part.js is a classic script of the page, loaded as the page loads it.
const code = readFileSync(new URL("../systems/ui/part.js", import.meta.url), "utf8");
const part = vm.runInNewContext(`${code}\nSystemsPart`, { URLSearchParams });
// Values of the script's own realm, as plain values of this one.
const plain = (f) => (...args) => JSON.parse(JSON.stringify(f(...args)));
const [partOf, pagesOf, routeOf, searchable] = [part.partOf, part.pagesOf, part.routeOf, part.searchable].map(plain);

test("?part=settings selects the settings, anything else the main part", () => {
  assert.equal(partOf("?part=settings"), "settings");
  for (const search of ["", "?", "?part=", "?part=overview", "?part=SETTINGS", "?x=settings", "?part=%00"]) {
    assert.equal(partOf(search), "main", search);
  }
});

test("the settings part shows only the settings", () => {
  assert.deepEqual(pagesOf("settings"), ["settings"]);
  assert.deepEqual(routeOf("", "settings"), ["settings", null]);
  assert.deepEqual(routeOf("#overview", "settings"), ["settings", null]);
  assert.deepEqual(routeOf("#hardware/cpu", "settings"), ["settings", null]);
});

test("the main part has every page but the settings", () => {
  const pages = pagesOf("main");
  assert.ok(!pages.includes("settings"));
  for (const page of ["overview", "programs", "cleanup", "hardware", "fans", "automations", "logs"]) {
    assert.ok(pages.includes(page), page);
  }
  assert.deepEqual(routeOf("", "main"), ["overview", null]);
  assert.deepEqual(routeOf("#settings", "main"), ["overview", null]);
  assert.deepEqual(routeOf("#nonsense/x", "main"), ["overview", null]);
  assert.deepEqual(routeOf("#hardware/cpu/0", "main"), ["hardware", "cpu/0"]);
});

test("the search of the main part finds nothing on the settings page", () => {
  const entries = [
    { title: "Interval", href: "#settings" },
    { title: "CPU", href: "#hardware/cpu" },
    { title: "Steam", href: "#programs/steam" },
  ];
  assert.deepEqual(
    searchable(entries, "main").map((e) => e.title),
    ["CPU", "Steam"],
  );
});
