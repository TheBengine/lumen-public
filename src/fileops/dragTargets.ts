import { samePath } from "../app/paths";
import { driveRoot } from "./renameModel";

/** Pointer travel (CSS px) before a press on a tile turns into a drag. */
export const DRAG_THRESHOLD_PX = 6;

/** A place files can be dropped on: a folder tile, a breadcrumb segment, a sidebar row, a tab, a pane. */
export interface DropRect {
  path: string;
  left: number;
  top: number;
  right: number;
  bottom: number;
  /** The pane of the open folder itself (`data-drop-self`): files from Explorer dropped there go "here". */
  self?: boolean;
  /** Takes files also where the screen under it takes none (`data-drop-always`: the tabs). */
  always?: boolean;
}

/** True once the pointer has moved far enough from the press to start a drag. */
export function dragStarted(dx: number, dy: number): boolean {
  return Math.hypot(dx, dy) >= DRAG_THRESHOLD_PX;
}

/**
 * The drop target under (x, y), or null. `excluded` are never targets: the folder the dragged
 * files are already in (dropping there would do nothing) and the dragged folders themselves (a
 * folder never goes into itself; Explorer ignores that drop too).
 */
export function dropTargetAt(x: number, y: number, rects: DropRect[], excluded: string | readonly string[]): string | null {
  return dropHitAt(x, y, rects, excluded)?.path ?? null;
}

/**
 * As `dropTargetAt`, but the whole target. Where targets lie inside each other (a folder tile in
 * a pane that takes drops itself), the smallest one under the pointer is meant.
 */
export function dropHitAt(x: number, y: number, rects: DropRect[], excluded: string | readonly string[]): DropRect | null {
  const skip = typeof excluded === "string" ? [excluded] : excluded;
  const area = (r: DropRect) => (r.right - r.left) * (r.bottom - r.top);
  let hit: DropRect | null = null;
  for (const r of rects) {
    if (x >= r.left && x <= r.right && y >= r.top && y <= r.bottom && (hit === null || area(r) < area(hit))) hit = r;
  }
  if (hit === null) return null;
  const path = hit.path;
  return skip.some((p) => p !== "" && samePath(path, p)) ? null : hit;
}

/** Reads every `[data-drop-path]` element's box (they move while the grid scrolls); hidden ones have none. */
export function collectDropRects(root: ParentNode = document): DropRect[] {
  return [...root.querySelectorAll<HTMLElement>("[data-drop-path]")].flatMap((el) => {
    const b = el.getBoundingClientRect();
    if (b.width <= 0 || b.height <= 0) return [];
    return [
      {
        path: el.dataset.dropPath ?? "",
        left: b.left,
        top: b.top,
        right: b.right,
        bottom: b.bottom,
        self: el.dataset.dropSelf !== undefined,
        always: el.dataset.dropAlways !== undefined,
      },
    ];
  });
}

/**
 * What a drop from another program does, as in Explorer: Ctrl copies, Shift moves, otherwise
 * files from the same drive move and files from another drive are copied. Decided on the first
 * file, as Explorer does.
 */
export function dropEffect(firstPath: string, target: string, keys: { shift: boolean; ctrl: boolean }): "move" | "copy" {
  if (keys.ctrl) return "copy";
  if (keys.shift) return "move";
  const a = driveRoot(firstPath);
  const b = driveRoot(target);
  return a !== null && b !== null && a.toLowerCase() === b.toLowerCase() ? "move" : "copy";
}
