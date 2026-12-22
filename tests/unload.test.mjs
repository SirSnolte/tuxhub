// When the interface may be unloaded in the tray (src/lib/unload.ts).
import { test } from "node:test";
import assert from "node:assert/strict";
import { hold, holdsText, mayUnload, rememberView, resumedView, tracked } from "../src/lib/unload.ts";

test("a running call keeps the interface", async () => {
  assert.equal(mayUnload(), true);
  let done;
  const call = tracked(new Promise((r) => (done = r)));
  assert.equal(mayUnload(), false);
  done(5);
  assert.equal(await call, 5);
  assert.equal(mayUnload(), true);
  await assert.rejects(tracked(Promise.reject(new Error("no"))));
  assert.equal(mayUnload(), true);
});

test("every hold has to be released", () => {
  const [a, b] = [hold(), hold()];
  a();
  a();
  assert.equal(mayUnload(), false);
  b();
  assert.equal(mayUnload(), true);
});

test("only fields with text hold it", () => {
  assert.equal(holdsText({ tagName: "INPUT", type: "text" }), true);
  assert.equal(holdsText({ tagName: "TEXTAREA" }), true);
  assert.equal(holdsText({ tagName: "INPUT", type: "checkbox" }), false);
  assert.equal(holdsText({ tagName: "INPUT", type: "search" }), false);
  assert.equal(holdsText(null), false);
});

test("the view comes back only after unloading", () => {
  const store = new Map();
  globalThis.localStorage = { getItem: (k) => store.get(k) ?? null, setItem: (k, v) => store.set(k, v) };
  rememberView({ kind: "tool", id: "fliq" });
  assert.equal(resumedView(""), null);
  assert.deepEqual(resumedView("?resume"), { kind: "tool", id: "fliq" });
  rememberView({ kind: "restore" });
  assert.equal(resumedView("?resume"), null);
  store.set("tuxhub.view", "{");
  assert.equal(resumedView("?resume"), null);
});
