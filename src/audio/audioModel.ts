// Pure audio helpers shared by the player and the audio editor. Nothing here loops over samples or
// waveform buckets: Rust measures, folds and orders; these only shape what the UI sends and shows.
import type { AudioEdit, AudioFormat, AudioInfo, AudioOutput, AudioTags } from "../lib/types";

/** Must match NORMALIZE_LUFS / NORMALIZE_PEAK_DB in src-tauri/src/audio/mod.rs. */
export const NORMALIZE_LUFS = -14;
export const NORMALIZE_PEAK_DB = -1;
export const MAX_GAIN_DB = 24;
export const MAX_FADE_S = 60;
export const AUDIO_SPEEDS = [0.25, 0.5, 0.75, 1, 1.25, 1.5, 2, 4];
/** Must match WAVEFORM_BUCKETS in src-tauri/src/audio/mod.rs. */
export const WAVEFORM_BUCKETS = 2000;
/** Must match MIN_LENGTH_S in src-tauri/src/audio/mod.rs: the shortest kept part. */
export const MIN_CLIP_S = 0.05;

/**
 * The gain Normalize applies (same rule as the backend): to -14 LUFS, never above -1 dB peak.
 * Only a stand-in until `audio_normalize_gain` has measured the kept part.
 */
export function normalizeGainDb(loudness: number | null, peakDb: number | null): number {
  if (loudness === null || !Number.isFinite(loudness)) return 0;
  const byLoudness = NORMALIZE_LUFS - loudness;
  const byPeak = peakDb !== null && Number.isFinite(peakDb) ? NORMALIZE_PEAK_DB - peakDb : byLoudness;
  return Math.min(byLoudness, byPeak);
}

export const dbToGain = (db: number) => Math.pow(10, db / 20);

/** Half-cosine fade from 0 to 1 (same curve as the backend). */
export const fadeCurve = (t: number) => 0.5 - 0.5 * Math.cos(Math.PI * Math.max(0, Math.min(1, t)));

export interface Trim {
  start: number;
  end: number;
}

export function clampTrim(t: Trim, duration: number): Trim {
  const d = Number.isFinite(duration) && duration > 0 ? duration : 0;
  const start = Math.max(0, Math.min(t.start, Math.max(0, d - MIN_CLIP_S)));
  const end = Math.max(Math.min(t.end, d), Math.min(d, start + MIN_CLIP_S));
  return { start, end };
}

export function setEdge(t: Trim, edge: "start" | "end", time: number, duration: number): Trim {
  if (edge === "start") return clampTrim({ start: Math.min(time, t.end - MIN_CLIP_S), end: t.end }, duration);
  return clampTrim({ start: t.start, end: Math.max(time, t.start + MIN_CLIP_S) }, duration);
}

// ---------------------------------------------------------------- cuts

/** A part removed from inside the kept part, [from, to) in source seconds. */
export type Cut = [number, number];

/**
 * Cuts as the backend accepts them: inside the trim, sorted, merged where they touch, and never
 * leaving a sliver shorter than MIN_CLIP_S between two cuts or at an edge (the sliver joins the cut).
 */
export function normalizeCuts(cuts: Cut[], trim: Trim): Cut[] {
  const inside = cuts
    .map(([a, b]): Cut => [Math.max(a, trim.start), Math.min(b, trim.end)])
    .filter(([a, b]) => b - a > 1e-6)
    .sort((x, y) => x[0] - y[0]);
  const out: Cut[] = [];
  for (const [a0, b] of inside) {
    let a = a0;
    const last = out[out.length - 1];
    const from = last ? last[1] : trim.start;
    if (a - from < MIN_CLIP_S) a = from;
    if (last && a <= last[1]) last[1] = Math.max(last[1], b);
    else out.push([a, b]);
  }
  const last = out[out.length - 1];
  if (last && trim.end - last[1] < MIN_CLIP_S) last[1] = trim.end;
  return out;
}

/** The kept parts of the trim once the cuts are taken out. */
export function keptRanges(trim: Trim, cuts: Cut[]): [number, number][] {
  const out: [number, number][] = [];
  let at = trim.start;
  for (const [a, b] of cuts) {
    if (a > at) out.push([at, a]);
    at = Math.max(at, b);
  }
  if (trim.end > at) out.push([at, trim.end]);
  return out;
}

/** Seconds kept (source time). */
export const keptLength = (trim: Trim, cuts: Cut[]) => keptRanges(trim, cuts).reduce((s, [a, b]) => s + b - a, 0);

/** Removes `sel` from the kept part; null when nothing would be left. */
export function addCut(trim: Trim, cuts: Cut[], sel: Trim): { trim: Trim; cuts: Cut[] } | null {
  const a = Math.max(sel.start, trim.start);
  const b = Math.min(sel.end, trim.end);
  if (b - a < 1e-3) return null;
  // A cut that reaches an edge moves that edge instead.
  let next: Trim = { ...trim };
  const rest: Cut[] = [...cuts];
  if (a - trim.start < MIN_CLIP_S) next = { ...next, start: b };
  else if (trim.end - b < MIN_CLIP_S) next = { ...next, end: a };
  else rest.push([a, b]);
  if (next.end - next.start < MIN_CLIP_S) return null;
  const merged = normalizeCuts(rest, next);
  if (keptLength(next, merged) < MIN_CLIP_S) return null;
  return { trim: next, cuts: merged };
}

/** Keeps only `sel` (with the cuts inside it). */
export function keepOnly(cuts: Cut[], sel: Trim, duration: number): { trim: Trim; cuts: Cut[] } {
  const trim = clampTrim(sel, duration);
  return { trim, cuts: normalizeCuts(cuts, trim) };
}

/** Where playing goes on from source time `t`: `t` when kept, the end of the cut it is in, null past the end. */
export function playFrom(t: number, trim: Trim, cuts: Cut[]): number | null {
  if (t >= trim.end) return null;
  if (t < trim.start) return trim.start;
  for (const [a, b] of cuts) if (t >= a && t < b) return b >= trim.end ? null : b;
  return t;
}

/** Seconds of kept sound between the start of the kept part and source time `t`. */
export function keptBefore(t: number, trim: Trim, cuts: Cut[]): number {
  return keptRanges(trim, cuts).reduce((s, [a, b]) => s + Math.max(0, Math.min(t, b) - a), 0);
}

// ---------------------------------------------------------------- the edit

export interface EditOpts {
  gainDb: number;
  normalize: boolean;
  fadeIn: number;
  fadeOut: number;
  speed: number;
  limit?: boolean;
}

/** The edit the backend gets; `end` only when it is before the end of the sound. */
export function audioEdit(trim: Trim, duration: number, opts: EditOpts, cuts: Cut[] = []): AudioEdit {
  const t = clampTrim(trim, duration);
  return { start: t.start, end: t.end >= duration - 0.01 ? null : t.end, cuts: normalizeCuts(cuts, t), ...opts };
}

export const isAudioUnchanged = (e: AudioEdit) =>
  e.start === 0 &&
  e.end === null &&
  (e.cuts ?? []).length === 0 &&
  e.gainDb === 0 &&
  !e.normalize &&
  e.fadeIn === 0 &&
  e.fadeOut === 0 &&
  e.speed === 1 &&
  !e.limit;

/**
 * Preview gain at source time `time`: level × fade-in × fade-out, and silence outside the kept
 * part. Fades are in the saved sound's time over the joined parts, so in source time they last
 * `speed` times longer.
 */
export function previewGain(e: AudioEdit, duration: number, time: number, normalizeDb: number): number {
  const trim = { start: e.start, end: e.end ?? duration };
  const cuts = e.cuts ?? [];
  if (time < trim.start || time > trim.end) return 0;
  if (cuts.some(([a, b]) => time >= a && time < b)) return 0;
  let g = dbToGain(e.gainDb + (e.normalize ? normalizeDb : 0));
  const before = keptBefore(time, trim, cuts);
  const after = keptLength(trim, cuts) - before;
  const fadeIn = e.fadeIn * e.speed;
  const fadeOut = e.fadeOut * e.speed;
  if (fadeIn > 0 && before < fadeIn) g *= fadeCurve(before / fadeIn);
  if (fadeOut > 0 && after < fadeOut) g *= fadeCurve(after / fadeOut);
  return g;
}

// ---------------------------------------------------------------- formats and quality

export const FORMAT_LABELS: [AudioFormat | "", string][] = [
  ["", "Same as source"],
  ["flac", "FLAC (lossless)"],
  ["wav", "WAV (lossless)"],
  ["mp3", "MP3"],
  ["aac", "AAC / M4A"],
  ["opus", "Opus"],
];

/** Must match AudioFormat::extension in src-tauri/src/audio/mod.rs. */
export const FORMAT_EXT: Record<AudioFormat, string> = { wav: "wav", flac: "flac", mp3: "mp3", aac: "m4a", opus: "opus" };

/** What "Same as source" writes (mirrors AudioFormat::same_as). */
export function sameAsFormat(ext: string, lossless: boolean): AudioFormat {
  switch (ext.toLowerCase()) {
    case "wav":
    case "aif":
    case "aiff":
    case "aifc":
      return "wav";
    case "flac":
      return "flac";
    case "mp3":
      return "mp3";
    case "opus":
    case "ogg":
    case "oga":
    case "weba":
    case "webm":
      if (!lossless) return "opus";
      break;
    case "m4a":
    case "m4b":
    case "aac":
    case "mp4":
      if (!lossless) return "aac";
      break;
  }
  return lossless ? "flac" : "aac";
}

export const effectiveFormat = (format: AudioFormat | "", ext: string, lossless: boolean): AudioFormat =>
  format === "" ? sameAsFormat(ext, lossless) : format;

/** Saving would write the same file again (the backend refuses that). */
export function savesNothing(e: AudioEdit, format: AudioFormat | "", ext: string, lossless: boolean): boolean {
  return isAudioUnchanged(e) && FORMAT_EXT[effectiveFormat(format, ext, lossless)] === ext.toLowerCase();
}

/**
 * How a plain trim kept in its own format is cut without re-encoding (mirrors stream_copy.rs):
 * MP3 by Lumen itself, AAC in M4A and Opus by FFmpeg when it is installed; null: re-encoded.
 */
export function streamCopyKind(ext: string, codec: string, format: AudioFormat, ffmpeg: boolean): "mp3" | "ffmpeg" | null {
  const e = ext.toLowerCase();
  if (e === "mp3" && format === "mp3") return "mp3";
  if (!ffmpeg) return null;
  if (format === "aac" && codec === "aac" && ["m4a", "m4b", "mp4"].includes(e)) return "ffmpeg";
  if (format === "opus" && codec === "opus" && ["opus", "ogg", "oga"].includes(e)) return "ffmpeg";
  return null;
}

export interface Choice<T> {
  value: string;
  label: string;
  /** Left out: the default. */
  set?: T;
}

const DEFAULT_KBPS: Record<"mp3" | "aac", number> = { mp3: 320, aac: 192 };
const isFloat = (info: AudioInfo) => info.codec.startsWith("pcm_f");

/** Must match MP3_MONO_MAX_KBPS in src-tauri/src/audio/mod.rs (Windows' MP3 encoder). */
export const MP3_MONO_MAX_KBPS = 128;

/** Bitrate (lossy) or bit depth (lossless) choices; the first is the default. `outChannels`: 1 when saved in mono. */
export function qualityChoices(format: AudioFormat, info: AudioInfo, outChannels?: number): Choice<AudioOutput>[] {
  const kbps = (list: number[], def: number): Choice<AudioOutput>[] =>
    list.map((k) => (k === def ? { value: "", label: `${k} kbit/s` } : { value: String(k), label: `${k} kbit/s`, set: { bitrateKbps: k } }));
  const order = (list: Choice<AudioOutput>[]) => [...list.filter((c) => c.value === ""), ...list.filter((c) => c.value !== "")];
  switch (format) {
    case "mp3":
      if ((outChannels ?? info.channels) === 1) return [{ value: "", label: `${MP3_MONO_MAX_KBPS} kbit/s (most for mono)` }];
      return order(kbps([320, 256, 224, 192, 160, 128], DEFAULT_KBPS.mp3));
    case "aac":
      return order(kbps([192, 160, 128, 96], DEFAULT_KBPS.aac));
    case "opus":
      return order(kbps([256, 192, 160, 128, 96, 64, 32], 128 * Math.min(2, Math.max(1, info.channels))));
    case "wav": {
      const same = !info.lossless ? "16-bit" : isFloat(info) ? "32-bit float" : `${Math.min(info.bits ?? 16, 32)}-bit`;
      return [
        { value: "", label: `${same} (as the source)` },
        { value: "16", label: "16-bit", set: { bits: 16 } },
        { value: "24", label: "24-bit", set: { bits: 24 } },
        { value: "32", label: "32-bit float", set: { bits: 32 } },
      ];
    }
    case "flac": {
      const same = info.lossless && !isFloat(info) ? Math.min(info.bits ?? 16, 24) : isFloat(info) ? 24 : 16;
      return [
        { value: "", label: `${same}-bit (as the source)` },
        { value: "16", label: "16-bit", set: { bits: 16 } },
        { value: "24", label: "24-bit", set: { bits: 24 } },
      ];
    }
  }
}

/** Channel choices; only "as the source" when nothing else makes sense. */
export function channelChoices(format: AudioFormat, info: AudioInfo): Choice<AudioOutput>[] {
  const lossy = format === "mp3" || format === "aac" || format === "opus";
  const kept = lossy ? Math.min(2, info.channels) : info.channels;
  const out: Choice<AudioOutput>[] = [{ value: "", label: kept === 1 ? "Mono (as the source)" : kept === 2 ? "Stereo (as the source)" : `${kept} channels (as the source)` }];
  if (info.channels >= 2) out.push({ value: "1", label: "Mono", set: { channels: 1 } });
  if (info.channels > 2 && !lossy) out.push({ value: "2", label: "Stereo", set: { channels: 2 } });
  return out;
}

/** Sample-rate choices (Opus is always 48 kHz). */
export function rateChoices(format: AudioFormat, info: AudioInfo): Choice<AudioOutput>[] {
  if (format === "opus") return [];
  const lossy = format === "mp3" || format === "aac";
  const list = lossy ? [44_100, 48_000] : [44_100, 48_000, 96_000];
  const kept = lossy ? (info.sampleRate === 44_100 || info.sampleRate === 48_000 ? info.sampleRate : info.sampleRate % 44_100 === 0 ? 44_100 : 48_000) : info.sampleRate;
  return [
    { value: "", label: `${khzText(kept)} (as the source)` },
    ...list.filter((r) => r !== kept).map((r) => ({ value: String(r), label: khzText(r), set: { sampleRate: r } })),
  ];
}

const khzText = (rate: number) => {
  const khz = rate / 1000;
  return `${Number.isInteger(khz) ? khz : khz.toFixed(1)} kHz`;
};

/** The saved file's size in bytes, roughly (FLAC compresses to about 60 %). */
export function estimateBytes(format: AudioFormat, output: AudioOutput, info: AudioInfo, seconds: number): number {
  const lossy = format === "mp3" || format === "aac" || format === "opus";
  const channels = output.channels ?? (lossy ? Math.min(2, info.channels) : info.channels);
  if (lossy) {
    const kbps =
      output.bitrateKbps ?? (format === "opus" ? 128 * Math.min(2, channels) : format === "mp3" && channels === 1 ? MP3_MONO_MAX_KBPS : DEFAULT_KBPS[format]);
    return (kbps * 1000 * seconds) / 8;
  }
  const rate = output.sampleRate ?? info.sampleRate;
  const sourceBits = !info.lossless ? 16 : isFloat(info) ? 32 : (info.bits ?? 16);
  const bits = output.bits ?? (format === "flac" ? Math.min(sourceBits === 32 && isFloat(info) ? 24 : sourceBits, 24) : Math.min(sourceBits, 32));
  const pcm = (rate * channels * bits * seconds) / 8;
  return format === "flac" ? pcm * 0.6 : pcm;
}

/** "820 KB", "4.2 MB", "1.3 GB". */
export function sizeText(bytes: number): string {
  if (bytes < 1e6) return `${Math.max(1, Math.round(bytes / 1e3))} KB`;
  if (bytes < 1e9) return `${(bytes / 1e6).toFixed(bytes < 1e7 ? 1 : 0)} MB`;
  return `${(bytes / 1e9).toFixed(1)} GB`;
}

/** "FLAC · 24-bit · 96 kHz · Stereo · 2,304 kbit/s". */
export function describeAudio(info: AudioInfo): string {
  const codec = info.codec.startsWith("pcm") ? "PCM" : info.codec.toUpperCase();
  const parts = [codec];
  if (info.bits) parts.push(isFloat(info) ? `${info.bits}-bit float` : `${info.bits}-bit`);
  parts.push(khzText(info.sampleRate));
  parts.push(info.channels === 1 ? "Mono" : info.channels === 2 ? "Stereo" : `${info.channels} channels`);
  if (info.bitrateKbps) parts.push(`${info.bitrateKbps.toLocaleString("en-US")} kbit/s`);
  return parts.join(" · ");
}

/** "Artist — Album (1997)". */
export function bylineText(info: Pick<AudioInfo, "artist" | "album"> & { tags?: AudioTags | null }): string {
  const t = info.tags;
  const artist = info.artist ?? t?.albumArtist ?? null;
  const album = info.album ?? null;
  const year = t?.year ? ` (${t.year})` : "";
  if (artist && album) return `${artist} — ${album}${year}`;
  if (album) return `${album}${year}`;
  return artist ? `${artist}${year}` : "";
}

/** "16.0 kHz", "440 Hz". */
export const hzText = (hz: number) => (hz >= 1000 ? `${(hz / 1000).toFixed(1)} kHz` : `${Math.round(hz)} Hz`);

/** Where `hz` sits on a log-frequency picture from `bottom` (100 %) to `top` (0 %), in percent from the top. */
export function hzPosition(hz: number, bottom: number, top: number): number {
  if (!(top > bottom) || !(hz > 0)) return 100;
  return Math.max(0, Math.min(100, (1 - Math.log(hz / bottom) / Math.log(top / bottom)) * 100));
}

/** "Track 3 of 12 · Disc 1 of 2"; empty without numbers. */
export function trackText(t: AudioTags | null | undefined): string {
  if (!t) return "";
  const parts: string[] = [];
  if (t.track) parts.push(`Track ${t.track}${t.trackTotal ? ` of ${t.trackTotal}` : ""}`);
  if (t.disc && (t.discTotal ?? 0) !== 1) parts.push(`Disc ${t.disc}${t.discTotal ? ` of ${t.discTotal}` : ""}`);
  return parts.join(" · ");
}

/** "3:05" / "1:02:03". */
export function clock(seconds: number): string {
  const t = Math.max(0, Math.floor(Number.isFinite(seconds) ? seconds : 0));
  const s = String(t % 60).padStart(2, "0");
  const m = Math.floor(t / 60) % 60;
  const h = Math.floor(t / 3600);
  return h > 0 ? `${h}:${String(m).padStart(2, "0")}:${s}` : `${m}:${s}`;
}

/** "3:05.250": for trim edges. */
export function clockMs(seconds: number): string {
  const ms = Math.max(0, Math.round((Number.isFinite(seconds) ? seconds : 0) * 1000));
  return `${clock(Math.floor(ms / 1000))}.${String(ms % 1000).padStart(3, "0")}`;
}

// ---------------------------------------------------------------- undo

export interface History<T> {
  past: T[];
  future: T[];
}
export const HISTORY_MAX = 100;
export const emptyHistory = <T>(): History<T> => ({ past: [], future: [] });

/** Records `before` as one undo step (a new change drops the redo steps). */
export function pushHistory<T>(h: History<T>, before: T): History<T> {
  return { past: [...h.past, before].slice(-HISTORY_MAX), future: [] };
}
export function undoHistory<T>(h: History<T>, present: T): { history: History<T>; present: T } | null {
  if (h.past.length === 0) return null;
  return { history: { past: h.past.slice(0, -1), future: [present, ...h.future] }, present: h.past[h.past.length - 1] };
}
export function redoHistory<T>(h: History<T>, present: T): { history: History<T>; present: T } | null {
  if (h.future.length === 0) return null;
  return { history: { past: [...h.past, present], future: h.future.slice(1) }, present: h.future[0] };
}

// ---------------------------------------------------------------- the waveform's view (zoom)

export interface View {
  start: number;
  end: number;
}
/** The narrowest zoom, seconds across the waveform. */
export const MIN_VIEW_S = 0.5;

/** Zooms by `factor` (< 1 in) keeping `anchor` (seconds) at the same place on screen. */
export function zoomView(v: View, factor: number, anchor: number, duration: number): View {
  if (!(duration > 0)) return { start: 0, end: 0 };
  const span = v.end - v.start;
  const next = Math.max(Math.min(MIN_VIEW_S, duration), Math.min(duration, span * factor));
  const at = span > 0 ? Math.max(0, Math.min(1, (anchor - v.start) / span)) : 0.5;
  return placeView(anchor - at * next, next, duration);
}

/** Moves the view by `by` seconds, staying inside the sound. */
export const scrollView = (v: View, by: number, duration: number): View => placeView(v.start + by, v.end - v.start, duration);

/** Keeps `time` in view: when it leaves, the view pages along so it sits 10 % in. */
export function followView(v: View, time: number, duration: number): View {
  const span = v.end - v.start;
  if (span >= duration || (time >= v.start && time <= v.end)) return v;
  return placeView(time - span * 0.1, span, duration);
}

function placeView(start: number, span: number, duration: number): View {
  const s = Math.max(0, Math.min(start, duration - span));
  return { start: s, end: Math.min(duration, s + span) };
}

export const isZoomed = (v: View, duration: number) => duration > 0 && v.end - v.start < duration - 1e-6;

// ---------------------------------------------------------------- folder queue

export type Repeat = "off" | "all" | "one";
export const nextRepeat = (r: Repeat): Repeat => (r === "off" ? "all" : r === "all" ? "one" : "off");
export const repeatLabel = (r: Repeat) => (r === "off" ? "Repeat off" : r === "all" ? "Repeat folder" : "Repeat this sound");

/**
 * The sound after `current` in the play order; with Repeat folder it wraps (to `current` itself
 * when it is the only one). Repeat one is the caller's.
 */
export function nextInQueue(order: string[], current: string, repeat: Repeat): string | null {
  const i = order.indexOf(current);
  if (i < 0) return order[0] ?? null;
  if (i + 1 < order.length) return order[i + 1];
  return repeat === "all" ? order[0] : null;
}
