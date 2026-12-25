// Keys of the video editor, as a pure mapping from a keydown to an action (tested in
// videoKeys.test.ts). The grid and viewer key handlers are unmounted while the editor is open.

export type VideoKeyAction =
  | { type: "close" }
  | { type: "toggle" }
  | { type: "pause" }
  /** L: play, and each further press doubles the preview speed (1, 2, 4). */
  | { type: "shuttle" }
  | { type: "frame"; dir: -1 | 1 }
  | { type: "keyframe"; dir: -1 | 1 }
  /** Relative jump in seconds. */
  | { type: "jump"; seconds: number }
  | { type: "goto"; to: "start" | "end" | "markStart" | "markEnd" }
  | { type: "mark"; edge: "start" | "end" }
  | { type: "rotate"; deg: 90 | -90 }
  | { type: "flip"; axis: "h" | "v" }
  | { type: "undo" }
  | { type: "redo" }
  | { type: "save" }
  | { type: "saveFrame" }
  | { type: "split" }
  | { type: "removeSegment" }
  | { type: "keepSegment" };

export interface VideoKey {
  key: string;
  shiftKey: boolean;
  ctrlKey: boolean;
  altKey: boolean;
  metaKey: boolean;
  repeat: boolean;
}

export interface KeyTarget {
  tagName?: string;
  type?: string;
  /** The element's ARIA role (custom sliders such as the trim handles). */
  role?: string | null;
}

/** Keys a focused slider (range input or role="slider") handles itself. */
const SLIDER_KEYS = new Set(["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Home", "End", "PageUp", "PageDown"]);

/**
 * Maps a keydown in the video editor to an action. Escape always closes. Text fields and selects
 * keep every other key; a focused slider keeps only its own keys; a focused button keeps Space
 * and Enter. Auto-repeat only moves through the video and undoes/redoes.
 */
export function videoKeyAction(e: VideoKey, target: KeyTarget | null): VideoKeyAction | null {
  if (e.key === "Escape") return { type: "close" };
  const tag = target?.tagName?.toUpperCase() ?? "";
  const type = target?.type?.toLowerCase() ?? "";
  if (tag === "SELECT" || tag === "TEXTAREA") return null;
  if (tag === "INPUT" && type !== "range") return null;
  const slider = (tag === "INPUT" && type === "range") || target?.role === "slider";
  if (slider && SLIDER_KEYS.has(e.key)) return null;
  if (tag === "BUTTON" && (e.key === " " || e.key === "Enter")) return null;
  if (e.altKey || e.metaKey) return null;

  const k = e.key.toLowerCase();
  if (e.ctrlKey) {
    if (k === "z") return { type: e.shiftKey ? "redo" : "undo" };
    if (k === "y") return { type: "redo" };
    if (e.repeat) return null;
    if (k === "s") return { type: "save" };
    if (k === "e") return { type: "saveFrame" };
    if (e.key === "ArrowLeft") return { type: "jump", seconds: -30 };
    if (e.key === "ArrowRight") return { type: "jump", seconds: 30 };
    return null;
  }
  switch (e.key) {
    case "ArrowLeft":
      return { type: "jump", seconds: e.shiftKey ? -5 : -1 };
    case "ArrowRight":
      return { type: "jump", seconds: e.shiftKey ? 5 : 1 };
    case "Home":
      return { type: "goto", to: "start" };
    case "End":
      return { type: "goto", to: "end" };
  }
  if (k === "d") return { type: e.shiftKey ? "keyframe" : "frame", dir: -1 };
  if (k === "f") return { type: e.shiftKey ? "keyframe" : "frame", dir: 1 };
  if (k === "j") return { type: "jump", seconds: -1 };
  if (e.repeat) return null;
  if (e.key === " ") return { type: "toggle" };
  if (k === "k") return { type: "pause" };
  if (k === "l") return { type: "shuttle" };
  if (k === "i") return e.shiftKey ? { type: "goto", to: "markStart" } : { type: "mark", edge: "start" };
  if (k === "o") return e.shiftKey ? { type: "goto", to: "markEnd" } : { type: "mark", edge: "end" };
  if (k === "r") return { type: "rotate", deg: e.shiftKey ? -90 : 90 };
  if (k === "h") return { type: "flip", axis: "h" };
  if (k === "v") return { type: "flip", axis: "v" };
  if (k === "s") return { type: "split" };
  if (e.key === "Delete") return { type: e.shiftKey ? "keepSegment" : "removeSegment" };
  return null;
}

/** The preview speed after another press of L: 1, 2, 4, then it stays at 4. */
export const nextShuttle = (rate: number) => (rate >= 4 ? 4 : rate >= 2 ? 4 : rate >= 1 ? 2 : 1);
