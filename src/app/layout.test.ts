import { describe, expect, it } from "vitest";
import { anchoredScrollTop, cellAt, columnsFor, contentHeight, restoreOffset, rowsPerPage, rowTop, zoomAnchor, MAX_TILE, MIN_TILE, tileSize, zoomTile } from "./layout";

describe("columnsFor", () => {
  it("fits tiles plus gaps", () => {
    // 3 * 170 + 2 * 6 = 522
    expect(columnsFor(522, 170)).toBe(3);
    expect(columnsFor(521, 170)).toBe(2);
  });
  it("is at least 1", () => expect(columnsFor(50, 170)).toBe(1));
  it("guards zero, negative and non-finite widths", () => {
    expect(columnsFor(0, 170)).toBe(1);
    expect(columnsFor(-10, 170)).toBe(1);
    expect(columnsFor(Number.NaN, 170)).toBe(1);
    expect(columnsFor(Number.POSITIVE_INFINITY, 170)).toBe(1);
  });
});

describe("restoreOffset", () => {
  // viewport 600, rows 176 high (tile 170 + gap 6), first row starts at 6
  it("keeps the saved offset when the selected row is fully visible", () => {
    expect(restoreOffset(500, 600, 6 + 4 * 176, 170)).toBe(500);
  });
  it("keeps the saved offset when there is no usable viewport yet", () => {
    expect(restoreOffset(500, 0, 6, 170)).toBe(500);
  });
  it("scrolls up to a row above the viewport", () => {
    expect(restoreOffset(1000, 600, 6 + 2 * 176, 170)).toBe(352);
  });
  it("scrolls down to a row below the viewport", () => {
    expect(restoreOffset(0, 600, 6 + 10 * 176, 170)).toBe(6 + 10 * 176 + 170 + 6 - 600);
  });
  it("never goes negative", () => expect(restoreOffset(100, 600, 6, 170)).toBe(0));
});

describe("tile sizes", () => {
  it("reads old and new saved sizes", () => {
    expect([0, 1, 2].map(tileSize)).toEqual([120, 170, 240]);
    expect(tileSize(300)).toBe(300);
    expect(tileSize(5000)).toBe(MAX_TILE);
    expect(tileSize(40)).toBe(MIN_TILE);
    expect(tileSize(NaN)).toBe(170);
  });
  it("zooms by wheel notches within the limits", () => {
    expect(zoomTile(170, 1)).toBe(190);
    expect(zoomTile(170, -1)).toBe(152);
    expect(zoomTile(500, 3)).toBe(MAX_TILE);
    expect(zoomTile(90, -3)).toBe(MIN_TILE);
  });
});

describe("zoom anchoring", () => {
  const small = { tile: 94, columns: 8 }; // rows 100 high
  const big = { tile: 194, columns: 4 }; // rows 200 high
  it("keeps the cell under the pointer at the same place", () => {
    // Row 300 at the top (offset 6 + 300 * 100), pointer 50 px down, over column 2.
    const a = zoomAnchor(30_006, 800, small, 5000, -1, { x: 6 + 2 * 100 + 10, y: 50 })!;
    expect(a.index).toBe(300 * 8 + 2);
    const top = anchoredScrollTop(a, big);
    // The same file is now in row 600 of the 4-column grid, still 50 px down.
    expect(rowTop(a.index, big)).toBe(6 + 600 * 200);
    expect(rowTop(a.index, big) + a.fraction * big.tile - top).toBeCloseTo(50, 0);
  });
  it("keeps a visible selection, else the first row", () => {
    const sel = zoomAnchor(30_006, 800, small, 5000, 2410, null)!;
    expect(sel).toMatchObject({ index: 2410, fraction: 0 });
    expect(anchoredScrollTop(sel, big)).toBe(rowTop(2410, big) - sel.viewportY);
    const offscreen = zoomAnchor(30_006, 800, small, 5000, 3, null)!;
    expect(offscreen.index).toBe(2400);
    expect(anchoredScrollTop(offscreen, big)).toBe(6 + 600 * 200);
  });
  it("handles empty grids and the top", () => {
    expect(zoomAnchor(0, 800, small, 0, -1, null)).toBeNull();
    const a = zoomAnchor(0, 800, small, 10, -1, null)!;
    expect(anchoredScrollTop(a, big)).toBe(0);
  });
  it("finds cells by geometry and measures content", () => {
    expect(cellAt(6, 6, small, 100)).toBe(0);
    expect(cellAt(6 + 94 + 2, 6, small, 100)).toBe(-1); // in the gap
    expect(cellAt(6 + 100 + 1, 6 + 100 + 1, small, 100)).toBe(9);
    expect(cellAt(6 + 8 * 100 + 1, 6, small, 100)).toBe(-1); // right of the last column
    expect(cellAt(6, 6 + 13 * 100, small, 100)).toBe(-1); // below the last row
    expect(contentHeight(17, small)).toBe(12 + 3 * 100);
    expect(rowsPerPage(850, 94)).toBe(8);
    expect(rowsPerPage(50, 94)).toBe(1);
  });
});
