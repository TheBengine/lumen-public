import { expect, test } from "vitest";
import vectors from "../../tests/shared/adjust-vectors.json";
import {
  ADJUST_GLSL,
  adjustPixel,
  adjustUniforms,
  ENDS_RANGE,
  EXPOSURE_EV,
  IDENTITY_UNIFORMS,
  TEMP_STOPS,
  TINT_STOPS,
  TONE_RANGE,
  VIGNETTE_START,
  VIGNETTE_STOPS,
  vignetteGain,
  wbGains,
} from "./adjust";
import { adjustmentsOf, defaultRecipe, hasAdjustments, type Recipe } from "./recipe";

const recipeOf = (p: object): Recipe => ({ ...defaultRecipe(), ...p });

test("shared adjust vectors (the same rows adjust.rs checks)", () => {
  expect(vectors.adjust.length).toBeGreaterThanOrEqual(20);
  for (const row of vectors.adjust) {
    const got = adjustPixel(row.rgb as [number, number, number], recipeOf(row.recipe));
    got.forEach((v, i) => expect(Math.abs(v - row.out[i]), `${JSON.stringify(row.recipe)} ${row.rgb} ch${i}`).toBeLessThanOrEqual(1));
  }
  expect(vectors.constants).toEqual({
    exposureEv: EXPOSURE_EV,
    toneRange: TONE_RANGE,
    endsRange: ENDS_RANGE,
    tempStops: TEMP_STOPS,
    tintStops: TINT_STOPS,
    vignetteStops: VIGNETTE_STOPS,
    vignetteStart: VIGNETTE_START,
  });
  for (const row of vectors.vignette) expect(vignetteGain(row.q[0], row.q[1], row.amount)).toBeCloseTo(row.gain, 5);
  expect(ADJUST_GLSL).toContain("float vignette(vec2 q, float v)");
});

test("white balance gains keep white's luminance and leave black black", () => {
  for (const [t, n] of [[1, 0], [-1, 0.5], [0.3, -1]]) {
    const g = wbGains(t, n);
    expect(0.2126 * g[0] + 0.7152 * g[1] + 0.0722 * g[2]).toBeCloseTo(1, 12);
    expect(adjustPixel([0, 0, 0], recipeOf({ warmth: t, tint: n }))).toEqual([0, 0, 0]);
  }
});

test("uniforms pack the twelve values the shader reads", () => {
  const u = adjustUniforms(recipeOf({ exposure: 0.1, brightness: 0.2, contrast: 0.3, highlights: 0.4, shadows: 0.5, whites: 0.6, blacks: 0.7, saturation: 0.8, vibrance: 0.9 }));
  expect(Array.from(u.slice(0, 9)).map((v) => Math.round(v * 10) / 10)).toEqual([0.1, 0.2, 0.3, 0.4, 0.5, 0.6, 0.7, 0.8, 0.9]);
  expect(Array.from(IDENTITY_UNIFORMS)).toEqual([0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1]);
});

test("ADJUST_GLSL is built from the shared constants", () => {
  expect(ADJUST_GLSL).toContain("vec3 adjust(vec3 c, vec4 a0, vec4 a1, vec4 a2)");
  for (const k of ["0.2126", "0.7152", "0.0722", "exp2(2.0 * a0.x)", "0.25 * 6.75", "0.15 * a1.z", "pow((c + 0.055) / 1.055, 2.4)"]) {
    expect(ADJUST_GLSL).toContain(k);
  }
});

test("old stored recipes without the new fields read as unchanged light", () => {
  const old = { brightness: 0.2 } as Partial<Recipe>;
  const a = adjustmentsOf(old);
  expect(a.exposure).toBe(0);
  expect(a.brightness).toBe(0.2);
  expect(hasAdjustments(a)).toBe(true);
  expect(hasAdjustments(adjustmentsOf({}))).toBe(false);
});
