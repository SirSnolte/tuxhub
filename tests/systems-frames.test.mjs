// Whether the page still gets frames (systems/ui/frames.js).
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import vm from "node:vm";

const code = readFileSync(new URL("../systems/ui/frames.js", import.meta.url), "utf8");
const Frames = vm.runInNewContext(`${code}\nFrames`, {});

// A page whose frames the test hands out.
function page() {
  const waiting = [];
  let time = 0;
  const watch = Frames.watch({ request: (cb) => waiting.push(cb), now: () => time, limit: 500 });
  return {
    watch,
    waiting,
    wait: (ms) => (time += ms),
    frame: () => waiting.splice(0).forEach((cb) => cb()),
  };
}

test("a page that gets frames is not stalled", () => {
  const p = page();
  assert.equal(p.watch.stalled(), false);
  p.wait(100);
  p.frame();
  p.wait(1000);
  assert.equal(p.watch.stalled(), false);
});

test("without a frame for longer than the limit the page is stalled", () => {
  const p = page();
  p.watch.stalled();
  p.wait(499);
  assert.equal(p.watch.stalled(), false);
  p.wait(2);
  assert.equal(p.watch.stalled(), true);
  p.wait(60_000);
  assert.equal(p.watch.stalled(), true);
});

test("the next frame ends the stall", () => {
  const p = page();
  p.watch.stalled();
  p.wait(5000);
  assert.equal(p.watch.stalled(), true);
  p.frame();
  assert.equal(p.watch.stalled(), false);
});

test("only one frame is asked for at a time", () => {
  const p = page();
  for (let i = 0; i < 100; i++) p.watch.stalled();
  assert.equal(p.waiting.length, 1);
  p.frame();
  p.watch.stalled();
  assert.equal(p.waiting.length, 1);
});

// The animations of the page only finish with frames: started without them
// (a minimized window on Wayland, where the page is not "hidden"), they and
// the nodes waiting for their end piled up by about 3 MB a minute.
test("motion stays still while the page gets no frames", () => {
  const motion = readFileSync(new URL("../systems/ui/motion.js", import.meta.url), "utf8");
  assert.match(motion, /const still = \(\) => .*stalled\(\)/);
});
