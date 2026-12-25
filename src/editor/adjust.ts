// Light and colour adjustments: the same formulas as src-tauri/src/edit/adjust.rs (see its module
// doc), in TypeScript for tests and in GLSL for the preview. Pinned by tests/shared/adjust-vectors.json.
import { isIdentityCurves, spline, type Curves } from "./curve";
import type { Adjustments } from "./recipe";

/** Exposure ±1 is ±2 stops. */
export const EXPOSURE_EV = 2;
/** Highlights / shadows ±1 move their part of the tones by up to ±0.25. */
export const TONE_RANGE = 0.25;
/** Whites / blacks ±1 move the end points by ±0.15. */
export const ENDS_RANGE = 0.15;
/** Temperature ±1 is a red/blue gain of 2^±0.5 in linear light. */
export const TEMP_STOPS = 0.5;
/** Tint ±1 is a green gain of 2^∓0.35. */
export const TINT_STOPS = 0.35;
/** Vignette ±1 is ±1.5 stops at the output's corners, starting 0.35 of the way out. */
export const VIGNETTE_STOPS = 1.5;
export const VIGNETTE_START = 0.35;
const BUMP = 6.75;
const LUMA = [0.2126, 0.7152, 0.0722] as const;

const clamp01 = (v: number) => Math.min(1, Math.max(0, v));
export const srgbToLinear = (c: number) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);
export const linearToSrgb = (l: number) => (l <= 0.0031308 ? l * 12.92 : 1.055 * l ** (1 / 2.4) - 0.055);

/** White-balance gains (R, G, B), normalised so white keeps its luminance. */
export function wbGains(temperature: number, tint: number): [number, number, number] {
  const g = [2 ** (TEMP_STOPS * temperature), 2 ** (-TINT_STOPS * tint), 2 ** (-TEMP_STOPS * temperature)];
  const n = LUMA[0] * g[0] + LUMA[1] * g[1] + LUMA[2] * g[2];
  return [g[0] / n, g[1] / n, g[2] / n];
}

/** 8-bit in, 8-bit out; mirrors adjust.rs `adjust_pixel` (single clamp at the end, then the curves). */
export function adjustPixel(rgb: [number, number, number], r: Adjustments & { curve?: Curves }): [number, number, number] {
  const g = wbGains(r.warmth, r.tint);
  const linear = r.exposure !== 0 || r.warmth !== 0 || r.tint !== 0;
  let p = rgb.map((v, ch) => {
    let c = v / 255;
    if (linear) c = linearToSrgb(srgbToLinear(c) * 2 ** (EXPOSURE_EV * r.exposure) * g[ch]);
    c *= 2 ** r.brightness;
    return (c - 0.5) * (1 + r.contrast) + 0.5;
  });
  const luma = (q: number[]) => LUMA[0] * q[0] + LUMA[1] * q[1] + LUMA[2] * q[2];
  if (r.highlights !== 0 || r.shadows !== 0) {
    const l = clamp01(luma(p));
    const d = TONE_RANGE * (r.shadows * BUMP * l * (1 - l) * (1 - l) + r.highlights * BUMP * l * l * (1 - l));
    p = p.map((v) => v + d);
  }
  if (r.whites !== 0 || r.blacks !== 0) {
    const b = -ENDS_RANGE * r.blacks;
    const w = 1 - ENDS_RANGE * r.whites;
    p = p.map((v) => (v - b) / (w - b));
  }
  if (r.saturation !== 0 || r.vibrance !== 0) {
    const l = luma(p);
    const s = clamp01(Math.max(...p) - Math.min(...p));
    const k = (1 + r.saturation) * (1 + r.vibrance * (1 - s));
    p = p.map((v) => l + (v - l) * k);
  }
  if (r.curve && !isIdentityCurves(r.curve)) {
    const master = spline(r.curve.rgb);
    const ch = [spline(r.curve.r), spline(r.curve.g), spline(r.curve.b)];
    p = p.map((v, k) => ch[k](master(clamp01(v))));
  }
  return [Math.round(clamp01(p[0]) * 255), Math.round(clamp01(p[1]) * 255), Math.round(clamp01(p[2]) * 255)];
}

/** The vignette's gain at (qx, qy), fractions of the output; mirrors adjust.rs `vignette_gain`. */
export function vignetteGain(qx: number, qy: number, amount: number): number {
  const r = Math.hypot(qx - 0.5, qy - 0.5) * Math.SQRT2;
  const t = clamp01((r - VIGNETTE_START) / (1 - VIGNETTE_START));
  return 2 ** (VIGNETTE_STOPS * amount * t * t * (3 - 2 * t));
}

/**
 * The preview's `u_adjust[3]` uniform: (exposure, brightness, contrast, highlights),
 * (shadows, whites, blacks, saturation), (vibrance, gain R, gain G, gain B).
 */
export function adjustUniforms(r: Adjustments): Float32Array {
  const g = wbGains(r.warmth, r.tint);
  return new Float32Array([
    r.exposure, r.brightness, r.contrast, r.highlights,
    r.shadows, r.whites, r.blacks, r.saturation,
    r.vibrance, g[0], g[1], g[2],
  ]);
}

/** `adjustUniforms` of an unedited image (before/after shows this on the "before" side). */
export const IDENTITY_UNIFORMS = adjustUniforms({
  exposure: 0, brightness: 0, contrast: 0, highlights: 0, shadows: 0, whites: 0, blacks: 0, warmth: 0, tint: 0, vibrance: 0, saturation: 0, vignette: 0,
});

const f = (v: number) => (Number.isInteger(v) ? v.toFixed(1) : String(v));

/**
 * GLSL ES 3.00: `adjust(c, a0, a1, a2)` with c in 0..1 sRGB (unpremultiplied) and a0..a2 the
 * three vec4s of `adjustUniforms`. Built from the constants above, so it cannot drift from them.
 */
export const ADJUST_GLSL = `const vec3 LUMA = vec3(${LUMA.join(", ")});
float s2l(float c) { return c <= 0.04045 ? c / 12.92 : pow((c + 0.055) / 1.055, 2.4); }
float l2s(float l) { return l <= 0.0031308 ? l * 12.92 : 1.055 * pow(l, 1.0 / 2.4) - 0.055; }
vec3 adjust(vec3 c, vec4 a0, vec4 a1, vec4 a2) {
  vec3 lin = vec3(s2l(c.r), s2l(c.g), s2l(c.b)) * exp2(${f(EXPOSURE_EV)} * a0.x) * a2.yzw;
  c = vec3(l2s(max(lin.r, 0.0)), l2s(max(lin.g, 0.0)), l2s(max(lin.b, 0.0)));
  c = c * exp2(a0.y);
  c = (c - 0.5) * (1.0 + a0.z) + 0.5;
  float l = clamp(dot(c, LUMA), 0.0, 1.0);
  c += ${f(TONE_RANGE)} * ${f(BUMP)} * (a1.x * l * (1.0 - l) * (1.0 - l) + a0.w * l * l * (1.0 - l));
  float b = -${f(ENDS_RANGE)} * a1.z;
  float w = 1.0 - ${f(ENDS_RANGE)} * a1.y;
  c = (c - b) / (w - b);
  l = dot(c, LUMA);
  float s = clamp(max(c.r, max(c.g, c.b)) - min(c.r, min(c.g, c.b)), 0.0, 1.0);
  c = vec3(l) + (c - vec3(l)) * ((1.0 + a1.w) * (1.0 + a2.x * (1.0 - s)));
  return clamp(c, 0.0, 1.0);
}
// q: the place in the output (0..1 each way), v: the vignette amount.
float vignette(vec2 q, float v) {
  float r = length(q - 0.5) * 1.41421356;
  float t = clamp((r - ${f(VIGNETTE_START)}) / (1.0 - ${f(VIGNETTE_START)}), 0.0, 1.0);
  return exp2(${f(VIGNETTE_STOPS)} * v * t * t * (3.0 - 2.0 * t));
}
`;
