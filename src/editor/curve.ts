// Tone curves: the same monotone cubic (Fritsch–Carlson) as src-tauri/src/edit/curve.rs, pinned
// by tests/shared/curve-vectors.json. Only small tables are built here (a 256-entry LUT for the
// preview and 64 points for drawing); the pixels are curved in GLSL and in Rust.

/** (input, output), both 0..1. */
export type Point = [number, number];

/** Empty means unchanged. */
export interface Curves {
  rgb: Point[];
  r: Point[];
  g: Point[];
  b: Point[];
}

export type Channel = keyof Curves;
export const CHANNELS: Channel[] = ["rgb", "r", "g", "b"];
export const MAX_POINTS = 16;
export const IDENTITY: Point[] = [
  [0, 0],
  [1, 1],
];

export const emptyCurves = (): Curves => ({ rgb: [], r: [], g: [], b: [] });

const identity = (c: Point[] | undefined) =>
  !c || c.length === 0 || (c.length === 2 && c[0][0] === 0 && c[0][1] === 0 && c[1][0] === 1 && c[1][1] === 1);

export const isIdentityCurves = (c: Curves | undefined) => !c || CHANNELS.every((k) => identity(c[k]));

export function sameCurves(a: Curves | undefined, b: Curves | undefined): boolean {
  if (a === b) return true;
  if (isIdentityCurves(a) && isIdentityCurves(b)) return true;
  if (!a || !b) return false;
  return CHANNELS.every((k) => a[k].length === b[k].length && a[k].every((p, i) => p[0] === b[k][i][0] && p[1] === b[k][i][1]));
}

/** The points of a channel to edit: an unchanged one is the diagonal. */
export const pointsOf = (c: Curves | undefined, ch: Channel): Point[] => (c && c[ch].length >= 2 ? c[ch] : IDENTITY);

/** The monotone cubic through `points` (identity when empty). */
export function spline(points: Point[]): (x: number) => number {
  const n = points.length;
  if (n === 0) return (x) => x;
  const xs = points.map((p) => p[0]);
  const ys = points.map((p) => p[1]);
  if (n === 1) return () => ys[0];
  const d = xs.slice(0, -1).map((x, k) => (ys[k + 1] - ys[k]) / (xs[k + 1] - x));
  const m = new Array<number>(n).fill(0);
  m[0] = d[0];
  m[n - 1] = d[n - 2];
  for (let k = 1; k < n - 1; k++) m[k] = d[k - 1] * d[k] <= 0 ? 0 : (d[k - 1] + d[k]) / 2;
  for (let k = 0; k < n - 1; k++) {
    if (d[k] === 0) {
      m[k] = 0;
      m[k + 1] = 0;
    } else {
      const a = m[k] / d[k];
      const b = m[k + 1] / d[k];
      const s = a * a + b * b;
      if (s > 9) {
        const t = 3 / Math.sqrt(s);
        m[k] = t * a * d[k];
        m[k + 1] = t * b * d[k];
      }
    }
  }
  return (x) => {
    if (x <= xs[0]) return ys[0];
    if (x >= xs[n - 1]) return ys[n - 1];
    let k = 0;
    while (k < n - 2 && x > xs[k + 1]) k++;
    const h = xs[k + 1] - xs[k];
    const t = (x - xs[k]) / h;
    const t2 = t * t;
    const t3 = t2 * t;
    const y = (2 * t3 - 3 * t2 + 1) * ys[k] + (t3 - 2 * t2 + t) * h * m[k] + (-2 * t3 + 3 * t2) * ys[k + 1] + (t3 - t2) * h * m[k + 1];
    return Math.min(1, Math.max(0, y));
  };
}

/** The preview's 256×1 RGBA lookup texture: channel(master(i / 255)) for R, G, B. */
export function curveLut(c: Curves): Uint8Array {
  const master = spline(c.rgb);
  const ch = [spline(c.r), spline(c.g), spline(c.b)];
  const out = new Uint8Array(256 * 4);
  for (let i = 0; i < 256; i++) {
    const v = master(i / 255);
    for (let k = 0; k < 3; k++) out[i * 4 + k] = Math.round(ch[k](v) * 255);
    out[i * 4 + 3] = 255;
  }
  return out;
}

/**
 * A point moved to (x, y): clamped to 0..1, the ends keep their input (0 and 1), the others stay
 * between their neighbours (1/100 apart).
 */
export function movePoint(points: Point[], i: number, x: number, y: number): Point[] {
  const gap = 0.01;
  const yy = Math.min(1, Math.max(0, y));
  const last = points.length - 1;
  const xx = i === 0 ? 0 : i === last ? 1 : Math.min(points[i + 1][0] - gap, Math.max(points[i - 1][0] + gap, x));
  return points.map((p, k) => (k === i ? [round4(xx), round4(yy)] : p));
}

/** Adds a point at input x (on the curve, or at y), keeping the order; null when full or too close. */
export function addPoint(points: Point[], x: number, y?: number): { points: Point[]; index: number } | null {
  if (points.length >= MAX_POINTS || x <= 0.01 || x >= 0.99) return null;
  if (points.some((p) => Math.abs(p[0] - x) < 0.02)) return null;
  const index = points.findIndex((p) => p[0] > x);
  const p: Point = [round4(x), round4(Math.min(1, Math.max(0, y ?? spline(points)(x))))];
  return { points: [...points.slice(0, index), p, ...points.slice(index)], index };
}

/** Removes a point (never an end). */
export const removePoint = (points: Point[], i: number): Point[] =>
  i <= 0 || i >= points.length - 1 ? points : points.filter((_, k) => k !== i);

/** `c` with channel `ch` set; a channel back on the diagonal is stored empty. */
export function withChannel(c: Curves | undefined, ch: Channel, points: Point[]): Curves {
  return { ...(c ?? emptyCurves()), [ch]: identity(points) ? [] : points };
}

const round4 = (v: number) => Math.round(v * 10000) / 10000;
