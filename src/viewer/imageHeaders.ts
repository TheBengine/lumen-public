// Header facts of images (real size, format, transparency), asked once per file version and
// shared by the viewer, compare panes and prefetch.
import { imageHeader, type ImageHeader } from "../lib/api";
import type { Entry } from "../lib/types";

/** A promise cache of at most `max` keys, oldest dropped first; a rejected load is forgotten. */
export function boundedMemo<T>(load: (key: string) => Promise<T>, max: number) {
  const cache = new Map<string, Promise<T>>();
  return (key: string): Promise<T> => {
    const hit = cache.get(key);
    if (hit) {
      cache.delete(key);
      cache.set(key, hit);
      return hit;
    }
    const p = load(key);
    cache.set(key, p);
    p.catch(() => {
      if (cache.get(key) === p) cache.delete(key);
    });
    while (cache.size > max) cache.delete(cache.keys().next().value as string);
    return p;
  };
}

const SEP = "\u0000";
const memo = boundedMemo((key) => {
  const [path, , page] = key.split(SEP);
  return imageHeader(path, Number(page));
}, 300);

/** The header of `entry`'s page (cached by path, modified time and page). Rejects with a `MediaError`. */
export const headerOf = (entry: Pick<Entry, "path" | "modifiedMs">, page = 0): Promise<ImageHeader> =>
  memo(`${entry.path}${SEP}${entry.modifiedMs}${SEP}${page}`);
