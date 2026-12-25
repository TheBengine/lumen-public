import { describe, expect, test } from "vitest";
import vectors from "../../tests/shared/geometry-vectors.json";
import { constrainCrop, geometry, levelStraighten, snapCrop, swapOrientation } from "./geometry";
import { defaultRecipe, type Recipe } from "./recipe";

const recipeOf = (p: object): Recipe => ({ ...defaultRecipe(), ...p });

describe("shared vectors", () => {
  test("shared geometry vectors", () => {
    for (const row of vectors.geometry) {
      const g = geometry(recipeOf(row.recipe), row.source[0], row.source[1]);
      expect(g.width, `${row.name} width`).toBe(row.width);
      expect(g.height, `${row.name} height`).toBe(row.height);
      row.matrix.forEach((e, i) => expect(Math.abs(g.matrix[i] - e), `${row.name} m[${i}]`).toBeLessThan(1e-6));
      const c = (row as { crop?: Record<string, number> }).crop;
      if (c) {
        for (const k of ["x", "y", "w", "h"] as const) {
          expect(Math.abs(g.crop![k] - c[k]), `${row.name} crop.${k}`).toBeLessThan(1e-5);
        }
      }
    }
  });
});

test("constrain moves an outside center to the middle", () => {
  const k = constrainCrop({ x: 0, y: 0, w: 0.1, h: 0.1 }, 4000, 3000, 30);
  expect(k.x + k.w / 2).toBeCloseTo(0.5, 5);
  expect(k.y + k.h / 2).toBeCloseTo(0.5, 5);
});


describe("swapOrientation", () => {
  test("turns 3:2 into 2:3 about the frame centre, shrunk to fit", () => {
    const r = recipeOf({ aspect: { type: "ratio", w: 3, h: 2 }, crop: { x: 0.25, y: 0.25, w: 0.5, h: 0.5 } });
    // 4000x3000: the frame is 2000x1500 px; swapped 1500x2000 px fits (3000 high).
    const s = swapOrientation(r, [4000, 3000]);
    expect(s.aspect).toEqual({ type: "ratio", w: 2, h: 3 });
    expect(s.crop.w * 4000).toBeCloseTo(1500, 6);
    expect(s.crop.h * 3000).toBeCloseTo(2000, 6);
    expect(s.crop.x + s.crop.w / 2).toBeCloseTo(0.5, 9);
    expect(s.crop.y + s.crop.h / 2).toBeCloseTo(0.5, 9);
    // A full-width landscape frame becomes the tallest portrait frame that fits.
    const full = swapOrientation(recipeOf({ aspect: { type: "ratio", w: 4, h: 3 } }), [4000, 3000]);
    expect(full.crop.h).toBeCloseTo(1, 9);
    expect((full.crop.w * 4000) / (full.crop.h * 3000)).toBeCloseTo(3 / 4, 6);
  });
  test("leaves free, original and square alone", () => {
    for (const aspect of [{ type: "free" }, { type: "original" }, { type: "ratio", w: 1, h: 1 }] as const) {
      const r = recipeOf({ aspect });
      expect(swapOrientation(r, [400, 300])).toBe(r);
    }
  });
});

test("snapCrop keeps the crop inside the image on whole pixels", () => {
  const k = snapCrop({ x: 0.7499, y: 0, w: 0.2502, h: 1 }, 4001, 3000);
  expect(k.x * 4001 + k.w * 4001).toBeLessThanOrEqual(4001);
  expect(Number.isInteger(Math.round(k.x * 4001 * 1e6) / 1e6)).toBe(true);
  expect(snapCrop({ x: 0, y: 0, w: 0.00001, h: 0.00001 }, 100, 100)).toEqual({ x: 0, y: 0, w: 0.01, h: 0.01 });
});

describe("levelStraighten", () => {
  /** Output (display) position of source point (x, y) under recipe r: inverts the output→source matrix. */
  const toOutput = (r: Recipe, w: number, h: number, x: number, y: number) => {
    const [a, b, c, d, e, f] = geometry({ ...r, mode: { type: "fit" } }, w, h).matrix;
    const det = a * e - b * d;
    return [(e * (x - c) - b * (y - f)) / det, (-d * (x - c) + a * (y - f)) / det];
  };

  test("a tilted horizon drawn on the preview comes out level", () => {
    for (const [start, tilt] of [[0, 4], [0, -7.5], [3, 2], [-10, -20]]) {
      // A source line that shows at `tilt` degrees: take a horizontal one under straighten start+tilt.
      const show = recipeOf({ straighten: start });
      const src = recipeOf({ straighten: start + tilt });
      const [ax, ay] = toOutput(src, 4000, 3000, 1000, 1500);
      const [bx, by] = toOutput(src, 4000, 3000, 3000, 1500);
      // Under `show`, where do those output points sit? Map through src's inverse → source → show.
      const m = geometry({ ...src, mode: { type: "fit" } }, 4000, 3000).matrix;
      const s1 = [m[0] * ax + m[1] * ay + m[2], m[3] * ax + m[4] * ay + m[5]];
      const s2 = [m[0] * bx + m[1] * by + m[2], m[3] * bx + m[4] * by + m[5]];
      const [px, py] = toOutput(show, 4000, 3000, s1[0], s1[1]);
      const [qx, qy] = toOutput(show, 4000, 3000, s2[0], s2[1]);
      const next = levelStraighten(start, qx - px, qy - py)!;
      const [ux, uy] = toOutput(recipeOf({ straighten: next }), 4000, 3000, s1[0], s1[1]);
      const [vx, vy] = toOutput(recipeOf({ straighten: next }), 4000, 3000, s2[0], s2[1]);
      expect(Math.abs(Math.atan2(vy - uy, vx - ux))).toBeLessThan(0.002);
    }
  });

  test("direction does not matter, uprights count, short lines and the range", () => {
    expect(levelStraighten(0, 100, 10)).toBe(levelStraighten(0, -100, -10));
    // An upright leaning left at the top is the same tilt as a horizon rising to the right.
    expect(levelStraighten(0, 10, 100)).toBeCloseTo(levelStraighten(0, 100, -10)!, 6);
    expect(levelStraighten(0, 100, -10)).toBeGreaterThan(0);
    expect(levelStraighten(0, 0, 100)).toBe(0);
    expect(levelStraighten(0, 3, 2)).toBeNull();
    expect(levelStraighten(40, 100, -30)).toBe(45);
    expect(levelStraighten(0, 100, 0)).toBe(0);
  });
});
