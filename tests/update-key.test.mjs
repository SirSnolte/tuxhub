// The update key is in two places: the updater checks a download with the one
// in tauri.conf.json, the program that root runs has it built in.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";

const read = (path) => readFileSync(new URL(`../${path}`, import.meta.url), "utf8");
const updater = JSON.parse(read("src-tauri/tauri.conf.json")).plugins.updater;

test("root checks updates with the key of the updater", () => {
  const key = Buffer.from(updater.pubkey, "base64").toString().trim().split("\n").at(-1);
  const [, root] = read("crates/verify/src/main.rs").match(/const PUBLIC_KEY: &str =\s*"([^"]+)"/);
  assert.equal(root, key);
});

test("an update must be signed for its version", () => {
  assert.equal(updater.requireSignedVersion, true);
});

test("the packages bring the program that checks updates", () => {
  const { rpm, deb } = JSON.parse(read("src-tauri/tauri.conf.json")).bundle.linux;
  assert.equal(rpm.files["/usr/libexec/tuxhub/tuxhub-verify"], "../target/release/tuxhub-verify");
  assert.equal(deb.files["/usr/lib/tuxhub/tuxhub-verify"], "../target/release/tuxhub-verify");
  for (const file of ["tauri.conf.json", "tauri.systems.conf.json"]) {
    assert.match(JSON.parse(read(`src-tauri/${file}`)).build.beforeBuildCommand, /cargo build --release -p tuxhub-verify/);
  }
});
