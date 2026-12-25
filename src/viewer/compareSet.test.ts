import { describe, expect, it } from "vitest";
import { addPane, cycleActive, keepExisting, startCompare, stepActive } from "./compareSet";

const photos = ["a", "b", "c", "d", "e"];

describe("compare panes", () => {
  it("starts with the next photo active, or the previous at the end", () => {
    expect(startCompare(photos, "b")).toEqual({ paths: ["b", "c"], active: 1 });
    expect(startCompare(photos, "e")).toEqual({ paths: ["d", "e"], active: 0 });
    expect(startCompare(["a"], "a")).toBeNull();
  });
  it("never steps onto a photo already shown, in either direction", () => {
    const s = { paths: ["b", "c"], active: 1 };
    expect(stepActive(s, photos, 1)).toEqual({ paths: ["b", "d"], active: 1 });
    // Previous from c skips b (the other pane) to a.
    expect(stepActive(s, photos, -1)).toEqual({ paths: ["b", "a"], active: 1 });
    expect(stepActive({ paths: ["d", "e"], active: 1 }, photos, 1)).toBeNull();
    expect(stepActive({ paths: ["a", "b"], active: 1 }, photos, -1)).toBeNull();
  });
  it("adds up to four panes and cycles the active one", () => {
    let s = startCompare(photos, "a")!;
    s = addPane(s, photos)!;
    expect(s).toEqual({ paths: ["a", "b", "c"], active: 2 });
    s = addPane(s, photos)!;
    expect(s.paths).toEqual(["a", "b", "c", "d"]);
    expect(addPane(s, photos)).toBeNull();
    expect(cycleActive(s).active).toBe(0);
    expect(cycleActive({ ...s, active: 0 }, -1).active).toBe(3);
    // At the end the new pane takes the photo before.
    expect(addPane({ paths: ["d", "e"], active: 1 }, photos)).toEqual({ paths: ["d", "e", "c"], active: 2 });
  });
  it("drops photos that went away", () => {
    const s = { paths: ["a", "b", "c"], active: 2 };
    expect(keepExisting(s, () => true)).toBe(s);
    expect(keepExisting(s, (p) => p !== "a")).toEqual({ paths: ["b", "c"], active: 1 });
    expect(keepExisting(s, (p) => p !== "c")).toEqual({ paths: ["a", "b"], active: 1 });
    expect(keepExisting({ paths: ["a", "b"], active: 0 }, (p) => p !== "b")).toBeNull();
  });
});
