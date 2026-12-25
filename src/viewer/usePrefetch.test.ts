import { describe, expect, it } from "vitest";
import { prefetchTargets } from "./usePrefetch";

describe("prefetchTargets", () => {
  it("interleaves next and previous, nearest first", () => {
    expect(prefetchTargets(5, 10)).toEqual([6, 4, 7, 3]);
  });
  it("clamps at the edges", () => {
    expect(prefetchTargets(0, 3)).toEqual([1, 2]);
    expect(prefetchTargets(2, 3)).toEqual([1, 0]);
  });
  it("handles tiny and empty lists", () => {
    expect(prefetchTargets(0, 1)).toEqual([]);
    expect(prefetchTargets(0, 0)).toEqual([]);
  });
  it("honours the radius", () => {
    expect(prefetchTargets(5, 10, 1)).toEqual([6, 4]);
  });
});
