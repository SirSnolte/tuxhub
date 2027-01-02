// What runs now, as the Systems service reports it, without Svelte: which
// installed program it belongs to, and the order of the list.
import type { Member, WEntry } from "./workshop-model";

/** A running or watched program of Systems (`systems.programs.active/list`). */
export type Running = {
  id: string;
  name: string;
  icon: string | null;
  state: "running" | "stopped" | "not-found";
  /** A program someone opened, not a service in the background. */
  app?: boolean;
  watched?: boolean;
  /** It belongs to this user. */
  mine?: boolean;
  /** Not in the list of Systems: it has no start command there. */
  live?: boolean;
  /** Id of its start menu entry. */
  menu?: string | null;
  command?: string[];
  values: { cpu?: number | null; ram?: number | null; gpu?: number | null; rx?: number | null; tx?: number | null };
};

export const LOADS = ["cpu", "ram", "gpu", "net"] as const;
export type Load = (typeof LOADS)[number];

export function loadOf(p: Running, load: Load): number {
  if (load === "net") return (p.values.rx ?? 0) + (p.values.tx ?? 0);
  return p.values[load] ?? 0;
}

const stem = (id: string) => id.replace(/\.desktop$/, "").toLowerCase();

function belongs(p: Running, m: Member): boolean {
  const view = m.view?.app;
  if (!view) return false;
  if (p.menu) {
    const menu = stem(p.menu);
    return menu === stem(view.desktop_id) || (view.source.kind === "flatpak" && menu === view.source.flatpak_id.toLowerCase());
  }
  if (view.source.kind === "game" && view.source.store === "steam") return p.id === `live:steam:${view.source.game}`;
  // Without a menu entry only the whole command tells them apart: one
  // program may start many others.
  const command = p.command ?? [];
  return command.length > 0 && command.join("\0").toLowerCase() === view.command.join("\0").toLowerCase();
}

/** The running programs of installed entries, by the key of the entry. */
export function runningOf(entries: WEntry[], active: Running[]): Map<string, Running> {
  const found = new Map<string, Running>();
  for (const e of entries) {
    const p = active.find((p) => e.members.some((m) => belongs(p, m)));
    if (p) found.set(e.key, p);
  }
  return found;
}

/** Open programs, the busiest first. Watched services count as programs:
 * someone wants to see them. */
export function openPrograms(active: Running[], by: Load): Running[] {
  return active.filter((p) => p.app || p.watched).sort((a, b) => loadOf(b, by) - loadOf(a, by) || a.name.localeCompare(b.name));
}

export function backgroundPrograms(active: Running[]): Running[] {
  return active.filter((p) => !p.app && !p.watched).sort((a, b) => a.name.localeCompare(b.name));
}

/** Watched programs that do not run now. */
export function waitingPrograms(active: Running[], list: Running[]): Running[] {
  return list.filter((p) => p.watched && !active.some((a) => a.id === p.id)).sort((a, b) => a.name.localeCompare(b.name));
}

/** Keeps rows in place while the pointer is over them: programs of `shown`
 * in that order, new ones at the end. */
export function keepPlaces(next: Running[], shown: string[]): Running[] {
  const place = new Map(shown.map((id, i) => [id, i]));
  return [...next].sort((a, b) => (place.get(a.id) ?? shown.length) - (place.get(b.id) ?? shown.length));
}

const number = (v: number, digits: number, locale: string) => new Intl.NumberFormat(locale, { maximumFractionDigits: digits }).format(v);

/** A load as text: shares in percent, sizes in binary units. */
export function loadText(p: Running, load: Load, locale: string): string {
  if (load === "cpu" || load === "gpu") {
    const v = p.values[load];
    // Small loads need a digit after the point to differ from nothing.
    return v == null ? "–" : `${number(v, v < 9.95 ? 1 : 0, locale)} %`;
  }
  let v = loadOf(p, load);
  if (load === "net" && v === 0) return "–";
  const units = ["B", "KiB", "MiB", "GiB", "TiB"];
  let i = 0;
  for (; v >= 1024 && i < units.length - 1; i++) v /= 1024;
  return `${number(v, i === 0 || v >= 100 ? 0 : 1, locale)} ${units[i]}${load === "net" ? "/s" : ""}`;
}
