export type EditorAction =
  | "saveNext"
  | "prev"
  | "next"
  | "rotR"
  | "rotL"
  | "flipH"
  | "flipV"
  | "undo"
  | "redo"
  | "close"
  /** A: Auto light and colour; Shift+A: Auto white balance only. */
  | "auto"
  | "autoWhite"
  /** \ held: the whole picture before the light and colour edits (keyup ends it). */
  | "compare"
  /** Y: before/after split view on or off. */
  | "split"
  /** X: portrait ⇄ landscape crop. */
  | "swap"
  /** O: the next crop overlay (thirds, grid, golden ratio, diagonals, none). */
  | "overlay"
  /** L: draw along a horizon to straighten. */
  | "level"
  /** J: clipping warnings on or off. */
  | "clipping"
  /** Ctrl+C copies the edits; Ctrl+V pastes light and colour; Ctrl+Shift+V pastes everything. */
  | "copy"
  | "paste"
  | "pasteAll"
  /** Z: fit ⇄ 100 %; Ctrl + / Ctrl − step the zoom; Ctrl+0 fits. */
  | "zoomToggle"
  | "zoomIn"
  | "zoomOut"
  | "zoomFit";

export interface EditorKey {
  key: string;
  shiftKey: boolean;
  ctrlKey: boolean;
  altKey: boolean;
  metaKey: boolean;
  repeat: boolean;
}

interface KeyTarget {
  tagName?: string;
  type?: string;
}

const SLIDER_KEYS = new Set(["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Home", "End", "PageUp", "PageDown"]);

/**
 * Maps a keydown to an editor action. Escape closes, except in a text field (it reverts and
 * leaves the field there; the next Escape closes). Text fields and selects keep every other key;
 * a focused slider keeps only its own keys (arrows, Home/End, PageUp/Down); a focused button keeps
 * Enter. Auto-repeat only steps and undoes/redoes.
 */
export function editorKeyAction(e: EditorKey, target: KeyTarget | null): EditorAction | null {
  const tag = target?.tagName?.toUpperCase() ?? "";
  const type = target?.type?.toLowerCase() ?? "";
  if (e.key === "Escape") return (tag === "INPUT" && type !== "range") || tag === "TEXTAREA" ? null : "close";
  if (tag === "SELECT" || tag === "TEXTAREA") return null;
  if (tag === "INPUT" && (type !== "range" || SLIDER_KEYS.has(e.key))) return null;
  // \ by the character it types: on many layouts it needs AltGr (Ctrl+Alt on Windows).
  if (e.key === "\\") return e.repeat ? null : "compare";
  if (e.altKey || e.metaKey) return null;

  const k = e.key.toLowerCase();
  if (e.ctrlKey) {
    if (k === "z") return e.shiftKey ? "redo" : "undo";
    if (k === "y") return "redo";
    if (e.key === "+" || e.key === "=") return "zoomIn";
    if (e.key === "-" || e.key === "_") return "zoomOut";
    if (e.key === "0") return "zoomFit";
    if (e.repeat) return null;
    if (k === "c" && !e.shiftKey) return "copy";
    if (k === "v") return e.shiftKey ? "pasteAll" : "paste";
    return null;
  }
  switch (e.key) {
    case "ArrowRight":
      return "next";
    case "ArrowLeft":
      return "prev";
    case "Enter":
      return tag === "BUTTON" || e.repeat ? null : "saveNext";
  }
  if (e.repeat) return null;
  if (k === "r") return e.shiftKey ? "rotL" : "rotR";
  if (k === "h") return "flipH";
  if (k === "v") return "flipV";
  if (k === "a") return e.shiftKey ? "autoWhite" : "auto";
  if (e.shiftKey) return null;
  if (k === "y") return "split";
  if (k === "x") return "swap";
  if (k === "o") return "overlay";
  if (k === "l") return "level";
  if (k === "j") return "clipping";
  if (k === "z") return "zoomToggle";
  return null;
}

/** Space held outside fields and buttons: drag to pan the zoomed picture. */
export function isPanKey(e: { key: string; ctrlKey: boolean; altKey: boolean; metaKey: boolean }, target: KeyTarget | null): boolean {
  const tag = target?.tagName?.toUpperCase() ?? "";
  return e.key === " " && !e.ctrlKey && !e.altKey && !e.metaKey && !["INPUT", "TEXTAREA", "SELECT", "BUTTON"].includes(tag);
}

/**
 * The keyup that ends "compare" (\ released), wherever focus went meanwhile. `heldCode` is the
 * physical key (`code`) whose keydown started it: when \ needs AltGr and AltGr is let go first,
 * that key's keyup reports another character ("<" on a Danish layout), so the code decides.
 */
export const isCompareRelease = (e: { key: string; code?: string }, heldCode: string | null = null) =>
  e.key === "\\" || (heldCode !== null && heldCode !== "" && e.code === heldCode);
