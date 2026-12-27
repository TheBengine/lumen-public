import { describe, expect, it } from "vitest";
import { copiedText, lineRange, nearestWord, selectionBoxes, textSheet, toTextPoint, wordCount, type PictureText } from "./textSelect";

const word = (text: string, x: number, y: number) => ({ text, x, y, w: 0.1, h: 0.05 });
const TEXT: PictureText = {
  angle: 0, turned: 0,
  lines: [
    [word("Rød", 0.1, 0.1), word("grød", 0.25, 0.1), word("med", 0.4, 0.1)],
    [word("fløde", 0.1, 0.3), word("på", 0.25, 0.3)],
  ],
};
const NAT = { w: 1000, h: 500 };

describe("text in a picture", () => {
  it("copies whole words, lines kept apart, either way round", () => {
    expect(copiedText(TEXT, { from: 1, to: 3 })).toBe("grød med\nfløde");
    expect(copiedText(TEXT, { from: 3, to: 1 })).toBe("grød med\nfløde");
    expect(copiedText(TEXT, { from: 4, to: 4 })).toBe("på");
    expect(copiedText(TEXT, null)).toBe("Rød grød med\nfløde på");
    expect(wordCount(TEXT)).toBe(5);
  });
  it("finds the word under or nearest the pointer", () => {
    expect(nearestWord(TEXT, { x: 300, y: 60 }, NAT)).toBe(1);
    expect(nearestWord(TEXT, { x: 990, y: 60 }, NAT)).toBe(2); // past the end: same line
    expect(nearestWord(TEXT, { x: 0, y: 499 }, NAT)).toBe(3);
    expect(nearestWord({ angle: 0, turned: 0, lines: [] }, { x: 0, y: 0 }, NAT)).toBe(-1);
  });
  it("selects a line and draws one band per line", () => {
    expect(lineRange(TEXT, 4)).toEqual({ from: 3, to: 4 });
    const boxes = selectionBoxes(TEXT, { from: 1, to: 4 });
    expect(boxes).toHaveLength(2);
    expect(boxes[0].x).toBeCloseTo(0.25);
    expect(boxes[0].w).toBeCloseTo(0.25);
  });
  it("maps the pointer through zoom, pan and the text's lean", () => {
    const view = { w: 800, h: 600 };
    const z = { scale: 2, x: 50, y: -20 };
    expect(toTextPoint({ x: 450, y: 280 }, view, NAT, z, 0)).toEqual({ x: 500, y: 250 });
    // 100 image px right of the centre on screen lies 100 px above it before a quarter turn clockwise.
    const p = toTextPoint({ x: 650, y: 280 }, view, NAT, z, 90);
    expect(p.x).toBeCloseTo(500);
    expect(p.y).toBeCloseTo(150);
  });
  it("lays the words of a picture on its side back over it", () => {
    expect(textSheet({ ...TEXT, angle: 2, turned: 1 }, NAT)).toEqual({ size: { w: 500, h: 1000 }, angle: -88 });
    // Read after a quarter turn clockwise: its top left is the shown picture's bottom left.
    const p = toTextPoint({ x: 0, y: 500 }, NAT, { w: 500, h: 1000 }, { scale: 1, x: 0, y: 0 }, -90);
    expect(p.x).toBeCloseTo(0);
    expect(p.y).toBeCloseTo(0);
  });
});
