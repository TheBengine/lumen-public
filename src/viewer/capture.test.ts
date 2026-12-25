import { describe, expect, it } from "vitest";
import { createSeeker, DEFAULT_FRAME_S, frameStepTime, observeFrame, onPicture, shotLabel, visibleRect } from "./capture";

describe("frameStepTime", () => {
  it("steps one frame and stays inside the video", () => {
    expect(frameStepTime(1, 1, 0.04, 10)).toBeCloseTo(1.04);
    expect(frameStepTime(1, -1, 0.04, 10)).toBeCloseTo(0.96);
    expect(frameStepTime(0.01, -1, 0.04, 10)).toBe(0);
    expect(frameStepTime(9.99, 1, 0.04, 10)).toBe(10);
  });
  it("falls back to 30 fps and an unknown duration", () => {
    expect(frameStepTime(1, 1, 0, NaN)).toBeCloseTo(1 + DEFAULT_FRAME_S);
  });
});

describe("observeFrame", () => {
  it("keeps the smallest plausible gap", () => {
    let best = observeFrame(null, 1, 1.04);
    best = observeFrame(best, 1.04, 1.12); // a dropped frame
    best = observeFrame(best, 1.12, 5); // a seek
    best = observeFrame(best, 5, 4); // backwards
    expect(best).toBeCloseTo(0.04);
    expect(observeFrame(null, 1, 1.0001)).toBeNull();
  });
});

it("shotLabel", () => {
  expect(shotLabel(83.456)).toBe("00-01-23.456");
  expect(shotLabel(3723.0004)).toBe("01-02-03.000");
  expect(shotLabel(NaN)).toBe("00-00-00.000");
});

describe("visibleRect", () => {
  const view = { w: 1000, h: 500 };
  const nat = { w: 2000, h: 1000 };
  it("is the whole image when it fits", () => {
    expect(visibleRect(view, nat, { scale: 0.5, x: 0, y: 0 })).toEqual({ x: 0, y: 0, w: 2000, h: 1000 });
    expect(visibleRect(view, { w: 100, h: 100 }, { scale: 5, x: 0, y: 0 })).toEqual({ x: 0, y: 0, w: 100, h: 100 });
  });
  it("is the zoomed-in part, following the pan", () => {
    expect(visibleRect(view, nat, { scale: 1, x: 0, y: 0 })).toEqual({ x: 500, y: 250, w: 1000, h: 500 });
    // Image moved 100 px right: the view shows a part further left.
    expect(visibleRect(view, nat, { scale: 1, x: 100, y: 0 })).toEqual({ x: 400, y: 250, w: 1000, h: 500 });
  });
});

describe("createSeeker", () => {
  it("keeps only the newest target while a seek is running", () => {
    const sets: number[] = [];
    const media = {
      seeking: false,
      time: 0,
      get currentTime() {
        return this.time;
      },
      set currentTime(t: number) {
        this.time = t;
        this.seeking = true;
        sets.push(t);
      },
    };
    const s = createSeeker(() => media);
    s.seek(1);
    s.seek(2);
    s.seek(3);
    expect(sets).toEqual([1]);
    expect(s.target()).toBe(3);
    media.seeking = false;
    s.seeked();
    expect(sets).toEqual([1, 3]);
    media.seeking = false;
    s.seeked();
    expect(sets).toEqual([1, 3]);
    expect(s.target()).toBe(3);
  });
  it("does nothing without a media element", () => {
    const s = createSeeker(() => null);
    s.seek(1);
    s.seeked();
    expect(s.target()).toBe(0);
  });
});

it("onPicture tells the picture from the bars around it", () => {
  // A 16:9 video in a square box: bars above and below.
  expect(onPicture(500, 500, 1000, 1000, 1600, 900)).toBe(true);
  expect(onPicture(500, 100, 1000, 1000, 1600, 900)).toBe(false);
  expect(onPicture(500, 900, 1000, 1000, 1600, 900)).toBe(false);
  // A portrait video in a wide box: bars left and right.
  expect(onPicture(100, 300, 1000, 600, 600, 1200)).toBe(false);
  expect(onPicture(500, 300, 1000, 600, 600, 1200)).toBe(true);
  // Unknown size: treated as picture.
  expect(onPicture(1, 1, 1000, 600, 0, 0)).toBe(true);
});
