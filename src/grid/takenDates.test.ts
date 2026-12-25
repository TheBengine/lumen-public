import { describe, expect, it } from "vitest";
import type { Entry } from "../lib/types";
import { TakenDates } from "./takenDates";
import { testSortKey } from "../test/sortKey";

const file = (name: string, o: Partial<Entry> = {}): Entry => ({ path: `C:\\p\\${name}`, name, kind: "image", ext: "jpg", size: 1, modifiedMs: 1, sortKey: testSortKey(name), ...o });

describe("dates taken", () => {
  it("asks only for files whose version it does not know", () => {
    const t = new TakenDates();
    const a = file("a.jpg");
    const b = file("b.jpg");
    expect(t.missing("C:\\p", [a, b])).toEqual([a, b]);
    t.set("C:\\p", [a, b], [100, 200]);
    expect(t.get(a.path)).toBe(100);
    expect(t.missing("C:\\p", [a, b])).toEqual([]);
    // b was saved again: its date is read again.
    const b2 = { ...b, modifiedMs: 5 };
    expect(t.missing("C:\\p", [a, b2])).toEqual([b2]);
  });
  it("asks again when an online-only file has been downloaded", () => {
    const t = new TakenDates();
    const a = file("a.jpg", { online: true });
    t.missing("C:\\p", [a]);
    t.set("C:\\p", [a], [100]);
    expect(t.missing("C:\\p", [a])).toEqual([]);
    const here = file("a.jpg");
    expect(t.missing("C:\\p", [here])).toEqual([here]);
  });
  it("forgets the dates of a folder left, and late answers for it", () => {
    const t = new TakenDates();
    const a = file("a.jpg");
    t.missing("C:\\p", [a]);
    t.set("C:\\p", [a], [100]);
    t.missing("D:\\q", []);
    expect(t.get(a.path)).toBeUndefined();
    t.set("C:\\p", [a], [100]);
    expect(t.get(a.path)).toBeUndefined();
  });
});
