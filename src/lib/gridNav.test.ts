import { describe, expect, it } from "vitest";
import { followIndex, moveSelection } from "./gridNav";

describe("paging and following", () => {
  it("Page Up / Down move by whole rows and clamp", () => {
    expect(moveSelection(2, "PageDown", 5, 100, 3)).toBe(17);
    expect(moveSelection(98, "PageDown", 5, 100, 3)).toBe(99);
    expect(moveSelection(17, "PageUp", 5, 100, 3)).toBe(2);
    expect(moveSelection(7, "PageUp", 5, 100, 3)).toBe(0);
    expect(moveSelection(7, "PageDown", 5, 100, 0)).toBe(12); // at least one row
  });
  it("the selection follows a removed file to its neighbour", () => {
    expect(followIndex(4, 10)).toBe(4);
    expect(followIndex(9, 9)).toBe(8); // the last one went: select the new last
    expect(followIndex(0, 0)).toBe(-1);
    expect(followIndex(-1, 5)).toBe(-1);
  });
});

describe("moveSelection", () => {
  it("moves down a row", () => expect(moveSelection(2, "ArrowDown", 5, 12)).toBe(7));
  it("clamps down to the last item", () => expect(moveSelection(9, "ArrowDown", 5, 12)).toBe(11));
  it("moves up and clamps to 0", () => {
    expect(moveSelection(7, "ArrowUp", 5, 12)).toBe(2);
    expect(moveSelection(2, "ArrowUp", 5, 12)).toBe(0);
  });
  it("moves left/right with clamping", () => {
    expect(moveSelection(11, "ArrowRight", 5, 12)).toBe(11);
    expect(moveSelection(0, "ArrowLeft", 5, 12)).toBe(0);
    expect(moveSelection(3, "ArrowRight", 5, 12)).toBe(4);
    expect(moveSelection(3, "ArrowLeft", 5, 12)).toBe(2);
  });
  it("Home and End", () => {
    expect(moveSelection(6, "Home", 5, 12)).toBe(0);
    expect(moveSelection(6, "End", 5, 12)).toBe(11);
  });
  it("Page Up / Down move by the visible rows and clamp", () => {
    expect(moveSelection(2, "PageDown", 5, 40, 3)).toBe(17);
    expect(moveSelection(17, "PageUp", 5, 40, 3)).toBe(2);
    expect(moveSelection(38, "PageDown", 5, 40, 3)).toBe(39);
    expect(moveSelection(4, "PageUp", 5, 40, 3)).toBe(0);
    expect(moveSelection(4, "PageDown", 5, 40, 0)).toBe(9);
  });
  it("keeps the column between rows of different lengths (date headings)", () => {
    // Rows of 5 columns: 0-1, 2-6, 7-8, 9-11.
    const starts = [0, 2, 7, 9];
    const move = (i: number, key: "ArrowUp" | "ArrowDown" | "PageUp" | "PageDown", page = 1) => moveSelection(i, key, 5, 12, page, starts);
    expect(move(1, "ArrowDown")).toBe(3);
    expect(move(6, "ArrowDown")).toBe(8); // the row below is shorter: its last file
    expect(move(8, "ArrowDown")).toBe(10);
    expect(move(10, "ArrowDown")).toBe(11);
    expect(move(5, "ArrowUp")).toBe(1);
    expect(move(1, "ArrowUp")).toBe(0);
    expect(move(1, "PageDown", 2)).toBe(8);
    expect(move(11, "PageUp", 3)).toBe(1);
  });
  it("empty grid gives -1", () => expect(moveSelection(0, "ArrowDown", 5, 0)).toBe(-1));
  it("no selection (-1) starts at the first item", () => {
    expect(moveSelection(-1, "ArrowRight", 5, 12)).toBe(0);
    expect(moveSelection(-1, "ArrowDown", 5, 12)).toBe(0);
  });
});
