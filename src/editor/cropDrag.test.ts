import { describe, expect, test } from "vitest";
import { dragCrop, drawCrop, nextOverlay, OVERLAYS, overlayLines, type Overlay } from "./cropDrag";
import { constrainCrop } from "./geometry";
import type { Rect } from "./recipe";

const W = 4000;
const H = 3000;

function expectRect(got: Rect, want: Rect, digits = 6) {
  for (const k of ["x", "y", "w", "h"] as const) expect(got[k], k).toBeCloseTo(want[k], digits);
}

/** Corners of the crop (oriented, pre-straighten) mapped into the oriented image: p′ = c + R(q − c). */
function cornersInImage(r: Rect, wp: number, hp: number, deg: number): [number, number][] {
  const t = (deg * Math.PI) / 180;
  const [s, c] = [Math.sin(t), Math.cos(t)];
  const out: [number, number][] = [];
  for (const fx of [0, 1]) {
    for (const fy of [0, 1]) {
      const vx = (r.x + fx * r.w) * wp - wp / 2;
      const vy = (r.y + fy * r.h) * hp - hp / 2;
      out.push([wp / 2 + c * vx + s * vy, hp / 2 - s * vx + c * vy]);
    }
  }
  return out;
}

function expectInside(r: Rect, wp: number, hp: number, deg: number) {
  for (const [x, y] of cornersInImage(r, wp, hp, deg)) {
    expect(x).toBeGreaterThanOrEqual(-1e-6);
    expect(x).toBeLessThanOrEqual(wp + 1e-6);
    expect(y).toBeGreaterThanOrEqual(-1e-6);
    expect(y).toBeLessThanOrEqual(hp + 1e-6);
  }
}

describe("dragCrop", () => {
  test("se drag grows within bounds", () => {
    const start = { x: 0.25, y: 0.25, w: 0.5, h: 0.5 };
    expectRect(dragCrop(start, "se", 0.1, 0.1, null, W, H, 0), { x: 0.25, y: 0.25, w: 0.6, h: 0.6 });
    // Far past the image: stops at the right and bottom edges, the nw corner stays put.
    expectRect(dragCrop(start, "se", 1, 1, null, W, H, 0), { x: 0.25, y: 0.25, w: 0.75, h: 0.75 });
    // Edges move one side only.
    expectRect(dragCrop(start, "w", -0.1, 0.3, null, W, H, 0), { x: 0.15, y: 0.25, w: 0.6, h: 0.5 });
    expectRect(dragCrop(start, "n", 0.3, -1, null, W, H, 0), { x: 0.25, y: 0, w: 0.5, h: 0.75 });
  });

  test("aspect 1 drag on e handle keeps square", () => {
    // 1200 × 1200 px square centred at y = 0.5.
    const start = { x: 0.2, y: 0.3, w: 0.3, h: 0.4 };
    const r = dragCrop(start, "e", 0.1, 0, 1, W, H, 0);
    expect(r.w * W).toBeCloseTo(1600, 6);
    expect(r.h * H).toBeCloseTo(1600, 6);
    expect(r.x).toBeCloseTo(0.2, 6); // anchored at the west edge
    expect(r.y + r.h / 2).toBeCloseTo(0.5, 6); // vertical centre kept
    // Growing further is limited by the height (3000 px): still square.
    const big = dragCrop(start, "e", 1, 0, 1, W, H, 0);
    expect(big.w * W).toBeCloseTo(big.h * H, 6);
    expect(big.h).toBeCloseTo(1, 6);
    // A corner with aspect 16:9 keeps the ratio and the opposite corner.
    const wide = dragCrop({ x: 0.1, y: 0.1, w: 0.4, h: (0.4 * W * 9) / 16 / H }, "se", 0.2, 0.05, 16 / 9, W, H, 0);
    expect((wide.w * W) / (wide.h * H)).toBeCloseTo(16 / 9, 6);
    expect(wide.x).toBeCloseTo(0.1, 6);
    expect(wide.y).toBeCloseTo(0.1, 6);
  });

  test("move keeps size and stops at edges", () => {
    const start = { x: 0.5, y: 0.5, w: 0.25, h: 0.25 };
    expectRect(dragCrop(start, "move", 0.1, -0.2, null, W, H, 0), { x: 0.6, y: 0.3, w: 0.25, h: 0.25 });
    expectRect(dragCrop(start, "move", 1, -0.2, null, W, H, 0), { x: 0.75, y: 0.3, w: 0.25, h: 0.25 });
    expectRect(dragCrop(start, "move", -2, 2, null, W, H, 0), { x: 0, y: 0.75, w: 0.25, h: 0.25 });
  });

  test("minimum size 32 px", () => {
    const start = { x: 0.2, y: 0.2, w: 0.5, h: 0.5 };
    const r = dragCrop(start, "se", -1, -1, null, W, H, 0);
    expect(r.w * W).toBeCloseTo(32, 6);
    expect(r.h * H).toBeCloseTo(32, 6);
    expect(r.x).toBeCloseTo(0.2, 6);
    const nw = dragCrop(start, "nw", 1, 1, null, W, H, 0);
    expect(nw.x + nw.w).toBeCloseTo(0.7, 6); // anchored at the se corner
    expect(nw.w * W).toBeCloseTo(32, 6);
    expect(nw.h * H).toBeCloseTo(32, 6);
    // With a wide aspect the short side is the one held at 32 px.
    const wide = dragCrop({ x: 0.1, y: 0.1, w: 0.4, h: (0.4 * W) / 2 / H }, "se", -1, -1, 2, W, H, 0);
    expect(wide.h * H).toBeCloseTo(32, 6);
    expect(wide.w * W).toBeCloseTo(64, 6);
  });

  test("a locked drag from an off-aspect start comes out at the aspect", () => {
    const start = { x: 0.2, y: 0.3, w: 0.4, h: 800 / H }; // 1600 × 800 px: 2:1
    const handles = ["n", "s", "e", "w", "ne", "nw", "se", "sw", "move"] as const;
    for (const deg of [0, 10]) {
      for (const h of handles) {
        // Small drags, and drags far past the image (clipped by the edge).
        for (const [dx, dy] of [[0.02, 0.03], [-0.02, -0.01], [1, 1], [-1, -1], [1, -1]]) {
          const r = dragCrop(start, h, dx, dy, 1, W, H, deg);
          expect(r.w * W, `${h} ${dx},${dy} @${deg}`).toBeCloseTo(r.h * H, 4);
          expectInside(r, W, H, deg);
        }
      }
    }
  });

  test("result is constrained when straightened", () => {
    const deg = 10;
    const full = constrainCrop({ x: 0, y: 0, w: 1, h: 1 }, W, H, deg);
    for (const h of ["n", "s", "e", "w", "ne", "nw", "se", "sw"] as const) {
      expectInside(dragCrop(full, h, 0.5, 0.5, null, W, H, deg), W, H, deg);
      expectInside(dragCrop(full, h, -0.5, -0.5, null, W, H, deg), W, H, deg);
    }
    // Growing a small frame towards the corner stops at the tilted edge with its nw corner fixed.
    const start = { x: 0.3, y: 0.3, w: 0.2, h: 0.2 };
    const r = dragCrop(start, "se", 1, 1, null, W, H, deg);
    expectInside(r, W, H, deg);
    expect(r.x).toBeCloseTo(0.3, 6);
    expect(r.y).toBeCloseTo(0.3, 6);
    expect(r.w).toBeGreaterThan(0.3);
    // Moving keeps the size and stays inside.
    const m = dragCrop(start, "move", 1, 1, null, W, H, deg);
    expect(m.w).toBeCloseTo(0.2, 6);
    expect(m.h).toBeCloseTo(0.2, 6);
    expect(m.x).toBeGreaterThan(0.3);
    expectInside(m, W, H, deg);
    // A locked aspect stays locked when the tilted edge stops the drag.
    const sq = { x: 0.4, y: 0.35, w: 0.15, h: 0.2 }; // 600 × 600 px
    const s = dragCrop(sq, "se", 1, 1, 1, W, H, deg);
    expectInside(s, W, H, deg);
    expect(s.w * W).toBeCloseTo(s.h * H, 4);
  });
});

describe("drawCrop", () => {
  test("a drag in any direction keeps the corner where it started", () => {
    expectRect(drawCrop(0.2, 0.2, 0.3, 0.2, null, W, H, 0), { x: 0.2, y: 0.2, w: 0.3, h: 0.2 });
    expectRect(drawCrop(0.6, 0.5, -0.3, -0.2, null, W, H, 0), { x: 0.3, y: 0.3, w: 0.3, h: 0.2 });
    expectRect(drawCrop(0.6, 0.2, -0.1, 0.4, null, W, H, 0), { x: 0.5, y: 0.2, w: 0.1, h: 0.4 });
  });

  test("a locked aspect and the minimum size hold; it stays in the image", () => {
    const r = drawCrop(0.1, 0.1, 0.5, 0.1, 1, W, H, 0);
    expect((r.w * W) / (r.h * H)).toBeCloseTo(1, 6);
    expect(r.x).toBeCloseTo(0.1, 6);
    const tiny = drawCrop(0.5, 0.5, 0.0001, 0.0001, null, W, H, 0);
    expect(tiny.w * W).toBeCloseTo(32, 6);
    const out = drawCrop(0.5, 0.5, 2, 2, null, W, H, 0);
    expectRect(out, { x: 0.5, y: 0.5, w: 0.5, h: 0.5 });
  });
});

test("overlays cycle and draw lines inside the frame", () => {
  let o: Overlay = OVERLAYS[0];
  const seen: Overlay[] = [o];
  for (let i = 0; i < OVERLAYS.length; i++) seen.push((o = nextOverlay(o)));
  expect(seen).toEqual([...OVERLAYS, OVERLAYS[0]]);
  expect(overlayLines("thirds")).toHaveLength(4);
  expect(overlayLines("fine")).toHaveLength(14);
  expect(overlayLines("none")).toEqual([]);
  expect(overlayLines("golden")[0][0]).toBeCloseTo(0.382, 3);
  for (const k of [...OVERLAYS, "fine" as const]) for (const l of overlayLines(k)) for (const v of l) expect(v >= 0 && v <= 1).toBe(true);
});
