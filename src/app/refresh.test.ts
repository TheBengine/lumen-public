import { describe, expect, it } from "vitest";
import { shouldApplyRefresh, shouldStartRefresh } from "./refresh";

describe("refresh vs navigation", () => {
  it("does not start while a navigation is in flight", () => {
    expect(shouldStartRefresh(true)).toBe(false);
    expect(shouldStartRefresh(false)).toBe(true);
  });
  it("drops a refresh result superseded by a navigation", () => {
    const base = { startSeq: 5, currentSeq: 5, currentPath: "C:\a", refreshedPath: "c:\A" };
    expect(shouldApplyRefresh(base)).toBe(true);
    expect(shouldApplyRefresh({ ...base, currentSeq: 6 })).toBe(false);
    expect(shouldApplyRefresh({ ...base, currentPath: "C:\b" })).toBe(false);
    expect(shouldApplyRefresh({ ...base, currentPath: null })).toBe(false);
  });
});
