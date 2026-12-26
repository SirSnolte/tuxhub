// The choice trees of the backup (src/lib/backup-model.ts): tri-state items,
// disabled groups, sizes and the summary. Run with `npm test`.
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  initialChoice,
  installTarget,
  itemState,
  toggleItem,
  toggleGroup,
  chosenBytes,
  summary,
  isBackupPath,
  groupLabel,
  errorKey,
  formatBytes,
  itemKey,
} from "../src/lib/backup-model.ts";

const tool = {
  key: "tool.push-to-mute",
  kind: "tool",
  name: "Push-to-Mute",
  plan: { kind: "workshop", id: "push-to-mute" },
  selected: true,
  badges: ["will-be-installed"],
  groups: [
    { id: "settings", label: "Settings", selected: true, bytes: 800, files: 1 },
    { id: "apps", label: "Apps", selected: true, bytes: 200, files: 1 },
    { id: "history", label: "History", selected: false, bytes: 5000, files: 1 },
  ],
};
test("the real target of an item is shown", () => {
  assert.equal(installTarget({ kind: "flatpak", id: "a.B", remote: "x", system: true }), "a.B · x · system");
  assert.equal(installTarget({ kind: "package", name: "foo" }), "foo");
  assert.equal(installTarget({ kind: "unknown" }), "");
  assert.equal(installTarget(undefined), "");
});

const app = {
  key: "app.flatpak.com.discordapp.Discord",
  kind: "app",
  name: "Discord",
  plan: { kind: "flatpak", id: "com.discordapp.Discord" },
  selected: true,
  badges: ["will-be-installed"],
  groups: [{ id: "config", label: "Settings", selected: false, disabled: "not-portable", bytes: 10, files: 1 }],
};
const unknown = {
  key: "app.flatpak.org.example.Odd",
  kind: "app",
  name: "Odd",
  plan: { kind: "unknown" },
  selected: false,
  badges: ["find"],
  groups: [],
};
const off = { ...tool, key: "tool.linux-only", selected: false, disabled: "not-available-on-windows" };

test("the first choice follows the preview's defaults", () => {
  const c = initialChoice([tool, app, unknown]);
  assert.deepEqual(c, {
    "tool.push-to-mute": ["settings", "apps"],
    "app.flatpak.com.discordapp.Discord": [],
  });
});

test("an item is checked, partly checked or not checked", () => {
  const c = initialChoice([tool, app]);
  assert.equal(itemState(c, tool), "some", "history is off by default");
  assert.equal(itemState(c, app), "all", "no group can be chosen: the item alone counts");
  assert.equal(itemState(c, unknown), "none");
  const all = toggleItem(c, tool, true);
  assert.equal(itemState(all, tool), "all");
});

test("ticking an item chooses its enabled groups, unticking removes it", () => {
  let c = toggleItem({}, tool, true);
  assert.deepEqual(c[tool.key], ["settings", "apps", "history"]);
  c = toggleItem(c, app, true);
  assert.deepEqual(c[app.key], [], "disabled groups are never chosen");
  c = toggleItem(c, tool, false);
  assert.equal(c[tool.key], undefined);
  // Disabled items cannot be ticked.
  assert.deepEqual(toggleItem(c, off, true), c);
});

test("groups add their item; the last group off keeps the install", () => {
  let c = toggleGroup({}, tool, "apps", true);
  assert.deepEqual(c[tool.key], ["apps"]);
  c = toggleGroup(c, tool, "apps", false);
  assert.deepEqual(c[tool.key], [], "the item stays: install without settings");
  assert.equal(itemState(c, tool), "some");
  // A disabled group cannot be ticked.
  assert.deepEqual(toggleGroup(c, app, "config", true), c);
});

test("sizes and the summary count only what is chosen", () => {
  const c = initialChoice([tool, app, unknown]);
  assert.equal(chosenBytes([tool, app], c), 1000);
  assert.deepEqual(summary([tool, app, unknown], c), { apps: 1, tools: 1, groups: 2 });
  // An installed app is no app to install.
  const installed = { ...app, badges: ["already-installed"] };
  assert.deepEqual(summary([tool, installed], c), { apps: 0, tools: 1, groups: 2 });
  // "Find…" made the unknown app installable.
  const found = { ...unknown, plan: { kind: "flatpak", id: "org.example.Odd" }, badges: [] };
  assert.equal(summary([found], { [found.key]: [] }).apps, 1);
});

test("only backup files open the restore", () => {
  assert.ok(isBackupPath("/home/a/tuxhub-backup-2026-12-06-1403-pc.tuxhub-backup"));
  assert.ok(isBackupPath("C:\\Users\\a\\x.tuxhub-backup"));
  assert.ok(!isBackupPath("/home/a/x.tuxhub-backup.partial"));
  assert.ok(!isBackupPath("/home/a/photo.png"));
  assert.ok(!isBackupPath(""));
});

test("labels come in the user's language", () => {
  assert.equal(groupLabel({ id: "settings", label: { en: "Settings", de: "Einstellungen" } }, "de"), "Einstellungen");
  assert.equal(groupLabel({ id: "settings", label: { en: "Settings" } }, "de"), "Settings");
  assert.equal(groupLabel({ id: "custom-1", label: {} }, "de"), "custom-1");
});

test("error codes map to text keys, unknown ones to none", () => {
  assert.equal(errorKey({ code: "backup.wrong-password", message: "x" }), "backup.err.wrong-password");
  assert.equal(errorKey({ code: "backup.too-new", message: "x" }), "backup.err.too-new");
  assert.equal(errorKey({ code: "weird", message: "x" }), null);
  assert.equal(errorKey("plain"), null);
});

test("sizes read like the desktop shows them", () => {
  assert.equal(formatBytes(812, "en"), "812 B");
  assert.equal(formatBytes(20480, "en"), "20.5 kB");
  assert.equal(formatBytes(1_234_000_000, "de"), "1,2 GB");
  assert.equal(formatBytes(-5, "en"), "0 B");
});

test("item keys match the backend", () => {
  const src = (source, adopted = true, id = "local.x") => ({ adopted, entry: { id, source } });
  assert.equal(itemKey(src({ type: "github-release" }, false, "push-to-mute")), "tool.push-to-mute");
  assert.equal(itemKey(src({ type: "flatpak", flatpak_id: "com.discordapp.Discord" })), "app.flatpak.com.discordapp.Discord");
  assert.equal(itemKey(src({ type: "distro-package", package: "dosbox-staging" })), "app.package.dosbox-staging");
  assert.equal(itemKey(src({ type: "launcher", desktop_id: "steam.desktop" })), "app.desktop.steam.desktop");
});
