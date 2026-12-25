import { describe, expect, it } from "vitest";
import { applyChange, filterItems, needsRescan, sortItems, visibleItems } from "./listing";
import type { Entry, FileMeta, FolderChange, FolderEntry, FolderListing } from "./types";
import { testSortKey } from "../test/sortKey";

const file = (name: string, o: Partial<Entry> = {}): Entry => ({
  path: `C:\\pics\\${name}`,
  name,
  kind: "image",
  ext: name.split(".").pop()!.toLowerCase(),
  size: 1,
  modifiedMs: 1,
  sortKey: testSortKey(name),
  ...o,
});
const folder = (name: string): FolderEntry => ({ path: `C:\\pics\\${name}`, name, modifiedMs: 1, sortKey: testSortKey(name) });
const listing = (files: Entry[], folders: FolderEntry[] = []): FolderListing => ({
  path: "C:\\pics",
  folders,
  files,
});
const base = { sort: "name", sortDesc: false, filter: "all", query: "", ratingFilter: "any" } as const;
const names = (xs: { name: string }[]) => xs.map((x) => x.name);
const noChange: FolderChange = { added: [], removed: [], modified: [], foldersChanged: false };

describe("visibleItems", () => {
  it("sorts names naturally and case-insensitively", () => {
    const l = listing([file("IMG10.jpg"), file("img2.jpg"), file("img1.jpg")]);
    expect(names(visibleItems(l, base).files)).toEqual(["img1.jpg", "img2.jpg", "IMG10.jpg"]);
  });
  it("orders by the key Rust computed, not by the raw name", () => {
    // Rust folds accents: "Été" sorts as "ete", between "d" and "f".
    const l = listing([file("f.jpg"), file("Été.jpg", { sortKey: "ete.jpg" }), file("d.jpg")]);
    expect(names(visibleItems(l, base).files)).toEqual(["d.jpg", "Été.jpg", "f.jpg"]);
    expect(names(visibleItems(l, { ...base, sortDesc: true }).files)).toEqual(["f.jpg", "Été.jpg", "d.jpg"]);
  });
  it("sortDesc reverses files; folders stay ascending and separate", () => {
    const l = listing([file("a.jpg"), file("b.jpg")], [folder("z"), folder("y")]);
    const r = visibleItems(l, { ...base, sortDesc: true });
    expect(names(r.files)).toEqual(["b.jpg", "a.jpg"]);
    expect(names(r.folders)).toEqual(["y", "z"]);
  });
  it("breaks ties by name for other keys", () => {
    const l = listing([file("b.jpg", { size: 5 }), file("a.jpg", { size: 5 }), file("c.jpg", { size: 1 })]);
    expect(names(visibleItems(l, { ...base, sort: "size" }).files)).toEqual(["c.jpg", "a.jpg", "b.jpg"]);
    const m = listing([file("b.jpg", { modifiedMs: 9 }), file("a.jpg", { modifiedMs: 9 }), file("c.jpg", { modifiedMs: 1 })]);
    expect(names(visibleItems(m, { ...base, sort: "modified" }).files)).toEqual(["c.jpg", "a.jpg", "b.jpg"]);
  });
  it("sorts by type (kind, then extension), ties by name", () => {
    const l = listing([
      file("z.mp4", { kind: "video" }),
      file("b.png"),
      file("a.png"),
      file("c.jpg"),
    ]);
    expect(names(visibleItems(l, { ...base, sort: "type" }).files)).toEqual(["c.jpg", "a.png", "b.png", "z.mp4"]);
  });
  it("filters by kind", () => {
    const l = listing([file("a.jpg"), file("b.mp4", { kind: "video" }), file("c.mp3", { kind: "audio" })]);
    expect(names(visibleItems(l, { ...base, filter: "video" }).files)).toEqual(["b.mp4"]);
  });
  it("query matches case-insensitively and filters folders too", () => {
    const l = listing([file("Beach_01.JPG"), file("city.jpg")], [folder("beach trip"), folder("work")]);
    const r = visibleItems(l, { ...base, query: "beach" });
    expect(names(r.files)).toEqual(["Beach_01.JPG"]);
    expect(names(r.folders)).toEqual(["beach trip"]);
  });
  it("does not mutate the listing", () => {
    const l = listing([file("b.jpg"), file("a.jpg")]);
    visibleItems(l, base);
    expect(names(l.files)).toEqual(["b.jpg", "a.jpg"]);
  });
});

describe("applyChange", () => {
  it("adds, removes by path and replaces modified entries", () => {
    const l = listing([file("a.jpg"), file("b.jpg")]);
    const r = applyChange(l, {
      ...noChange,
      added: [file("c.jpg")],
      removed: ["C:\\pics\\a.jpg"],
      modified: [file("b.jpg", { size: 99 })],
    });
    expect(names(r.files).sort()).toEqual(["b.jpg", "c.jpg"]);
    expect(r.files.find((f) => f.name === "b.jpg")!.size).toBe(99);
  });
  it("treats added as an upsert and never duplicates paths", () => {
    const l = listing([file("a.jpg", { size: 1 })]);
    const r = applyChange(l, { ...noChange, added: [file("a.jpg", { size: 2 })], modified: [file("a.jpg", { size: 3 })] });
    expect(r.files).toHaveLength(1);
    expect(r.files[0].size).toBe(3);
  });
  it("matches paths case-insensitively", () => {
    const l = listing([file("a.jpg")]);
    expect(applyChange(l, { ...noChange, removed: ["c:\\PICS\\A.JPG"] }).files).toHaveLength(0);
  });
  it("ignores entries not directly inside the listing folder", () => {
    const l = listing([file("a.jpg")]);
    const other = file("x.jpg", { path: "C:\\other\\x.jpg" });
    const nested = file("y.jpg", { path: "C:\\pics\\sub\\y.jpg" });
    const r = applyChange(l, { ...noChange, added: [other, nested], removed: ["C:\\other\\a.jpg"] });
    expect(names(r.files)).toEqual(["a.jpg"]);
  });
  it("tolerates trailing separator and forward slashes in listing.path", () => {
    const l: FolderListing = { path: "c:/PICS/", folders: [], files: [] };
    const r = applyChange(l, { ...noChange, added: [file("a.jpg")] });
    expect(r.files).toHaveLength(1);
  });
  it("leaves folders untouched and reports needsRescan", () => {
    const l = listing([], [folder("sub")]);
    const c = { ...noChange, foldersChanged: true };
    expect(applyChange(l, c).folders).toEqual(l.folders);
    expect(needsRescan(c)).toBe(true);
    expect(needsRescan(noChange)).toBe(false);
  });
  it("does not mutate the input", () => {
    const l = listing([file("a.jpg")]);
    applyChange(l, { ...noChange, added: [file("b.jpg")] });
    expect(l.files).toHaveLength(1);
  });
});

describe("rating filter and sort", () => {
  const fm = (stars: number, rejected = false): FileMeta => ({ stars, rejected, tags: [] });
  const metas: Record<string, FileMeta> = {
    "C:\\pics\\a.jpg": fm(5),
    "C:\\pics\\b.jpg": fm(2),
    "C:\\pics\\c.jpg": fm(0, true),
    "C:\\pics\\d.jpg": fm(4, true),
    "C:\\pics\\e.jpg": fm(2),
  };
  const meta = (p: string) => metas[p];
  const l = listing(["a", "b", "c", "d", "e", "f"].map((n) => file(`${n}.jpg`)));
  const run = (o: object) => names(visibleItems(l, { ...base, ...o }, meta).files);

  it("rating filter any/min/rejected/unrated", () => {
    expect(run({ ratingFilter: "any" })).toHaveLength(6);
    expect(run({ ratingFilter: "2" })).toEqual(["a.jpg", "b.jpg", "e.jpg"]);
    expect(run({ ratingFilter: "5" })).toEqual(["a.jpg"]);
    expect(run({ ratingFilter: "rejected" })).toEqual(["c.jpg", "d.jpg"]);
    expect(run({ ratingFilter: "unrated" })).toEqual(["f.jpg"]);
  });
  it("sort by rating: stars desc, rejected last, ties by name", () => {
    expect(run({ sort: "rating" })).toEqual(["a.jpg", "b.jpg", "e.jpg", "f.jpg", "d.jpg", "c.jpg"]);
  });
  it("sortDesc flips the rating order", () => {
    expect(run({ sort: "rating", sortDesc: true })).toEqual(["c.jpg", "d.jpg", "f.jpg", "e.jpg", "b.jpg", "a.jpg"]);
  });
});

describe("sortItems and filterItems", () => {
  it("filtering keeps the sorted order and adds up the bytes shown", () => {
    const l = listing([file("b.jpg", { size: 10 }), file("a.mp4", { kind: "video", size: 5 }), file("c.jpg", { size: 1 })], [folder("Beta"), folder("alpha")]);
    const sorted = sortItems(l, "size", true);
    expect(names(sorted.files)).toEqual(["b.jpg", "a.mp4", "c.jpg"]);
    expect(sorted.totalBytes).toBe(16);
    expect(sorted.fileNames).toEqual(["b.jpg", "a.mp4", "c.jpg"]);
    const all = filterItems(sorted, base);
    expect(all.files).toBe(sorted.files); // nothing to filter: the same arrays
    expect(all.bytes).toBe(16);
    const images = filterItems(sorted, { ...base, filter: "image" });
    expect(names(images.files)).toEqual(["b.jpg", "c.jpg"]);
    expect(images.bytes).toBe(11);
    const q = filterItems(sorted, { ...base, query: " B" });
    expect(names(q.files)).toEqual(["b.jpg"]);
    expect(names(q.folders)).toEqual(["Beta"]);
  });
  it("the rating filter reads meta", () => {
    const l = listing([file("a.jpg"), file("b.jpg")]);
    const meta = (p: string) => (p.endsWith("b.jpg") ? { stars: 4, rejected: false, tags: [] } : undefined);
    expect(names(filterItems(sortItems(l, "name", false), { ...base, ratingFilter: "3" }, meta).files)).toEqual(["b.jpg"]);
  });
  it("date taken sorts by the known date, the modified time standing in", () => {
    const l = listing([file("a.jpg", { modifiedMs: 30 }), file("b.jpg", { modifiedMs: 10 }), file("c.jpg", { modifiedMs: 20 })]);
    const taken = (p: string) => (p.endsWith("a.jpg") ? 5 : p.endsWith("c.jpg") ? 25 : undefined);
    expect(names(sortItems(l, "taken", false, undefined, taken).files)).toEqual(["a.jpg", "b.jpg", "c.jpg"]);
    expect(names(sortItems(l, "taken", true, undefined, taken).files)).toEqual(["c.jpg", "b.jpg", "a.jpg"]);
    // Nothing known yet: the modified order.
    expect(names(sortItems(l, "taken", false).files)).toEqual(["b.jpg", "c.jpg", "a.jpg"]);
  });
  it("the tag filter keeps files with the tag, any case", () => {
    const l = listing([file("a.jpg"), file("b.jpg"), file("c.jpg")]);
    const meta = (p: string) =>
      p.endsWith("a.jpg") ? { stars: 0, rejected: false, tags: ["Ferie"] } : p.endsWith("c.jpg") ? { stars: 0, rejected: false, tags: ["Aarhus", "ferie"] } : undefined;
    const sorted = sortItems(l, "name", false);
    expect(names(filterItems(sorted, { ...base, tagFilter: "FERIE" }, meta).files)).toEqual(["a.jpg", "c.jpg"]);
    expect(names(filterItems(sorted, { ...base, tagFilter: "Aarhus" }, meta).files)).toEqual(["c.jpg"]);
    expect(filterItems(sorted, { ...base, tagFilter: null }, meta).files).toBe(sorted.files);
  });
  it("a rescan flag asks for a rescan", () => {
    expect(needsRescan({ ...noChange, rescan: true })).toBe(true);
    expect(needsRescan(noChange)).toBe(false);
  });
});
