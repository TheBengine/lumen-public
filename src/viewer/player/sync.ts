// Keeping a separate sound file in step with the video: the video is the clock.

/** How often drift is checked (ms). */
export const SYNC_INTERVAL_MS = 250;
/** Drift that is left alone (s). */
export const SETTLE_S = 0.02;
/**
 * Drift corrected by a seek while the sound plays (s). Smaller drift is corrected by playing the
 * sound a little faster or slower: a seek is a short dropout, and one that takes longer than the
 * drift it corrects would only cause the next one.
 */
export const HARD_DRIFT_S = 0.3;
/** Drift corrected by a seek when the sound is about to start anyway (a seek is silent then). */
export const START_DRIFT_S = 0.04;
/** Speed change per second of drift while catching up, and its limit (5 %, pitch is kept). */
export const NUDGE_PER_S = 0.5;
export const MAX_NUDGE = 0.05;
/** The sound this close to its end counts as ended: it is left ended, never started again. */
export const END_S = 0.05;
/** Longest seek time allowed for when seeking ahead of a playing video (s). */
export const MAX_LATENCY_S = 1;

/**
 * Where the sound should be while the video is at `videoTime`. A positive delay plays the sound
 * later, so it lags behind the picture; negative before the sound's start.
 */
export function soundPosition(videoTime: number, delayMs: number): number {
  return videoTime - delayMs / 1000;
}

export interface SyncState {
  videoTime: number;
  videoRate: number;
  audioTime: number;
  /** NaN or Infinity while unknown. */
  audioDuration: number;
  /** The sound is paused, or about to be started (after a play, a seek or a stall). */
  starting: boolean;
  delayMs: number;
  /** How long a seek of the sound takes (s); 0 while the video is paused. */
  latencyS: number;
}

export interface SyncStep {
  /** Where to seek the sound to; null leaves it where it is. */
  seek: number | null;
  /** The sound's playback rate. */
  rate: number;
  /** Whether the sound should be playing (while the video plays). */
  play: boolean;
}

/** What to do with the sound now, given where the video and the sound are. */
export function syncStep(s: SyncState): SyncStep {
  const rate = s.videoRate;
  const wanted = soundPosition(s.videoTime, s.delayMs);
  if (!Number.isFinite(wanted) || !Number.isFinite(s.audioTime)) return { seek: null, rate, play: false };
  // Held back by the delay: the sound waits at its start until the video gets there.
  if (wanted < 0) return { seek: s.audioTime > SETTLE_S ? 0 : null, rate, play: false };
  // Past the sound's end (it is shorter than the picture, or pulled ahead): it stays ended.
  const end = Number.isFinite(s.audioDuration) && s.audioDuration > 0 ? s.audioDuration - END_S : Infinity;
  if (wanted >= end) return { seek: null, rate, play: false };
  const drift = s.audioTime - wanted;
  // The video moves on while the sound seeks: seek to where it will be.
  const ahead = Math.min(wanted + Math.min(MAX_LATENCY_S, Math.max(0, s.latencyS)) * rate, end);
  if (s.starting) return { seek: Math.abs(drift) > START_DRIFT_S ? ahead : null, rate, play: true };
  if (Math.abs(drift) > HARD_DRIFT_S) return { seek: ahead, rate, play: true };
  if (Math.abs(drift) <= SETTLE_S) return { seek: null, rate, play: true };
  const nudge = Math.max(-MAX_NUDGE, Math.min(MAX_NUDGE, drift * NUDGE_PER_S));
  return { seek: null, rate: rate * (1 - nudge), play: true };
}

/** A running average of how long the sound's seeks take (s). */
export function nextLatency(previous: number, measured: number): number {
  const m = Math.min(MAX_LATENCY_S, Math.max(0, measured));
  return previous <= 0 ? m : previous * 0.7 + m * 0.3;
}
