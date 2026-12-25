// Subtitle delay: cue times are shifted, the originals are kept to shift from.

export interface CueTimes {
  start: number;
  end: number;
}

/** Biggest subtitle delay either way (ms). */
export const SUB_DELAY_MAX_MS = 60_000;

/** A cue's times with `delayMs` added (positive shows it later); never before 0. */
export function shiftedCue(orig: CueTimes, delayMs: number): CueTimes {
  const d = delayMs / 1000;
  return { start: Math.max(0, orig.start + d), end: Math.max(0, orig.end + d) };
}

/** Steps a delay by `stepMs`, kept within ±`SUB_DELAY_MAX_MS`. */
export function stepDelay(delayMs: number, stepMs: number): number {
  return Math.max(-SUB_DELAY_MAX_MS, Math.min(SUB_DELAY_MAX_MS, Math.round(delayMs + stepMs)));
}

/** "+200 ms", "−1.5 s", "0 ms". */
export function delayLabel(ms: number): string {
  if (ms === 0) return "0 ms";
  const sign = ms > 0 ? "+" : "−";
  const a = Math.abs(ms);
  return a >= 1000 ? `${sign}${Number((a / 1000).toFixed(2))} s` : `${sign}${a} ms`;
}

/** The on-screen text for a delay change; it says so when no subtitle track is on to show it. */
export const subDelayOsd = (ms: number, showing: boolean): string =>
  `Subtitle delay ${delayLabel(ms)}${showing ? "" : " · no subtitles shown"}`;

export type SubSize = "small" | "normal" | "large" | "huge";
export const SUB_SIZES: { value: SubSize; label: string }[] = [
  { value: "small", label: "Small" },
  { value: "normal", label: "Normal" },
  { value: "large", label: "Large" },
  { value: "huge", label: "Huge" },
];
export const isSubSize = (v: unknown): v is SubSize => SUB_SIZES.some((s) => s.value === v);
