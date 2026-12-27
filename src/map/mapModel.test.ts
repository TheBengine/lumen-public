import { describe, expect, it } from "vitest";
import { clampView, covers, fitView, loadedParent, markerArea, MAX_ZOOM, minZoom, panBy, placeOn, summaryText, tilesOn, zoomBy } from "./mapModel";

const size = { width: 1000, height: 600 };
const copenhagen = { x: 0.534912, y: 0.312884 };

describe("the map's view", () => {
  it("never zooms out past the world, nor in past the last level", () => {
    expect(minZoom(size)).toBe(2);
    expect(clampView({ zoom: 0, x: 0.1, y: 0.9 }, size)).toMatchObject({ zoom: 2, y: 1 - 300 / 1024 });
    expect(clampView({ zoom: 40, ...copenhagen }, size)).toEqual({ zoom: MAX_ZOOM, ...copenhagen });
  });

  it("opens on all the photos, and on one place at street level", () => {
    const b = { left: 0.52, right: 0.54, top: 0.3, bottom: 0.32 };
    const v = fitView(b, size);
    const [a, z] = [placeOn(v, size, b.left, b.top), placeOn(v, size, b.right, b.bottom)];
    expect(a.left).toBeGreaterThan(24);
    expect(a.top).toBeGreaterThan(24);
    expect(z.left).toBeLessThan(size.width - 24);
    expect(z.top).toBeLessThan(size.height - 24);
    const one = { left: copenhagen.x, right: copenhagen.x, top: copenhagen.y, bottom: copenhagen.y };
    expect(fitView(one, size)).toEqual({ zoom: 15, ...copenhagen });
  });

  it("zooms around the pointer and pans by pixels", () => {
    const v = { zoom: 10, ...copenhagen };
    const target = { x: v.x + 200 / (256 * 1024), y: v.y - 100 / (256 * 1024) };
    for (const steps of [1, 3, -2]) expect(placeOn(zoomBy(v, steps, size, 200, -100), size, target.x, target.y)).toEqual({ left: 700, top: 200 });
    expect(placeOn(panBy(v, 40, -10, size), size, v.x, v.y)).toEqual({ left: 460, top: 310 });
  });

  it("asks only for tiles on screen, without gaps", () => {
    const tiles = tilesOn({ zoom: 12, ...copenhagen }, size);
    expect(tiles.every((t) => t.left < size.width && t.top < size.height && t.left > -256 && t.top > -256)).toBe(true);
    expect(Math.min(...tiles.map((t) => t.left))).toBeLessThanOrEqual(0);
    expect(Math.max(...tiles.map((t) => t.left)) + 256).toBeGreaterThanOrEqual(size.width);
    expect(tiles.length).toBeLessThanOrEqual(5 * 4);
    expect(tilesOn(clampView({ zoom: 0, x: 0.5, y: 0.5 }, { width: 3000, height: 3000 }), { width: 3000, height: 3000 }).every((t) => t.x >= 0 && t.x < 2 ** t.z)).toBe(true);
  });

  it("asks for new markers only when the screen leaves the area it has", () => {
    const v = { zoom: 12, ...copenhagen };
    const area = markerArea(v, size);
    expect(covers(area, panBy(v, 300, 200, size), size)).toBe(true);
    expect(covers(area, panBy(v, 520, 0, size), size)).toBe(false);
  });

  it("shows the part of a loaded larger tile until the sharp one is there", () => {
    const t = { z: 5, x: 13, y: 6, left: 0, top: 0 };
    expect(loadedParent(t, new Set(["3/3/1"]))).toEqual({ key: "3/3/1", scale: 4, left: -256, top: -512 });
    expect(loadedParent(t, new Set(["3/3/1", "4/6/3"]))).toMatchObject({ key: "4/6/3", scale: 2 });
    expect(loadedParent(t, new Set())).toBeNull();
  });
});

it("says how many photos have a place", () => {
  const s = { scanned: 340, placed: 128, capped: false, online: 0 };
  expect(summaryText(s)).toBe("128 of 340 photos on the map.");
  expect(summaryText({ ...s, placed: 0 })).toBe("No place is saved in any of the 340 photos here.");
  expect(summaryText({ ...s, scanned: 0, placed: 0 })).toBe("No photos here.");
  expect(summaryText({ ...s, online: 1 })).toContain("1 online-only photo was left out.");
});
