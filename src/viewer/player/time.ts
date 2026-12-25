// Time text for the player: go-to parsing and the on-screen seek labels.
import { formatDuration } from "../../grid/duration";

/**
 * Seconds for what was typed in Go to time: "1:23:45", "83:45" (minutes may pass 59), "4500"
 * (seconds) or "50%" of `duration`. Decimals are allowed in the last part. Null when it doesn't
 * parse or lies outside the video.
 */
export function parseGoTo(text: string, duration: number): number | null {
  const t = text.trim().replace(",", ".");
  if (t === "") return null;
  const known = Number.isFinite(duration) && duration > 0;
  const pct = /^(\d+(?:\.\d+)?)\s*%$/.exec(t);
  if (pct) {
    const p = Number(pct[1]);
    return known && p <= 100 ? (duration * p) / 100 : null;
  }
  const parts = t.split(":");
  if (parts.length > 3) return null;
  let seconds = 0;
  for (let i = 0; i < parts.length; i++) {
    const last = i === parts.length - 1;
    if (!(last ? /^\d+(\.\d+)?$/ : /^\d+$/).test(parts[i])) return null;
    const n = Number(parts[i]);
    // Only the first part may run past 59 ("83:45" is 83 minutes).
    if (i > 0 && n >= 60) return null;
    seconds = seconds * 60 + n;
  }
  if (known && seconds > duration) return null;
  return seconds;
}

/** "+5 s", "−30 s", "+1:30" for a relative jump. */
export function jumpLabel(delta: number): string {
  const sign = delta < 0 ? "−" : "+";
  const a = Math.abs(delta);
  return a < 60 ? `${sign}${Math.round(a)} s` : `${sign}${formatDuration(a)}`;
}

/**
 * Seconds between seek-bar preview frames of a `duration`-second video: every 2 s, but no more than
 * about 200 frames over the whole bar (on a long film a 2 s step is less than a pixel wide), in
 * whole seconds so the frames' URLs repeat and stay cached.
 */
export function previewStep(duration: number): number {
  if (!Number.isFinite(duration) || duration <= 0) return 2;
  return Math.max(2, Math.ceil(duration / 200));
}

/** "1:23:04" or "0:12" for an absolute position. */
export const positionLabel = (seconds: number) => formatDuration(Math.max(0, seconds)) || "0:00";
