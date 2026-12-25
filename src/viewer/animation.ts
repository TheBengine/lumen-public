// Pausing and stepping animated GIF / WebP / APNG files. The webview plays them; a paused
// animation shows one frame composited in Rust instead (the /view route with `frame`).
import { animationInfo, type AnimationInfo } from "../lib/api";
import type { Entry } from "../lib/types";
import { boundedMemo } from "./imageHeaders";

/** The delay a frame is shown for while playing: like Chromium, 10 ms or less counts as 100 ms. */
export const shownDelay = (ms: number) => (ms <= 10 ? 100 : ms);

/** The frame on screen `elapsedMs` after the animation started (it loops). */
export function frameAt(delaysMs: number[], elapsedMs: number): number {
  if (delaysMs.length === 0) return 0;
  const total = delaysMs.reduce((sum, d) => sum + shownDelay(d), 0);
  let t = ((elapsedMs % total) + total) % total;
  for (let i = 0; i < delaysMs.length; i++) {
    t -= shownDelay(delaysMs[i]);
    if (t < 0) return i;
  }
  return delaysMs.length - 1;
}

/** One frame on (or back), round from the last to the first. */
export const stepFrame = (index: number, dir: 1 | -1, frames: number) => (frames > 0 ? (((index + dir) % frames) + frames) % frames : 0);

const SEP = "\u0000";
const memo = boundedMemo((key) => animationInfo(key.split(SEP)[0]), 50);

/** The frames of `entry`'s animation (cached per file version). Rejects with a `MediaError`. */
export const animationOf = (entry: Pick<Entry, "path" | "modifiedMs">): Promise<AnimationInfo> => memo(`${entry.path}${SEP}${entry.modifiedMs}`);

/** A paused animation: which file, which frame, how many. */
export interface Paused {
  path: string;
  index: number;
  frames: number;
}

/**
 * What Space (`dir` 0) or D / F (`dir` -1 / 1) do to the animation of `path`: pause at the frame on
 * screen (`playingFor` ms after it started), resume (null), or step.
 */
export function animationStep(paused: Paused | null, path: string, info: AnimationInfo, dir: 0 | 1 | -1, playingFor: number): Paused | null {
  if (paused && paused.path === path) {
    if (dir === 0) return null;
    return { ...paused, index: stepFrame(paused.index, dir, paused.frames) };
  }
  const at = frameAt(info.delaysMs, playingFor);
  return { path, frames: info.frames, index: dir === 0 ? at : stepFrame(at, dir, info.frames) };
}

/**
 * The frame of `path` on screen for Ctrl+E: the paused one, else the one playing `playingFor` ms
 * after the animation started. Null for a still image (`info` null or one frame).
 */
export function frameOnScreen(paused: Paused | null, path: string, info: AnimationInfo | null, playingFor: number): number | null {
  if (paused && paused.path === path) return paused.index;
  if (!info || info.frames < 2) return null;
  return frameAt(info.delaysMs, playingFor);
}
