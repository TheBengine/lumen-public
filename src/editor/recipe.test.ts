import { describe, expect, test } from "vitest";
import { applyToTarget, flip, geometry, orientedSize, rotateBy } from "./geometry";
import { defaultRecipe, isUnedited, SCALAR_KEYS, type Recipe } from "./recipe";

const R = (p: Partial<Recipe>): Recipe => ({ ...defaultRecipe(), ...p });
const near = (a: Record<string, number>, b: Record<string, number>) => {
  for (const k of ["x", "y", "w", "h"]) expect(a[k]).toBeCloseTo(b[k], 9);
};

/** Output position that shows source point (sx, sy), by inverting the geometry affine. */
function outputOf(rc: Recipe, sx: number, sy: number): [number, number] {
  const [a, b, c, d, e, f] = geometry(rc, 4000, 3000).matrix;
  const det = a * e - b * d;
  const dx = sx - c;
  const dy = sy - f;
  return [(e * dx - b * dy) / det, (-d * dx + a * dy) / det];
}

test("isUnedited and recipe key set", () => {
  expect(isUnedited(defaultRecipe())).toBe(true);
  expect(isUnedited(R({ rotate: 90 }))).toBe(false);
  expect(isUnedited(R({ brightness: 0.1 }))).toBe(false);
  expect(isUnedited(R({ mode: { type: "fit" } }))).toBe(false);
  expect(isUnedited(R({ shadows: -0.1 }))).toBe(false);
  expect(Object.keys(defaultRecipe()).sort()).toEqual([
    "aspect", "blacks", "brightness", "contrast", "crop", "curve", "exposure", "fill", "flipH", "flipV",
    "highlights", "margin", "mode", "rotate", "saturation", "shadows", "straighten", "tint",
    "vibrance", "vignette", "warmth", "whites",
  ]);
  // Every field is compared by sameRecipe: the scalar list plus aspect, mode, crop and fill.
  expect([...SCALAR_KEYS, "aspect", "mode", "crop", "fill", "curve"].sort()).toEqual(Object.keys(defaultRecipe()).sort());
});

test("applyToTarget keeps ratio aspect and relative center", () => {
  const r = R({ aspect: { type: "ratio", w: 1, h: 1 }, crop: { x: 0.5, y: 0.25, w: 0.375, h: 0.5 } });
  const out = applyToTarget(r, [4000, 3000], [3000, 4000]);
  near(out.crop as never, { x: 0.5, y: 0.5 - 0.28125 / 2, w: 0.375, h: 0.28125 });
  expect(out.crop.w * 3000).toBeCloseTo(out.crop.h * 4000, 6);
  expect(out.crop.x + out.crop.w / 2).toBeCloseTo(0.6875, 9);
  expect(out.crop.y + out.crop.h / 2).toBeCloseTo(0.5, 9);
});

test("applyToTarget Original uses the target's own shape; oversize height shrinks the frame", () => {
  const r = R({ aspect: { type: "original" }, crop: { x: 0.25, y: 0, w: 0.5, h: 1 } });
  const out = applyToTarget(r, [4000, 3000], [3000, 4000]);
  near(out.crop as never, { x: 0.25, y: 0.25, w: 0.5, h: 0.5 });
  const wide = R({ aspect: { type: "ratio", w: 4, h: 1 }, crop: { x: 0, y: 0, w: 1, h: 0.25 } });
  const o2 = applyToTarget(wide, [4000, 3000], [1000, 4000]);
  expect(o2.crop.w).toBeCloseTo(1, 9);
  expect((o2.crop.w * 1000) / (o2.crop.h * 4000)).toBeCloseTo(4, 9);
});

test("applyToTarget free aspect copies rect then constrains", () => {
  const r = R({ crop: { x: 0.1, y: 0.2, w: 0.5, h: 0.4 } });
  near(applyToTarget(r, [4000, 3000], [1000, 500]).crop as never, r.crop as never);
  const out = applyToTarget(R({ straighten: 10 }), [4000, 3000], [4000, 3000]);
  expect(out.crop.w).toBeCloseTo(0.822139, 5);
});

test("applyToTarget leaves fit mode crop alone and keeps adjustments", () => {
  const r = R({ mode: { type: "fit" }, brightness: 0.4, rotate: 90 });
  expect(applyToTarget(r, [1, 1], [2, 3])).toEqual(r);
});

describe("rotateBy", () => {
  test("rotateBy 90 keeps the selected region", () => {
    const out = rotateBy(R({ crop: { x: 0, y: 0, w: 0.5, h: 0.5 } }), 90);
    expect(out.rotate).toBe(90);
    near(out.crop as never, { x: 0.5, y: 0, w: 0.5, h: 0.5 });
  });

  test("-90 undoes +90, wraps, swaps ratio, keeps straighten", () => {
    const r = R({ crop: { x: 0.1, y: 0.2, w: 0.3, h: 0.4 }, straighten: 7, aspect: { type: "ratio", w: 4, h: 5 } });
    const a = rotateBy(r, 90);
    expect(a.aspect).toEqual({ type: "ratio", w: 5, h: 4 });
    expect(a.straighten).toBe(7);
    const back = rotateBy(a, -90);
    near(back.crop as never, r.crop as never);
    expect({ ...back, crop: r.crop }).toEqual(r);
    expect(rotateBy(r, -90).rotate).toBe(270);
  });

  test("with flipH the flips stay and the visible image still turns clockwise", () => {
    const out = rotateBy(R({ flipH: true }), 90);
    expect(out.flipH).toBe(true);
    expect(out.flipV).toBe(false);
    expect(out.rotate).toBe(270);
  });

  test("every rotate/flip combination turns the visible image 90 degrees clockwise", () => {
    for (const rotate of [0, 90, 180, 270] as const) {
      for (const flipH of [false, true]) {
        for (const flipV of [false, true]) {
          const r = R({ rotate, flipH, flipV });
          const [, hp] = orientedSize(rotate, 4000, 3000);
          const [x0, y0] = outputOf(r, 123, 456);
          const [x1, y1] = outputOf(rotateBy(r, 90), 123, 456);
          expect(x1).toBeCloseTo(hp - y0, 6);
          expect(y1).toBeCloseTo(x0, 6);
          const [x2, y2] = outputOf(rotateBy(r, -90), 123, 456);
          const [wp] = orientedSize(rotate, 4000, 3000);
          expect(x2).toBeCloseTo(y0, 6);
          expect(y2).toBeCloseTo(wp - x0, 6);
          expect(rotateBy(r, 90).flipH).toBe(flipH);
          expect(rotateBy(r, 90).flipV).toBe(flipV);
        }
      }
    }
  });
});

describe("flip", () => {
  test("h mirrors crop x and negates straighten", () => {
    const r = R({ crop: { x: 0.1, y: 0.2, w: 0.3, h: 0.4 }, straighten: 5 });
    const out = flip(r, "h");
    expect(out.flipH).toBe(true);
    expect(out.straighten).toBe(-5);
    near(out.crop as never, { x: 0.6, y: 0.2, w: 0.3, h: 0.4 });
    const back = flip(out, "h");
    near(back.crop as never, r.crop as never);
    expect(back.flipH).toBe(false);
    expect(back.straighten).toBe(5);
  });

  test("visible mirror on every rotation", () => {
    for (const rotate of [0, 90, 180, 270] as const) {
      const r = R({ rotate, flipV: true });
      const [wp, hp] = orientedSize(rotate, 4000, 3000);
      const [x0, y0] = outputOf(r, 321, 654);
      const [xh, yh] = outputOf(flip(r, "h"), 321, 654);
      expect(xh).toBeCloseTo(wp - x0, 6);
      expect(yh).toBeCloseTo(y0, 6);
      const [xv, yv] = outputOf(flip(r, "v"), 321, 654);
      expect(xv).toBeCloseTo(x0, 6);
      expect(yv).toBeCloseTo(hp - y0, 6);
    }
  });

  test("v mirrors crop y; zero straighten stays +0", () => {
    near(flip(R({ crop: { x: 0.1, y: 0.2, w: 0.3, h: 0.4 } }), "v").crop as never, { x: 0.1, y: 0.4, w: 0.3, h: 0.4 });
    expect(Object.is(flip(defaultRecipe(), "h").straighten, 0)).toBe(true);
  });
});
