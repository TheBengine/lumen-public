import { describe, expect, it } from "vitest";
import { clampPan, naturalRatio, nextAspect, pannable, pictureBox, pictureFilter, zoomStep, NO_ADJUST } from "./picture";

const view = { w: 1600, h: 900 };
const hd = { w: 1920, h: 1080 };
const scope = { w: 1920, h: 800 };
const still = { x: 0, y: 0 };

describe("pictureBox", () => {
  it("fits the whole picture", () => {
    const b = pictureBox(view, scope, 1920 / 800, "fit", 1, still, 1)!;
    expect(b.width).toBe(1600);
    expect(b.height).toBeCloseTo(666.667);
    expect(b.left).toBe(0);
    expect(b.top).toBeCloseTo(116.667);
  });
  it("fills the view, cropping the bars", () => {
    const b = pictureBox(view, scope, 2.4, "fill", 1, still, 1)!;
    expect(b.height).toBeCloseTo(900);
    expect(b.width).toBeCloseTo(2160);
    expect(b.left).toBeCloseTo(-280);
  });
  it("shows one video pixel per device pixel at 1:1", () => {
    const b = pictureBox(view, hd, 16 / 9, "native", 1, still, 1.5)!;
    expect(b.width).toBeCloseTo(1280);
    expect(b.height).toBeCloseTo(720);
  });
  it("reshapes to a forced aspect", () => {
    const b = pictureBox(view, hd, 16 / 9, "4:3", 1, still, 1)!;
    expect(b.height).toBeCloseTo(900);
    expect(b.width).toBeCloseTo(1200);
  });
  it("zooms and pans within the overhang", () => {
    const b = pictureBox(view, hd, 16 / 9, "fit", 2, { x: 5000, y: -10 }, 1)!;
    expect(b.width).toBeCloseTo(3200);
    expect(b.left).toBeCloseTo(0);
    expect(b.top).toBeCloseTo(-450 - 10);
  });
  it("waits for the video size", () => {
    expect(pictureBox(view, { w: 0, h: 0 }, 1, "fit", 1, still, 1)).toBeNull();
  });
  it("knows when the picture can be dragged", () => {
    expect(pannable(view, pictureBox(view, hd, 16 / 9, "fit", 1, still, 1))).toBe(false);
    expect(pannable(view, pictureBox(view, hd, 16 / 9, "fit", 1.5, still, 1))).toBe(true);
  });
});

describe("picture helpers", () => {
  it("prefers the display aspect unless it is rotated", () => {
    expect(naturalRatio({ w: 720, h: 576 }, 16 / 9)).toBeCloseTo(16 / 9);
    expect(naturalRatio({ w: 1080, h: 1920 }, 16 / 9)).toBeCloseTo(9 / 16);
    expect(naturalRatio({ w: 1920, h: 1080 }, null)).toBeCloseTo(16 / 9);
  });
  it("clamps the pan", () => {
    expect(clampPan(view, { w: 1700, h: 800 }, { x: 100, y: 100 })).toEqual({ x: 50, y: 0 });
  });
  it("cycles the aspect modes", () => {
    expect(nextAspect("fit")).toBe("fill");
    expect(nextAspect("1.85:1")).toBe("fit");
  });
  it("builds the CSS filter", () => {
    expect(pictureFilter(NO_ADJUST)).toBe("");
    expect(pictureFilter({ brightness: 20, contrast: -50, saturation: 100 })).toBe("brightness(1.2) contrast(0.5) saturate(2)");
  });
  it("steps the zoom within 100-400 %", () => {
    expect(zoomStep(1, 1)).toBe(1.25);
    expect(zoomStep(1, -1)).toBe(1);
    expect(zoomStep(4, 1)).toBe(4);
  });
});
