import { describe, expect, it } from "vitest";
import { delayLabel, isSubSize, shiftedCue, stepDelay, subDelayOsd, SUB_DELAY_MAX_MS } from "./cues";

describe("subtitle cues", () => {
  it("shifts cue times by the delay", () => {
    expect(shiftedCue({ start: 10, end: 12 }, 500)).toEqual({ start: 10.5, end: 12.5 });
    expect(shiftedCue({ start: 10, end: 12 }, -1000)).toEqual({ start: 9, end: 11 });
  });
  it("never moves a cue before 0", () => {
    expect(shiftedCue({ start: 0.2, end: 1 }, -500)).toEqual({ start: 0, end: 0.5 });
    expect(shiftedCue({ start: 0.2, end: 0.3 }, -500)).toEqual({ start: 0, end: 0 });
  });
  it("steps the delay within its range", () => {
    expect(stepDelay(0, 100)).toBe(100);
    expect(stepDelay(-100, -100)).toBe(-200);
    expect(stepDelay(SUB_DELAY_MAX_MS, 100)).toBe(SUB_DELAY_MAX_MS);
  });
  it("words the delay", () => {
    expect(delayLabel(0)).toBe("0 ms");
    expect(delayLabel(200)).toBe("+200 ms");
    expect(delayLabel(-1500)).toBe("−1.5 s");
  });
  it("knows the sizes", () => {
    expect(isSubSize("huge")).toBe(true);
    expect(isSubSize("giant")).toBe(false);
  });
});

describe("subDelayOsd", () => {
  it("says when no subtitle track is on", () => {
    expect(subDelayOsd(100, true)).toBe("Subtitle delay +100 ms");
    expect(subDelayOsd(100, false)).toBe("Subtitle delay +100 ms · no subtitles shown");
    expect(subDelayOsd(-200, false)).toBe("Subtitle delay −200 ms · no subtitles shown");
  });
});
