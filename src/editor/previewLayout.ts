// Pure preview geometry: what the editor canvas shows and how the crop frame lines up with it.
import { geometry, orientedSize, type Geometry } from "./geometry";
import type { Recipe, Rect } from "./recipe";

export type Affine = number[];

/** Uniform scale + offset from a content space to container (CSS or device) pixels. */
export interface Layout {
  scale: number;
  offsetX: number;
  offsetY: number;
}

/**
 * What the preview draws, in its own pixels ("display pixels", full-res units).
 * Crop mode: the whole straightened oriented image (the crop is shown dimmed around, not cut).
 * Fit mode: the real output geometry (canvas with fill).
 */
export function displayGeometry(r: Recipe, w: number, h: number): Geometry {
  if (r.mode.type === "fit") return geometry(r, w, h);
  return geometry({ ...r, mode: { type: "fit" }, aspect: { type: "free" }, margin: 0 }, w, h);
}

/**
 * Where the oriented image's origin sits in a bw-wide display box: centred, on whole pixels
 * (geometry's Fit offset, `trunc((wp − bw) / 2)`, seen from the box).
 */
export const boxOffset = (wp: number, bw: number) => -Math.trunc((wp - bw) / 2);

/** Crop (fractions of W′×H′) → display pixels of a bw×bh display box centred on the image. */
export function cropToDisplay(crop: Rect, wp: number, hp: number, bw: number, bh: number): Rect {
  return {
    x: crop.x * wp + boxOffset(wp, bw),
    y: crop.y * hp + boxOffset(hp, bh),
    w: crop.w * wp,
    h: crop.h * hp,
  };
}

export function displayToCrop(rect: Rect, wp: number, hp: number, bw: number, bh: number): Rect {
  return {
    x: (rect.x - boxOffset(wp, bw)) / wp,
    y: (rect.y - boxOffset(hp, bh)) / hp,
    w: rect.w / wp,
    h: rect.h / hp,
  };
}

/** Contain a cw×ch content box in a containerW×containerH box, centred. */
export function fitBox(cw: number, ch: number, containerW: number, containerH: number): Layout {
  const scale = cw > 0 && ch > 0 ? Math.max(0, Math.min(containerW / cw, containerH / ch)) : 0;
  return { scale, offsetX: (containerW - cw * scale) / 2, offsetY: (containerH - ch * scale) / 2 };
}

/** The display-box layout re-based on oriented crop pixels (q-space), for the crop frame. */
export function frameLayout(box: Layout, bw: number, bh: number, wp: number, hp: number): Layout {
  return {
    scale: box.scale,
    offsetX: box.offsetX + boxOffset(wp, bw) * box.scale,
    offsetY: box.offsetY + boxOffset(hp, bh) * box.scale,
  };
}

export function applyAffine(m: Affine, x: number, y: number): [number, number] {
  return [m[0] * x + m[1] * y + m[2], m[3] * x + m[4] * y + m[5]];
}

/** outer ∘ inner (inner applied first). */
function compose(o: Affine, i: Affine): Affine {
  return [
    o[0] * i[0] + o[1] * i[3],
    o[0] * i[1] + o[1] * i[4],
    o[0] * i[2] + o[1] * i[5] + o[2],
    o[3] * i[0] + o[4] * i[3],
    o[3] * i[1] + o[4] * i[4],
    o[3] * i[2] + o[4] * i[5] + o[5],
  ];
}

/** [a, b, c, d, e, f] → GLSL mat3, column-major, so `u_matrix * vec3(x, y, 1)` = (sx, sy, 1). */
export function toMat3(m: Affine): Float32Array {
  return new Float32Array([m[0], m[3], 0, m[1], m[4], 0, m[2], m[5], 1]);
}

/**
 * Blur-fill framebuffer pixel → source pixel (render.rs `blur_fill`): the oriented image scaled
 * to cover the tw×th framebuffer, turned by the straighten angle about the centres.
 */
export function blurMatrix(r: Recipe, w: number, h: number, tw: number, th: number): Affine {
  const [wp, hp] = orientedSize(r.rotate, w, h);
  // Oriented → source: the plain orientation geometry (no straighten, full crop, offset 0).
  const orient = geometry(
    { ...r, straighten: 0, mode: { type: "crop" }, crop: { x: 0, y: 0, w: 1, h: 1 } },
    w,
    h,
  ).matrix;
  const s = Math.max(tw / wp, th / hp);
  const t = (r.straighten * Math.PI) / 180;
  const sin = Math.sin(t);
  const cos = Math.cos(t);
  const kx = tw / 2;
  const ky = th / 2;
  // p′ = c′ + R(k − centre) / s
  const toOriented: Affine = [
    cos / s,
    sin / s,
    wp / 2 - (cos * kx + sin * ky) / s,
    -sin / s,
    cos / s,
    hp / 2 - (-sin * kx + cos * ky) / s,
  ];
  return compose(orient, toOriented);
}

export const MAX_BLUR_RADIUS = 64;

/** One-sided normalised Gaussian taps [w0, w1, …, wr], r = min(ceil(3σ), 64). */
export function gaussianWeights(sigma: number): Float32Array {
  if (!(sigma > 0)) return new Float32Array([1]);
  const r = Math.min(MAX_BLUR_RADIUS, Math.ceil(3 * sigma));
  const w = new Float32Array(r + 1);
  let sum = 0;
  for (let i = 0; i <= r; i++) {
    w[i] = Math.exp(-(i * i) / (2 * sigma * sigma));
    sum += i === 0 ? w[i] : 2 * w[i];
  }
  for (let i = 0; i <= r; i++) w[i] /= sum;
  return w;
}
