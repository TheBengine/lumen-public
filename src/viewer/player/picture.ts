// Picture modes (aspect, zoom, pan) and colour adjustments of the playing video.

export type AspectMode = "fit" | "fill" | "native" | "16:9" | "4:3" | "2.35:1" | "1.85:1";

export const ASPECTS: { mode: AspectMode; label: string }[] = [
  { mode: "fit", label: "Fit" },
  { mode: "fill", label: "Fill" },
  { mode: "native", label: "1:1 pixels" },
  { mode: "16:9", label: "16:9" },
  { mode: "4:3", label: "4:3" },
  { mode: "2.35:1", label: "2.35:1" },
  { mode: "1.85:1", label: "1.85:1" },
];

export const aspectLabel = (m: AspectMode) => ASPECTS.find((a) => a.mode === m)?.label ?? "Fit";

/** The mode after `m` (A key), round to Fit. */
export function nextAspect(m: AspectMode): AspectMode {
  const i = ASPECTS.findIndex((a) => a.mode === m);
  return ASPECTS[(i + 1) % ASPECTS.length].mode;
}

const FORCED: Partial<Record<AspectMode, number>> = { "16:9": 16 / 9, "4:3": 4 / 3, "2.35:1": 2.35, "1.85:1": 1.85 };
/** The width / height a forced mode shapes the picture to; null for the others. */
export const forcedRatio = (m: AspectMode): number | null => FORCED[m] ?? null;

export interface Size {
  w: number;
  h: number;
}
export interface Pan {
  x: number;
  y: number;
}
export interface Box {
  left: number;
  top: number;
  width: number;
  height: number;
}

export const ZOOM_MIN = 1;
export const ZOOM_MAX = 4;

/**
 * The video's own shape. The probe's display aspect wins for anamorphic video, unless it disagrees
 * with the decoded frame about portrait / landscape (rotated phone video).
 */
export function naturalRatio(video: Size, displayAspect: number | null): number {
  const decoded = video.w / video.h;
  if (displayAspect && displayAspect > 0 && Number.isFinite(displayAspect) && displayAspect > 1 === decoded > 1) return displayAspect;
  return decoded;
}

/** Keeps the picture from being dragged further than its overhang past the view. */
export function clampPan(view: Size, picture: Size, pan: Pan): Pan {
  const mx = Math.max(0, (picture.w - view.w) / 2);
  const my = Math.max(0, (picture.h - view.h) / 2);
  return { x: Math.max(-mx, Math.min(mx, pan.x)), y: Math.max(-my, Math.min(my, pan.y)) };
}

/**
 * Where the picture lies in a `view`-sized stage (CSS px). Fit shows it whole, Fill covers the
 * stage (cropping bars), 1:1 shows one video pixel per screen pixel, a forced aspect reshapes it
 * to fit; `zoom` then scales it and `pan` moves it (clamped). Null before the video size is known.
 */
export function pictureBox(view: Size, video: Size, ratio: number, mode: AspectMode, zoom: number, pan: Pan, dpr: number): Box | null {
  if (!(view.w > 0 && view.h > 0 && video.w > 0 && video.h > 0)) return null;
  const ar = forcedRatio(mode) ?? (ratio > 0 && Number.isFinite(ratio) ? ratio : video.w / video.h);
  let w: number;
  if (mode === "fill") w = Math.max(view.w, view.h * ar);
  else if (mode === "native") w = (video.h / (dpr > 0 ? dpr : 1)) * ar;
  else w = Math.min(view.w, view.h * ar);
  const z = Math.max(ZOOM_MIN, Math.min(ZOOM_MAX, zoom));
  const size = { w: w * z, h: (w / ar) * z };
  const p = clampPan(view, size, pan);
  return { left: (view.w - size.w) / 2 + p.x, top: (view.h - size.h) / 2 + p.y, width: size.w, height: size.h };
}

/** Whether the picture is larger than the stage, so it can be dragged. */
export const pannable = (view: Size, box: Box | null) => !!box && (box.width > view.w + 0.5 || box.height > view.h + 0.5);

export interface Adjust {
  /** −100..+100 each; 0 leaves the picture alone. */
  brightness: number;
  contrast: number;
  saturation: number;
}
export const NO_ADJUST: Adjust = { brightness: 0, contrast: 0, saturation: 0 };

/** The CSS filter for the adjustments; empty when there are none (HDR video stays untouched). */
export function pictureFilter(a: Adjust): string {
  const parts: string[] = [];
  const f = (v: number) => Number((1 + v / 100).toFixed(2));
  if (a.brightness) parts.push(`brightness(${f(a.brightness)})`);
  if (a.contrast) parts.push(`contrast(${f(a.contrast)})`);
  if (a.saturation) parts.push(`saturate(${f(a.saturation)})`);
  return parts.join(" ");
}

/** Zoom after a wheel or key step: 25 % steps within 100–400 %. */
export function zoomStep(zoom: number, dir: 1 | -1): number {
  const next = Math.round((zoom + dir * 0.25) * 4) / 4;
  return Math.max(ZOOM_MIN, Math.min(ZOOM_MAX, next));
}
