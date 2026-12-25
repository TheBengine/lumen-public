import { childOf, norm } from "../app/paths";
import type { MediaError, ThumbBatch } from "../lib/types";

/** `ready` is a version that grows with every ready event (0 = not ready); `error` is the last failure. */
export interface ThumbState {
  ready: number;
  error: MediaError | null;
}

export const EMPTY_THUMB: ThumbState = { ready: 0, error: null };
/** A listing entry whose thumbnail was already cached when the folder was listed (`entry.thumb`). */
export const SEEDED_THUMB: ThumbState = { ready: 1, error: null };

// Keyed by the exact path string: the backend reports thumbnails with the same spelling the
// listing (or the request) used, so no per-lookup normalisation is needed.
const states = new Map<string, ThumbState>();
const all = new Set<() => void>();
const byPath = new Map<string, Set<() => void>>();
let counter = 1; // SEEDED_THUMB is 1; every event is newer
let clearCount = 0;

function flush(changed: Iterable<string>) {
  let any = false;
  for (const p of changed) {
    any = true;
    byPath.get(p)?.forEach((l) => l());
  }
  if (any) all.forEach((l) => l());
}

/**
 * Thumbnail readiness per path, fed by the batched `thumbs-ready` event. It outlives listing
 * replacement and is pruned only when the committed folder changes. Paths it has no state for
 * fall back to the listing's own `thumb` flag (see `thumbOf`).
 */
export const thumbStore = {
  /** The state from events, or undefined when no event arrived for `path`. */
  peek(path: string): ThumbState | undefined {
    return states.get(path);
  },
  get(path: string): ThumbState {
    return states.get(path) ?? EMPTY_THUMB;
  },
  markReady(path: string) {
    this.apply({ ready: [path], failed: [] });
  },
  markFailed(path: string, error: MediaError) {
    this.apply({ ready: [], failed: [{ path, error }] });
  },
  /** One batch of events: each changed path's subscribers are notified once. */
  apply(batch: ThumbBatch) {
    const changed = new Set<string>();
    for (const p of batch.ready) {
      states.set(p, { ready: ++counter, error: null });
      changed.add(p);
    }
    for (const f of batch.failed) {
      states.set(f.path, { ready: 0, error: f.error });
      changed.add(f.path);
    }
    flush(changed);
  },
  /**
   * Forgets what is known about `paths` (their files changed on disk): tiles fall back to the
   * new entry's `thumb` flag, keep showing the picture they have, and the grid asks again.
   */
  invalidate(paths: string[]) {
    const changed = paths.filter((p) => states.delete(p));
    flush(changed);
  },
  /** Drop state for files that are not direct children of `folder` (or that `keep` does not want; it gets normalised paths). */
  prune(folder: string | ((path: string) => boolean)) {
    const keep = typeof folder === "string" ? childOf(folder) : folder;
    const changed: string[] = [];
    for (const key of [...states.keys()]) {
      if (!keep(norm(key))) {
        states.delete(key);
        changed.push(key);
      }
    }
    flush(changed);
  },
  /** Forgets every state, e.g. after the thumbnail cache was cleared: visible thumbs are asked for again. */
  clear() {
    const changed = [...states.keys()];
    states.clear();
    clearCount++;
    flush(changed);
  },
  /** Grows with every `clear()`, so views that request thumbs can request them again. */
  clears(): number {
    return clearCount;
  },
  /** With `path`, only changes to that path notify; without, every change does. */
  subscribe(l: () => void, path?: string) {
    if (path === undefined) {
      all.add(l);
      return () => void all.delete(l);
    }
    let set = byPath.get(path);
    if (!set) byPath.set(path, (set = new Set()));
    set.add(l);
    return () => {
      set.delete(l);
      if (set.size === 0 && byPath.get(path) === set) byPath.delete(path);
    };
  },
};

/** A listing entry's thumbnail state: events first, then what the listing said. */
export function thumbOf(entry: { path: string; thumb?: boolean }): ThumbState {
  return states.get(entry.path) ?? (entry.thumb ? SEEDED_THUMB : EMPTY_THUMB);
}
