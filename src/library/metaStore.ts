import { childOf, norm } from "../app/paths";
import type { FileMeta } from "../lib/types";

const metas = new Map<string, FileMeta>();
const all = new Set<() => void>();
const byPath = new Map<string, Set<() => void>>();
let version = 0;
// Per-path write generation: stamped by every patch/moved, so a slower load can skip those paths.
let clock = 0;
const gens = new Map<string, number>();

const isEmpty = (m: FileMeta) => m.stars === 0 && !m.rejected && m.tags.length === 0;
const same = (a: FileMeta | undefined, b: FileMeta | undefined) =>
  a === b ||
  (!!a && !!b && a.stars === b.stars && a.rejected === b.rejected && a.tags.length === b.tags.length && a.tags.every((t, i) => t === b.tags[i]));

/** Whether the rating or reject flag differs (tags do not affect sort or filter). */
const ratingDiffers = (a: FileMeta | undefined, b: FileMeta | undefined) =>
  (a?.stars ?? 0) !== (b?.stars ?? 0) || (a?.rejected ?? false) !== (b?.rejected ?? false);

let ratingChanged = false;

/** Applies `next` for key (no-op when equal) and records the key as changed. */
function put(key: string, next: FileMeta | undefined, changed: Set<string>, stamp = false) {
  if (stamp) gens.set(key, ++clock);
  const cur = metas.get(key);
  const val = next && !isEmpty(next) ? next : undefined;
  if (same(cur, val)) return;
  if (ratingDiffers(cur, val)) ratingChanged = true;
  if (val) metas.set(key, val);
  else metas.delete(key);
  changed.add(key);
}

function flush(changed: Set<string>) {
  if (changed.size === 0) return;
  if (ratingChanged) version++;
  ratingChanged = false;
  for (const key of changed) byPath.get(key)?.forEach((l) => l());
  all.forEach((l) => l());
}

/**
 * Rating / reject / tags per path, like thumbStore. A path with no rating, reject or tag has no
 * entry. `subscribe(l, path)` is notified only when that path changed, so only its tile re-renders.
 */
export const metaStore = {
  get(path: string): FileMeta | undefined {
    return metas.get(norm(path));
  },
  /** Counts changes to stars or rejected (not tags); lets a memo depend on "a sort/filter input changed". */
  version(): number {
    return version;
  },
  /** Marks the start of a load; pass the token to `setMany` so paths patched meanwhile keep their newer value. */
  beginLoad(): number {
    return clock;
  },
  /**
   * Sets each given path; an empty meta (0 stars, not rejected, no tags) removes it. With a
   * `beginLoad` token, paths patched or moved after the token are skipped.
   */
  setMany(record: Record<string, FileMeta>, token?: number) {
    const changed = new Set<string>();
    for (const [p, m] of Object.entries(record)) {
      const key = norm(p);
      if (token !== undefined && (gens.get(key) ?? 0) > token) continue;
      put(key, m, changed);
    }
    flush(changed);
  },
  /** Replaces each path's meta with `fn(current)`; `undefined` or an empty meta removes it. */
  patch(paths: string[], fn: (cur: FileMeta | undefined) => FileMeta | undefined) {
    const changed = new Set<string>();
    for (const p of paths) {
      const key = norm(p);
      put(key, fn(metas.get(key)), changed, true);
    }
    flush(changed);
  },
  /** Re-keys meta after files moved or were renamed. */
  moved(pairs: [string, string][]) {
    const changed = new Set<string>();
    for (const [from, to] of pairs) {
      const a = norm(from);
      const b = norm(to);
      if (a === b) continue;
      const m = metas.get(a);
      if (!m) continue;
      put(a, undefined, changed, true);
      put(b, m, changed, true);
    }
    flush(changed);
  },
  /** Drop meta for files that are not direct children of `folder` (or that `keep` does not want; it gets normalised paths). */
  prune(folder: string | ((path: string) => boolean)) {
    const keep = typeof folder === "string" ? childOf(folder) : folder;
    const changed = new Set<string>();
    for (const key of [...metas.keys()]) {
      if (!keep(key)) put(key, undefined, changed);
    }
    flush(changed);
  },
  clear() {
    const changed = new Set(metas.keys());
    metas.clear();
    gens.clear();
    flush(changed);
  },
  /** With `path`, only changes to that path notify; without, every change does. */
  subscribe(l: () => void, path?: string) {
    if (path === undefined) {
      all.add(l);
      return () => void all.delete(l);
    }
    const key = norm(path);
    let set = byPath.get(key);
    if (!set) byPath.set(key, (set = new Set()));
    set.add(l);
    return () => {
      set.delete(l);
      if (set.size === 0 && byPath.get(key) === set) byPath.delete(key);
    };
  },
};
