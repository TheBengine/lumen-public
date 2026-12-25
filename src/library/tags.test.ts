import { describe, expect, it } from "vitest";
import { commonTags, normalizeTag, suggestTags, withTag, withoutTag } from "./tags";

describe("normalizeTag", () => {
  it("trims and enforces 1-40 characters", () => {
    expect(normalizeTag("  Sunset  ")).toBe("Sunset");
    expect(normalizeTag("   ")).toBeNull();
    expect(normalizeTag("a".repeat(40))).toBe("a".repeat(40));
    expect(normalizeTag("a".repeat(41))).toBeNull();
  });
});
describe("withTag / withoutTag", () => {
  it("is case-insensitive and keeps the first spelling unless told the stored one", () => {
    expect(withTag(["Sunset"], "sunset")).toEqual(["Sunset"]);
    expect(withTag(["Sunset"], "sunset", true)).toEqual(["sunset"]);
    expect(withTag([], "Sea")).toEqual(["Sea"]);
    expect(withoutTag(["Sunset", "Sea"], "SUNSET")).toEqual(["Sea"]);
  });
});
describe("commonTags", () => {
  it("keeps tags on every target, case-insensitively, in the first target's spelling", () => {
    expect(commonTags([["A", "b"], ["a"], ["B", "A", "c"]])).toEqual(["A"]);
    expect(commonTags([["A", "b"]])).toEqual(["A", "b"]);
    expect(commonTags([])).toEqual([]);
    expect(commonTags([["a"], []])).toEqual([]);
  });
});
describe("suggestTags", () => {
  const all = [
    { name: "beach", count: 2 },
    { name: "Berlin", count: 9 },
    { name: "cat", count: 5 },
  ];
  it("filters by typed text, most used first, skipping tags already common", () => {
    expect(suggestTags(all, "b", []).map((t) => t.name)).toEqual(["Berlin", "beach"]);
    expect(suggestTags(all, "", ["CAT"]).map((t) => t.name)).toEqual(["Berlin", "beach"]);
    expect(suggestTags(all, "", [], 2).length).toBe(2);
  });
});
