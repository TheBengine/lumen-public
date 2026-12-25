import { describe, expect, it } from "vitest";
import { parentOf, samePath, splitPath } from "./paths";

describe("splitPath", () => {
  it("splits a drive path", () => {
    expect(splitPath("C:\\Photos\\Ferie 2026")).toEqual([
      { label: "C:", path: "C:\\" },
      { label: "Photos", path: "C:\\Photos" },
      { label: "Ferie 2026", path: "C:\\Photos\\Ferie 2026" },
    ]);
  });
  it("handles a drive root", () => {
    expect(splitPath("C:\\")).toEqual([{ label: "C:", path: "C:\\" }]);
  });
  it("handles UNC shares", () => {
    expect(splitPath("\\\\nas\\media\\a\\b").map((c) => c.path)).toEqual([
      "\\\\nas\\media\\",
      "\\\\nas\\media\\a",
      "\\\\nas\\media\\a\\b",
    ]);
  });
});

describe("parentOf", () => {
  it("walks up and stops at the root", () => {
    expect(parentOf("C:\\a\\b")).toBe("C:\\a");
    expect(parentOf("C:\\a")).toBe("C:\\");
    expect(parentOf("C:\\")).toBeNull();
  });
});

describe("samePath", () => {
  it("ignores case, slash direction and trailing slash", () => {
    expect(samePath("c:/Foo/", "C:\\foo")).toBe(true);
    expect(samePath("C:\\a", "C:\\b")).toBe(false);
  });
});
