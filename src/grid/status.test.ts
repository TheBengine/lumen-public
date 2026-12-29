import { describe, expect, it } from "vitest";
import { markedText, statusText, type StatusCounts } from "./status";

const base: StatusCounts = { files: 2140, folders: 12, bytes: 18_400_000_000, shownFiles: 2140, shownFolders: 12, shownBytes: 18_400_000_000, filtered: false };

describe("status strip", () => {
  it("counts the folder", () => {
    expect(statusText(base)).toMatch(/^2.140 files, 12 folders, 18\.40 GB$/);
    expect(statusText({ ...base, files: 1, folders: 0, bytes: 2_000_000 })).toBe("1 file, 2.0 MB");
    expect(statusText({ ...base, files: 0, folders: 1, bytes: 0 })).toBe("0 files, 1 folder");
  });
  it("says what a filter leaves", () => {
    const t = statusText({ ...base, filtered: true, shownFiles: 312, shownFolders: 0, shownBytes: 1_200_000_000 });
    expect(t).toMatch(/^Showing 312 of 2.140 files, 1\.20 GB$/);
    expect(statusText({ ...base, filtered: true, shownFiles: 0, shownFolders: 0, shownBytes: 0 })).toMatch(/^Showing 0 of 2.140 files$/);
  });
  it("words the marks", () => {
    expect(markedText(5, 240_000_000)).toBe("5 marked, 240.0 MB");
    expect(markedText(0, 0)).toBe("0 marked");
    expect(markedText(5, 240_000_000, 1)).toBe("5 marked (1 folder), 240.0 MB");
    expect(markedText(2, 0, 2)).toBe("2 marked (2 folders)");
  });
});
