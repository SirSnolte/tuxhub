// The choice trees of the backup: which items (apps, tools, the hub) and which of their
// groups go into a new backup or come back from one. Independent of Svelte; tested in
// tests/backup-model.test.mjs.

/** A group as the trees show it. `disabled` holds the reason it cannot be chosen. */
export type TreeGroup = {
  id: string;
  label: string;
  selected: boolean;
  disabled?: string;
  bytes: number;
  files: number;
  description?: string;
  badges?: string[];
};

export type Plan =
  | { kind: "workshop"; id: string }
  | { kind: "flatpak"; id: string; remote?: string; system?: boolean }
  | { kind: "package"; name: string }
  | { kind: "winget"; id: string }
  | { kind: "manual" }
  | { kind: "unknown" };

/** An item as the trees show it. */
export type TreeItem = {
  key: string;
  kind: "hub" | "tool" | "app";
  name: string;
  version?: string;
  plan?: Plan;
  selected: boolean;
  disabled?: string;
  badges: string[];
  groups: TreeGroup[];
};

/** What a restore really installs, whatever the item is called: `org.x.Y · flathub · system`. */
export function installTarget(plan?: Plan): string {
  switch (plan?.kind) {
    case "workshop":
    case "winget":
      return plan.id;
    case "flatpak":
      return [plan.id, plan.remote, plan.system ? "system" : ""].filter(Boolean).join(" · ");
    case "package":
      return plan.name;
    default:
      return "";
  }
}

/** Item key -> chosen group ids. A key without groups still installs the item. */
export type Choice = Record<string, string[]>;

export function initialChoice(items: TreeItem[]): Choice {
  const c: Choice = {};
  for (const item of items) {
    if (!item.selected || item.disabled) continue;
    c[item.key] = item.groups.filter((g) => g.selected && !g.disabled).map((g) => g.id);
  }
  return c;
}

function enabled(item: TreeItem): TreeGroup[] {
  return item.groups.filter((g) => !g.disabled);
}

/** Checked, partly checked (indeterminate) or not checked. */
export function itemState(c: Choice, item: TreeItem): "all" | "some" | "none" {
  const chosen = c[item.key];
  if (!chosen) return "none";
  return enabled(item).every((g) => chosen.includes(g.id)) ? "all" : "some";
}

export function toggleItem(c: Choice, item: TreeItem, on: boolean): Choice {
  if (item.disabled) return c;
  const next = { ...c };
  if (on) next[item.key] = enabled(item).map((g) => g.id);
  else delete next[item.key];
  return next;
}

export function toggleGroup(c: Choice, item: TreeItem, group: string, on: boolean): Choice {
  const g = item.groups.find((x) => x.id === group);
  if (!g || g.disabled || item.disabled) return c;
  const current = c[item.key] ?? [];
  const groups = on
    ? [...current.filter((x) => x !== group), group]
    : current.filter((x) => x !== group);
  // Keep the order of the item's groups.
  const ordered = item.groups.map((x) => x.id).filter((id) => groups.includes(id));
  return { ...c, [item.key]: ordered };
}

export function chosenBytes(items: TreeItem[], c: Choice): number {
  let sum = 0;
  for (const item of items) {
    for (const g of item.groups) if (c[item.key]?.includes(g.id)) sum += g.bytes;
  }
  return sum;
}

/** "9 apps to install, 4 tools, 27 settings groups". */
export function summary(items: TreeItem[], c: Choice): { apps: number; tools: number; groups: number } {
  let apps = 0;
  let tools = 0;
  let groups = 0;
  for (const item of items) {
    const chosen = c[item.key];
    if (!chosen) continue;
    groups += chosen.length;
    if (item.kind === "tool") tools++;
    const installs = !item.badges.includes("already-installed") && item.plan && !["manual", "unknown", "workshop"].includes(item.plan.kind);
    if (item.kind === "app" && installs) apps++;
  }
  return { apps, tools, groups };
}

/** A path the restore opens: a file ending in `.tuxhub-backup`. */
export function isBackupPath(path: string): boolean {
  return /\.tuxhub-backup$/.test(path) && path.length > ".tuxhub-backup".length;
}

/** Text of a label map (`{en, de}`) in `locale`, else English, else the id. */
export function groupLabel(g: { id: string; label?: Record<string, string> }, locale: string): string {
  return g.label?.[locale] ?? g.label?.en ?? Object.values(g.label ?? {})[0] ?? g.id;
}

/** Text key of a backup error code, e.g. `backup.err.wrong-password`. */
export function errorKey(e: unknown): string | null {
  const code = (e as { code?: unknown } | null)?.code;
  if (typeof code !== "string" || !code.startsWith("backup.")) return null;
  return `backup.err.${code.slice("backup.".length)}`;
}

/** A size such as "812 B", "20.5 kB", "1.2 GB" (decimal units, like the desktop shows). */
export function formatBytes(n: number, locale: string): string {
  const units = ["B", "kB", "MB", "GB", "TB"];
  let v = Math.max(0, n);
  let u = 0;
  while (v >= 1000 && u < units.length - 1) {
    v /= 1000;
    u++;
  }
  const digits = u === 0 || v >= 100 ? 0 : 1;
  return `${new Intl.NumberFormat(locale, { maximumFractionDigits: digits }).format(v)} ${units[u]}`;
}

/** At this size an added folder gets a warning. */
export const LARGE_FOLDER = 1_000_000_000;

/** The backup's key of an installed tool or app (as `item_key` in src-tauri/src/backup/collect.rs). */
export function itemKey(tool: {
  adopted?: boolean;
  entry: { id: string; source: { type: string; flatpak_id?: string; package?: string; desktop_id?: string } };
}): string {
  const s = tool.entry.source;
  if (!tool.adopted) return `tool.${tool.entry.id}`;
  if (s.type === "flatpak" && s.flatpak_id) return `app.flatpak.${s.flatpak_id}`;
  if ((s.type === "distro-package" || s.type === "system-package") && s.package) return `app.package.${s.package}`;
  if (s.type === "launcher" && s.desktop_id) return `app.desktop.${s.desktop_id}`;
  return `tool.${tool.entry.id}`;
}
