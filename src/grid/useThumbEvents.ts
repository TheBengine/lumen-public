import { useEffect } from "react";
import { onThumbs, onWatchFailed } from "../lib/api";
import { thumbStore } from "./thumbStore";

/**
 * Feeds the batched thumbnail events into `thumbStore`. Mount once, at app level: thumbnails can
 * finish before open_folder returns, so listening per listing would miss them. Events from other
 * folders are not filtered here; `thumbStore.prune` runs when a folder is committed.
 * `onWatchFailed` is told when live updates could not start for the open folder.
 */
export function useThumbEvents(onWatchFailedFor?: (folder: string) => void) {
  useEffect(() => {
    let live = true;
    const unlisten: Array<() => void> = [];
    const keep = (p: Promise<() => void>, what: string) =>
      p.then(
        (u) => (live ? unlisten.push(u) : u()),
        (e) => console.error(`${what} listener failed`, e),
      );
    keep(onThumbs((batch) => thumbStore.apply(batch)), "thumbs-ready");
    keep(
      onWatchFailed((e) => {
        console.error("live updates unavailable", e.folder, e.message);
        onWatchFailedFor?.(e.folder);
      }),
      "folder-watch-failed",
    );
    return () => {
      live = false;
      unlisten.forEach((u) => u());
    };
  }, [onWatchFailedFor]);
}
