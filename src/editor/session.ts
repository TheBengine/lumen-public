// Pure editor-session state: one recipe and one filmstrip state per marked image.
import { errorText, isMediaError } from "../app/messages";
import type { EditRecord, ExportItem, MetadataMode, OutputFormat } from "../lib/types";
import { sameCurves } from "./curve";
import { applyToTarget } from "./geometry";
import { defaultRecipe, isUnedited, mergePart, SCALAR_KEYS, type Aspect, type EditPart, type Recipe } from "./recipe";

export type ItemState = "none" | "edited" | "saved" | "failed" | "reencoded";

export interface Session {
  /** The marked images, in grid order; `index` points into it. */
  paths: string[];
  recipes: Record<string, Recipe>;
  states: Record<string, ItemState>;
  index: number;
}

/** Default quality per lossy output format when the user overrides the format. */
export const DEFAULT_QUALITY: Partial<Record<OutputFormat, number>> = { jpeg: 92, webp: 90, jxl: 91 };

/** Formats with a quality setting. */
export const isLossy = (f: OutputFormat | null | undefined) => f === "jpeg" || f === "webp" || f === "jxl";

/** Formats whose saved file is flattened onto white (no alpha channel). */
export const flattensAlpha = (f: OutputFormat | null | undefined) => f === "jpeg" || f === "bmp";

/**
 * The save settings sent with every item. `format` only when the user chose one ("Same as
 * original" sends nothing), `quality` only when the user moved the slider, `maxEdge` when a size
 * is set.
 */
export interface OutputSettings {
  format?: OutputFormat;
  quality?: number;
  maxEdge?: number | null;
  metadata?: MetadataMode;
  /**
   * The size and the metadata were chosen in this editor, not only remembered from an earlier
   * one. Remembered values apply to whatever is saved, but only a choice made now makes unedited
   * images savable: otherwise a "Remove location" picked last week would turn stepping through
   * photos with Enter into saving (or replacing) every one of them.
   */
  chosen?: { maxEdge?: boolean; metadata?: boolean };
}

/**
 * Settings chosen in this editor that change the saved file even when the image itself has no
 * edits (convert, resize, strip metadata). The format is never remembered, so it always counts.
 */
export const changesOutput = (o: OutputSettings = {}) =>
  o.format !== undefined ||
  (!!o.chosen?.maxEdge && (o.maxEdge ?? null) !== null) ||
  (!!o.chosen?.metadata && (o.metadata ?? "keep") !== "keep");

/** Saved since its last change (a tie counts as saved). */
export const isSavedRecord = (r: EditRecord) => r.savedMs != null && r.savedMs >= r.updatedMs;

const sameAspect = (a: Aspect, b: Aspect) =>
  a.type === b.type && (a.type !== "ratio" || (b.type === "ratio" && a.w === b.w && a.h === b.h));

/** Value equality of two recipes (references and key order don't matter). Covers every field. */
export function sameRecipe(a: Recipe, b: Recipe): boolean {
  if (a === b) return true;
  const c = a.crop;
  const d = b.crop;
  return (
    SCALAR_KEYS.every((k) => a[k] === b[k]) &&
    sameAspect(a.aspect, b.aspect) &&
    a.mode.type === b.mode.type &&
    c.x === d.x &&
    c.y === d.y &&
    c.w === d.w &&
    c.h === d.h &&
    a.fill.type === b.fill.type &&
    sameCurves(a.curve, b.curve)
  );
}

export const stateFor = (r: Recipe): ItemState => (isUnedited(r) ? "none" : "edited");

export function initialSession(paths: string[], records: Record<string, EditRecord>): Session {
  const recipes: Record<string, Recipe> = {};
  const states: Record<string, ItemState> = {};
  for (const p of paths) {
    const rec = records[p];
    recipes[p] = rec ? rec.recipe : defaultRecipe();
    states[p] = !rec ? "none" : isSavedRecord(rec) ? "saved" : stateFor(rec.recipe);
  }
  return { paths, recipes, states, index: 0 };
}

/** A save outcome recorded at app level (it outlives the editor that started the job). */
export interface SavedOutcome {
  /** The recipe that was saved. */
  recipe: Recipe;
  state: "saved" | "reencoded";
}

export type LoadOutcome =
  | { loaded: true; session: Session; reset: string[] }
  | { loaded: false; error: string };

/**
 * The editor's session once `getEdits` settled. On failure nothing is loaded (editing stays off
 * until a retry succeeds), so a later change can never replace a stored recipe it did not see.
 * On success: stored recipes and states, images whose size read failed first stay `failed`, the
 * current index is kept, and an image saved by a job that finished meanwhile (`saved`, with the
 * recipe it saved still the stored one) shows as saved.
 */
export function loadOutcome(
  paths: string[],
  result: { ok: true; records: Record<string, EditRecord>; reset: string[] } | { ok: false; error: unknown },
  ctx: { index: number; failed: Iterable<string>; saved(path: string): SavedOutcome | undefined },
): LoadOutcome {
  if (!result.ok) return { loaded: false, error: errorText(result.error, "load the stored edits") };
  const s = initialSession(paths, result.records);
  for (const p of paths) {
    const o = ctx.saved(p);
    if (o && sameRecipe(o.recipe, s.recipes[p])) s.states[p] = o.state;
  }
  for (const p of ctx.failed) if (p in s.states) s.states[p] = "failed";
  return { loaded: true, session: { ...s, index: ctx.index }, reset: result.reset };
}

/**
 * The end of a live gesture (slider drag, crop drag, typed aspect) on one image. `start` is the
 * recipe and state when the gesture began, `stored` the recipe last stored (or loaded) for the
 * image. Only a recipe that differs from the stored one is stored: storing bumps the record's
 * updated time, which would make a saved image read as unsaved. A gesture that ends where it
 * started gets its state back (a saved image stays saved).
 */
export function gestureEnd(
  start: { recipe: Recipe; state: ItemState },
  stored: Recipe,
  committed: Recipe,
): { persist: boolean; state?: ItemState } {
  if (!sameRecipe(committed, stored)) return { persist: true };
  return sameRecipe(committed, start.recipe) ? { persist: false, state: start.state } : { persist: false };
}

export function withRecipe(s: Session, path: string, recipe: Recipe): Session {
  return { ...s, recipes: { ...s.recipes, [path]: recipe }, states: { ...s.states, [path]: stateFor(recipe) } };
}

export function withState(s: Session, path: string, state: ItemState): Session {
  return { ...s, states: { ...s.states, [path]: state } };
}

/**
 * Has something to save and was not saved since its last change: edited, or (`convert`) the save
 * settings chosen in this editor change the file anyway (`changesOutput`).
 */
export function needsSave(s: Session, path: string, convert = false): boolean {
  const r = s.recipes[path];
  const st = s.states[path];
  return !!r && (convert || !isUnedited(r)) && st !== "saved" && st !== "reencoded";
}

/** `from` was replaced by a file with a new name (`photo.heic` -> `photo.jpg`): it takes its place. */
export function renamePath(s: Session, from: string, to: string): Session {
  if (from === to || !(from in s.recipes)) return s;
  const move = <T>(m: Record<string, T>) => {
    const out: Record<string, T> = {};
    for (const [k, v] of Object.entries(m)) out[k === from ? to : k] = v;
    return out;
  };
  return { ...s, paths: s.paths.map((p) => (p === from ? to : p)), recipes: move(s.recipes), states: move(s.states) };
}

/**
 * "Apply to all marked": every other image whose post-EXIF size is known gets `fromPath`'s recipe,
 * mapped to its size; or only `part` of it (`mergePart`). Images without a size (not loaded,
 * unreadable), and images that already have exactly that recipe, are left as they are (same
 * object, same state).
 */
export function applyToAll(s: Session, fromPath: string, sizes: Record<string, [number, number]>, part: EditPart = "all"): Session {
  const src = s.recipes[fromPath];
  const srcSize = sizes[fromPath];
  if (!src || !srcSize) return s;
  const recipes = { ...s.recipes };
  const states = { ...s.states };
  for (const p of s.paths) {
    const size = sizes[p];
    if (p === fromPath || !size) continue;
    const mapped = part === "light" ? src : applyToTarget(src, srcSize, size);
    const merged = mergePart(s.recipes[p] ?? defaultRecipe(), mapped, part);
    if (sameRecipe(merged, s.recipes[p])) continue;
    recipes[p] = merged;
    states[p] = stateFor(merged);
  }
  return { ...s, recipes, states };
}

/**
 * What to send to `exportEdits`. `current`: the current image if it has something to save (an
 * explicit Save saves again even if saved before); `all`: every image that `needsSave`. With a
 * format, size or metadata choice made in this editor (`changesOutput`), unedited images are saved
 * too (convert / resize / strip only).
 * `quality` is sent only when given (the user moved the slider): without it a rotate-only JPEG
 * stays lossless and a lossless WebP stays lossless.
 */
export function exportItems(s: Session, which: "current" | "all", out: OutputSettings = {}): ExportItem[] {
  const convert = changesOutput(out);
  const current = s.paths[s.index];
  const paths =
    which === "current"
      ? current !== undefined && s.recipes[current] && (convert || !isUnedited(s.recipes[current]))
        ? [current]
        : []
      : s.paths.filter((p) => needsSave(s, p, convert));
  return paths.map((path) => {
    const item: ExportItem = { path, recipe: s.recipes[path] };
    if (out.format) item.format = out.format;
    if (out.quality !== undefined && (out.format === undefined || isLossy(out.format))) item.quality = out.quality;
    if (out.maxEdge) item.maxEdge = out.maxEdge;
    if (out.metadata && out.metadata !== "keep") item.metadata = out.metadata;
    return item;
  });
}

export const DISK_FULL_MESSAGE = "The disk is full. Saving stopped.";

/** Text for a failed per-image command; `what` completes "Couldn't ...". */
export function itemErrorText(e: unknown, what: string): string {
  if (isMediaError(e) && e.kind === "DiskFull") return DISK_FULL_MESSAGE;
  if (isMediaError(e) && e.kind === "NotFound") return "File not found.";
  return errorText(e, what);
}

export interface JobResult {
  saved: number;
  /** Per-item error texts, in arrival order. */
  failures: string[];
  diskFull: boolean;
  cancelled: boolean;
  subfolder: string;
  /** How many of `saved` took their original's place. */
  replaced?: number;
  /** The most a lossless crop's edge moved (px). */
  edgeMoved?: number;
  /** How many 16-bit originals were saved with 8 bits per channel. */
  depthReduced?: number;
}

/** The status line after an export job finished. */
export function jobSummary(r: JobResult): { text: string; error: boolean } {
  if (r.diskFull) return { text: DISK_FULL_MESSAGE, error: true };
  const saved = r.saved > 0 && r.replaced === r.saved ? replacedSummary(r.saved) : savedSummary(r.saved, r.subfolder);
  if (r.failures.length > 0) {
    const first = r.failures[0];
    if (r.saved > 0) return { text: `${saved} · ${r.failures.length} failed: ${first}`, error: true };
    return { text: r.failures.length === 1 ? first : `${r.failures.length} images failed: ${first}`, error: true };
  }
  if (r.cancelled) return { text: `${saved}; the rest was cancelled`, error: false };
  if (r.edgeMoved) return { text: `${saved} · lossless crop: an edge moved up to ${r.edgeMoved} px`, error: false };
  if (r.depthReduced) {
    const what = r.saved === 1 ? "the original has 16 bits per channel, the saved image 8" : `${r.depthReduced} of them from 16 to 8 bits per channel`;
    return { text: `${saved} · ${what}`, error: false };
  }
  return { text: saved, error: false };
}

export const savedSummary = (n: number, subfolder: string) =>
  `Saved ${n} ${n === 1 ? "image" : "images"} to ${subfolder}`;

export const replacedSummary = (n: number) =>
  `Replaced ${n} ${n === 1 ? "original" : "originals"}; the old ${n === 1 ? "version is" : "versions are"} in the Recycle Bin`;

export const RESET_MESSAGE = "This file changed since you edited it; edits were reset.";

export const resetMessage = (n: number) =>
  n === 1 ? RESET_MESSAGE : `${n} files changed since you edited them; edits were reset.`;

/** A slider detent: values within `zone` of 0 snap to 0. */
export const snapDetent = (v: number, zone: number) => (Math.abs(v) <= zone ? 0 : v);
