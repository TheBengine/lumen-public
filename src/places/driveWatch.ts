// One watch on Windows' drive letters for the whole window: the sidebar's pins and every folder
// pane hear when a drive comes or goes. Rust answers with a bit mask (bit 0 is A:); asking is
// cheap, so it is asked again every two seconds while Lumen is in front.

import { driveLetters } from "../lib/api";

/** How often the drive letters are compared while the window has focus (a disk was plugged in or pulled). */
export const DRIVE_WATCH_MS = 2000;

/** Hears the drive letters there are now, and those there were before. */
export type DriveListener = (now: number, before: number) => void;

export interface DriveWatchDeps {
  ask(): Promise<number>;
  focused(): boolean;
  /** Runs `run` every `ms`; the returned function stops it. */
  every(run: () => void, ms: number): () => void;
  log(text: string, e: unknown): void;
}

/** The mask bit of `path`'s drive letter, or 0 for a path without one (\\server\share). */
export function driveBit(path: string): number {
  const m = /^([a-zA-Z]):/.exec(path);
  return m ? 1 << (m[1].toUpperCase().charCodeAt(0) - 65) : 0;
}

/** Whether `path` is on a drive that `before` had and `now` has not, or the other way round. */
export const driveChanged = (path: string, now: number, before: number) => ((now ^ before) & driveBit(path)) !== 0;

export function createDriveWatch(deps: DriveWatchDeps) {
  const listeners = new Set<DriveListener>();
  let letters: number | null = null;
  let asking = false;
  let stop: (() => void) | null = null;

  const tick = () => {
    // Behind another window nothing is asked; the first answer after coming back is compared
    // with the letters from before, so a drive pulled meanwhile is still heard.
    if (asking || !deps.focused()) return;
    asking = true;
    deps
      .ask()
      .then(
        (now) => {
          const before = letters;
          letters = now;
          if (before !== null && now !== before) [...listeners].forEach((l) => l(now, before));
        },
        (e) => deps.log("drive_letters failed", e),
      )
      .finally(() => {
        asking = false;
      });
  };

  return {
    /** `listener` runs when a drive letter comes or goes; the returned function ends it. */
    subscribe(listener: DriveListener): () => void {
      listeners.add(listener);
      if (!stop) stop = deps.every(tick, DRIVE_WATCH_MS);
      return () => {
        listeners.delete(listener);
        if (listeners.size === 0 && stop) {
          stop();
          stop = null;
          letters = null;
        }
      };
    },
  };
}

export const driveWatch = createDriveWatch({
  ask: driveLetters,
  focused: () => document.hasFocus(),
  every: (run, ms) => {
    const id = window.setInterval(run, ms);
    return () => window.clearInterval(id);
  },
  log: (text, e) => console.error(text, e),
});
