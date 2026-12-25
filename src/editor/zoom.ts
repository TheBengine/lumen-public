// Editor zoom and pan: where the display box (the picture the preview draws, in its own pixels)
// sits in the stage. Pure, in CSS pixels; GlPreview places the picture with `placeView`.
import { fitBox, type Layout } from "./previewLayout";

/**
 * `scale`: device pixels per display pixel (1 = 100 %, one picture pixel per screen pixel), or
 * null to fit the stage. `cx`, `cy`: the point of the picture (fractions of the display box) at
 * the stage's centre, kept inside what can be scrolled to.
 */
export interface View {
  scale: number | null;
  cx: number;
  cy: number;
}

export const FIT: View = { scale: null, cx: 0.5, cy: 0.5 };
/** Ctrl + / Ctrl − steps. */
export const ZOOM_STEPS = [0.25, 0.5, 1, 2, 4, 8];
export const MAX_ZOOM = 8;

/** The picture's size and the stage's, which every zoom computation needs. */
export interface Stage {
  /** Display box in its pixels. */
  dw: number;
  dh: number;
  /** Stage in CSS pixels, and device pixels per CSS pixel. */
  cssW: number;
  cssH: number;
  dpr: number;
}

const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));

/** One axis: centred when the picture is smaller than the stage, else kept covering it. */
function axisOffset(c: number, size: number, stage: number): number {
  return size <= stage ? (stage - size) / 2 : clamp(stage / 2 - c * size, stage - size, 0);
}

/** The display box's place in the stage (CSS px per display px, and its top-left corner). */
export function placeView(v: View, st: Stage): Layout {
  if (v.scale === null) return fitBox(st.dw, st.dh, st.cssW, st.cssH);
  const s = v.scale / st.dpr;
  return { scale: s, offsetX: axisOffset(v.cx, st.dw * s, st.cssW), offsetY: axisOffset(v.cy, st.dh * s, st.cssH) };
}

/** The device-pixel scale a view shows at (the fit scale for a fitted view). */
export const viewScale = (v: View, st: Stage) => placeView(v, st).scale * st.dpr;

/** A view at `scale` whose placement is `offsetX`, `offsetY`, with the centre clamped as `placeView` would. */
function viewAt(scale: number, offsetX: number, offsetY: number, st: Stage): View {
  const s = scale / st.dpr;
  const w = st.dw * s;
  const h = st.dh * s;
  const cx = w > 0 ? (st.cssW / 2 - offsetX) / w : 0.5;
  const cy = h > 0 ? (st.cssH / 2 - offsetY) / h : 0.5;
  // Clamp through the placement, then read the centre back.
  const p = placeView({ scale, cx, cy }, st);
  return { scale, cx: w > 0 ? (st.cssW / 2 - p.offsetX) / w : 0.5, cy: h > 0 ? (st.cssH / 2 - p.offsetY) / h : 0.5 };
}

/**
 * Zoom to `scale` (device px per display px; null fits) keeping the picture point under (px, py)
 * (CSS px in the stage) where it is. A scale at or below the fit scale fits.
 */
export function zoomAt(v: View, scale: number | null, px: number, py: number, st: Stage): View {
  const fit = viewScale(FIT, st);
  if (scale === null || scale <= fit * 1.001) return FIT;
  const next = Math.min(scale, MAX_ZOOM);
  const cur = placeView(v, st);
  if (cur.scale <= 0) return FIT;
  const ux = (px - cur.offsetX) / cur.scale;
  const uy = (py - cur.offsetY) / cur.scale;
  const s = next / st.dpr;
  return viewAt(next, px - ux * s, py - uy * s, st);
}

/** Move the picture by (dx, dy) CSS px. A fitted view does not move. */
export function panBy(v: View, dx: number, dy: number, st: Stage): View {
  if (v.scale === null) return v;
  const cur = placeView(v, st);
  return viewAt(v.scale, cur.offsetX + dx, cur.offsetY + dy, st);
}

/** The next Ctrl + (dir 1) or Ctrl − (dir −1) scale from `current`; null for fit. */
export function stepScale(current: number, fit: number, dir: 1 | -1): number | null {
  const steps = dir > 0 ? ZOOM_STEPS.filter((s) => s > current * 1.001) : ZOOM_STEPS.filter((s) => s < current * 0.999).reverse();
  const next = steps[0];
  if (next === undefined) return dir > 0 ? Math.min(MAX_ZOOM, current) : null;
  return next <= fit * 1.001 ? null : next;
}

/** "100 %" for a device scale. */
export const zoomLabel = (scale: number) => `${Math.round(scale * 100)} %`;
