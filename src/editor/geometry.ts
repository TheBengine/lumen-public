// Output size and output->source affine for a recipe. Mirrors src-tauri/src/edit/geometry.rs;
// pinned by tests/shared/geometry-vectors.json.
import type { Recipe, Rect } from "./recipe";

type Matrix = [number, number, number, number, number, number];

export interface Geometry {
  width: number;
  height: number;
  /** [a, b, c, d, e, f]: sx = a·x + b·y + c, sy = d·x + e·y + f. */
  matrix: number[];
  /** Constrained crop (Crop mode only). */
  crop?: Rect;
}

const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));
const rad = (deg: number) => (deg * Math.PI) / 180;

export function orientedSize(rotate: number, w: number, h: number): [number, number] {
  return rotate === 90 || rotate === 270 ? [h, w] : [w, h];
}

/** outer ∘ inner (inner applied first). */
function compose(o: Matrix, i: Matrix): Matrix {
  return [
    o[0] * i[0] + o[1] * i[3],
    o[0] * i[1] + o[1] * i[4],
    o[0] * i[2] + o[1] * i[5] + o[2],
    o[3] * i[0] + o[4] * i[3],
    o[3] * i[1] + o[4] * i[4],
    o[3] * i[2] + o[4] * i[5] + o[5],
  ];
}

function rot(deg: number, vx: number, vy: number): [number, number] {
  const s = Math.sin(rad(deg));
  const c = Math.cos(rad(deg));
  return [c * vx + s * vy, -s * vx + c * vy];
}

export function constrainCrop(crop: Rect, wp: number, hp: number, deg: number): Rect {
  const w = clamp(crop.w, 0, 1);
  const h = clamp(crop.h, 0, 1);
  const x = clamp(crop.x, 0, 1 - w);
  const y = clamp(crop.y, 0, 1 - h);
  const cx = wp / 2;
  const cy = hp / 2;
  let rcx = (x + w / 2) * wp;
  let rcy = (y + h / 2) * hp;
  const rotC = (px: number, py: number): [number, number] => {
    const r = rot(deg, px - cx, py - cy);
    return [cx + r[0], cy + r[1]];
  };
  let a = rotC(rcx, rcy);
  if (a[0] < 0 || a[0] > wp || a[1] < 0 || a[1] > hp) {
    rcx = cx;
    rcy = cy;
  }
  a = rotC(rcx, rcy);
  let s = 1;
  for (const sx of [-1, 1]) {
    for (const sy of [-1, 1]) {
      const b = rot(deg, (sx * w * wp) / 2, (sy * h * hp) / 2);
      const axes: [number, number, number][] = [
        [a[0], b[0], wp],
        [a[1], b[1], hp],
      ];
      for (const [av, bv, l] of axes) {
        if (bv > 0) s = Math.min(s, (l - av) / bv);
        else if (bv < 0) s = Math.min(s, -av / bv);
      }
    }
  }
  s = clamp(s, 0, 1);
  const nw = s * w;
  const nh = s * h;
  return { x: rcx / wp - nw / 2, y: rcy / hp - nh / 2, w: nw, h: nh };
}

/** A constrained, unstraightened crop on the pixel grid of a wp×hp image (geometry.rs snap_crop). */
export function snapCrop(k: Rect, wp: number, hp: number): Rect {
  const w = clamp(Math.round(k.w * wp), 1, wp);
  const h = clamp(Math.round(k.h * hp), 1, hp);
  const x = clamp(Math.round(k.x * wp), 0, wp - w);
  const y = clamp(Math.round(k.y * hp), 0, hp - h);
  return { x: x / wp, y: y / hp, w: w / wp, h: h / hp };
}

export function geometry(r: Recipe, w: number, h: number): Geometry {
  const [wp, hp] = orientedSize(r.rotate, w, h);
  const theta = r.straighten;
  const sin = Math.sin(rad(theta));
  const cos = Math.cos(rad(theta));
  const cx = wp / 2;
  const cy = hp / 2;

  let outW: number;
  let outH: number;
  let tx: number;
  let ty: number;
  let crop: Rect | undefined;
  if (r.mode.type === "crop") {
    let k = constrainCrop(r.crop, wp, hp, theta);
    if (theta === 0) {
      // Unstraightened: whole pixels, so the render copies pixels instead of resampling them.
      k = snapCrop(k, wp, hp);
      outW = Math.round(k.w * wp);
      outH = Math.round(k.h * hp);
      tx = Math.round(k.x * wp);
      ty = Math.round(k.y * hp);
    } else {
      outW = Math.max(1, Math.round(k.w * wp));
      outH = Math.max(1, Math.round(k.h * hp));
      tx = k.x * wp;
      ty = k.y * hp;
    }
    crop = k;
  } else {
    const bw = wp * Math.abs(cos) + hp * Math.abs(sin);
    const bh = wp * Math.abs(sin) + hp * Math.abs(cos);
    const m = r.margin * Math.max(bw, bh);
    const iw = bw + 2 * m;
    const ih = bh + 2 * m;
    const a = r.aspect.type === "free" ? iw / ih : r.aspect.type === "original" ? wp / hp : r.aspect.w / r.aspect.h;
    const [cw, ch] = iw / ih >= a ? [iw, iw / a] : [ih * a, ih];
    outW = Math.max(1, Math.round(cw));
    outH = Math.max(1, Math.round(ch));
    // Whole-pixel offsets (truncating, as the integer division in geometry.rs).
    tx = Math.trunc((wp - outW) / 2);
    ty = Math.trunc((hp - outH) / 2);
  }

  // output -> q (oriented, pre-straighten) -> p' (oriented) -> source
  const t1: Matrix = [1, 0, tx, 0, 1, ty];
  const t2: Matrix = [cos, sin, cx - (cos * cx + sin * cy), -sin, cos, cy - (-sin * cx + cos * cy)];
  let m = compose(t2, t1);
  if (r.flipV) m = compose([1, 0, 0, 0, -1, hp], m);
  if (r.flipH) m = compose([-1, 0, wp, 0, 1, 0], m);
  if (r.rotate === 90) m = compose([0, 1, 0, -1, 0, h], m);
  else if (r.rotate === 180) m = compose([-1, 0, w, 0, -1, h], m);
  else if (r.rotate === 270) m = compose([0, -1, w, 1, 0, 0], m);
  return crop ? { width: outW, height: outH, matrix: m, crop } : { width: outW, height: outH, matrix: m };
}

/**
 * Map a recipe onto another image ("Apply to all marked"). `dstSize` is the target's post-EXIF
 * size. With a Ratio/Original aspect the frame keeps that aspect in target pixels, its center
 * keeps the same relative position and its width the same fraction of the target (shrunk if the
 * height would overflow); with Free aspect the relative rect is copied. Then constrained.
 * `_srcSize` is unused: the rule works on relative coordinates.
 */
export function applyToTarget(r: Recipe, _srcSize: [number, number], dstSize: [number, number]): Recipe {
  if (r.mode.type !== "crop") return { ...r, crop: { ...r.crop } };
  const [wp, hp] = orientedSize(r.rotate, dstSize[0], dstSize[1]);
  const c = r.crop;
  let crop: Rect = { ...c };
  if (r.aspect.type !== "free") {
    const a = r.aspect.type === "original" ? wp / hp : r.aspect.w / r.aspect.h;
    let w = c.w;
    let h = (w * wp) / (a * hp);
    if (h > 1) {
      h = 1;
      w = (a * hp) / wp;
    }
    crop = { x: c.x + c.w / 2 - w / 2, y: c.y + c.h / 2 - h / 2, w, h };
  }
  return { ...r, crop: constrainCrop(crop, wp, hp, r.straighten) };
}

/** Rotate what the user sees by 90° clockwise (+90) or counter-clockwise (−90); the same region stays selected. */
export function rotateBy(r: Recipe, deg: 90 | -90): Recipe {
  // rot90 ∘ flipH = flipV ∘ rot90 (and likewise for V), so with exactly one flip the stored
  // rotate turns the other way while the flips stay as they are.
  const dir = r.flipH !== r.flipV ? -1 : 1;
  const rotate = ((((r.rotate + deg * dir) % 360) + 360) % 360) as Recipe["rotate"];
  const { x, y, w, h } = r.crop;
  const crop: Rect = deg === 90 ? { x: 1 - y - h, y: x, w: h, h: w } : { x: y, y: 1 - x - w, w: h, h: w };
  const aspect = r.aspect.type === "ratio" ? { type: "ratio" as const, w: r.aspect.h, h: r.aspect.w } : r.aspect;
  return { ...r, rotate, crop, aspect };
}

/** Mirror what the user sees. Flips act in oriented space (after rotate), so no rotate change is needed. */
export function flip(r: Recipe, axis: "h" | "v"): Recipe {
  const { x, y, w, h } = r.crop;
  const straighten = r.straighten === 0 ? 0 : -r.straighten;
  return axis === "h"
    ? { ...r, flipH: !r.flipH, straighten, crop: { x: 1 - x - w, y, w, h } }
    : { ...r, flipV: !r.flipV, straighten, crop: { x, y: 1 - y - h, w, h } };
}

/**
 * Turn a locked ratio between portrait and landscape (3:2 <-> 2:3) about the frame's centre: the
 * frame keeps its pixel size with the sides swapped, shrunk to fit the image. `size` is the
 * post-EXIF source size. Free, Original and square aspects are returned unchanged.
 */
export function swapOrientation(r: Recipe, size: [number, number]): Recipe {
  if (r.aspect.type !== "ratio" || r.aspect.w === r.aspect.h) return r;
  const aspect = { type: "ratio" as const, w: r.aspect.h, h: r.aspect.w };
  if (r.mode.type !== "crop") return { ...r, aspect };
  const [wp, hp] = orientedSize(r.rotate, size[0], size[1]);
  const c = r.crop;
  const cx = c.x + c.w / 2;
  const cy = c.y + c.h / 2;
  // Swapped pixel size, as fractions of the other axis.
  let w = (c.h * hp) / wp;
  let h = (c.w * wp) / hp;
  const over = Math.max(w, h, 1);
  w /= over;
  h /= over;
  const crop = constrainCrop({ x: clamp(cx - w / 2, 0, 1 - w), y: clamp(cy - h / 2, 0, 1 - h), w, h }, wp, hp, r.straighten);
  return { ...r, aspect, crop };
}

/**
 * Straighten from a line drawn along a horizon (or an upright) on the preview: `dx`, `dy` in
 * screen pixels, `current` the straighten the preview shows. Positive straighten turns the picture
 * clockwise, so a line falling to the right by φ needs φ less. Lines steeper than 45° count as
 * uprights. The result is clamped to ±45° and rounded to 0.1°; null for a line too short to tell.
 */
export function levelStraighten(current: number, dx: number, dy: number): number | null {
  if (Math.hypot(dx, dy) < 8) return null;
  let phi = (Math.atan2(dy, dx) * 180) / Math.PI; // −180..180
  if (phi > 90) phi -= 180;
  else if (phi <= -90) phi += 180; // −90..90: the line's direction doesn't matter
  if (phi > 45) phi -= 90;
  else if (phi < -45) phi += 90; // an upright
  const next = clamp(current - phi, -45, 45);
  return Math.round(next * 10) / 10 || 0;
}
