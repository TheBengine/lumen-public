import type { Entry } from "../lib/types";
import { viewUrl } from "../lib/mediaUrl";

/** Played as they are; MKV often works too, so it is tried first. Anything that fails is converted. */
const PLAYABLE_VIDEO_EXT = new Set(["mp4", "m4v", "webm", "mov", "mkv"]);

export const isHeif = (format: string) => ["heic", "heif"].includes(format.toLowerCase());
/** Sound the webview plays itself; everything else (WMA, AIFF, AMR, MP2, ...) gets a lossless copy. */
const PLAYABLE_AUDIO_EXT = new Set(["mp3", "aac", "m4a", "m4b", "flac", "wav", "ogg", "oga", "opus", "weba"]);
export const isAudioPlayable = (ext: string) => PLAYABLE_AUDIO_EXT.has(ext.toLowerCase());
export const isVideoPlayable = (ext: string) => PLAYABLE_VIDEO_EXT.has(ext.toLowerCase());

/** Longest screen edge in device pixels: the fit picture never needs to be larger. */
export function previewEdge(): number {
  return Math.round(Math.max(window.screen.width, window.screen.height) * (window.devicePixelRatio || 1));
}

/**
 * The viewer's picture of an image. Rust picks the route from the file's content (a HEIC named
 * .jpg still works): the file itself, a display preview at `edge`, or (`full`) the whole image.
 * The file's modified time is part of the URL, so a changed file is never shown from the cache.
 */
export function imageSrc(entry: Pick<Entry, "path" | "modifiedMs">, edge: number, full = false, attempt = 0, page = 0): string {
  return viewUrl(entry.path, edge, entry.modifiedMs, full, attempt, page);
}
