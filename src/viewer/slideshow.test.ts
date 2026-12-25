import { describe, expect, it } from "vitest";
import { nextPhotoIndex, nextShuffled, shuffleState, shuffled } from "./slideshow";

const kinds = (s: string) => [...s].map((c) => ({ kind: c === "p" ? "image" : "video" }));

describe("slideshow order", () => {
  it("goes through the photos in folder order and wraps", () => {
    expect(nextPhotoIndex(kinds("ppp"), 0)).toBe(1);
    expect(nextPhotoIndex(kinds("ppp"), 2)).toBe(0);
    expect(nextPhotoIndex(kinds("p"), 0)).toBeNull();
    expect(nextPhotoIndex([], 0)).toBeNull();
  });
  it("goes on after a video to the next photo, not back to the first", () => {
    // [p1, p2, clip, p3, p4]: from the clip the next photo is p3.
    expect(nextPhotoIndex(kinds("ppvpp"), 2)).toBe(3);
    expect(nextPhotoIndex(kinds("ppvpv"), 4)).toBe(0);
    expect(nextPhotoIndex(kinds("vvv"), 1)).toBeNull();
  });
  it("follows the shuffled order, skipping photos that went away", () => {
    const s = { order: ["c", "a", "b"], at: new Map([["c", 0], ["a", 1], ["b", 2]]), pos: -1 };
    const all = () => true;
    expect(nextShuffled(s, "a", all)).toBe("b");
    expect(nextShuffled(s, "b", all)).toBe("c");
    expect(nextShuffled(s, "a", (p) => p !== "b")).toBe("c");
    expect(nextShuffled(s, "a", (p) => p === "a")).toBeNull();
  });
  it("continues a shuffle after a video from the last photo shown", () => {
    const s = { order: ["c", "a", "b"], at: new Map([["c", 0], ["a", 1], ["b", 2]]), pos: -1 };
    expect(nextShuffled(s, "clip", () => true)).toBe("c");
    expect(nextShuffled(s, "c", () => true)).toBe("a");
    expect(nextShuffled(s, "clip", () => true)).toBe("b");
  });
  it("asks only about the photos it skips, not the whole folder", () => {
    const photos = Array.from({ length: 20000 }, (_, i) => `p${i}`);
    const s = shuffleState(photos);
    let asked = 0;
    const from = s.order[100];
    expect(nextShuffled(s, from, () => (asked++, true))).toBe(s.order[101]);
    expect(asked).toBe(1);
  });
  it("shuffles every item exactly once", () => {
    let seed = 1;
    const random = () => ((seed = (seed * 16807) % 2147483647) - 1) / 2147483646;
    const out = shuffled([1, 2, 3, 4, 5, 6], random);
    expect([...out].sort()).toEqual([1, 2, 3, 4, 5, 6]);
    expect(out).not.toEqual([1, 2, 3, 4, 5, 6]);
  });
});
