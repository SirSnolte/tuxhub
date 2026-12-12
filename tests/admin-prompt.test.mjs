// The note right before a password prompt (src/lib/admin-prompt.ts).
// Run with `npm test`.
import { test } from "node:test";
import assert from "node:assert/strict";
import { adminHint, isCancelled, nextPrompt } from "../src/lib/admin-prompt.ts";

const en = {
  "admin.linux": "Your system will ask for your password to {task}.",
  "admin.windows": "Windows may ask for your permission to {task}.",
  "admin.task.self-update": "install tuxhub {items}",
  "admin.task.packages-update": "install updates for {items}",
  "admin.task.packages-remove": "remove {items}",
  "admin.more": "{count} more",
};
const tEn = (key, params = {}) => en[key].replace(/\{(\w+)\}/g, (_, k) => String(params[k]));
const de = {
  "admin.linux": "Gleich fragt dein System nach deinem Passwort, um {task}.",
  "admin.task.self-update": "tuxhub {items} zu installieren",
  "admin.task.packages-update": "Updates für {items} zu installieren",
  "admin.more": "{count} weitere",
};
const tDe = (key, params = {}) => de[key].replace(/\{(\w+)\}/g, (_, k) => String(params[k]));
const prompt = (purpose, items) => ({ purpose, items, active: true });

test("says what the prompt is for, with the version or the apps", () => {
  assert.equal(
    adminHint(prompt("self-update", ["0.17.0"]), "linux", tEn, "en"),
    "Your system will ask for your password to install tuxhub 0.17.0.",
  );
  assert.equal(
    adminHint(prompt("self-update", ["0.17.0"]), "linux", tDe, "de"),
    "Gleich fragt dein System nach deinem Passwort, um tuxhub 0.17.0 zu installieren.",
  );
  assert.equal(
    adminHint(prompt("packages-update", ["firefox", "gimp"]), "linux", tEn, "en"),
    "Your system will ask for your password to install updates for firefox and gimp.",
  );
  assert.equal(
    adminHint(prompt("packages-remove", ["Steam"]), "windows", tEn, "en"),
    "Windows may ask for your permission to remove Steam.",
  );
});

test("names at most three apps, then how many more", () => {
  assert.equal(
    adminHint(prompt("packages-update", ["a", "b", "c", "d", "e"]), "linux", tEn, "en"),
    "Your system will ask for your password to install updates for a, b, c, and 2 more.",
  );
  assert.equal(
    adminHint(prompt("packages-update", ["a", "b", "c", "d"]), "linux", tDe, "de"),
    "Gleich fragt dein System nach deinem Passwort, um Updates für a, b, c und 1 weitere zu installieren.",
  );
});

test("a closed prompt clears only its own note", () => {
  const update = prompt("packages-update", ["a"]);
  assert.deepEqual(nextPrompt(null, update), update);
  assert.equal(nextPrompt(update, { ...update, active: false }), null);
  const remove = prompt("packages-remove", ["b"]);
  assert.deepEqual(nextPrompt(remove, { ...update, active: false }), remove);
});

test("a closed prompt is the user's choice, not an error", () => {
  assert.ok(isCancelled("cancelled"));
  assert.ok(isCancelled(new Error("cancelled")));
  assert.ok(!isCancelled("disk full"));
  assert.ok(!isCancelled(null));
});
