import { describe, expect, it } from "vitest";
import { clampLinked, LINKED_FIT, panLinked, placement, zoomLinkedAt } from "./compareZoom";

const view = { w: 600, h: 400 };
const big = { w: 6000, h: 4000 };
const small = { w: 1500, h: 1000 };

describe("linked zoom", () => {
  it("fits both pictures at k = 1, centred", () => {
    expect(placement(LINKED_FIT, view, big)).toEqual({ scale: 0.1, x: 0, y: 0 });
    expect(placement(LINKED_FIT, view, small)).toEqual({ scale: 0.4, x: 0, y: 0 });
  });
  it("shows the same part of different-sized pictures", () => {
    const z = zoomLinkedAt(LINKED_FIT, 4, { x: 150, y: -100 }, view, big);
    const a = placement(z, view, big);
    const b = placement(z, view, small);
    // Same fraction of each picture sits at the pane centre.
    expect(-a.x / (big.w * a.scale)).toBeCloseTo(-b.x / (small.w * b.scale));
    // The point that was under the cursor stays there.
    expect(a.scale).toBeCloseTo(0.4);
    expect(150 - a.x).toBeCloseTo((150 / 0.1) * 0.4, 0);
  });
  it("never zooms out past fit or pans the picture off the pane", () => {
    expect(clampLinked({ k: 0.2, fx: 0.4, fy: 0 }, view, big)).toEqual({ k: 1, fx: 0, fy: 0 });
    const z = panLinked({ k: 2, fx: 0, fy: 0 }, 10_000, 0, view, big);
    expect(z.fx).toBeCloseTo(0.25);
  });
});
