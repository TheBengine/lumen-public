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
  it("empty grid gives -1", () => expect(moveSelection(0, "ArrowDown", 5, 0)).toBe(-1));
  it("no selection (-1) starts at the first item", () => {
    expect(moveSelection(-1, "ArrowRight", 5, 12)).toBe(0);
    expect(moveSelection(-1, "ArrowDown", 5, 12)).toBe(0);
  });
});
