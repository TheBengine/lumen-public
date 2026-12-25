import { beforeEach, describe, expect, it } from "vitest";
import { SEEDED_THUMB, thumbOf, thumbStore } from "./thumbStore";

const err = { kind: "Decode", message: "bad" } as const;

describe("thumbStore", () => {
  beforeEach(() => thumbStore.clear());

  it("is empty for unknown paths", () => {
    const s = thumbStore.get("C:\\a\\x.jpg");
    expect(s.ready).toBe(0);
    expect(s.error).toBeNull();
    expect(thumbStore.peek("C:\\a\\x.jpg")).toBeUndefined();
  });
  it("a repeated ready bumps the version, above the listing's seeded state", () => {
    thumbStore.markReady("C:\\a\\x.jpg");
    const a = thumbStore.get("C:\\a\\x.jpg").ready;
    expect(a).toBeGreaterThan(SEEDED_THUMB.ready);
    thumbStore.markReady("C:\\a\\x.jpg");
    expect(thumbStore.get("C:\\a\\x.jpg").ready).toBeGreaterThan(a);
  });
  it("failed replaces ready and ready replaces failed", () => {
    thumbStore.markReady("C:\\a\\x.jpg");
    thumbStore.markFailed("C:\\a\\x.jpg", err);
    expect(thumbStore.get("C:\\a\\x.jpg")).toMatchObject({ ready: 0, error: err });
    thumbStore.markReady("C:\\a\\x.jpg");
    expect(thumbStore.get("C:\\a\\x.jpg").error).toBeNull();
  });
  it("returns a stable snapshot until something changes", () => {
    thumbStore.markReady("C:\\a\\x.jpg");
    expect(thumbStore.get("C:\\a\\x.jpg")).toBe(thumbStore.get("C:\\a\\x.jpg"));
  });
  it("notifies global subscribers once per batch, only while subscribed", () => {
    let n = 0;
    const off = thumbStore.subscribe(() => n++);
    thumbStore.apply({ ready: ["C:\\a\\x.jpg", "C:\\a\\y.jpg"], failed: [{ path: "C:\\a\\z.jpg", error: err }] });
    expect(n).toBe(1);
    off();
    thumbStore.markReady("C:\\a\\y.jpg");
    expect(n).toBe(1);
  });
  it("notifies a path's subscribers only for that path", () => {
    const seen: string[] = [];
    const offX = thumbStore.subscribe(() => seen.push("x"), "C:\\a\\x.jpg");
    const offY = thumbStore.subscribe(() => seen.push("y"), "C:\\a\\y.jpg");
    thumbStore.apply({ ready: ["C:\\a\\x.jpg", "C:\\a\\other.jpg"], failed: [] });
    expect(seen).toEqual(["x"]);
    thumbStore.markFailed("C:\\a\\y.jpg", err);
    expect(seen).toEqual(["x", "y"]);
    offX();
    offY();
    thumbStore.markReady("C:\\a\\x.jpg");
    expect(seen).toEqual(["x", "y"]);
  });
  it("falls back to the listing's thumb flag until an event arrives", () => {
    expect(thumbOf({ path: "C:\\a\\x.jpg", thumb: true })).toBe(SEEDED_THUMB);
    expect(thumbOf({ path: "C:\\a\\x.jpg" }).ready).toBe(0);
    thumbStore.markFailed("C:\\a\\x.jpg", err);
    expect(thumbOf({ path: "C:\\a\\x.jpg", thumb: true }).error).toEqual(err);
  });
  it("invalidate forgets changed files and notifies them", () => {
    thumbStore.markReady("C:\\a\\x.jpg");
    thumbStore.markReady("C:\\a\\y.jpg");
    const seen: string[] = [];
    thumbStore.subscribe(() => seen.push("x"), "C:\\a\\x.jpg");
    thumbStore.subscribe(() => seen.push("z"), "C:\\a\\z.jpg");
    thumbStore.invalidate(["C:\\a\\x.jpg", "C:\\a\\z.jpg"]);
    expect(seen).toEqual(["x"]); // z had no state: nothing changed for it
    expect(thumbOf({ path: "C:\\a\\x.jpg", thumb: false }).ready).toBe(0);
    expect(thumbStore.get("C:\\a\\y.jpg").ready).toBeGreaterThan(0);
  });
  it("clear (after the thumbnail cache was cleared) forgets ready thumbs so they are asked for again", () => {
    thumbStore.markReady("C:\\a\\x.jpg");
    const before = thumbStore.clears();
    let n = 0;
    const off = thumbStore.subscribe(() => n++);
    thumbStore.clear();
    off();
    expect(thumbStore.get("C:\\a\\x.jpg").ready).toBe(0);
    expect(thumbStore.clears()).toBe(before + 1);
    expect(n).toBe(1);
  });
  it("prune keeps only direct children of the folder", () => {
    thumbStore.markReady("C:\\a\\x.jpg");
    thumbStore.markReady("C:\\b\\y.jpg");
    thumbStore.markReady("C:\\a\\sub\\z.jpg");
    thumbStore.prune("c:/A/");
    expect(thumbStore.get("C:\\a\\x.jpg").ready).toBeGreaterThan(0);
    expect(thumbStore.get("C:\\b\\y.jpg").ready).toBe(0);
    expect(thumbStore.get("C:\\a\\sub\\z.jpg").ready).toBe(0);
  });
});
