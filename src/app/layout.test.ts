import { describe, expect, it } from "vitest";
import { anchoredScrollTop, cellAt, columnsFor, contentHeight, GAP, resizedOffset, restoreOffset, rowsPerPage, rowTop, sectionRows, HEADING, zoomAnchor, MAX_TILE, MIN_TILE, tileSize, zoomTile } from "./layout";

describe("columnsFor", () => {
  it("fits tiles plus gaps", () => {
    // 3 * 170 + 2 * 10 = 530
    expect(columnsFor(530, 170)).toBe(3);
    expect(columnsFor(529, 170)).toBe(2);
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
  // viewport 600, rows 180 high (tile 170 + gap 10), first row starts at 10
  it("keeps the saved offset when the selected row is fully visible", () => {
    expect(restoreOffset(500, 600, GAP + 4 * 180, 170)).toBe(500);
  });
  it("keeps the saved offset when there is no usable viewport yet", () => {
    expect(restoreOffset(500, 0, GAP, 170)).toBe(500);
  });
  it("scrolls up to a row above the viewport", () => {
    expect(restoreOffset(1000, 600, GAP + 2 * 180, 170)).toBe(360);
  });
  it("scrolls down to a row below the viewport", () => {
    expect(restoreOffset(0, 600, GAP + 10 * 180, 170)).toBe(GAP + 10 * 180 + 170 + GAP - 600);
  });
  it("never goes negative", () => expect(restoreOffset(100, 600, GAP, 170)).toBe(0));
});

describe("resizedOffset", () => {
  const row = (n: number) => GAP + n * 180;
  it("keeps a row at the bottom of a fullscreen viewport on screen when the window shrinks", () => {
    // 1000 px showed row 4 (730-900); 500 px does not.
    expect(resizedOffset(0, 1000, 500, row(4), 170)).toBe(row(4) + 170 + GAP - 500);
  });
  it("moves nothing while the row still fits", () => expect(resizedOffset(500, 600, 900, row(4), 170)).toBe(500));
  it("leaves a list alone that was scrolled away from the row", () => {
    expect(resizedOffset(5000, 1000, 500, row(4), 170)).toBe(5000);
  });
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
  const small = { tile: 90, columns: 8 }; // rows 100 high
  const big = { tile: 190, columns: 4 }; // rows 200 high
  it("keeps the cell under the pointer at the same place", () => {
    // Row 300 at the top (offset 10 + 300 * 100), pointer 50 px down, over column 2.
    const a = zoomAnchor(30_010, 800, small, 5000, -1, { x: GAP + 2 * 100 + 10, y: 50 })!;
    expect(a.index).toBe(300 * 8 + 2);
    const top = anchoredScrollTop(a, big);
    // The same file is now in row 600 of the 4-column grid, still 50 px down.
    expect(rowTop(a.index, big)).toBe(GAP + 600 * 200);
    expect(rowTop(a.index, big) + a.fraction * big.tile - top).toBeCloseTo(50, 0);
  });
  it("keeps a visible selection, else the first row", () => {
    const sel = zoomAnchor(30_010, 800, small, 5000, 2410, null)!;
    expect(sel).toMatchObject({ index: 2410, fraction: 0 });
    expect(anchoredScrollTop(sel, big)).toBe(rowTop(2410, big) - sel.viewportY);
    const offscreen = zoomAnchor(30_010, 800, small, 5000, 3, null)!;
    expect(offscreen.index).toBe(2400);
    expect(anchoredScrollTop(offscreen, big)).toBe(GAP + 600 * 200);
  });
  it("handles empty grids and the top", () => {
    expect(zoomAnchor(0, 800, small, 0, -1, null)).toBeNull();
    const a = zoomAnchor(0, 800, small, 10, -1, null)!;
    expect(anchoredScrollTop(a, big)).toBe(0);
  });
  it("finds cells by geometry and measures content", () => {
    expect(cellAt(GAP, GAP, small, 100)).toBe(0);
    expect(cellAt(GAP + 90 + 2, GAP, small, 100)).toBe(-1); // in the gap
    expect(cellAt(GAP + 100 + 1, GAP + 100 + 1, small, 100)).toBe(9);
    expect(cellAt(GAP + 8 * 100 + 1, GAP, small, 100)).toBe(-1); // right of the last column
    expect(cellAt(GAP, GAP + 13 * 100, small, 100)).toBe(-1); // below the last row
    expect(contentHeight(17, small)).toBe(2 * GAP + 3 * 100);
    expect(rowsPerPage(850, 90)).toBe(8);
    expect(rowsPerPage(50, 90)).toBe(1);
  });
});

describe("a grid split in sections", () => {
  // 4 columns, rows 100 high: 2 folders, then sections of 5 and 3 files.
  const rows = sectionRows(10, [2, 7], 90, 4);
  const g = { tile: 90, columns: 4, rows };
  const first = GAP + 100 + HEADING; // the first dated row's tiles

  it("starts each section on a new row under its heading", () => {
    expect(rows.starts).toEqual([0, 2, 6, 7]);
    expect(rows.headings).toEqual([-1, 0, -1, 1]);
    expect(rows.tops).toEqual([GAP, first, first + 100, first + 200 + HEADING]);
    expect(contentHeight(10, g)).toBe(first + 300 + HEADING + GAP);
    expect(sectionRows(3, [0], 90, 4)).toMatchObject({ starts: [0], tops: [GAP + HEADING] });
  });
  it("finds cells and rows by position, nothing in a heading or after a short row", () => {
    expect(rowTop(6, g)).toBe(first + 100);
    expect(cellAt(10, first + 10, g, 10)).toBe(2);
    expect(cellAt(10, first - 10, g, 10)).toBe(-1); // the heading
    expect(cellAt(10 + 100, first + 110, g, 10)).toBe(-1); // beside the section's last file
    expect(cellAt(10 + 200, first + 210 + HEADING, g, 10)).toBe(9);
  });
  it("keeps the selected file where it is when the headings come or go", () => {
    const flat = { tile: 90, columns: 4 };
    const a = zoomAnchor(0, 800, flat, 10, 8, null)!;
    const top = 100;
    expect(anchoredScrollTop({ ...a, viewportY: top }, g)).toBe(rowTop(8, g) - top);
  });
});
