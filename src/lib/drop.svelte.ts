// Files dropped on the window (Tauri drag and drop). An element registers as a target with the
// `dropTarget` action; the target under the pointer takes the drop. Without one, a backup file
// opens the restore ("Drop to restore"). Paths are checked again by the backend before use.
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { isBackupPath } from "./backup-model";

export type DropTarget = {
  /** Whether the target takes these paths. */
  accepts: (paths: string[]) => boolean;
  /** `x`, `y`: the point in the target element's own coordinates. */
  drop: (paths: string[], x: number, y: number) => void;
};

export const dropState = $state({
  /** Files are dragged over the window. */
  active: false,
  /** The drop would open the restore. */
  restore: false,
  /** A registered target is under the pointer. */
  target: null as HTMLElement | null,
});

const targets = new Map<HTMLElement, DropTarget>();

/** Svelte action: `use:dropTarget={target}`. */
export function dropTarget(node: HTMLElement, target: DropTarget) {
  targets.set(node, target);
  return {
    update(next: DropTarget) {
      targets.set(node, next);
    },
    destroy() {
      targets.delete(node);
    },
  };
}

function targetAt(x: number, y: number, paths: string[]): [HTMLElement, DropTarget] | null {
  let el = document.elementFromPoint(x, y) as HTMLElement | null;
  while (el) {
    const t = targets.get(el);
    if (t && t.accepts(paths)) return [el, t];
    el = el.parentElement;
  }
  return null;
}

/** Listens to drops on the window; `onrestore` opens a dropped backup file. */
export async function listenDrops(onrestore: (path: string) => void): Promise<() => void> {
  let paths: string[] = [];
  return getCurrentWebview().onDragDropEvent((e) => {
    const p = e.payload;
    const scale = window.devicePixelRatio || 1;
    // The drop carries its paths itself; "over" does not.
    if (p.type === "enter" || p.type === "drop") paths = p.paths;
    if (p.type === "leave") {
      dropState.active = false;
      dropState.target = null;
      dropState.restore = false;
      return;
    }
    const x = p.position.x / scale;
    const y = p.position.y / scale;
    const hit = targetAt(x, y, paths);
    const backup = paths.find(isBackupPath);
    if (p.type === "drop") {
      dropState.active = false;
      dropState.target = null;
      dropState.restore = false;
      if (hit) {
        const r = hit[0].getBoundingClientRect();
        hit[1].drop(paths, x - r.left, y - r.top);
      } else if (backup) {
        onrestore(backup);
      }
      return;
    }
    dropState.active = true;
    dropState.target = hit?.[0] ?? null;
    dropState.restore = !hit && !!backup;
  });
}
