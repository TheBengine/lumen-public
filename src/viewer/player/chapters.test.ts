import { describe, expect, it } from "vitest";
import { chapterIndexAt, chapterLabel, nextChapterStart, prevChapterStart } from "./chapters";

const ch = [
  { start: 0, end: 60, title: "Chapter 01" },
  { start: 60, end: 300, title: "The Heist" },
  { start: 300, end: 600, title: null },
];

describe("chapters", () => {
  it("finds the playing chapter", () => {
    expect(chapterIndexAt(ch, 0)).toBe(0);
    expect(chapterIndexAt(ch, 59.9)).toBe(0);
    expect(chapterIndexAt(ch, 60)).toBe(1);
    expect(chapterIndexAt(ch, 1000)).toBe(2);
    expect(chapterIndexAt([{ start: 5, end: 9, title: null }], 1)).toBe(-1);
  });
  it("goes to the next chapter, none after the last", () => {
    expect(nextChapterStart(ch, 10)).toBe(60);
    expect(nextChapterStart(ch, 59.8)).toBe(300);
    expect(nextChapterStart(ch, 400)).toBeNull();
  });
  it("goes to the chapter start, or the one before right after a start", () => {
    expect(prevChapterStart(ch, 100)).toBe(60);
    expect(prevChapterStart(ch, 61)).toBe(0);
    expect(prevChapterStart(ch, 1)).toBeNull();
    expect(prevChapterStart(ch, 10)).toBe(0);
  });
  it("labels chapters without repeating generic titles", () => {
    expect(chapterLabel(ch, 0)).toBe("Chapter 1");
    expect(chapterLabel(ch, 1)).toBe("Chapter 2 · The Heist");
    expect(chapterLabel(ch, 2)).toBe("Chapter 3");
  });
});
