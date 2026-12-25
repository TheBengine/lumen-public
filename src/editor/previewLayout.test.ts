import { describe, expect, test } from "vitest";
import { geometry } from "./geometry";
import {
  applyAffine,
  blurMatrix,
  cropToDisplay,
  displayGeometry,
  displayToCrop,
  fitBox,
  frameLayout,
  gaussianWeights,
  toMat3,
} from "./previewLayout";
import { defaultRecipe, type Recipe, type Rect } from "./recipe";

const recipeOf = (p: Partial<Recipe>): Recipe => ({ ...defaultRecipe(), ...p });

function expectRect(got: Rect, want: Rect, digits = 6) {
  for (const k of ["x", "y", "w", "h"] as const) expect(got[k], k).toBeCloseTo(want[k], digits);
}

describe("displayGeometry", () => {
  test("crop mode shows the whole straightened oriented image", () => {
    const r = recipeOf({ straighten: 10, crop: { x: 0.25, y: 0.5, w: 0.5, h: 0.5 }, aspect: { type: "ratio", w: 1, h: 1 } });
    const d = displayGeometry(r, 4000, 3000);
    const want = geometry({ ...r, mode: { type: "fit" }, aspect: { type: "free" }, margin: 0 }, 4000, 3000);
    expect(d).toEqual(want);
    expect(d.width).toBe(4460);
    expect(d.height).toBe(3649);
  });

  test("crop mode ignores the margin; fit mode is the real output", () => {
    const r = recipeOf({ margin: 0.1 });
    expect(displayGeometry(r, 4000, 3000).width).toBe(4000);
    const fit = recipeOf({ mode: { type: "fit" }, aspect: { type: "ratio", w: 16, h: 9 }, margin: 0.1 });
    expect(displayGeometry(fit, 3000, 4000)).toEqual(geometry(fit, 3000, 4000));
  });
});

describe("crop <-> display", () => {
  test("straighten 0 maps 1:1", () => {
    const crop = { x: 0.25, y: 0.5, w: 0.5, h: 0.5 };
    expectRect(cropToDisplay(crop, 4000, 3000, 4000, 3000), { x: 1000, y: 1500, w: 2000, h: 1500 });
    expectRect(displayToCrop({ x: 1000, y: 1500, w: 2000, h: 1500 }, 4000, 3000, 4000, 3000), crop);
  });

  test("straighten 10 centres the full crop in the larger display box", () => {
    const d = displayGeometry(recipeOf({ straighten: 10 }), 4000, 3000);
    const r = cropToDisplay({ x: 0, y: 0, w: 1, h: 1 }, 4000, 3000, d.width, d.height);
    // Centred on whole pixels: 649 px of slack puts 324 above.
    expectRect(r, { x: 230, y: 324, w: 4000, h: 3000 });
    expect(Math.abs(r.x + r.w / 2 - d.width / 2)).toBeLessThanOrEqual(0.5);
    expect(Math.abs(r.y + r.h / 2 - d.height / 2)).toBeLessThanOrEqual(0.5);
  });

  test("the display matrix sends a crop point to the same source point as the output matrix", () => {
    const r = recipeOf({ rotate: 90, flipH: true, straighten: -7, crop: { x: 0.1, y: 0.2, w: 0.5, h: 0.6 } });
    const out = geometry(r, 4000, 3000);
    const d = displayGeometry(r, 4000, 3000);
    const k = out.crop!;
    const disp = cropToDisplay(k, 3000, 4000, d.width, d.height);
    for (const [fx, fy] of [[0, 0], [1, 0], [0.3, 0.8]]) {
      const a = applyAffine(out.matrix, fx * k.w * 3000, fy * k.h * 4000);
      const b = applyAffine(d.matrix, disp.x + fx * disp.w, disp.y + fy * disp.h);
      expect(b[0]).toBeCloseTo(a[0], 6);
      expect(b[1]).toBeCloseTo(a[1], 6);
    }
  });

  test("display -> crop inverts crop -> display", () => {
    const c = { x: 0.11, y: 0.07, w: 0.62, h: 0.4 };
    expectRect(displayToCrop(cropToDisplay(c, 3000, 4000, 3600, 4400), 3000, 4000, 3600, 4400), c, 9);
  });
});

describe("layout", () => {
  test("fitBox centres and scales to contain", () => {
    expect(fitBox(4000, 3000, 800, 800)).toEqual({ scale: 0.2, offsetX: 0, offsetY: 100 });
    expect(fitBox(1000, 2000, 800, 500)).toEqual({ scale: 0.25, offsetX: 275, offsetY: 0 });
    expect(fitBox(100, 100, 0, 0).scale).toBe(0);
  });

  test("frameLayout maps oriented crop pixels to container pixels", () => {
    const box = fitBox(4460, 3649, 892, 900);
    const f = frameLayout(box, 4460, 3649, 4000, 3000);
    expect(f.scale).toBe(box.scale);
    expect(f.offsetX).toBeCloseTo(box.offsetX + 230 * box.scale, 9);
    expect(f.offsetY).toBeCloseTo(box.offsetY + 324 * box.scale, 9);
  });
});

describe("gl helpers", () => {
  test("toMat3 packs the affine column-major", () => {
    expect(toMat3([1, 2, 3, 4, 5, 6])).toEqual(new Float32Array([1, 4, 0, 2, 5, 0, 3, 6, 1]));
  });

  test("blurMatrix covers the canvas with the oriented image about the centre", () => {
    // 4000×3000 onto a 500×375 framebuffer: cover scale 1/8, corners meet corners.
    const m = blurMatrix(recipeOf({}), 4000, 3000, 500, 375);
    expect(applyAffine(m, 0, 0)).toEqual([0, 0]);
    const br = applyAffine(m, 500, 375);
    expect(br[0]).toBeCloseTo(4000, 6);
    expect(br[1]).toBeCloseTo(3000, 6);
    // A wide canvas crops the top and bottom (cover), centre stays centre.
    const wide = blurMatrix(recipeOf({}), 4000, 3000, 800, 300);
    const c = applyAffine(wide, 400, 150);
    expect(c[0]).toBeCloseTo(2000, 6);
    expect(c[1]).toBeCloseTo(1500, 6);
    expect(applyAffine(wide, 0, 150)[0]).toBeCloseTo(0, 6);
    // Rotated 90: the framebuffer's top-left is the source's bottom-left.
    const rot = blurMatrix(recipeOf({ rotate: 90 }), 4000, 3000, 375, 500);
    const tl = applyAffine(rot, 0, 0);
    expect(tl[0]).toBeCloseTo(0, 6);
    expect(tl[1]).toBeCloseTo(3000, 6);
    // Straightened: the centre is fixed.
    const s = applyAffine(blurMatrix(recipeOf({ straighten: 20 }), 4000, 3000, 400, 400), 200, 200);
    expect(s[0]).toBeCloseTo(2000, 6);
    expect(s[1]).toBeCloseTo(1500, 6);
  });

  test("gaussianWeights are normalised and decreasing", () => {
    const w = gaussianWeights(4);
    expect(w.length).toBe(13); // radius ceil(3σ) + centre tap
    const sum = w[0] + 2 * w.slice(1).reduce((a, b) => a + b, 0);
    expect(sum).toBeCloseTo(1, 6);
    for (let i = 1; i < w.length; i++) expect(w[i]).toBeLessThan(w[i - 1]);
    expect(gaussianWeights(1000).length).toBe(65); // capped radius
    expect(gaussianWeights(0)).toEqual(new Float32Array([1]));
  });
});
