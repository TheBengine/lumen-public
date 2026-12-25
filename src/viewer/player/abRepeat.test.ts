import { describe, expect, it } from "vitest";
import { NO_AB, loopTarget, looping, setA, setB } from "./abRepeat";

describe("A-B repeat", () => {
  it("loops from B back to A", () => {
    const ab = setB(setA(NO_AB, 10), 20);
    expect(looping(ab)).toBe(true);
    expect(loopTarget(ab, 15)).toBeNull();
    expect(loopTarget(ab, 20)).toBe(10);
    expect(loopTarget(ab, 25)).toBe(10);
  });
  it("starts at 0 when only B is set", () => {
    expect(setB(NO_AB, 30)).toEqual({ a: 0, b: 30 });
  });
  it("ignores a B at or before A", () => {
    const a = setA(NO_AB, 10);
    expect(setB(a, 10)).toBe(a);
    expect(setB(a, 5)).toBe(a);
  });
  it("drops a B that a later A passes", () => {
    expect(setA({ a: 1, b: 20 }, 25)).toEqual({ a: 25, b: null });
    expect(setA({ a: 1, b: 20 }, 5)).toEqual({ a: 5, b: 20 });
  });
  it("does nothing with A alone", () => {
    expect(loopTarget(setA(NO_AB, 10), 100)).toBeNull();
    expect(looping(setA(NO_AB, 10))).toBe(false);
  });
});
