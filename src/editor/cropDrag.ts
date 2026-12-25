// Crop-frame dragging: pure, in oriented (pre-straighten) pixel space. See conventions.md § 4.
import { constrainCrop } from "./geometry";
import type { Rect } from "./recipe";

export type Handle = "n" | "s" | "e" | "w" | "ne" | "nw" | "se" | "sw" | "move";

/** Minimum crop side in oriented source pixels. */
export const MIN_CROP_PX = 32;

/** Edges in oriented pixels. */
interface Box {
  x0: number;
  y0: number;
  x1: number;
  y1: number;
}

const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));

function sides(handle: Handle): [number, number] {
  const sx = handle.includes("e") ? 1 : handle.includes("w") ? -1 : 0;
  const sy = handle.includes("s") ? 1 : handle.includes("n") ? -1 : 0;
  return [sx, sy];
}

/** Where the drag would put the rect with straighten ignored (bounds = the axis-aligned image). */
function target(s: Box, handle: Handle, dx: number, dy: number, aspect: number | null, wp: number, hp: number): Box {
  const w0 = s.x1 - s.x0;
  const h0 = s.y1 - s.y0;
  if (handle === "move") {
    const x0 = clamp(s.x0 + dx, 0, wp - w0);
    const y0 = clamp(s.y0 + dy, 0, hp - h0);
    return { x0, y0, x1: x0 + w0, y1: y0 + h0 };
  }
  const minW = Math.min(MIN_CROP_PX, wp);
  const minH = Math.min(MIN_CROP_PX, hp);
  const [sx, sy] = sides(handle);
  if (aspect === null) {
    const b = { ...s };
    if (sx > 0) b.x1 = clamp(s.x1 + dx, s.x0 + minW, wp);
    if (sx < 0) b.x0 = clamp(s.x0 + dx, 0, s.x1 - minW);
    if (sy > 0) b.y1 = clamp(s.y1 + dy, s.y0 + minH, hp);
    if (sy < 0) b.y0 = clamp(s.y0 + dy, 0, s.y1 - minH);
    return b;
  }
  // Locked: anchored at the opposite edge/corner (an edge handle keeps the other axis centred).
  const ax = sx > 0 ? s.x0 : sx < 0 ? s.x1 : (s.x0 + s.x1) / 2;
  const ay = sy > 0 ? s.y0 : sy < 0 ? s.y1 : (s.y0 + s.y1) / 2;
  const wx = w0 + sx * dx;
  const hy = h0 + sy * dy;
  let w = sx !== 0 && sy !== 0 ? Math.max(wx, hy * aspect) : sx !== 0 ? wx : hy * aspect;
  const maxW = sx > 0 ? wp - ax : sx < 0 ? ax : 2 * Math.min(ax, wp - ax);
  const maxH = sy > 0 ? hp - ay : sy < 0 ? ay : 2 * Math.min(ay, hp - ay);
  w = Math.min(Math.max(w, minW, minH * aspect), maxW, maxH * aspect);
  const h = w / aspect;
  const x0 = sx > 0 ? ax : sx < 0 ? ax - w : ax - w / 2;
  const y0 = sy > 0 ? ay : sy < 0 ? ay - h : ay - h / 2;
  return { x0, y0, x1: x0 + w, y1: y0 + h };
}

const lerp = (a: Box, b: Box, t: number): Box => ({
  x0: a.x0 + (b.x0 - a.x0) * t,
  y0: a.y0 + (b.y0 - a.y0) * t,
  x1: a.x1 + (b.x1 - a.x1) * t,
  y1: a.y1 + (b.y1 - a.y1) * t,
});

/**
 * Largest t in [0, 1] for which every corner of lerp(a, b, t), straightened (p′ = c + R(q − c)),
 * lies in the oriented image. Each corner moves on a line and the image is convex, so the
 * admissible t form an interval starting at 0 (a is assumed to fit).
 */
function reach(a: Box, b: Box, wp: number, hp: number, deg: number): number {
  const t = (deg * Math.PI) / 180;
  const sin = Math.sin(t);
  const cos = Math.cos(t);
  const cx = wp / 2;
  const cy = hp / 2;
  const R = (vx: number, vy: number): [number, number] => [cos * vx + sin * vy, -sin * vx + cos * vy];
  let best = 1;
  for (const [xa, xb] of [[a.x0, b.x0], [a.x1, b.x1]]) {
    for (const [ya, yb] of [[a.y0, b.y0], [a.y1, b.y1]]) {
      const p = R(xa - cx, ya - cy);
      const v = R(xb - xa, yb - ya);
      const axes: [number, number, number][] = [
        [cx + p[0], v[0], wp],
        [cy + p[1], v[1], hp],
      ];
      for (const [pos, vel, len] of axes) {
        if (vel > 1e-12) best = Math.min(best, (len - pos) / vel);
        else if (vel < -1e-12) best = Math.min(best, -pos / vel);
      }
    }
  }
  return clamp(best, 0, 1);
}

/** Largest rect of output aspect `a` inside `r`, about its centre (so it still fits the image). */
function toAspect(r: Rect, a: number, wp: number, hp: number): Rect {
  const w0 = r.w * wp;
  const h0 = r.h * hp;
  const [w, h] = w0 / h0 > a ? [h0 * a, h0] : [w0, w0 / a];
  const cx = (r.x + r.w / 2) * wp;
  const cy = (r.y + r.h / 2) * hp;
  return { x: (cx - w / 2) / wp, y: (cy - h / 2) / hp, w: w / wp, h: h / hp };
}

const toBox = (r: Rect, wp: number, hp: number): Box => ({
  x0: r.x * wp,
  y0: r.y * hp,
  x1: (r.x + r.w) * wp,
  y1: (r.y + r.h) * hp,
});

/**
 * Apply a drag of (dxNorm, dyNorm) — fractions of the oriented size W′×H′ — to `start` (fractions
 * of W′×H′). `aspect` is the output-pixel aspect (w/h) to keep, or null for free; a start of
 * another aspect is first shrunk to it about its centre. The opposite edge/corner stays fixed (moving keeps the
 * size), sides stay ≥ 32 oriented pixels, and the frame stops where it would leave the
 * straightened image (sliding along it for moves and free corners) before `constrainCrop`.
 */
export function dragCrop(
  start: Rect,
  handle: Handle,
  dxNorm: number,
  dyNorm: number,
  aspect: number | null,
  wp: number,
  hp: number,
  deg: number,
): Rect {
  let k = constrainCrop(start, wp, hp, deg);
  // Locked: start from the aspect, or a drag stopped early would land between two aspects.
  if (aspect !== null && k.w > 0 && k.h > 0) k = constrainCrop(toAspect(k, aspect, wp, hp), wp, hp, deg);
  const s = toBox(k, wp, hp);
  const goal = target(s, handle, dxNorm * wp, dyNorm * hp, aspect, wp, hp);
  let b = lerp(s, goal, reach(s, goal, wp, hp, deg));
  if (handle === "move" || aspect === null) {
    // Slide: spend what is left of the drag on each axis alone.
    const gx = { ...b, x0: goal.x0, x1: goal.x1 };
    b = lerp(b, gx, reach(b, gx, wp, hp, deg));
    const gy = { ...b, y0: goal.y0, y1: goal.y1 };
    b = lerp(b, gy, reach(b, gy, wp, hp, deg));
  }
  const r = { x: b.x0 / wp, y: b.y0 / hp, w: (b.x1 - b.x0) / wp, h: (b.y1 - b.y0) / hp };
  return constrainCrop(r, wp, hp, deg);
}

/**
 * A new frame drawn from `ax`, `ay` (where the pointer went down, fractions of W′×H′) by a drag
 * of `dx`, `dy` (fractions): the corner opposite the drag direction stays at the anchor.
 */
export function drawCrop(ax: number, ay: number, dx: number, dy: number, aspect: number | null, wp: number, hp: number, deg: number): Rect {
  const handle = `${dy < 0 ? "n" : "s"}${dx < 0 ? "w" : "e"}` as Handle;
  return dragCrop({ x: ax, y: ay, w: 0, h: 0 }, handle, dx, dy, aspect, wp, hp, deg);
}

/** Crop overlays, in the order O cycles them. */
export const OVERLAYS = ["thirds", "grid", "golden", "diagonals", "none"] as const;
export type Overlay = (typeof OVERLAYS)[number];
export const OVERLAY_NAMES: Record<Overlay, string> = {
  thirds: "Rule of thirds",
  grid: "Grid",
  golden: "Golden ratio",
  diagonals: "Diagonals",
  none: "No overlay",
};
export const nextOverlay = (o: Overlay): Overlay => OVERLAYS[(OVERLAYS.indexOf(o) + 1) % OVERLAYS.length];

/**
 * Lines of an overlay in a unit square: [x1, y1, x2, y2]. `fine` adds the 1/8 grid shown while
 * straightening.
 */
export function overlayLines(o: Overlay | "fine"): [number, number, number, number][] {
  const v = (x: number): [number, number, number, number] => [x, 0, x, 1];
  const h = (y: number): [number, number, number, number] => [0, y, 1, y];
  const at = (ts: number[]) => ts.flatMap((t) => [v(t), h(t)]);
  switch (o) {
    case "thirds":
      return at([1 / 3, 2 / 3]);
    case "grid":
      return at([1 / 6, 2 / 6, 3 / 6, 4 / 6, 5 / 6]);
    case "fine":
      return at([1, 2, 3, 4, 5, 6, 7].map((i) => i / 8));
    case "golden": {
      const g = (Math.sqrt(5) - 1) / 2; // 0.618
      return at([1 - g, g]);
    }
    case "diagonals":
      return [
        [0, 0, 1, 1],
        [1, 0, 0, 1],
      ];
    case "none":
      return [];
  }
}
