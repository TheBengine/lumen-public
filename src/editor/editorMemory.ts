// What an editor keeps about one set of marked images while it is not on screen. A tab in the
// background unmounts its editor; coming back, the editor is on the same image, with its undo
// history and its Format and Quality choice, instead of starting over at the first image.

import type { OutputFormat } from "../lib/types";
import type { History } from "./history";
import type { Recipe } from "./recipe";

export interface EditorMemory {
  /** The image the editor is on. */
  index: number;
  histories: Map<string, History<Recipe>>;
  format: OutputFormat | null;
  quality: number | null;
}

// Keyed by the list the editor was opened with: opening the editor again makes a new list (and
// starts fresh), a tab switch keeps it.
const kept = new WeakMap<readonly string[], EditorMemory>();

export function editorMemory(paths: readonly string[]): EditorMemory {
  let m = kept.get(paths);
  if (!m) {
    m = { index: 0, histories: new Map(), format: null, quality: null };
    kept.set(paths, m);
  }
  return m;
}
