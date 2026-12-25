// Compare (K): which photos sit in the panes and which pane is active. The active pane's photo is
// the viewer's shown file; ← → move it through the photos, never onto one already in a pane.

export interface CompareState {
  /** Photos in pane order (2–4). */
  paths: string[];
  /** Index of the active pane. */
  active: number;
}

export const MAX_PANES = 4;

/** The next photo `dir` steps from `from` (a path in `photos`) that is in no pane. */
function nextFree(photos: string[], from: string, dir: 1 | -1, taken: string[]): string | null {
  const i = photos.indexOf(from);
  if (i < 0) return null;
  for (let j = i + dir; j >= 0 && j < photos.length; j += dir) {
    if (!taken.includes(photos[j])) return photos[j];
  }
  return null;
}

/** K on `current`: it and the next photo (else the previous); the new one is active. */
export function startCompare(photos: string[], current: string): CompareState | null {
  const next = nextFree(photos, current, 1, [current]);
  if (next) return { paths: [current, next], active: 1 };
  const prev = nextFree(photos, current, -1, [current]);
  return prev ? { paths: [prev, current], active: 0 } : null;
}

/** Shift+K: one more pane with the next free photo after the active one (else before it). */
export function addPane(s: CompareState, photos: string[]): CompareState | null {
  if (s.paths.length >= MAX_PANES) return null;
  const from = s.paths[s.active];
  const add = nextFree(photos, from, 1, s.paths) ?? nextFree(photos, from, -1, s.paths);
  if (!add) return null;
  return { paths: [...s.paths, add], active: s.paths.length };
}

/** ← / →: the active pane shows the next free photo that way; null when there is none. */
export function stepActive(s: CompareState, photos: string[], dir: 1 | -1): CompareState | null {
  const next = nextFree(photos, s.paths[s.active], dir, s.paths);
  if (!next) return null;
  const paths = s.paths.slice();
  paths[s.active] = next;
  return { paths, active: s.active };
}

/** Tab: the next pane becomes active. */
export function cycleActive(s: CompareState, dir: 1 | -1 = 1): CompareState {
  const n = s.paths.length;
  return { paths: s.paths, active: (s.active + dir + n) % n };
}

/** Files moved or deleted leave their panes; fewer than two photos ends comparing (null). */
export function keepExisting(s: CompareState, exists: (path: string) => boolean): CompareState | null {
  if (s.paths.every(exists)) return s;
  const activePath = s.paths[s.active];
  const paths = s.paths.filter(exists);
  if (paths.length < 2) return null;
  const active = paths.indexOf(activePath);
  return { paths, active: active >= 0 ? active : Math.min(s.active, paths.length - 1) };
}
