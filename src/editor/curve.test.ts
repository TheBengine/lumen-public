import { describe, expect, test } from "vitest";
import vectors from "../../tests/shared/curve-vectors.json";
import { adjustPixel } from "./adjust";
import { addPoint, curveLut, emptyCurves, isIdentityCurves, movePoint, removePoint, sameCurves, spline, withChannel, type Point } from "./curve";
import { defaultRecipe, hasAdjustments, isUnedited, lightOf, mergePart } from "./recipe";
import { sameRecipe } from "./session";

test("shared curve vectors (the same rows curve.rs checks)", () => {
  expect(vectors.curves.length).toBeGreaterThanOrEqual(6);
  for (const row of vectors.curves) {
    const f = spline(row.points as Point[]);
    row.x.forEach((x, i) => expect(f(x), `${JSON.stringify(row.points)} at ${x}`).toBeCloseTo(row.y[i], 6));
  }
});

test("the lookup applies the master curve, then each channel's", () => {
  const lut = curveLut({ rgb: [[0, 0.2], [1, 1]], r: [[0, 0], [1, 0.5]], g: [], b: [] });
  expect([lut[0], lut[1], lut[2], lut[3]]).toEqual([26, 51, 51, 255]);
  expect([lut[255 * 4], lut[255 * 4 + 1]]).toEqual([128, 255]);
  const id = curveLut(emptyCurves());
  for (let i = 0; i < 256; i++) expect(id[i * 4]).toBe(i);
});

describe("editing points", () => {
  const pts: Point[] = [
    [0, 0],
    [0.5, 0.5],
    [1, 1],
  ];
  test("ends keep their input, inner points stay between their neighbours", () => {
    expect(movePoint(pts, 0, 0.3, 0.2)).toEqual([[0, 0.2], [0.5, 0.5], [1, 1]]);
    expect(movePoint(pts, 2, 0.1, 1.4)[2]).toEqual([1, 1]);
    expect(movePoint(pts, 1, -1, 0.7)[1]).toEqual([0.01, 0.7]);
    expect(movePoint(pts, 1, 2, -1)[1]).toEqual([0.99, 0]);
  });
  test("add on the curve, in order; not too close, not past 16; remove never an end", () => {
    const a = addPoint(pts, 0.25)!;
    expect(a.index).toBe(1);
    expect(a.points[1]).toEqual([0.25, 0.25]);
    expect(addPoint(pts, 0.51)).toBeNull();
    expect(addPoint(pts, 0.005)).toBeNull();
    const full = Array.from({ length: 16 }, (_, i) => [i / 15, i / 15] as Point);
    expect(addPoint(full, 0.53)).toBeNull();
    expect(removePoint(pts, 1)).toEqual([[0, 0], [1, 1]]);
    expect(removePoint(pts, 0)).toBe(pts);
    expect(removePoint(pts, 2)).toBe(pts);
  });
  test("a channel back on the diagonal is stored empty", () => {
    const c = withChannel(undefined, "g", [[0, 0], [1, 1]]);
    expect(c.g).toEqual([]);
    expect(isIdentityCurves(c)).toBe(true);
    expect(withChannel(c, "r", pts).r).toEqual(pts);
  });
});

test("curves count as light and color: edited, compared, pasted", () => {
  const curved = { ...defaultRecipe(), curve: { ...emptyCurves(), rgb: [[0, 0], [0.5, 0.6], [1, 1]] as Point[] } };
  expect(hasAdjustments(curved)).toBe(true);
  expect(isUnedited(curved)).toBe(false);
  expect(sameRecipe(curved, defaultRecipe())).toBe(false);
  expect(sameRecipe(curved, { ...curved, curve: { ...curved.curve, rgb: [[0, 0], [0.5, 0.6], [1, 1]] } })).toBe(true);
  // An identity curve and an empty one are the same.
  expect(sameCurves({ ...emptyCurves(), r: [[0, 0], [1, 1]] }, emptyCurves())).toBe(true);
  const target = { ...defaultRecipe(), rotate: 90 as const };
  expect(mergePart(target, curved, "light").curve).toEqual(curved.curve);
  expect(mergePart(curved, target, "crop").curve).toEqual(curved.curve);
  expect(lightOf({}).curve).toEqual(emptyCurves());
  // As adjust.rs: the curves after the sliders (its test checks the same pixels).
  const mid = adjustPixel([128, 128, 128], curved);
  expect(mid[0]).toBeGreaterThan(150);
  expect(mid[0]).toBe(mid[2]);
  const blue = { ...defaultRecipe(), curve: { ...emptyCurves(), b: [[0, 0.1], [1, 0.9]] as Point[] } };
  expect(adjustPixel([0, 0, 0], blue)[2]).toBe(26);
  expect(adjustPixel([255, 255, 255], blue)).toEqual([255, 255, 230]);
});
