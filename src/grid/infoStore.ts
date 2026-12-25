import { childOf, norm } from "../app/paths";
import type { MediaInfo } from "../lib/types";

const infos = new Map<string, MediaInfo>();
/** Paths asked for and not answered yet (so a scroll does not ask twice). */
const pending = new Set<string>();
const byPath = new Map<string, Set<() => void>>();

/**
 * What the backend read from files (picture size, date taken, duration), per exact path as the
 * listing spells it. Filled for tiles on screen; `subscribe(l, path)` notifies that tile only.
 */
export const infoStore = {
  get(path: string): MediaInfo | undefined {
    return infos.get(path);
  },
  /** Whether `path` needs asking for (not known and not on its way). */
  wanted(path: string): boolean {
    return !infos.has(path) && !pending.has(path);
  },
  /** Marks paths as asked for. */
  asking(paths: string[]) {
    for (const p of paths) pending.add(p);
  },
  /** The request for `paths` failed: they may be asked for again. */
  failed(paths: string[]) {
    for (const p of paths) pending.delete(p);
  },
  setMany(list: MediaInfo[]) {
    for (const i of list) {
      pending.delete(i.path);
      infos.set(i.path, i);
      byPath.get(i.path)?.forEach((l) => l());
    }
  },
  /** The files changed on disk: what was read no longer applies. */
  invalidate(paths: string[]) {
    for (const p of paths) {
      pending.delete(p);
      if (infos.delete(p)) byPath.get(p)?.forEach((l) => l());
    }
  },
  /** Keeps only direct children of `folder` (or what `keep` wants; it gets normalised paths). */
  prune(folder: string | ((path: string) => boolean)) {
    const keep = typeof folder === "string" ? childOf(folder) : folder;
    for (const key of [...infos.keys()]) {
      if (!keep(norm(key))) infos.delete(key);
    }
    pending.clear();
  },
  clear() {
    infos.clear();
    pending.clear();
  },
  subscribe(l: () => void, path: string) {
    let set = byPath.get(path);
    if (!set) byPath.set(path, (set = new Set()));
    set.add(l);
    return () => {
      set.delete(l);
      if (set.size === 0 && byPath.get(path) === set) byPath.delete(path);
    };
  },
};
