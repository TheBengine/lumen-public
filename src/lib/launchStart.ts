// Another program can open a video at a time (`lumen.exe --start=<seconds> <file>`).
// The time waits here until the player of that file is ready.
import type { LaunchTarget } from "./types";

let waiting: { file: string; time: number } | null = null;
const players = new Set<() => void>();
const same = (a: string, b: string) => a.toLowerCase() === b.toLowerCase();

/** Every launch replaces the last one, so an old time never follows a newer file. */
export function noteLaunch(target: LaunchTarget | null): void {
  waiting =
    target?.type === "file" && target.startMs !== undefined ? { file: target.file, time: target.startMs / 1000 } : null;
  if (waiting) players.forEach((p) => p());
}

/** The time to start at, once. */
export function takeStart(file: string): number | null {
  if (!waiting || !same(waiting.file, file)) return null;
  const { time } = waiting;
  waiting = null;
  return time;
}

/** Tells an open player that a time came in: the file may already be on screen. */
export function onStart(cb: () => void): () => void {
  players.add(cb);
  return () => void players.delete(cb);
}
