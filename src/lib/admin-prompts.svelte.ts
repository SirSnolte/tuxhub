// The password prompt the backend just announced, for the notes in the
// views (AdminPrompt.svelte). A view that shows a task's progress claims its
// purposes; the hub's own note shows only prompts no view claims.
import { listen } from "@tauri-apps/api/event";
import { adminHint, nextPrompt, type AdminPrompt, type AdminPurpose } from "./admin-prompt";
import { i18n, t, type Key } from "./i18n.svelte";
import { platform } from "./platform.svelte";

export const adminPrompts = $state({
  current: null as AdminPrompt | null,
  /** How many shown notes claim each purpose. */
  claims: {} as Partial<Record<AdminPurpose, number>>,
});

/** Follows the backend's announcements; returns the function that stops. */
export function followAdminPrompts(): () => void {
  const off = listen<AdminPrompt>("admin-prompt", ({ payload }) => {
    adminPrompts.current = nextPrompt(adminPrompts.current, payload);
  });
  return () => void off.then((f) => f());
}

/** Marks `purposes` as shown by a view; returns the function that releases them. */
export function claim(purposes: AdminPurpose[]): () => void {
  for (const p of purposes) adminPrompts.claims[p] = (adminPrompts.claims[p] ?? 0) + 1;
  return () => {
    for (const p of purposes) adminPrompts.claims[p] = (adminPrompts.claims[p] ?? 1) - 1;
  };
}

/** The sentence for the current prompt, in the current language. */
export function hintText(prompt: AdminPrompt): string {
  return adminHint(prompt, platform.os === "windows" ? "windows" : "linux", (key, vars) => t(key as Key, vars), i18n.locale);
}
