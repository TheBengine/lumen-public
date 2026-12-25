import { describe, expect, test } from "vitest";
import { FIT, panBy, placeView, stepScale, viewScale, zoomAt, zoomLabel, type Stage } from "./zoom";

// A 6000×4000 picture on a 1200×800 CSS-px stage at 150 % Windows scaling.
const st: Stage = { dw: 6000, dh: 4000, cssW: 1200, cssH: 800, dpr: 1.5 };

describe("placeView", () => {
  test("fit is the contained box; 100 % is one picture pixel per device pixel", () => {
    expect(placeView(FIT, st)).toEqual({ scale: 0.2, offsetX: 0, offsetY: 0 });
    expect(viewScale(FIT, st)).toBeCloseTo(0.3, 9);
    const p = placeView({ scale: 1, cx: 0.5, cy: 0.5 }, st);
    expect(p.scale).toBeCloseTo(1 / 1.5, 9);
    // Centred: the picture's middle at the stage's middle.
    expect(p.offsetX + 3000 * p.scale).toBeCloseTo(600, 6);
    expect(p.offsetY + 2000 * p.scale).toBeCloseTo(400, 6);
  });

  test("the picture keeps covering the stage at the edges; a small one stays centred", () => {
    const corner = placeView({ scale: 1, cx: 0, cy: 0 }, st);
    expect([corner.offsetX, corner.offsetY]).toEqual([0, 0]);
    const far = placeView({ scale: 1, cx: 1, cy: 1 }, st);
    expect(far.offsetX).toBeCloseTo(1200 - 4000, 6);
    expect(far.offsetY).toBeCloseTo(800 - 4000 * (2 / 3), 6);
    const small = placeView({ scale: 0.25, cx: 0, cy: 0 }, { ...st, dpr: 1, dw: 2000, dh: 1000 });
    expect(small).toEqual({ scale: 0.25, offsetX: 350, offsetY: 275 });
  });
});

describe("zoomAt and panBy", () => {
  test("the point under the pointer stays put", () => {
    const at = [300, 200] as const;
    const before = placeView(FIT, st);
    const u = [(at[0] - before.offsetX) / before.scale, (at[1] - before.offsetY) / before.scale];
    const v = zoomAt(FIT, 1, at[0], at[1], st);
    const after = placeView(v, st);
    expect(after.offsetX + u[0] * after.scale).toBeCloseTo(at[0], 6);
    expect(after.offsetY + u[1] * after.scale).toBeCloseTo(at[1], 6);
    expect(v.scale).toBe(1);
  });

  test("near a corner the view is clamped (no empty margin)", () => {
    const v = zoomAt(FIT, 2, 0, 0, st);
    const p = placeView(v, st);
    expect(p.offsetX).toBeCloseTo(0, 9);
    expect(p.offsetY).toBeCloseTo(0, 9);
    expect([v.cx, v.cy].map((c) => c > 0)).toEqual([true, true]);
  });

  test("at or below the fit scale it fits, and the zoom stops at 800 %", () => {
    expect(zoomAt({ scale: 1, cx: 0.2, cy: 0.2 }, 0.3, 10, 10, st)).toEqual(FIT);
    expect(zoomAt(FIT, null, 10, 10, st)).toEqual(FIT);
    expect(zoomAt(FIT, 50, 600, 400, st).scale).toBe(8);
  });

  test("panning moves the picture and stops at its edges; a fitted view stays", () => {
    const v = { scale: 1, cx: 0.5, cy: 0.5 };
    const p0 = placeView(v, st);
    const moved = placeView(panBy(v, -100, 50, st), st);
    expect(moved.offsetX - p0.offsetX).toBeCloseTo(-100, 6);
    expect(moved.offsetY - p0.offsetY).toBeCloseTo(50, 6);
    const pinned = panBy(v, 1e6, 1e6, st);
    expect([pinned.cx, pinned.cy].map((c) => Math.round(c * 1e6) / 1e6)).toEqual([0.15, 0.15]);
    expect(panBy(FIT, 10, 10, st)).toBe(FIT);
  });
});

test("Ctrl + / − steps and the label", () => {
  expect(stepScale(0.3, 0.3, 1)).toBe(0.5);
  expect(stepScale(0.5, 0.3, -1)).toBeNull(); // 0.25 is below fit
  expect(stepScale(1, 0.1, -1)).toBe(0.5);
  expect(stepScale(1.3, 0.1, 1)).toBe(2);
  expect(stepScale(8, 0.1, 1)).toBe(8);
  expect(stepScale(0.25, 0.1, -1)).toBeNull();
  expect(zoomLabel(1)).toBe("100 %");
  expect(zoomLabel(0.333)).toBe("33 %");
});
