import { describe, expect, it } from "vitest";
import { defaultRecipe } from "./recipe";
import {
  canBeLossless,
  clampTrim,
  cleanParts,
  clock,
  clockMs,
  endMark,
  estimateBytes,
  frameAt,
  isVideoUnchanged,
  joinedParts,
  keepOnlyAt,
  parseClock,
  partAt,
  playJump,
  removeAt,
  savedLength,
  setPartEdge,
  setTrimEdge,
  sizeText,
  splitAt,
  startMark,
  stepFrame,
  videoEdit,
} from "./videoEdit";

describe("trim", () => {
  it("stays inside the video and keeps a minimum length", () => {
    expect(clampTrim({ start: -1, end: 99 }, 10)).toEqual({ start: 0, end: 10 });
    expect(clampTrim({ start: 9.99, end: 10 }, 10)).toEqual({ start: 9.9, end: 10 });
    expect(clampTrim({ start: 4, end: 4 }, 10)).toEqual({ start: 4, end: 4.1 });
    expect(clampTrim({ start: 1, end: 2 }, NaN)).toEqual({ start: 0, end: 0 });
  });
  it("moves one edge and never crosses the other", () => {
    const t = { start: 2, end: 6 };
    expect(setTrimEdge(t, "start", 3, 10)).toEqual({ start: 3, end: 6 });
    expect(setTrimEdge(t, "start", 8, 10)).toEqual({ start: 5.9, end: 6 });
    expect(setTrimEdge(t, "end", 1, 10)).toEqual({ start: 2, end: 2.1 });
  });
});

describe("videoEdit", () => {
  const r = defaultRecipe();
  it("is unchanged for the whole video at normal speed with sound", () => {
    expect(isVideoUnchanged(videoEdit(r, { start: 0, end: 10 }, 10, false, 1))).toBe(true);
    expect(isVideoUnchanged(videoEdit(r, { start: 0, end: 9.99 }, 10, false, 1))).toBe(true);
    expect(isVideoUnchanged(videoEdit(r, { start: 1, end: 10 }, 10, false, 1))).toBe(false);
    expect(isVideoUnchanged(videoEdit(r, { start: 0, end: 10 }, 10, true, 1))).toBe(false);
    expect(isVideoUnchanged(videoEdit(r, { start: 0, end: 10 }, 10, false, 2))).toBe(false);
    expect(isVideoUnchanged(videoEdit({ ...r, brightness: 0.1 }, { start: 0, end: 10 }, 10, false, 1))).toBe(false);
  });
  it("sends the end only when it is before the video's end", () => {
    expect(videoEdit(r, { start: 2, end: 6 }, 10, false, 1)).toMatchObject({ start: 2, end: 6 });
    expect(videoEdit(r, { start: 2, end: 10 }, 10, false, 1).end).toBeNull();
  });
  it("knows the saved length", () => {
    expect(savedLength(videoEdit(r, { start: 2, end: 6 }, 10, false, 2), 10)).toBe(2);
    expect(savedLength(videoEdit(r, { start: 0, end: 10 }, 10, false, 0.5), 10)).toBe(20);
  });
});

it("clock", () => {
  expect(clock(65.34)).toBe("1:05.3");
  expect(clock(0)).toBe("0:00.0");
  expect(clock(3665.96)).toBe("1:01:06.0");
  expect(clock(NaN)).toBe("0:00.0");
});

describe("kept parts", () => {
  const two = [
    { start: 1, end: 3 },
    { start: 5, end: 8 },
  ];
  it("are cleaned: inside, sorted, apart and long enough", () => {
    expect(
      cleanParts(
        [
          { start: 5, end: 99 },
          { start: -1, end: 3 },
        ],
        10,
      ),
    ).toEqual([
      { start: 0, end: 3 },
      { start: 5, end: 10 },
    ]);
    expect(
      cleanParts(
        [
          { start: 0, end: 4 },
          { start: 3, end: 6 },
        ],
        10,
      ),
    ).toEqual([
      { start: 0, end: 4 },
      { start: 4, end: 6 },
    ]);
    expect(
      cleanParts(
        [
          { start: 0, end: 4 },
          { start: 2, end: 4.05 },
        ],
        10,
      ),
    ).toEqual([{ start: 0, end: 4 }]);
    expect(cleanParts([], 10)).toEqual([{ start: 0, end: 10 }]);
  });
  it("join where they touch", () => {
    expect(
      joinedParts([
        { start: 0, end: 2 },
        { start: 2, end: 4 },
        { start: 6, end: 7 },
      ]),
    ).toEqual([
      { start: 0, end: 4 },
      { start: 6, end: 7 },
    ]);
  });
  it("split, cut out and keep one", () => {
    expect(splitAt([{ start: 0, end: 10 }], 4)).toEqual([
      { start: 0, end: 4 },
      { start: 4, end: 10 },
    ]);
    expect(splitAt([{ start: 0, end: 10 }], 0.05)).toBeNull(); // too short a half
    expect(splitAt(two, 4)).toBeNull(); // in a gap
    expect(removeAt(two, 2)).toEqual([{ start: 5, end: 8 }]);
    expect(removeAt([{ start: 0, end: 10 }], 2)).toBeNull(); // the last part stays
    expect(keepOnlyAt(two, 6)).toEqual([{ start: 5, end: 8 }]);
    expect(keepOnlyAt(two, 4)).toBeNull();
  });
  it("find the part at a time, or the nearest", () => {
    expect(partAt(two, 2)).toBe(0);
    expect(partAt(two, 3.5)).toBe(0);
    expect(partAt(two, 4.6)).toBe(1);
    expect(partAt(two, 9)).toBe(1);
    expect(partAt(two, 0)).toBe(0);
  });
  it("move an edge between their neighbours", () => {
    expect(setPartEdge(two, 1, "start", 2, 10)[1]).toEqual({ start: 3, end: 8 });
    expect(setPartEdge(two, 0, "end", 7, 10)[0]).toEqual({ start: 1, end: 5 });
    expect(setPartEdge(two, 0, "end", 0.5, 10)[0]).toEqual({ start: 1, end: 1.1 });
    expect(setPartEdge(two, 1, "end", 12, 10)[1]).toEqual({ start: 5, end: 10 });
  });
  it("play only what is kept, looping", () => {
    expect(playJump(two, 0.2, 0.02)).toBe(1);
    expect(playJump(two, 2, 0.02)).toBeNull();
    expect(playJump(two, 2.99, 0.02)).toBe(5); // the last frame of a part
    expect(playJump(two, 4, 0.02)).toBe(5);
    expect(playJump(two, 7.99, 0.02)).toBe(1);
    expect(playJump(two, 9.5, 0.02)).toBe(1);
  });
  it("are sent as segments only when there are several", () => {
    const e = videoEdit(r0, two, 10, false, 1, { maxEdge: null, targetBytes: null, lossless: true });
    expect(e).toMatchObject({ start: 1, end: 8, segments: two, lossless: true });
    expect(isVideoUnchanged(e)).toBe(false);
    expect(canBeLossless(e)).toBe(true); // each part is copied
    expect(savedLength(e, 10)).toBe(5);
    const one = videoEdit(
      r0,
      [
        { start: 0, end: 4 },
        { start: 4, end: 10 },
      ],
      10,
      false,
      1,
    );
    expect(one).toMatchObject({ start: 0, end: null, segments: [] });
    expect(isVideoUnchanged(one)).toBe(true);
  });
});

const r0 = defaultRecipe();

describe("frames", () => {
  it("number and step frames", () => {
    expect(frameAt(0, 25)).toBe(0);
    expect(frameAt(0.04, 25)).toBe(1);
    expect(frameAt(0.0399, 25)).toBe(0);
    expect(stepFrame(1, 1, 25, 10)).toBeCloseTo(1.04, 3);
    expect(frameAt(stepFrame(1, 1, 25, 10), 25)).toBe(26);
    expect(frameAt(stepFrame(1, -1, 25, 10), 25)).toBe(24);
    expect(stepFrame(0, -1, 25, 10)).toBeCloseTo(0, 3);
    expect(frameAt(stepFrame(9.99, 1, 25, 10), 25)).toBe(249); // the last frame
  });
  it("put marks on frame edges so the shown frame is kept", () => {
    expect(startMark(0.5, 25)).toBeCloseTo(0.48, 9);
    expect(endMark(1.5, 25, 10)).toBeCloseTo(1.52, 9);
    expect(endMark(9.99, 25, 10)).toBe(10);
    expect(startMark(0.5, null)).toBe(0.5);
  });
});

describe("times", () => {
  it("show milliseconds", () => {
    expect(clockMs(65.25)).toBe("1:05.250");
    expect(clockMs(3661.001)).toBe("1:01:01.001");
    expect(clockMs(NaN)).toBe("0:00.000");
  });
  it("read typed times and frame numbers", () => {
    expect(parseClock("1:05.25")).toBeCloseTo(65.25);
    expect(parseClock("1:01:05")).toBe(3665);
    expect(parseClock("65,5")).toBe(65.5);
    expect(parseClock(" 12 ")).toBe(12);
    expect(parseClock("#50", 25)).toBe(2);
    expect(parseClock("#50")).toBeNull();
    expect(parseClock("1:75")).toBeNull();
    expect(parseClock("abc")).toBeNull();
  });
});

describe("size", () => {
  it("is estimated for a size limit and a lossless cut", () => {
    const base = videoEdit(r0, { start: 0, end: 5 }, 10, false, 1);
    expect(estimateBytes({ ...base, targetBytes: 25e6 }, 10, 1e8)).toEqual({ bytes: 25e6, atMost: true });
    expect(estimateBytes({ ...base, lossless: true }, 10, 1e8)).toEqual({ bytes: 5e7, atMost: false });
    expect(estimateBytes(base, 10, 1e8)).toBeNull();
    expect(sizeText(38.2e6)).toBe("38 MB");
    expect(sizeText(1.43e9)).toBe("1.4 GB");
    expect(sizeText(820e3)).toBe("820 KB");
  });
});

describe("sound volume and fades", () => {
  const loud = { volumeDb: 6, fadeIn: 1, fadeOut: 0, keepPitch: true };
  it("change the video, whose picture can still be copied", () => {
    const e = videoEdit(r0, { start: 0, end: 10 }, 10, false, 1, { maxEdge: null, targetBytes: null, lossless: true }, loud);
    expect(e).toMatchObject({ volumeDb: 6, fadeIn: 1, fadeOut: 0, lossless: true });
    expect(isVideoUnchanged(e)).toBe(false);
    expect(canBeLossless(e)).toBe(true);
  });
  it("are dropped with the sound", () => {
    const e = videoEdit(r0, { start: 0, end: 10 }, 10, true, 1, { maxEdge: null, targetBytes: null, lossless: true }, loud);
    expect(e).toMatchObject({ volumeDb: 0, fadeIn: 0, fadeOut: 0, lossless: true });
  });
});
