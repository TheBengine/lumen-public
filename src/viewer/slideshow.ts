// Slideshow order: the folder's photos in order, or shuffled once when the show starts. Every step
// costs only the files it skips over (no pass over the whole folder per slide).

/** A random order of `items` (Fisher–Yates). */
export function shuffled<T>(items: T[], random: () => number = Math.random): T[] {
  const out = items.slice();
  for (let i = out.length - 1; i > 0; i--) {
    const j = Math.floor(random() * (i + 1));
    [out[i], out[j]] = [out[j], out[i]];
  }
  return out;
}

/** A shuffled slideshow: the order, each path's place in it, and the place last shown. */
export interface ShuffleState {
  order: string[];
  at: Map<string, number>;
  /** The place of the last photo shown, so a video between photos continues from there. */
  pos: number;
}

export function shuffleState(photos: string[], random: () => number = Math.random): ShuffleState {
  const order = shuffled(photos, random);
  return { order, at: new Map(order.map((p, i) => [p, i])), pos: -1 };
}

/**
 * The index of the photo after `from` in folder order (`from` may be a video), round to the first.
 * Null when there is no other photo.
 */
export function nextPhotoIndex(files: readonly { kind: string }[], from: number): number | null {
  const n = files.length;
  for (let k = 1; k <= n; k++) {
    const i = (((from + k) % n) + n) % n;
    if (i === from) return null;
    if (files[i].kind === "image") return i;
  }
  return null;
}

/**
 * The next photo of the shuffled order after `from` (a path; a video continues after the last
 * photo shown), skipping photos that are no longer in the folder. Moves `s.pos` to it. Null when
 * there is no other photo.
 */
export function nextShuffled(s: ShuffleState, from: string, isPhoto: (path: string) => boolean): string | null {
  const n = s.order.length;
  const here = s.at.get(from);
  const start = here ?? s.pos;
  for (let k = 1; k <= n; k++) {
    const i = (((start + k) % n) + n) % n;
    const p = s.order[i];
    if (p === from || !isPhoto(p)) continue;
    s.pos = i;
    return p;
  }
  return null;
}
