import { useEffect, useRef } from "react";
import type { Entry } from "../lib/types";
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

/**
 * Loads and decodes the neighbouring images ahead of time (the same URL and request mode as the
 * viewer's picture, so the response and decode are reused); images no longer needed are dropped.
 */
export function usePrefetch(files: Entry[], index: number): void {
  const held = useRef(new Map<string, HTMLImageElement>());
  useEffect(() => {
    const timer = window.setTimeout(run, PREFETCH_SETTLE_MS);
    function run() {
    const edge = previewEdge();
    const wanted = new Map<string, true>();
    for (const f of prefetchFiles(files, index)) {
      wanted.set(imageSrc(f, edge), true);
      // Speculative too, but a neighbour's failure is logged: the viewer reports only the file it opens.
      headerOf(f).catch((e) => console.error("image_header prefetch failed", f.path, e));
    }
    for (const [url, img] of held.current) {
      if (wanted.has(url)) continue;
      img.src = ""; // cancels a fetch still in flight
      held.current.delete(url);
    }
    for (const [url] of wanted) {
      if (held.current.has(url)) continue;
      const img = new Image();
      img.src = url;
      held.current.set(url, img);
      // Speculative: a failed prefetch is not an error, the viewer reports it if the file is opened.
      img.decode().catch(() => {});
    }
    }
    return () => window.clearTimeout(timer);
  }, [files, index]);
  useEffect(() => {
    const map = held.current;
    return () => {
      for (const img of map.values()) img.src = "";
      map.clear();
    };
  }, []);
}
