import { describe, expect, it } from "vitest";
import type { Entry } from "../lib/types";
import { prefetchFiles, prefetchTargets } from "./usePrefetch";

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
