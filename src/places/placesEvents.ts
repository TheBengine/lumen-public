// Pins and recent folders are shown in several places at once (the sidebar, the start screen)
// and changed from others (Settings): whoever changes them says so here, and every list that is
// on screen follows at once.
import type { Place } from "../lib/api";

export type PlacesChange =
  /** The pinned folders that are listed now, as the backend answered the change. */
  | { kind: "pins"; pinned: Place[] }
  /** Recent folders were removed: lists read them again. */
  | { kind: "recent" };

const listeners = new Set<(change: PlacesChange) => void>();

/** Calls `listener` on every change until the returned function is called. */
export function onPlacesChange(listener: (change: PlacesChange) => void): () => void {
  listeners.add(listener);
  return () => void listeners.delete(listener);
}

export function announcePlacesChange(change: PlacesChange) {
  for (const listener of [...listeners]) listener(change);
}
