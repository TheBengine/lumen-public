import { describe, expect, it } from "vitest";
import {
  clampPan,
  fitScale,
  initialZoom,
  isPixelated,
  maxScale,
  panBy,
  rotatedSize,
  snapToPixels,
  stepScale,
  toggleTarget,
  wheelIntent,
  wheelScale,
  zoomAt,
  zoomPercent,
} from "./zoom";

const view = { w: 1000, h: 500 };

describe("fitScale", () => {
  it("fits the limiting edge", () => {
    expect(fitScale(view, { w: 4000, h: 1000 }, 1)).toBeCloseTo(0.25);
    expect(fitScale(view, { w: 1000, h: 2000 }, 1)).toBeCloseTo(0.25);
  });
  it("enlarges a small image to fill the view", () => {
    expect(fitScale(view, { w: 100, h: 100 }, 1)).toBe(5);
    expect(fitScale(view, { w: 100, h: 100 }, 0.5)).toBe(5);
  });
  it("is safe for empty sizes", () => {
    expect(fitScale({ w: 0, h: 0 }, { w: 100, h: 100 }, 1)).toBeGreaterThan(0);
    expect(fitScale(view, { w: 0, h: 0 }, 1)).toBe(1);
  });
});

describe("maxScale", () => {
  it("is 32x actual pixels, never below fit", () => {
    expect(maxScale(0.25, 1)).toBe(32);
    expect(maxScale(0.25, 0.5)).toBe(16);
    expect(maxScale(40, 1)).toBe(40);
  });
});

describe("clampPan", () => {
  const nat = { w: 2000, h: 1000 };
  it("centres an axis that fits", () => {
    expect(clampPan({ scale: 0.4, x: 50, y: 70 }, view, nat)).toEqual({ scale: 0.4, x: 0, y: 0 });
  });
  it("limits pan to the overflow", () => {
    // 2000*1 = 2000 wide in a 1000 view -> |x| <= 500; 1000 tall in 500 -> |y| <= 250
    expect(clampPan({ scale: 1, x: 900, y: -900 }, view, nat)).toEqual({ scale: 1, x: 500, y: -250 });
  });
});

describe("zoomAt", () => {
  const nat = { w: 2000, h: 1000 };
  const limits = { fit: 0.5, max: 8 };
  it("keeps the point under the cursor fixed", () => {
    const before = { scale: 1, x: 0, y: 0 };
    const cursor = { x: 200, y: 100 };
    const after = zoomAt(before, 2, cursor, limits, view, nat);
    expect(after.scale).toBe(2);
    // image point under cursor: (c - t) / s must be equal before and after
    expect((cursor.x - after.x) / after.scale).toBeCloseTo((cursor.x - before.x) / before.scale);
    expect((cursor.y - after.y) / after.scale).toBeCloseTo((cursor.y - before.y) / before.scale);
  });
  it("clamps between fit and max", () => {
    expect(zoomAt({ scale: 1, x: 0, y: 0 }, 100, { x: 0, y: 0 }, limits, view, nat).scale).toBe(8);
    expect(zoomAt({ scale: 1, x: 0, y: 0 }, 0.01, { x: 0, y: 0 }, limits, view, nat).scale).toBe(0.5);
  });
});

describe("toggleTarget", () => {
  it("goes to 100% from fit", () => {
    expect(toggleTarget(0.25, 0.25, 1, 8)).toBe(1);
  });
  it("goes back to fit from anything else", () => {
    expect(toggleTarget(1, 0.25, 1, 8)).toBe(0.25);
    expect(toggleTarget(3, 0.25, 1, 8)).toBe(0.25);
  });
  it("doubles when fit already is 100%", () => {
    expect(toggleTarget(1, 1, 1, 8)).toBe(2);
  });
});

describe("fit modes", () => {
  it("shrink never enlarges", () => {
    expect(fitScale(view, { w: 100, h: 100 }, 1, "shrink")).toBe(1);
    expect(fitScale(view, { w: 100, h: 100 }, 0.5, "shrink")).toBe(0.5);
    expect(fitScale(view, { w: 4000, h: 1000 }, 1, "shrink")).toBeCloseTo(0.25);
  });
  it("tall images open at the window's width, top first", () => {
    const tall = { w: 1000, h: 8000 };
    const z = initialZoom(view, tall, 1, "fill")!;
    expect(z.scale).toBe(1);
    // Top edge at the view's top: centre offset = half the overflow.
    expect(z.y).toBe((8000 - 500) / 2);
    expect(initialZoom(view, { w: 1000, h: 1000 }, 1, "fill")).toBeNull();
    // A narrow tall image is not enlarged in shrink mode.
    expect(initialZoom(view, { w: 500, h: 8000 }, 1, "shrink")!.scale).toBe(1);
    expect(initialZoom(view, { w: 50, h: 160 }, 1, "shrink")).toBeNull();
  });
});

describe("keyboard and wheel zoom", () => {
  const limits = { fit: 0.3, max: 32 };
  it("steps through the stops, fit included", () => {
    expect(stepScale(0.3, 1, limits, 1)).toBeCloseTo(1 / 3);
    expect(stepScale(1, 1, limits, 1)).toBe(1.5);
    expect(stepScale(1, -1, limits, 1)).toBeCloseTo(2 / 3);
    expect(stepScale(0.4, -1, limits, 1)).toBeCloseTo(1 / 3);
    expect(stepScale(1 / 3, -1, limits, 1)).toBe(0.3);
    expect(stepScale(0.3, -1, limits, 1)).toBe(0.3);
    expect(stepScale(32, 1, limits, 1)).toBe(32);
    // HiDPI: 100 % is a scale of 0.5.
    expect(stepScale(0.4, 1, { fit: 0.2, max: 16 }, 0.5)).toBe(0.5);
  });
  it("the wheel stops on 100 % once", () => {
    expect(wheelScale(0.9, -100, 1)).toBe(1);
    expect(wheelScale(1, -100, 1)).toBeGreaterThan(1);
    expect(wheelScale(1.2, 100, 1)).toBe(1);
    expect(wheelScale(2, -100, 1)).toBeGreaterThan(2);
  });
  it("tells a touchpad pan from a mouse wheel zoom", () => {
    const wheel = { deltaX: 0, deltaY: 100, deltaMode: 0, ctrlKey: false };
    expect(wheelIntent(wheel, true)).toBe("zoom");
    expect(wheelIntent({ ...wheel, deltaY: 12.5 }, true)).toBe("pan");
    expect(wheelIntent({ ...wheel, deltaX: 30 }, true)).toBe("pan");
    expect(wheelIntent({ ...wheel, deltaY: 12.5, ctrlKey: true }, true)).toBe("zoom");
    expect(wheelIntent({ ...wheel, deltaY: 12.5 }, false)).toBe("zoom");
    expect(wheelIntent({ ...wheel, deltaMode: 1, deltaY: 3 }, true)).toBe("zoom");
    expect(wheelIntent(wheel, false, true)).toBe("pan");
  });
  it("pans within the overflow", () => {
    const nat = { w: 2000, h: 1000 };
    expect(panBy({ scale: 1, x: 0, y: 0 }, 100, -900, view, nat)).toEqual({ scale: 1, x: 100, y: -250 });
  });
});

describe("crisp pixels", () => {
  it("snaps a whole-number zoom to device pixels", () => {
    const nat = { w: 1001, h: 501 };
    const z = snapToPixels({ scale: 1, x: 0.3, y: 0 }, view, nat, 1);
    // Left edge = 500 + x - 500.5 must be a whole pixel.
    expect((500 + z.x - 500.5) % 1).toBeCloseTo(0);
    expect((250 + z.y - 250.5) % 1).toBeCloseTo(0);
    const hidpi = snapToPixels({ scale: 1, x: 0.1, y: 0 }, view, nat, 1.5);
    expect(hidpi.x).toBe(0.1); // 1.5 device px per image px: not a whole number, left alone
    const z2 = snapToPixels({ scale: 1, x: 0.1, y: 0.2 }, view, { w: 1000, h: 500 }, 2);
    expect(((500 + z2.x - 500) * 2) % 1).toBeCloseTo(0);
  });
  it("is pixelated from 200 %", () => {
    expect(isPixelated(1, 2)).toBe(true);
    expect(isPixelated(1.5, 1)).toBe(false);
    expect(isPixelated(2, 1)).toBe(true);
  });
  it("words the zoom", () => {
    expect(zoomPercent(0.5, 2)).toBe("100 %");
    expect(zoomPercent(0.0456, 1)).toBe("4.6 %");
    expect(zoomPercent(0.333, 1)).toBe("33 %");
  });
  it("rotation swaps the shown size", () => {
    expect(rotatedSize({ w: 3, h: 2 }, 1)).toEqual({ w: 2, h: 3 });
    expect(rotatedSize({ w: 3, h: 2 }, 2)).toEqual({ w: 3, h: 2 });
  });
});
