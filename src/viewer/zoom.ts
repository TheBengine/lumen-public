// Pure zoom/pan math. `scale` is CSS pixels per image pixel; x/y is the image centre's offset from
// the view centre, in CSS pixels. `actual` is the scale of 100 % (1 / devicePixelRatio).

export interface Size {
  w: number;
  h: number;
}
export interface Zoom {
  scale: number;
  x: number;
  y: number;
}
export interface Limits {
  fit: number;
  max: number;
}

/** "fill": every image fills the window (small ones are enlarged); "shrink": never enlarged. */
export type FitMode = "fill" | "shrink";

/** Largest zoom, in actual pixels (32 x 100 %). */
export const MAX_ACTUAL = 32;
/** The keyboard's zoom stops, in actual pixels; fit is a stop too. */
export const ZOOM_STEPS = [1 / 8, 1 / 6, 1 / 4, 1 / 3, 1 / 2, 2 / 3, 1, 1.5, 2, 3, 4, 6, 8, 12, 16, 24, 32];

/**
 * Scale that makes the image as large as the view allows: small images are enlarged to fill it,
 * unless `mode` is "shrink" (then at most 100 %). `actual` is used before the view has a size.
 */
export function fitScale(view: Size, nat: Size, actual: number, mode: FitMode = "fill"): number {
  if (nat.w <= 0 || nat.h <= 0 || view.w <= 0 || view.h <= 0) return actual;
  const fill = Math.max(Math.min(view.w / nat.w, view.h / nat.h), 0.001);
  return mode === "shrink" ? Math.min(fill, actual) : fill;
}

export function maxScale(fit: number, actual: number): number {
  return Math.max(MAX_ACTUAL * actual, fit);
}

export function clampPan(z: Zoom, view: Size, nat: Size): Zoom {
  const limit = (image: number, viewport: number) => Math.max(0, (image - viewport) / 2);
  const lx = limit(nat.w * z.scale, view.w);
  const ly = limit(nat.h * z.scale, view.h);
  return { scale: z.scale, x: Math.max(-lx, Math.min(lx, z.x)), y: Math.max(-ly, Math.min(ly, z.y)) };
}

/** Zoom to `target` scale keeping the image point under `cursor` (relative to the view centre) fixed. */
export function zoomAt(z: Zoom, target: number, cursor: { x: number; y: number }, limits: Limits, view: Size, nat: Size): Zoom {
  const scale = Math.max(limits.fit, Math.min(limits.max, target));
  const ratio = scale / z.scale;
  return clampPan(
    { scale, x: cursor.x - (cursor.x - z.x) * ratio, y: cursor.y - (cursor.y - z.y) * ratio },
    view,
    nat,
  );
}

/** Where a double-click goes: 100% from fit, back to fit otherwise (2x when fit already is 100%). */
export function toggleTarget(scale: number, fit: number, actual: number, max: number): number {
  const atFit = scale <= fit * 1.001;
  if (!atFit) return fit;
  return fit < actual * 0.999 ? actual : Math.min(fit * 2, max);
}

/** The next keyboard stop from `scale` in direction `dir` (+1 in, -1 out); fit is one of the stops. */
export function stepScale(scale: number, dir: 1 | -1, limits: Limits, actual: number): number {
  const stops = [...ZOOM_STEPS.map((s) => s * actual), limits.fit]
    .filter((s) => s >= limits.fit * 0.999 && s <= limits.max * 1.001)
    .sort((a, b) => a - b);
  const next = dir > 0 ? stops.find((s) => s > scale * 1.001) : [...stops].reverse().find((s) => s < scale / 1.001);
  return Math.max(limits.fit, Math.min(limits.max, next ?? scale));
}

/** Wheel zoom target; a notch that would cross 100 % stops on it (the next notch goes past). */
export function wheelScale(scale: number, deltaPx: number, actual: number): number {
  const target = scale * Math.exp(-deltaPx * 0.002);
  const at = Math.abs(scale / actual - 1) < 0.001;
  if (!at && (scale - actual) * (target - actual) < 0) return actual;
  return target;
}

export interface WheelLike {
  deltaX: number;
  deltaY: number;
  deltaMode: number;
  ctrlKey: boolean;
}

/**
 * What a wheel event means. Ctrl (also a touchpad pinch) always zooms. When the image overflows,
 * a sideways scroll or the fractional pixel deltas of a precision touchpad pan; `scrollPans`
 * (a tall image shown at its width) makes a plain wheel pan vertically too.
 */
export function wheelIntent(e: WheelLike, zoomed: boolean, scrollPans = false): "zoom" | "pan" {
  if (e.ctrlKey) return "zoom";
  if (scrollPans) return "pan";
  if (!zoomed) return "zoom";
  const touchpad = e.deltaMode === 0 && (!Number.isInteger(e.deltaY) || !Number.isInteger(e.deltaX));
  return e.deltaX !== 0 || touchpad ? "pan" : "zoom";
}

/** Moves the picture by (dx, dy) CSS px, kept over the view. */
export function panBy(z: Zoom, dx: number, dy: number, view: Size, nat: Size): Zoom {
  return clampPan({ scale: z.scale, x: z.x + dx, y: z.y + dy }, view, nat);
}

/** The size the picture takes on screen after a view rotation of `quarter` quarter turns. */
export function rotatedSize(nat: Size, quarter: number): Size {
  return quarter % 2 === 1 ? { w: nat.h, h: nat.w } : nat;
}

/**
 * Tall images (phone screenshots, receipts, webtoons) open at the window's width, top first, so
 * they are readable; anything else opens at fit (null).
 */
export function initialZoom(view: Size, nat: Size, actual: number, mode: FitMode): Zoom | null {
  if (nat.w <= 0 || nat.h <= 0 || view.w <= 0 || view.h <= 0) return null;
  if (nat.h / nat.w <= 2.5 * (view.h / view.w)) return null;
  const width = view.w / nat.w;
  const scale = mode === "shrink" ? Math.min(width, actual) : width;
  const fit = fitScale(view, nat, actual, mode);
  if (scale <= fit * 1.001) return null;
  return clampPan({ scale, x: 0, y: (nat.h * scale - view.h) / 2 }, view, nat);
}

/**
 * At a whole number of device pixels per image pixel, moves the picture so its top-left corner
 * lands on a device pixel: a true 100 % is then drawn without resampling.
 */
export function snapToPixels(z: Zoom, view: Size, nat: Size, dpr: number): Zoom {
  const k = z.scale * dpr;
  if (Math.abs(k - Math.round(k)) > 0.001 || k < 0.999) return z;
  const snap = (viewLen: number, natLen: number, offset: number) => {
    const edge = viewLen / 2 + offset - (natLen * z.scale) / 2;
    return offset + Math.round(edge * dpr) / dpr - edge;
  };
  return { scale: z.scale, x: snap(view.w, nat.w, z.x), y: snap(view.h, nat.h, z.y) };
}

/** Pixels are drawn as crisp squares from 200 % on. */
export const isPixelated = (scale: number, dpr: number) => scale * dpr >= 2 - 1e-6;

/** Zoom as the readout shows it ("100 %"). */
export const zoomPercent = (scale: number, dpr: number) => {
  const p = scale * dpr * 100;
  return p < 10 ? `${Number(p.toFixed(1))} %` : `${Math.round(p)} %`;
};
