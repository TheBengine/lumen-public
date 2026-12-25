import { describe, expect, it } from "vitest";
import { compareRows, compareSummary, conflictWording, type Comparison } from "./conflictCompare";

const side = (size: number, modifiedMs: number, w: number | null = null, h: number | null = null) => ({
  size,
  modifiedMs,
  width: w,
  height: h,
  isFolder: false,
});

describe("conflict comparison", () => {
  it("lists picture size, size and date, marking the larger or newer side", () => {
    const c: Comparison = { existing: side(2_000_000, 1000, 4000, 3000), incoming: side(9_100_000, 2000, 6000, 4000), identical: false };
    const rows = compareRows(c);
    expect(rows.map((r) => r.label)).toEqual(["Picture", "Size", "Changed"]);
    expect(rows[0]).toMatchObject({ existing: "4000 × 3000", incoming: "6000 × 4000", more: "incoming" });
    expect(rows[1]).toMatchObject({ existing: "2.0 MB", incoming: "9.1 MB", more: "incoming" });
    expect(compareSummary(c)).toBe("This one is newer and larger.");
  });

  it("says when the files are identical and leaves equal values unmarked", () => {
    const c: Comparison = { existing: side(500, 1000), incoming: side(500, 1000), identical: true };
    expect(compareRows(c).map((r) => r.more)).toEqual([null, null]);
    expect(compareRows(c)[0].existing).toBe("500 bytes");
    expect(compareSummary(c)).toBe("The two files are identical.");
  });

  it("folders compare by date only", () => {
    const f = (ms: number) => ({ size: 0, modifiedMs: ms, width: null, height: null, isFolder: true });
    const c: Comparison = { existing: f(2000), incoming: f(1000), identical: false };
    expect(compareRows(c).map((r) => r.label)).toEqual(["Changed"]);
    expect(compareRows(c)[0].more).toBe("existing");
    expect(compareSummary(c)).toBeNull();
  });

  it("a folder clash offers Merge and says what it does", () => {
    const f = { size: 0, modifiedMs: 1, width: null, height: null, isFolder: true };
    const w = conflictWording("Trip", true, undefined);
    expect(w.title).toBe("A folder named “Trip” already exists");
    expect(w.replace).toBe("Merge");
    expect(w.after).toContain("files there with the same name go to the Recycle Bin");
    expect(w.after).not.toContain("existing file");
    expect(conflictWording("Trip", true, { existing: f, incoming: f, identical: false }).replace).toBe("Merge");
    const file = conflictWording("a.jpg", false, undefined);
    expect([file.title, file.replace]).toEqual(["A file named “a.jpg” already exists", "Replace"]);
    // A file where this folder would go (or the other way round): no Replace.
    const mixed = conflictWording("Trip", true, { existing: side(5, 1), incoming: f, identical: false });
    expect([mixed.title, mixed.replace]).toEqual(["“Trip” already exists", null]);
    expect(mixed.after).toContain("as a file");
  });
});
