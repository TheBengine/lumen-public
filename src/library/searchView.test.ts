import { describe, expect, test } from "vitest";
import { isSearchPath, queryLabel, queryOf, realFolder, searchListing, searchPath } from "./searchView";

const entry = (path: string) => ({ path, name: path.split("\\").pop()!, kind: "image" as const, ext: "jpg", size: 1, modifiedMs: 0, sortKey: "" });

describe("search paths", () => {
  test("a search view path is recognisable and never a real folder", () => {
    const p = searchPath({ text: "ferie", minStars: 3, rejected: false, unrated: false });
    expect(isSearchPath(p)).toBe(true);
    expect(isSearchPath("C:\\Fotos")).toBe(false);
    expect(realFolder(p)).toBeNull();
    expect(realFolder("C:\\Fotos")).toBe("C:\\Fotos");
    expect(realFolder(null)).toBeNull();
  });

  test("different queries give different paths", () => {
    const a = searchPath({ text: "ferie", rejected: false, unrated: false });
    const b = searchPath({ text: "ferie", minStars: 4, rejected: false, unrated: false });
    expect(a).not.toBe(b);
  });

  test("the path gives its query back", () => {
    const q = { text: 'ferie "2024" \u00e6', minStars: null, rejected: false, unrated: true };
    expect(queryOf(searchPath(q))).toEqual(q);
    expect(queryOf(searchPath({ ...q, minStars: 3 })).minStars).toBe(3);
  });
});

describe("queryLabel", () => {
  test("text and chips", () => {
    expect(queryLabel({ text: "ferie strand", rejected: false, unrated: false })).toBe("ferie strand");
    expect(queryLabel({ text: "ferie", minStars: 4, rejected: false, unrated: false })).toBe("ferie · ★ 4+");
    expect(queryLabel({ text: "", rejected: true, unrated: false })).toBe("Rejected");
    expect(queryLabel({ text: "", rejected: false, unrated: true })).toBe("Unrated");
    expect(queryLabel({ text: "  ", rejected: false, unrated: false })).toBe("All known files");
  });
});

test("searchListing keeps the folders and hits in order", () => {
  const q = { text: "x", rejected: false, unrated: false };
  const l = searchListing(q, [{ path: "C:\\x", name: "x", modifiedMs: 0, sortKey: "x" }], [entry("C:\\b\\2.jpg"), entry("C:\\a\\1.jpg")]);
  expect(l.path).toBe(searchPath(q));
  expect(l.folders.map((f) => f.path)).toEqual(["C:\\x"]);
  expect(l.files.map((f) => f.path)).toEqual(["C:\\b\\2.jpg", "C:\\a\\1.jpg"]);
});
