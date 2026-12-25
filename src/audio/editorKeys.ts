// The audio editor's keys (the viewer's keys.ts and the file keys do not run in an editor).

export type AudioEditorAction =
  | { type: "close" }
  | { type: "toggle" }
  | { type: "save" }
  | { type: "undo" }
  | { type: "redo" }
  | { type: "edge"; edge: "start" | "end" }
  | { type: "resetEdge"; edge: "start" | "end" }
  | { type: "toEdge"; edge: "start" | "end" }
  /** Move the playhead by seconds. */
  | { type: "seek"; by: number }
  | { type: "trimSilence" }
  | { type: "cut" }
  | { type: "keepSelection" }
  | { type: "zoom"; dir: 1 | -1 | 0 };

export interface EditorKey {
  key: string;
  code?: string;
  ctrlKey: boolean;
  shiftKey: boolean;
  altKey: boolean;
  metaKey: boolean;
}

interface Target {
  tagName?: string;
  getAttribute?(name: string): string | null;
}

const SLIDER_KEYS = new Set(["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Home", "End", "PageUp", "PageDown"]);

/**
 * Maps a keydown to an editor action. A text field keeps every key but Esc; a range input or a
 * select keeps the keys it moves with (a select still opens with Alt+Down or F4), so the editor's
 * letters, digits and Space don't pick another choice by typing; a button keeps Space and Enter.
 * Everything else reaches the editor (the waveform and the trim handles stop the keys they use
 * themselves). The editor stops the default of every key it takes.
 */
export function audioEditorKey(e: EditorKey, target: Target | null): AudioEditorAction | null {
  const tag = target?.tagName?.toUpperCase() ?? "";
  if (e.key === "Escape") return { type: "close" };
  if (e.altKey || e.metaKey) return null;
  if (tag === "INPUT" || tag === "SELECT" || tag === "TEXTAREA") {
    // Range sliders are inputs too: only the arrows and their friends belong to them, as to a
    // select (after a choice made with the mouse it keeps the focus).
    const moves = tag === "SELECT" || (tag === "INPUT" && target?.getAttribute?.("type") === "range");
    if (!moves || SLIDER_KEYS.has(e.key)) return null;
  }
  if (tag === "BUTTON" && (e.key === " " || e.key === "Enter")) return null;
  const k = e.key.toLowerCase();
  if (e.ctrlKey) {
    if (k === "z") return { type: e.shiftKey ? "redo" : "undo" };
    if (k === "y" && !e.shiftKey) return { type: "redo" };
    if (e.key === "ArrowLeft") return { type: "seek", by: -30 };
    if (e.key === "ArrowRight") return { type: "seek", by: 30 };
    return null;
  }
  switch (e.key) {
    case " ":
      return { type: "toggle" };
    case "Enter":
      return { type: "save" };
    case "Home":
      return { type: "toEdge", edge: "start" };
    case "End":
      return { type: "toEdge", edge: "end" };
    case "ArrowLeft":
      return { type: "seek", by: e.shiftKey ? -5 : -1 };
    case "ArrowRight":
      return { type: "seek", by: e.shiftKey ? 5 : 1 };
    case "Delete":
    case "Backspace":
      return e.shiftKey ? { type: "keepSelection" } : { type: "cut" };
    case "+":
    case "=":
      return { type: "zoom", dir: 1 };
    case "-":
    case "_":
      return { type: "zoom", dir: -1 };
    case "0":
      return { type: "zoom", dir: 0 };
  }
  // Comma and period by their place on the keyboard: Shift types other signs on many layouts.
  if (e.code === "Comma" || e.key === ",") return { type: "seek", by: e.shiftKey ? -0.1 : -0.01 };
  if (e.code === "Period" || e.key === ".") return { type: "seek", by: e.shiftKey ? 0.1 : 0.01 };
  if (k === "i") return e.shiftKey ? { type: "resetEdge", edge: "start" } : { type: "edge", edge: "start" };
  if (k === "o") return e.shiftKey ? { type: "resetEdge", edge: "end" } : { type: "edge", edge: "end" };
  if (k === "t" && e.shiftKey) return { type: "trimSilence" };
  return null;
}
