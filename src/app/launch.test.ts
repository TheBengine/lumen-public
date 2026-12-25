import { describe, expect, it } from "vitest";
import type { Entry, FolderListing, ViewState } from "../lib/types";
import { testSortKey } from "../test/sortKey";
import { placeLaunchedFile } from "./launch";

const entry = (name: string, kind: Entry["kind"]): Entry => ({
  path: `C:\\pics\\${name}`,
  name,
  kind,
  ext: name.split(".").pop() ?? "",
  size: 1,
  modifiedMs: 0,
  sortKey: testSortKey(name),
});

const listing: FolderListing = {
  path: "C:\\pics",
  folders: [],
  files: [entry("IMG_1.jpg", "image"), entry("clip.mp4", "video"), entry("IMG_2.jpg", "image")],
};

const vs = (filter: ViewState["filter"]): ViewState => ({
  folder: "C:\\pics",
  scrollOffset: 0,
  selectedPath: null,
  sort: "name",
  sortDesc: false,
  filter,
  thumbSize: 1,
  ratingFilter: "any",
  tagFilter: null,
});

describe("placeLaunchedFile", () => {
  it("keeps the saved filter when it shows the file", () => {
    const p = placeLaunchedFile(listing, vs("image"), "c:\\PICS\\img_2.jpg");
    expect(p?.resetFilter).toBeNull();
    expect(p?.files[p.index].name).toBe("IMG_2.jpg");
    expect(p?.files.map((f) => f.name)).toEqual(["IMG_1.jpg", "IMG_2.jpg"]);
  });

  it("falls back to filter all when the saved filter hides the file", () => {
    const p = placeLaunchedFile(listing, vs("video"), "C:\\pics\\IMG_1.jpg");
    expect(p?.resetFilter).toBe("all");
    expect(p?.files.length).toBe(3);
    expect(p?.files[p.index].name).toBe("IMG_1.jpg");
  });

  it("falls back when a saved tag filter hides the file", () => {
    const p = placeLaunchedFile(listing, { ...vs("all"), tagFilter: "Ferie" }, "C:\\pics\\IMG_1.jpg");
    expect(p?.resetFilter).toBe("all");
    expect(p?.files[p.index].name).toBe("IMG_1.jpg");
  });

  it("returns null when the file is not in the listing", () => {
    expect(placeLaunchedFile(listing, vs("all"), "C:\\pics\\gone.jpg")).toBeNull();
    expect(placeLaunchedFile(listing, vs("video"), "C:\\pics\\gone.jpg")).toBeNull();
  });
  it("resets the type and rating filters when a rating filter hides the file", () => {
    const hidden = { ...vs("all"), ratingFilter: "5" as const };
    const p = placeLaunchedFile(listing, hidden, "C:\\pics\\IMG_1.jpg", () => undefined);
    expect(p?.resetFilter).toBe("all");
    expect(p?.files[p.index].name).toBe("IMG_1.jpg");
  });

  it("sorts by date taken with the app's known dates, so the index matches the viewer's list", () => {
    // Modified order: a, b, c. EXIF order: c, b, a.
    const at = (name: string, modifiedMs: number): Entry => ({ ...entry(name, "image"), modifiedMs });
    const l: FolderListing = { path: "C:\\pics", folders: [], files: [at("a.jpg", 1), at("b.jpg", 2), at("c.jpg", 3)] };
    const dates: Record<string, number> = { "C:\\pics\\a.jpg": 30, "C:\\pics\\b.jpg": 20, "C:\\pics\\c.jpg": 10 };
    const taken = (path: string) => dates[path];
    const p = placeLaunchedFile(l, { ...vs("all"), sort: "taken" }, "C:\\pics\\a.jpg", () => undefined, taken);
    expect(p?.files.map((f) => f.name)).toEqual(["c.jpg", "b.jpg", "a.jpg"]);
    expect(p?.index).toBe(2);
  });
});
