// The note right before a password prompt of the system, without Svelte.
// The backend announces each prompt (`admin-prompt` event) just before it
// appears; the hub says in one sentence what it is for. Tested in
// tests/admin-prompt.test.mjs.

/** What a prompt is for; each has its own polkit action (see `admin.rs`). */
export type AdminPurpose = "self-update" | "packages-install" | "packages-update" | "packages-remove" | "restore-packages";

/** A prompt about to appear (`active`) or closed. `items`: app or package names, or the version of an update. */
export type AdminPrompt = { purpose: AdminPurpose; items: string[]; active: boolean };

/** Shown by name; the rest are counted. */
const MAX_NAMES = 3;

type Translate = (key: string, params?: Record<string, string | number>) => string;

/** The prompt to show after `event`: the new one while active; closing
 * clears only the prompt it belongs to. */
export function nextPrompt(current: AdminPrompt | null, event: AdminPrompt): AdminPrompt | null {
  if (event.active) return event;
  return current?.purpose === event.purpose ? null : current;
}

/** One sentence: who asks (the system for the password, or Windows for
 * permission) and for what. */
export function adminHint(prompt: AdminPrompt, os: "linux" | "windows", t: Translate, locale: string): string {
  const shown = prompt.items.slice(0, MAX_NAMES);
  const rest = prompt.items.length - shown.length;
  if (rest > 0) shown.push(t("admin.more", { count: rest }));
  const items = new Intl.ListFormat(locale, { type: "conjunction" }).format(shown);
  const task = t(`admin.task.${prompt.purpose}`, { items });
  return t(os === "windows" ? "admin.windows" : "admin.linux", { task });
}

/** True for an error that only says a password prompt was closed: the
 * user's choice, nothing changed, so no error is shown. */
export function isCancelled(error: unknown): boolean {
  const text = typeof error === "string" ? error : error instanceof Error ? error.message : "";
  return text === "cancelled";
}
