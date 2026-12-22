// How deeply tuxhub integrates an app, without Svelte. Tested in tests/integration.test.mjs.
import type { Integration, RunState, Tool, WindowMode } from "../api";

/** i18n key of the short word for each level. */
export const INTEGRATIONS = {
  socket: "integration.socket",
  embedded: "integration.embedded",
  standalone: "integration.standalone",
} as const satisfies Record<Integration, string>;

/** Whether an app has the "In tuxhub / Own window" toggle: it runs per xpra
 * (no page of its own) and has a record in tuxhub to keep the choice. */
export function canToggleWindow(
  tool: Pick<Tool, "integration" | "level" | "can_launch"> & {
    manifest: Pick<Tool["manifest"], "ui" | "web_url">;
    entry: { source: Pick<Tool["entry"]["source"], "type"> };
  },
): boolean {
  return (
    tool.integration === "embedded" &&
    tool.level === 0 &&
    tool.can_launch &&
    !tool.manifest.ui &&
    !tool.manifest.web_url &&
    tool.entry.source.type !== "external"
  );
}

/** An update quits a running app (or one that may run) only after asking. */
export function updateNeedsConfirm(state: RunState): boolean {
  return state !== "stopped";
}

/** Where an app starts again after an update: where it ran, if known. */
export function restartTarget(state: RunState): WindowMode | null {
  return state === "hub" || state === "own" ? state : null;
}

/** Whether tuxhub may quit the app for the update: only a running app (or
 * one that may run) the user agreed to quit. An app seen as stopped that
 * starts in between is left alone; the backend then refuses the update. */
export function mayQuit(state: RunState | null, confirmed: boolean): boolean {
  return state !== null && updateNeedsConfirm(state) && confirmed;
}
