import { samePath } from "./paths";
import { visibleMarked, type Marks } from "../grid/marks";

export type FileAction =
  | { type: "rate"; stars: 0 | 1 | 2 | 3 | 4 | 5 }
  | { type: "reject" }
  | { type: "tags" }
  | { type: "moveMenu" }
  | { type: "copyMenu" }
  | { type: "rename" }
  | { type: "renameMany" }
  | { type: "recycle" }
  /** Shift+Delete: delete permanently (always asks, Cancel focused). */
  | { type: "delete" }
  /** Ctrl+Shift+N: a new folder in the open folder (grid only). */
  | { type: "newFolder" }
  /** Alt+Enter: Windows' Properties. */
  | { type: "properties" }
  /** Ctrl+Alt+C: the picture itself to the clipboard (with the file). */
  | { type: "copyImage" }
  | { type: "cut" }
  | { type: "copy" }
  | { type: "copyPath" }
  | { type: "paste" }
  | { type: "undo" }
  | { type: "redo" }
  | { type: "menu" }
  | { type: "quick"; slot: 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 };

export interface KeyLike {
  key: string;
  code: string;
  ctrlKey: boolean;
  shiftKey: boolean;
  altKey: boolean;
  metaKey: boolean;
  repeat?: boolean;
}
interface TargetLike {
  tagName?: string;
  isContentEditable?: boolean;
}

/** Maps a keydown to a file action (grid and fullscreen). Nothing inside text fields; key repeat is ignored. */
export function fileKeyAction(e: KeyLike, target: TargetLike | null): FileAction | null {
  const tag = target?.tagName?.toUpperCase() ?? "";
  if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || target?.isContentEditable) return null;
  if (e.repeat || e.metaKey) return null;
  if (e.altKey) {
    if (e.key === "Enter" && !e.ctrlKey && !e.shiftKey) return { type: "properties" };
    return e.ctrlKey && !e.shiftKey && e.key.toLowerCase() === "c" ? { type: "copyImage" } : null;
  }
  const k = e.key.toLowerCase();
  if (e.ctrlKey) {
    switch (k) {
      case "n": return e.shiftKey ? { type: "newFolder" } : null;
      case "x": return e.shiftKey ? null : { type: "cut" };
      case "c": return { type: e.shiftKey ? "copyPath" : "copy" };
      case "v": return e.shiftKey ? null : { type: "paste" };
      case "z": return { type: e.shiftKey ? "redo" : "undo" };
      case "y": return e.shiftKey ? null : { type: "redo" };
      default: return null;
    }
  }
  if (e.shiftKey) {
    if (e.code === "F2" || e.key === "F2") return { type: "renameMany" };
    if (e.code === "F10" || e.key === "F10") return { type: "menu" };
    if (e.key === "Delete") return { type: "delete" };
    const m = /^Digit([1-9])$/.exec(e.code);
    return m ? { type: "quick", slot: Number(m[1]) as 1 } : null;
  }
  if (/^[0-5]$/.test(e.key)) return { type: "rate", stars: Number(e.key) as 0 };
  switch (k) {
    case "x": return { type: "reject" };
    case "t": return { type: "tags" };
    case "m": return { type: "moveMenu" };
    case "c": return { type: "copyMenu" };
    case "f2": return { type: "rename" };
    case "delete": return { type: "recycle" };
    case "contextmenu": return { type: "menu" };
    default: return null;
  }
}

/**
 * The files (and folders) an action applies to. Fullscreen: the shown file. A right-clicked tile
 * (`contextPath`, a file or a folder) acts alone unless it is one of the marks in mark mode. Mark
 * mode: the marked files that are visible, in grid order. Otherwise the selected tile, if it is a
 * visible file, or a visible folder when `visibleFolders` is given.
 */
export function targetSet(
  markMode: boolean,
  marks: Marks,
  visibleFiles: string[],
  selectedPath: string | null | undefined,
  viewerPath?: string,
  contextPath?: string,
  visibleFolders: string[] = [],
): string[] {
  if (viewerPath !== undefined) return [viewerPath];
  const inMarks = markMode && contextPath !== undefined && marks.set.has(contextPath);
  if (contextPath !== undefined && !inMarks) return [contextPath];
  if (markMode) return visibleMarked(marks, visibleFiles);
  if (!selectedPath) return [];
  const sel = visibleFiles.find((p) => samePath(p, selectedPath)) ?? visibleFolders.find((p) => samePath(p, selectedPath));
  return sel !== undefined ? [sel] : [];
}

/** Actions that also work on folders (the others are for files: ratings, tags, rename many…). */
export function worksOnFolders(action: FileAction): boolean {
  switch (action.type) {
    case "moveMenu":
    case "copyMenu":
    case "quick":
    case "rename":
    case "recycle":
    case "delete":
    case "cut":
    case "copy":
    case "copyPath":
    case "menu":
    case "properties":
      return true;
    default:
      return false;
  }
}
