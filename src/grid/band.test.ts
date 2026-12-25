import { describe, expect, it } from "vitest";
import { GAP } from "../app/layout";
import { bandCells, bandMarks, edgeScroll } from "./band";

// 100 px tiles, 4 columns: cell (row, col) spans x GAP + col*106 .. +100, y GAP + row*106 .. +100.
const g = { tile: 100, columns: 4 };
const at = (col: number, row: number, dx = 50, dy = 50) => ({ x: GAP + col * 106 + dx, y: GAP + row * 106 + dy });

describe("rubber band", () => {
  it("hits the tiles the rectangle overlaps, in list order, either drag direction", () => {
    expect(bandCells(at(1, 0), at(2, 1), g, 10)).toEqual([1, 2, 5, 6]);
    expect(bandCells(at(2, 1), at(1, 0), g, 10)).toEqual([1, 2, 5, 6]);
  });
  it("a band inside one gap touches nothing; one past the end stops at the last cell", () => {
    expect(bandCells(at(0, 0, 101, 10), at(0, 0, 104, 90), g, 10)).toEqual([]);
    expect(bandCells(at(0, 2), at(3, 5), g, 10)).toEqual([8, 9]);
    expect(bandCells({ x: -50, y: -50 }, { x: 2, y: 2 }, g, 10)).toEqual([]);
  });
  it("covers whole rows when dragged wider than the grid", () => {
    expect(bandCells({ x: 0, y: GAP + 10 }, { x: 5000, y: GAP + 20 }, g, 10)).toEqual([0, 1, 2, 3]);
  });
  it("replaces the marks, or adds to them with Ctrl", () => {
    const before = { set: new Set(["a"]), anchor: "a" };
    expect([...bandMarks(before, ["b", "c"], false).set]).toEqual(["b", "c"]);
    expect([...bandMarks(before, ["b", "c"], true).set]).toEqual(["a", "b", "c"]);
    expect(bandMarks(before, [], true).anchor).toBe("a");
    expect(bandMarks(before, [], false).set.size).toBe(0);
  });
  it("scrolls near the edges, faster closer to them", () => {
    expect(edgeScroll(300, 600)).toBe(0);
    expect(edgeScroll(0, 600)).toBe(-24);
    expect(edgeScroll(16, 600)).toBe(-12);
    expect(edgeScroll(599, 600)).toBeGreaterThan(20);
    expect(edgeScroll(10, 0)).toBe(0);
  });
});
