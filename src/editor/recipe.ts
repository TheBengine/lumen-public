import { emptyCurves, isIdentityCurves, type Curves } from "./curve";
// The edit recipe: what the user changed, independent of any pixels.
// JSON shape mirrors src-tauri/src/edit/recipe.rs (camelCase, internally tagged enums).

export interface Rect {
  x: number;
  y: number;
  w: number;
  h: number;
}

export type Aspect = { type: "free" } | { type: "original" } | { type: "ratio"; w: number; h: number };
export type Mode = { type: "crop" } | { type: "fit" };
export type Fill = { type: "black" } | { type: "blur" };

export interface Recipe {
  rotate: 0 | 90 | 180 | 270;
  flipH: boolean;
  flipV: boolean;
  straighten: number;
  aspect: Aspect;
  mode: Mode;
  crop: Rect;
  fill: Fill;
  margin: number;
  brightness: number;
  contrast: number;
  saturation: number;
  /** Temperature (the stored name stays `warmth`): a white-balance gain in linear light. */
  warmth: number;
  exposure: number;
  highlights: number;
  shadows: number;
  whites: number;
  blacks: number;
  tint: number;
  vibrance: number;
  /** Darkens (−) or lightens (+) towards the output's corners (adjust.ts `vignetteGain`). */
  vignette: number;
  /** Tone curves (empty channels: unchanged); after the sliders, before the vignette. */
  curve: Curves;
}

/** The light and colour fields (all −1..1, 0 = unchanged), in panel order. Mirrors recipe.rs ADJUSTMENTS. */
export const ADJUSTMENT_KEYS = [
  "exposure",
  "brightness",
  "contrast",
  "highlights",
  "shadows",
  "whites",
  "blacks",
  "warmth",
  "tint",
  "vibrance",
  "saturation",
  "vignette",
] as const;
export type AdjustmentKey = (typeof ADJUSTMENT_KEYS)[number];
export type Adjustments = Pick<Recipe, AdjustmentKey>;

/** Every plain (number / boolean) field of a recipe; the object fields are aspect, mode, crop, fill. */
export const SCALAR_KEYS = ["rotate", "flipH", "flipV", "straighten", "margin", ...ADJUSTMENT_KEYS] as const;

export function defaultRecipe(): Recipe {
  return {
    rotate: 0,
    flipH: false,
    flipV: false,
    straighten: 0,
    aspect: { type: "free" },
    mode: { type: "crop" },
    crop: { x: 0, y: 0, w: 1, h: 1 },
    fill: { type: "black" },
    margin: 0,
    brightness: 0,
    contrast: 0,
    saturation: 0,
    warmth: 0,
    exposure: 0,
    highlights: 0,
    shadows: 0,
    whites: 0,
    blacks: 0,
    tint: 0,
    vibrance: 0,
    vignette: 0,
    curve: emptyCurves(),
  };
}

export function hasAdjustments(r: Adjustments & { curve?: Curves }): boolean {
  return ADJUSTMENT_KEYS.some((k) => r[k] !== 0) || !isIdentityCurves(r.curve);
}

/** Everything a preset or "light and color" carries: the sliders and the curves. */
export type Light = Adjustments & { curve: Curves };

export function lightOf(r: Partial<Light>): Light {
  return { ...adjustmentsOf(r), curve: r.curve ?? emptyCurves() };
}

/** The light and colour of `r` (0 for a field an old stored recipe lacks). */
export function adjustmentsOf(r: Partial<Adjustments>): Adjustments {
  const out = {} as Adjustments;
  for (const k of ADJUSTMENT_KEYS) out[k] = r[k] ?? 0;
  return out;
}

/** What "Apply to all marked" and paste carry: light and colour, crop and rotation, or both. */
export type EditPart = "light" | "crop" | "all";

/**
 * `target` with `part` of `from` (already mapped to the target's size for crop parts): light
 * keeps the target's crop and rotation, crop keeps the target's light and colour.
 */
export function mergePart(target: Recipe, from: Recipe, part: EditPart): Recipe {
  if (part === "light") return { ...target, ...lightOf(from) };
  if (part === "crop") return { ...from, ...lightOf(target) };
  return from;
}

export function isUnedited(r: Recipe): boolean {
  const c = r.crop;
  return (
    r.mode.type === "crop" &&
    r.straighten === 0 &&
    c.x === 0 &&
    c.y === 0 &&
    c.w === 1 &&
    c.h === 1 &&
    !hasAdjustments(r) &&
    r.rotate === 0 &&
    !r.flipH &&
    !r.flipV
  );
}
