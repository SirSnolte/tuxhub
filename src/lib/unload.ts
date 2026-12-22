// Whether the interface may be unloaded while the window is hidden in the
// tray. The backend asks now and then (`window-idle`); unloading frees the
// memory of the web view, and showing the window loads the interface again.
// Nothing may get lost: no running call, no app shown inside tuxhub and no
// text the user has typed.

let calls = 0;
const holds = new Set<object>();

/** Counts a call to the backend for as long as it runs. */
export function tracked<T>(call: Promise<T>): Promise<T> {
  calls++;
  return call.finally(() => calls--);
}

/** Keeps the interface loaded until the returned function is called. */
export function hold(): () => void {
  const key = {};
  holds.add(key);
  return () => void holds.delete(key);
}

export const mayUnload = () => calls === 0 && holds.size === 0;

/** Whether typing into `target` may leave text that is not saved. */
export function holdsText(target: EventTarget | null | undefined): boolean {
  const el = target as { tagName?: string; type?: string; isContentEditable?: boolean } | null;
  if (el?.isContentEditable || el?.tagName === "TEXTAREA") return true;
  return el?.tagName === "INPUT" && !["checkbox", "radio", "range", "search"].includes(el.type ?? "");
}

const VIEW_KEY = "tuxhub.view";

/** Remembers the view for `resumedView`. */
export function rememberView(view: { kind: string; id?: string }) {
  try {
    localStorage.setItem(VIEW_KEY, JSON.stringify({ kind: view.kind, id: view.id }));
  } catch {
    // Without storage, the window opens with the start page.
  }
}

/** The view before the interface was unloaded; null after a normal start. */
export function resumedView(search: string): { kind: "system" | "workshop" | "settings" } | { kind: "tool"; id: string } | null {
  if (!new URLSearchParams(search).has("resume")) return null;
  try {
    const v = JSON.parse(localStorage.getItem(VIEW_KEY) ?? "null");
    if (v?.kind === "tool" && typeof v.id === "string") return { kind: "tool", id: v.id };
    if (["system", "workshop", "settings"].includes(v?.kind)) return { kind: v.kind };
  } catch {
    // Damaged: the start page.
  }
  return null;
}
