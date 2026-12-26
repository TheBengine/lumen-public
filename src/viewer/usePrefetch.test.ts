import { describe, expect, it } from "vitest";
import type { Entry } from "../lib/types";
import { prefetchFiles, prefetchTargets, QUICK_AHEAD, QUICK_BEHIND, quickFiles } from "./usePrefetch";

describe("prefetchFiles", () => {
  it("leaves out films and pictures that are only online", () => {
    const f = (name: string, o: Partial<Entry> = {}): Entry => ({ path: name, name, kind: "image", ext: "jpg", size: 1, modifiedMs: 1, sortKey: name, ...o });
    const files = [f("a"), f("b", { online: true }), f("c"), f("d", { kind: "video" }), f("e")];
    expect(prefetchFiles(files, 2).map((x) => x.name)).toEqual(["e", "a"]);
  });
});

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

describe("quickFiles", () => {
  const files = Array.from({ length: 40 }, (_, i) => ({ name: `${i}`, path: `C:\\p\\${i}.jpg`, kind: "image", ext: "jpg", size: 1, modifiedMs: 1 }) as Entry);
  const names = (index: number, dir: 1 | -1, list = files) => quickFiles(list, index, dir).map((f) => Number(f.name));

  it("reaches further the way the user goes, nearest first", () => {
    const forward = names(20, 1);
    expect(forward.slice(0, 6)).toEqual([21, 19, 22, 18, 23, 17]);
    expect(forward).toHaveLength(QUICK_AHEAD + QUICK_BEHIND);
    expect(Math.max(...forward)).toBe(20 + QUICK_AHEAD);
    const back = names(20, -1);
    expect(back.slice(0, 2)).toEqual([19, 21]);
    expect(Math.min(...back)).toBe(20 - QUICK_AHEAD);
  });
  it("stays inside the list and leaves out videos and online-only files", () => {
    expect(names(39, 1)).toEqual([38, 37, 36]);
    const mixed = files.map((f, i) => (i === 21 ? { ...f, kind: "video" as const } : i === 22 ? { ...f, online: true } : f));
    expect(names(20, 1, mixed)).not.toContain(21);
    expect(names(20, 1, mixed)).not.toContain(22);
  });
});
