import { useEffect, useRef } from "react";
import type { Entry } from "../lib/types";
import { quickUrl } from "../lib/mediaUrl";
import { headerOf } from "./imageHeaders";
import { imageSrc, previewEdge } from "./imageSource";

export const PREFETCH_RADIUS = 2;
/** Prefetch starts only once the index has been still this long, so key auto-repeat does not queue fetches. */
export const PREFETCH_SETTLE_MS = 120;

/** Indices to warm around `index`, nearest first, next before previous. */
export function prefetchTargets(index: number, count: number, radius = PREFETCH_RADIUS): number[] {
  const out: number[] = [];
  for (let d = 1; d <= radius; d++) {
    for (const i of [index + d, index - d]) if (i >= 0 && i < count) out.push(i);
  }
  return out;
}

/** The neighbours worth loading ahead: images on this computer (reading an online-only one downloads it). */
export function prefetchFiles(files: Entry[], index: number): Entry[] {
  return prefetchTargets(index, files.length)
    .map((i) => files[i])
    .filter((f) => f.kind === "image" && !f.online);
}

/** Quick previews kept ready in the direction the user flips, and behind (turning back). */
export const QUICK_AHEAD = 10;
export const QUICK_BEHIND = 3;

/** Images on this computer whose quick previews are worth having around `index`, nearest first; `dir` is the way the user goes. */
export function quickFiles(files: Entry[], index: number, dir: 1 | -1): Entry[] {
  const out: Entry[] = [];
  const add = (i: number) => {
    const f = files[i];
    if (f?.kind === "image" && !f.online) out.push(f);
  };
  for (let d = 1; d <= QUICK_AHEAD; d++) {
    add(index + d * dir);
    if (d <= QUICK_BEHIND) add(index - d * dir);
  }
  return out;
}

/** Makes `held` hold exactly `urls`: new ones are loaded and decoded, the others dropped. */
function hold(held: Map<string, HTMLImageElement>, urls: string[]): void {
  const wanted = new Set(urls);
  for (const [url, img] of held) {
    if (wanted.has(url)) continue;
    img.src = ""; // cancels a fetch still in flight
    held.delete(url);
  }
  for (const url of wanted) {
    if (held.has(url)) continue;
    const img = new Image();
    img.src = url;
    held.set(url, img);
    // Speculative: a failed prefetch is not an error, the viewer reports it if the file is opened.
    img.decode().catch(() => {});
  }
}

/**
 * Loads and decodes the neighbouring images ahead of time (the same URLs and request mode as the
 * viewer's picture, so the response and decode are reused); images no longer needed are dropped.
 * The quick previews of many neighbours are warmed on every step, also while a key is held; the
 * sharp pictures of the nearest only once the user stays.
 */
export function usePrefetch(files: Entry[], index: number): void {
  const sharp = useRef(new Map<string, HTMLImageElement>());
  const quick = useRef(new Map<string, HTMLImageElement>());
  const last = useRef<{ index: number; dir: 1 | -1 }>({ index, dir: 1 });
  useEffect(() => {
    const { index: from, dir } = last.current;
    last.current = { index, dir: index === from ? dir : index > from ? 1 : -1 };
    hold(quick.current, quickFiles(files, index, last.current.dir).map((f) => quickUrl(f.path, f.modifiedMs)));
    const timer = window.setTimeout(() => {
      const edge = previewEdge();
      const near = prefetchFiles(files, index);
      hold(sharp.current, near.map((f) => imageSrc(f, edge)));
      // Speculative too, but a neighbour's failure is logged: the viewer reports only the file it opens.
      for (const f of near) headerOf(f).catch((e) => console.error("image_header prefetch failed", f.path, e));
    }, PREFETCH_SETTLE_MS);
    return () => window.clearTimeout(timer);
  }, [files, index]);
  useEffect(() => {
    const maps = [sharp.current, quick.current];
    return () => maps.forEach((m) => hold(m, []));
  }, []);
}
