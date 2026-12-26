// Content of others in tuxhub's page: READMEs, tool pages, window titles.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { patchWindow } from "../scripts/patch-xpra.mjs";
import { toolOrigin } from "../src/lib/tool-url.ts";

const read = (path) => readFileSync(new URL(`../${path}`, import.meta.url), "utf8");

test("window titles of embedded apps are text, not HTML", () => {
  const original = read("static/xpra/js/Window.js");
  const patched = patchWindow(original);
  assert.match(original, /\.html\(this\.title\)/);
  assert.doesNotMatch(patched, /\.html\(this\.title\)|>\$\{this\.title\}</);
  assert.equal(patched.match(/\.text\(this\.title\)/g).length, 2);
  // A new version of the client must not lose the fix silently.
  assert.throws(() => patchWindow(patched));
});

test("the build applies the fix", () => {
  assert.match(JSON.parse(read("package.json")).scripts.build, /patch-xpra\.mjs/);
});

test("frames of others cannot replace the window", () => {
  for (const file of ["src/lib/WebPanel.svelte", "src/lib/ToolFrame.svelte"]) {
    const frames = read(file).match(/<iframe[\s\S]*?><\/iframe>/g);
    assert.ok(frames.length > 0);
    for (const frame of frames) {
      assert.match(frame, /sandbox=/, file);
      assert.doesNotMatch(frame, /allow-top-navigation/, file);
    }
  }
});

test("a tool page is known by its origin", () => {
  assert.equal(toolOrigin("linux", "fliq"), "tool://fliq");
  assert.equal(toolOrigin("windows", "fliq"), "http://tool.localhost");
});

test("texts of others bring no styles, forms or image maps", () => {
  const source = read("src/lib/safe-html.ts");
  for (const tag of ["style", "map", "area", "form", "button"]) assert.match(source, new RegExp(`"${tag}"`));
  for (const file of ["src/lib/Readme.svelte", "src/lib/self-update.svelte.ts"]) {
    assert.doesNotMatch(read(file), /DOMPurify/, "only through safeHtml");
  }
});
