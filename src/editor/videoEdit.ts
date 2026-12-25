// Pure model of a video edit: the kept parts, mute, speed and the output options around the same
// recipe images use, plus the frame and clock maths of the video editor.
import { isUnedited, type Recipe } from "./recipe";

export const SPEEDS = [0.25, 0.5, 0.75, 1, 1.25, 1.5, 2, 4];
/** The shortest clip that can be saved (the backend refuses shorter ones). */
export const MIN_CLIP_S = 0.1;
/** An end this close to the video's end means "to the end". */
const END_SLACK_S = 0.05;
/** Seeks land this far into a frame, so rounding never shows the frame before. */
const INTO_FRAME_S = 1e-4;

export interface Trim {
  start: number;
  /** Seconds; at (or past) the duration means "to the end". */
  end: number;
}

/** How the video is written; none of these is part of undo. */
export interface OutputOptions {
  /** Longer side at most this many pixels; null keeps the size. */
  maxEdge: number | null;
  /** File at most about this many bytes; null for no limit. */
  targetBytes: number | null;
  /** Copy the compressed video instead of re-encoding (each part is copied from a key frame). */
  lossless: boolean;
  /** Save an animated GIF (no sound) instead of an MP4. */
  gif?: GifOptions | null;
}

/** Mirrors `GifOptions` in src-tauri/src/video_gif.rs. */
export interface GifOptions {
  /** Longer side in pixels. */
  edge: number;
  fps: number;
}

export const DEFAULT_OUTPUT: OutputOptions = { maxEdge: null, targetBytes: null, lossless: false, gif: null };
/** The longest GIF the backend makes, in seconds. */
export const MAX_GIF_SECONDS = 30;

/** The sound's volume (dB) and fades (seconds of the saved video). */
export interface SoundShape {
  volumeDb: number;
  fadeIn: number;
  fadeOut: number;
  /** At another speed the sound keeps its pitch (time-stretched) instead of following it. */
  keepPitch: boolean;
}

export const DEFAULT_SOUND: SoundShape = { volumeDb: 0, fadeIn: 0, fadeOut: 0, keepPitch: true };
export const MAX_VOLUME_DB = 24;
export const MAX_FADE_S = 10;

const shapesSound = (s: SoundShape) => s.volumeDb !== 0 || s.fadeIn > 0 || s.fadeOut > 0;

/** Mirrors `VideoEdit` in src-tauri/src/video_edit.rs. */
export interface VideoEdit {
  recipe: Recipe;
  start: number;
  end: number | null;
  mute: boolean;
  speed: number;
  maxEdge: number | null;
  targetBytes: number | null;
  lossless: boolean;
  /** Two or more kept parts (cut out in between); empty when there is one, from start to end. */
  segments: Trim[];
  volumeDb: number;
  fadeIn: number;
  fadeOut: number;
  keepPitch: boolean;
  gif: GifOptions | null;
}

/** A trim that lies inside the video and is at least the minimum length. */
export function clampTrim(t: Trim, duration: number): Trim {
  const d = Number.isFinite(duration) && duration > 0 ? duration : 0;
  const start = Math.max(0, Math.min(t.start, Math.max(0, d - MIN_CLIP_S)));
  const end = Math.max(Math.min(t.end, d), Math.min(d, start + MIN_CLIP_S));
  return { start, end };
}

/** Moves the start (keeping the end) or the end (keeping the start) to `time`. */
export function setTrimEdge(t: Trim, edge: "start" | "end", time: number, duration: number): Trim {
  if (edge === "start") return clampTrim({ start: Math.min(time, t.end - MIN_CLIP_S), end: t.end }, duration);
  return clampTrim({ start: t.start, end: Math.max(time, t.start + MIN_CLIP_S) }, duration);
}

// --- kept parts ---

/** The kept parts made valid: inside the video, at least the minimum length, sorted, apart. */
export function cleanParts(parts: readonly Trim[], duration: number): Trim[] {
  const sorted = parts.map((p) => clampTrim(p, duration)).sort((a, b) => a.start - b.start);
  const out: Trim[] = [];
  for (const p of sorted) {
    const prev = out[out.length - 1];
    const start = prev ? Math.max(p.start, prev.end) : p.start;
    if (p.end - start >= MIN_CLIP_S - 1e-9) out.push({ start, end: p.end });
  }
  return out.length > 0 ? out : [clampTrim({ start: 0, end: Infinity }, duration)];
}

/** What is cut out: before the first part, between parts, after the last. */
export function gaps(parts: readonly Trim[], duration: number): Trim[] {
  const out: Trim[] = [];
  let at = 0;
  for (const p of parts) {
    if (p.start > at + 1e-6) out.push({ start: at, end: p.start });
    at = Math.max(at, p.end);
  }
  if (duration > at + 1e-6) out.push({ start: at, end: duration });
  return out;
}

/** Parts that touch are one part when saved. */
export function joinedParts(parts: readonly Trim[]): Trim[] {
  const out: Trim[] = [];
  for (const p of parts) {
    const prev = out[out.length - 1];
    if (prev && p.start <= prev.end + 1e-6) prev.end = Math.max(prev.end, p.end);
    else out.push({ ...p });
  }
  return out;
}

/** The part `t` lies in, or the nearest one (a time in a gap belongs to the closer edge). */
export function partAt(parts: readonly Trim[], t: number): number {
  let best = 0;
  let bestGap = Infinity;
  parts.forEach((p, i) => {
    const gap = t < p.start ? p.start - t : t >= p.end ? t - p.end : -1;
    if (gap < bestGap) {
      best = i;
      bestGap = gap;
    }
  });
  return best;
}

const inside = (p: Trim, t: number) => t >= p.start && t < p.end;

/** Splits the part `t` lies in at `t` (when both halves are long enough). */
export function splitAt(parts: readonly Trim[], t: number): Trim[] | null {
  const i = parts.findIndex((p) => inside(p, t));
  if (i < 0) return null;
  const p = parts[i];
  if (t - p.start < MIN_CLIP_S || p.end - t < MIN_CLIP_S) return null;
  return [...parts.slice(0, i), { start: p.start, end: t }, { start: t, end: p.end }, ...parts.slice(i + 1)];
}

/** Cuts out the part `t` lies in; the last part can't be cut out. */
export function removeAt(parts: readonly Trim[], t: number): Trim[] | null {
  const i = parts.findIndex((p) => inside(p, t));
  if (i < 0 || parts.length < 2) return null;
  return parts.filter((_, j) => j !== i);
}

/** Keeps only the part `t` lies in. */
export function keepOnlyAt(parts: readonly Trim[], t: number): Trim[] | null {
  const i = parts.findIndex((p) => inside(p, t));
  if (i < 0 || parts.length < 2) return null;
  return [{ ...parts[i] }];
}

/** Moves one edge of part `i` to `time`, never past its neighbours or below the minimum length. */
export function setPartEdge(parts: readonly Trim[], i: number, edge: "start" | "end", time: number, duration: number): Trim[] {
  const p = parts[i];
  if (!p) return [...parts];
  const lo = i > 0 ? parts[i - 1].end : 0;
  const hi = i < parts.length - 1 ? parts[i + 1].start : duration;
  const next =
    edge === "start"
      ? { start: Math.max(lo, Math.min(time, p.end - MIN_CLIP_S)), end: p.end }
      : { start: p.start, end: Math.min(hi, Math.max(time, p.start + MIN_CLIP_S)) };
  return parts.map((q, j) => (j === i ? next : q));
}

/**
 * Where playback continues when the playhead is at `t`: the next part's start at the end of a part
 * (or in a gap), the first part's start after the last one, so the preview plays only what is
 * saved, looping. Null while `t` is inside a part. `half` is half a frame (marks end on frames).
 */
export function playJump(parts: readonly Trim[], t: number, half: number): number | null {
  for (const p of parts) {
    if (t + half < p.start) return p.start;
    if (t + half < p.end) return null;
  }
  return parts.length > 0 ? parts[0].start : null;
}

export function videoEdit(
  recipe: Recipe,
  trim: Trim | readonly Trim[],
  duration: number,
  mute: boolean,
  speed: number,
  out: OutputOptions = DEFAULT_OUTPUT,
  sound: SoundShape = DEFAULT_SOUND,
): VideoEdit {
  const parts = joinedParts(cleanParts(Array.isArray(trim) ? trim : [trim as Trim], duration));
  const first = parts[0];
  const last = parts[parts.length - 1];
  const several = parts.length > 1;
  const gif = out.gif ?? null;
  return {
    recipe,
    start: first.start,
    end: last.end >= duration - END_SLACK_S ? null : last.end,
    // A GIF has no sound, size limit or lossless copy.
    mute: mute || !!gif,
    speed,
    maxEdge: gif ? null : out.maxEdge,
    targetBytes: gif ? null : out.targetBytes,
    lossless: !gif && out.lossless,
    segments: several ? parts : [],
    // A removed sound has no volume.
    ...(mute || gif ? DEFAULT_SOUND : sound),
    gif,
  };
}

/** Saving would change nothing. */
export const isVideoUnchanged = (e: VideoEdit) =>
  isUnedited(e.recipe) &&
  e.start === 0 &&
  e.end === null &&
  e.segments.length === 0 &&
  !e.mute &&
  e.speed === 1 &&
  e.maxEdge === null &&
  e.targetBytes === null &&
  !shapesSound(e) &&
  e.gif === null;

/** The recipe only turns the picture in steps of 90°. */
export const isPureRotation = (r: Recipe) => isUnedited({ ...r, rotate: 0 });

/** Nothing is asked of the picture itself, so it can be copied without re-encoding (the backend's
 * `can_be_lossless`). Sound whose volume changes is encoded again next to it. */
export const canBeLossless = (e: VideoEdit) =>
  isPureRotation(e.recipe) && e.speed === 1 && e.maxEdge === null && e.targetBytes === null && e.gif === null;

/** The picture is copied as it is: a lossless save, or one that asks nothing of the picture and
 * starts at the first frame (the backend's `copies_picture_unasked`). `copyable`: the video is one
 * whose picture can be copied at all. */
export const copiesPicture = (e: VideoEdit, copyable: boolean) =>
  copyable && (e.lossless || (canBeLossless(e) && e.segments.length === 0 && e.start === 0));

/** Length of the saved video in seconds. */
export const savedLength = (e: VideoEdit, duration: number) =>
  (e.segments.length > 0 ? e.segments.reduce((n, s) => n + s.end - s.start, 0) : (e.end ?? duration) - e.start) / e.speed;

/** "1:05.3" (minutes:seconds.tenths), "1:01:05.3" from an hour. */
export function clock(seconds: number): string {
  const t = Math.max(0, Math.round((Number.isFinite(seconds) ? seconds : 0) * 10));
  const tenths = t % 10;
  const s = Math.floor(t / 10) % 60;
  const m = Math.floor(t / 600) % 60;
  const h = Math.floor(t / 36000);
  const ss = String(s).padStart(2, "0");
  return h > 0 ? `${h}:${String(m).padStart(2, "0")}:${ss}.${tenths}` : `${m}:${ss}.${tenths}`;
}

/** "1:05.250" (minutes:seconds.milliseconds), "1:01:05.250" from an hour. */
export function clockMs(seconds: number): string {
  const t = Math.max(0, Math.round((Number.isFinite(seconds) ? seconds : 0) * 1000));
  const ms = String(t % 1000).padStart(3, "0");
  const s = String(Math.floor(t / 1000) % 60).padStart(2, "0");
  const m = Math.floor(t / 60000) % 60;
  const h = Math.floor(t / 3600000);
  return h > 0 ? `${h}:${String(m).padStart(2, "0")}:${s}.${ms}` : `${m}:${s}.${ms}`;
}

/**
 * Reads a typed time: "1:05.25", "1:01:05", "65.25" or "65,25" (seconds), or "#120" (frame 120,
 * when the frame rate is known). Null when it is not a time.
 */
export function parseClock(text: string, fps: number | null = null): number | null {
  const s = text.trim().replace(",", ".");
  const frame = /^#\s*(\d+)$/.exec(s);
  if (frame) return fps && fps > 0 ? Number(frame[1]) / fps : null;
  const m = /^(?:(\d+):)?(?:(\d+):)?(\d+(?:\.\d*)?|\.\d+)$/.exec(s);
  if (!m) return null;
  const parts = [m[1], m[2]].filter((p) => p !== undefined).map(Number);
  const secs = Number(m[3]);
  if (parts.length > 0 && secs >= 60) return null;
  if (parts.length === 2 && parts[1] >= 60) return null;
  const [h, min] = parts.length === 2 ? parts : [0, parts[0] ?? 0];
  const total = h * 3600 + min * 60 + secs;
  return Number.isFinite(total) ? total : null;
}

/** The frame shown at `t` (frames are numbered from 0 at the start of the video). */
export const frameAt = (t: number, fps: number) => Math.max(0, Math.floor(t * fps + 1e-4));

/** Where to seek to show frame `k`: just inside it. */
export const frameTime = (k: number, fps: number) => Math.max(0, k / fps + INTO_FRAME_S);

/** A start mark at `t`: the beginning of the frame shown there, so that frame is kept. */
export const startMark = (t: number, fps: number | null) => (fps && fps > 0 ? frameAt(t, fps) / fps : t);

/** An end mark at `t`: the end of the frame shown there, so that frame is the last one kept. */
export const endMark = (t: number, fps: number | null, duration: number) =>
  fps && fps > 0 ? Math.min(duration, (frameAt(t, fps) + 1) / fps) : t;

/** The time one frame back (-1) or forward (+1) from `t`, on a frame, inside the video. */
export function stepFrame(t: number, dir: -1 | 1, fps: number, duration: number): number {
  const last = Math.max(0, Math.ceil(duration * fps) - 1);
  const k = Math.max(0, Math.min(last, frameAt(t, fps) + dir));
  return Math.min(frameTime(k, fps), Math.max(0, duration));
}

/** How many bytes the saved video takes, when it can be told: a lossless cut is about the source's
 * bytes for the kept part; a size limit is a ceiling (the backend never raises the bit rate to fill
 * it, so the file can be smaller). */
export function estimateBytes(
  e: VideoEdit,
  duration: number,
  sourceBytes: number,
  copied = e.lossless,
): { bytes: number; atMost: boolean } | null {
  if (e.targetBytes !== null) return { bytes: e.targetBytes, atMost: true };
  if (!(duration > 0) || !(sourceBytes > 0)) return null;
  const share = savedLength({ ...e, speed: 1 }, duration) / duration;
  // A lossless cut copies the source's own bytes; a re-encode is close to the source or smaller.
  return copied ? { bytes: sourceBytes * share, atMost: false } : null;
}

/** "38 MB", "820 KB", "1.4 GB". */
export function sizeText(bytes: number): string {
  if (bytes >= 1e9) return `${(bytes / 1e9).toFixed(1)} GB`;
  if (bytes >= 1e6) return `${Math.round(bytes / 1e6)} MB`;
  return `${Math.max(1, Math.round(bytes / 1e3))} KB`;
}
